//! Run a manual check on a Mac or simulator, synchronizing `ConveyorCheck` with the `hitl` window.
use hitl::{common, queue, submit, tell, verdict, window};
use hitl_queues::{iphone, items, lines, mac_sync::MacSync};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "hitl mac [PROJECT] [--sim MODEL_OR_UDID] [--scheme NAME] [--configuration NAME] [--tag TEXT] -- --title TEXT --about TEXT --check TEXT ... [-- <app args>]
Builds for Mac or the selected simulator, syncs ConveyorCheck actions and answers when supported, and holds the target's slot until finished or dropped.
Keep this command alive, or launch it as a background job with a log.";

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct AppItemFields {
    setup: Vec<String>,
    buttons: Vec<String>,
    link: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct MacArgs {
    build_args: Vec<String>,
    submit_args: Vec<String>,
    app_item_fields: Vec<AppItemFields>,
    extra_app_args: Vec<String>,
    has_explicit_tag: bool,
}

fn take_value<'a>(slice: &'a [String], position: &mut usize, flag: &str) -> Result<&'a str, String> {
    if *position + 1 >= slice.len() {
        return Err(format!("{flag} requires a value."));
    }
    *position += 1;
    Ok(&slice[*position])
}

fn parse_build_args(args: &[String]) -> Result<(Vec<String>, Option<String>), String> {
    let mut out = Vec::new();
    let mut tag = None;
    let mut project = false;
    let mut position = 0;
    while position < args.len() {
        let arg = args[position].as_str();
        match arg {
            "--scheme" | "--configuration" | "--sim" => {
                if position + 1 >= args.len() || args[position + 1].starts_with('-') {
                    return Err("Missing build option value.".into());
                }
                if arg == "--sim" && (args[position + 1].trim().is_empty() || out.iter().any(|v| v == "--sim")) {
                    return Err("Specify one simulator with --sim MODEL_OR_UDID.".into());
                }
                out.push(args[position].clone());
                out.push(args[position + 1].clone());
                position += 2;
            }
            "--tag" => {
                if position + 1 >= args.len() || args[position + 1].starts_with('-') {
                    return Err("Missing --tag value.".into());
                }
                let value = args[position + 1].clone();
                out.push("--tag".into());
                out.push(value.clone());
                tag = Some(value);
                position += 2;
            }
            _ if !project && !arg.starts_with('-') => {
                out.push(args[position].clone());
                project = true;
                position += 1;
            }
            _ => return Err("Use only a project path, --sim, --scheme, --configuration and --tag before the separator.".into()),
        }
    }
    Ok((out, tag))
}

fn split_tokens(raw: &str) -> Vec<String> {
    raw.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_mac_args(args: &[String]) -> Result<MacArgs, String> {
    let first_sep = args.iter().position(|arg| arg == "--").ok_or_else(|| USAGE.to_string())?;
    let (build_args, build_tag) = parse_build_args(&args[..first_sep])?;
    let after = &args[first_sep + 1..];
    let second_sep = after.iter().position(|arg| arg == "--");
    let check_slice = second_sep.map_or(after, |index| &after[..index]);
    let extra_app_args = second_sep.map_or_else(Vec::new, |index| after[index + 1..].to_vec());

    let mut submit_args = Vec::new();
    let mut app_item_fields: Vec<AppItemFields> = Vec::new();
    let mut has_title = false;
    let mut tag_in_check = false;
    let mut position = 0;

    while position < check_slice.len() {
        let flag = check_slice[position].as_str();
        match flag {
            "--check" => {
                let text = take_value(check_slice, &mut position, flag)?;
                submit_args.push("--check".into());
                submit_args.push(text.to_string());
                app_item_fields.push(AppItemFields::default());
            }
            "--check-title" => {
                let text = take_value(check_slice, &mut position, flag)?;
                submit_args.push("--title".into());
                submit_args.push(text.to_string());
                has_title = true;
            }
            "--title" => {
                let text = take_value(check_slice, &mut position, flag)?;
                submit_args.push("--title".into());
                submit_args.push(text.to_string());
                has_title = true;
            }
            "--tag" => {
                let text = take_value(check_slice, &mut position, flag)?;
                submit_args.push("--tag".into());
                submit_args.push(text.to_string());
                tag_in_check = true;
            }
            "--check-setup" => {
                let text = take_value(check_slice, &mut position, flag)?;
                let last = app_item_fields.last_mut().ok_or("--check-setup belongs to a --check item before it.")?;
                last.setup.extend(split_tokens(text));
            }
            "--check-button" | "--check-buttons" => {
                let text = take_value(check_slice, &mut position, flag)?;
                let last = app_item_fields.last_mut().ok_or("--check-button belongs to a --check item before it.")?;
                last.buttons.extend(split_tokens(text));
            }
            "--check-link" => {
                let text = take_value(check_slice, &mut position, flag)?;
                let last = app_item_fields.last_mut().ok_or("--check-link belongs to a --check item before it.")?;
                last.link = Some(text.to_string());
            }
            "--check-mac-link" => {
                let text = take_value(check_slice, &mut position, flag)?;
                submit_args.push("--link".into());
                submit_args.push(text.to_string());
            }
            "--checklist" => {
                let file = take_value(check_slice, &mut position, flag)?;
                let (file_title, raw_items) = items::read_checklist_file(file).map_err(|error| format!("--checklist: {error}"))?;
                if !file_title.is_empty() && !has_title {
                    submit_args.push("--title".into());
                    submit_args.push(file_title);
                    has_title = true;
                }
                let parsed_items = items::parse_items(&raw_items);
                if parsed_items.is_empty() {
                    return Err("--checklist: file has no check items.".into());
                }
                for item in parsed_items {
                    let label = item["label"].as_str().unwrap_or("");
                    let text = item["text"].as_str().unwrap_or("");
                    let formatted = if label.is_empty() { text.to_string() } else { format!("{label}. {text}") };
                    submit_args.push("--check".into());
                    submit_args.push(formatted);
                    for link in item["macLinks"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        submit_args.push("--link".into());
                        submit_args.push(link.to_string());
                    }
                    let setup = item["setup"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    let buttons = item["buttons"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    let link = item.get("link").and_then(Value::as_str).map(str::to_string);
                    app_item_fields.push(AppItemFields { setup, buttons, link });
                }
            }
            _ => submit_args.push(check_slice[position].clone()),
        }
        position += 1;
    }

    let has_explicit_tag = tag_in_check || build_tag.is_some();
    if !tag_in_check {
        if let Some(tag) = build_tag {
            submit_args.push("--tag".into());
            submit_args.push(tag);
        }
    }

    Ok(MacArgs {
        build_args,
        submit_args,
        app_item_fields,
        extra_app_args,
        has_explicit_tag,
    })
}

fn parse_launched_pid(stdout: &str) -> Option<u32> {
    stdout
        .lines()
        .rev()
        .find_map(|line| line.rsplit_once("PID ").and_then(|(_, rest)| rest.trim().parse::<u32>().ok()))
}

fn apply_tag_prefix(command: &mut Command) {
    if std::env::var_os("IOS_RUN_TAG_PREFIX").is_none() {
        let tag_prefix = hitl_host_core::chat_tag();
        if !tag_prefix.is_empty() {
            command.env("IOS_RUN_TAG_PREFIX", tag_prefix);
        }
    }
}

fn run_captured_with_lease(mut command: Command, lease: Option<(&lines::Line, i64)>) -> Result<(i32, String), String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = command.spawn().map_err(|error| format!("ios-run: {error}"))?;
    let reader = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    });
    let mut last_beat = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if let Some((line, pid)) = lease {
                    if last_beat.elapsed() >= Duration::from_secs(1) {
                        line.beat(pid);
                        last_beat = Instant::now();
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(format!("ios-run: {error}")),
        }
    };
    let bytes = reader.and_then(|handle| handle.join().ok()).unwrap_or_default();
    Ok((status.code().unwrap_or(1), String::from_utf8_lossy(&bytes).to_string()))
}

fn build_checklist_ticket(ticket: &Value, product: &Value, fields: &[AppItemFields], has_explicit_tag: bool) -> Value {
    let product_tag = product.get("tag").and_then(Value::as_str).unwrap_or("");
    let ticket_tag = common::text_of(ticket, "tag");
    let tag = if has_explicit_tag || product_tag.is_empty() { ticket_tag } else { product_tag };
    let project = product
        .get("project")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| common::text_of(ticket, "project"));
    let checklist_items: Vec<Value> = common::list_of(ticket, "items")
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let mut out = Map::new();
            out.insert("label".into(), item.get("label").cloned().unwrap_or_else(|| json!("")));
            out.insert("text".into(), json!(common::read_text(common::text_of(item, "text"))));
            if let Some(entry) = fields.get(index) {
                if !entry.setup.is_empty() {
                    out.insert("setup".into(), json!(entry.setup));
                }
                if !entry.buttons.is_empty() {
                    out.insert("buttons".into(), json!(entry.buttons));
                }
                if let Some(link) = &entry.link {
                    out.insert("link".into(), json!(link));
                }
            }
            Value::Object(out)
        })
        .collect();
    json!({
        "id": ticket["id"],
        "tag": tag,
        "title": ticket["title"],
        "project": project,
        "items": checklist_items,
    })
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        println!("{USAGE}");
        return 0;
    }
    let parsed_mac = match parse_mac_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return submit::refuse(&error),
    };
    let parsed = match submit::parse_submission(&parsed_mac.submit_args) {
        Ok(parsed) if parsed["wait"] != false => parsed,
        Ok(_) => return submit::refuse("Run the whole Mac check as a background job instead of using --no-wait."),
        Err(error) => return submit::refuse(&error),
    };
    let Ok(program) = iphone::ios_run_command() else {
        return submit::refuse("ios-run.sh was not found.");
    };

    let sim = parsed_mac.build_args.iter().position(|arg| arg == "--sim");
    let mut build_cmd = Command::new(&program);
    if sim.is_none() { build_cmd.arg("--mac"); }
    build_cmd.arg("--build-only").args(&parsed_mac.build_args);
    apply_tag_prefix(&mut build_cmd);
    let (build_code, build_stdout) = match run_captured_with_lease(build_cmd, None) {
        Ok(result) => result,
        Err(error) => return submit::refuse(&error),
    };
    if build_code != 0 {
        return build_code;
    }

    let product = iphone::product_of(&build_stdout).ok();
    let app_path = product
        .as_ref()
        .and_then(|item| item.get("app"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let bundle_id = product
        .as_ref()
        .and_then(|item| item.get("bundleId"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let supports_checklist = app_path.as_ref().is_some_and(|path| items::app_supports_checklist(path));

    let environment = common::env();
    let mut ticket = submit::build_ticket(parsed);
    let mut run_cmd = Command::new(&program);
    let line = if let Some(index) = sim {
        let Some(product) = &product else { return submit::refuse("No simulator product."); };
        let udid = common::text_of(product, "deviceId");
        if !common::text_of(product, "target").eq_ignore_ascii_case("simulator")
            || bundle_id.is_none() || udid.is_empty() || udid.starts_with('-') || !udid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return submit::refuse("The build did not identify a simulator.");
        }
        ticket["simulatorUDID"] = json!(udid);
        ticket["device"] = product["deviceName"].clone();
        ticket["kindTitle"] = json!("на симуляторе");
        let mut args = parsed_mac.build_args.clone();
        args[index + 1] = udid.to_string();
        run_cmd.args(args).args(["--launch-only", "--bundle-id", common::text_of(product, "bundleId")]);
        lines::simulator(udid)
    } else {
        run_cmd.args(["--mac", "--run"]).args(&parsed_mac.build_args);
        lines::mac_tests()
    };
    apply_tag_prefix(&mut run_cmd);
    if let Some(product_ref) = &product {
        if let Some(map) = ticket.as_object_mut() {
            for (product_key, ticket_key) in [("project", "project"), ("branch", "branch"), ("commit", "commit")] {
                if let Some(value) = product_ref.get(product_key).and_then(Value::as_str).filter(|value| !value.is_empty()) {
                    map.insert(ticket_key.into(), json!(value));
                }
            }
            if let Some(project) = map.get("project").and_then(Value::as_str).filter(|value| !value.is_empty()) {
                let name = hitl_host_core::git::project_name(Some(project));
                if !name.is_empty() {
                    map.insert("projectName".into(), json!(name));
                }
            }
        }
    }

    let id = common::text_of(&ticket, "id").to_string();
    let tag = common::text_of(&ticket, "tag").to_string();
    let chat = common::chat_title(&environment);
    let title = common::text_of(&ticket, "title").to_string();
    let pid = i64::from(std::process::id());
    let turn = line.wait_turn(
        pid,
        if tag.is_empty() { &chat } else { &tag },
        &title,
        false,
        if sim.is_some() { "Симулятор уже занят проверкой." } else { "Ручная проверка и тесты используют один слот на Маке." },
        "",
    );
    if turn != 0 {
        return turn;
    }
    struct Lease(lines::Line, i64);
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.leave(self.1);
        }
    }
    let lease = Lease(line, pid);
    if sim.is_some() {
        let Some(app) = &app_path else { return submit::refuse("No app to install on the simulator."); };
        let mut install = Command::new("xcrun");
        install.args(["simctl", "install", common::text_of(&ticket, "simulatorUDID")]).arg(app);
        match run_captured_with_lease(install, Some((&lease.0, pid))) {
            Ok((0, _)) => {}
            Ok((code, _)) => return code,
            Err(error) => return submit::refuse(&error),
        }
    }

    if supports_checklist {
        if let (Some(product_ref), Some(app_path), Some(bundle_id)) = (&product, app_path, &bundle_id) {
            let sync_folder = common::home().join("mac-sync").join(&id);
            if let Some(map) = ticket.as_object_mut() {
                map.insert("screen".into(), json!("mac-app"));
                if sim.is_none() {
                    map.insert("device".into(), json!("Mac"));
                    map.insert("kindTitle".into(), json!("на Маке"));
                }
                map.insert("folder".into(), json!(sync_folder.display().to_string()));
                map.insert("bundleId".into(), json!(bundle_id));
                map.insert("overlay".into(), json!(true));
            }
            let checklist_ticket = build_checklist_ticket(&ticket, product_ref, &parsed_mac.app_item_fields, parsed_mac.has_explicit_tag);
            let launch_tag = common::text_of(&checklist_ticket, "tag").to_string();
            let payload = items::checklist_payload(&checklist_ticket);

            let swift_launcher = std::fs::canonicalize(&program)
                .ok()
                .unwrap_or_else(|| PathBuf::from(&program))
                .parent()
                .map(|dir| dir.join("ios-run-mac.swift"))
                .filter(|path| sim.is_none() && path.is_file());

            let mut launch_args: Vec<String> = Vec::new();
            if !launch_tag.is_empty() {
                launch_args.extend(["--ios-run-tag".into(), launch_tag]);
            }
            launch_args.extend([items::CHECKLIST_ARGUMENT.into(), payload]);
            launch_args.extend(parsed_mac.extra_app_args.clone());

            let launch_cmd = if let Some(launcher) = swift_launcher {
                let Some(wrapper) = app_path
                    .parent()
                    .and_then(|parent| app_path.file_name().map(|name| parent.join(".XCInstall/ios-run").join(name)))
                else {
                    return submit::refuse("Could not resolve Mac wrapper path.");
                };
                let mut cmd = Command::new("swift");
                cmd.arg(launcher).arg(&app_path).arg(wrapper).arg(bundle_id).args(&launch_args);
                cmd
            } else {
                run_cmd.args(["--tag", "", "--"]).args(&launch_args);
                run_cmd
            };

            let (launch_code, launch_stdout) = match run_captured_with_lease(launch_cmd, Some((&lease.0, pid))) {
                Ok(result) => result,
                Err(error) => return submit::refuse(&error),
            };
            for line in launch_stdout.lines().filter(|line| !line.trim().is_empty()) {
                eprintln!("{line}");
            }
            if launch_code != 0 {
                return launch_code;
            }
            let mut sync = if sim.is_some() {
                let container = Command::new("xcrun").args(["simctl", "get_app_container",
                    common::text_of(&ticket, "simulatorUDID"), bundle_id, "data"]).output();
                let dir = container.ok().filter(|out| out.status.success())
                    .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
                    .filter(|path| path.is_absolute() && path.is_dir());
                let Some(dir) = dir else { return submit::refuse("Could not find the app container on the selected simulator."); };
                MacSync::for_simulator(ticket.clone(), sync_folder, dir)
            } else {
                let launched_pid = parse_launched_pid(&launch_stdout);
                ticket["capturePID"] = json!(launched_pid);
                MacSync::new(ticket.clone(), sync_folder, bundle_id.clone(), launched_pid)
            };

            queue::prepare();
            submit::write_ticket(&ticket);
            let addressed = tell::addressee(&environment).filter(|who| tell::start(&ticket, who));
            println!("{id}");
            if let Some(who) = &addressed {
                common::say(&tell::note(who, &id));
            }
            window::ensure_panel();

            let filename = format!("{id}.json");
            let done_path = window::done_folder().join(&filename);
            let queue_path = window::queue_folder().join(&filename);
            let mut last_beat = Instant::now();
            loop {
                if let Some(result) = sync.step() {
                    if addressed.is_none() {
                        println!("{}", verdict::verdict_text(&result, false));
                    }
                    return if result["how"] == "dropped" { 1 } else { 0 };
                }
                if !queue_path.exists() && !done_path.exists() {
                    sync.dismiss_app();
                    return submit::refuse("Проверка исчезла из очереди; результат не найден.");
                }
                if last_beat.elapsed() >= Duration::from_secs(1) {
                    lease.0.beat(pid);
                    last_beat = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }

    if !parsed_mac.extra_app_args.is_empty() {
        run_cmd.arg("--").args(&parsed_mac.extra_app_args);
    }
    let (run_code, stdout) = match run_captured_with_lease(run_cmd, Some((&lease.0, pid))) {
        Ok(result) => result,
        Err(error) => return submit::refuse(&error),
    };
    print!("{stdout}");
    if run_code != 0 {
        return run_code;
    }
    if sim.is_none() {
        ticket["capturePID"] = json!(parse_launched_pid(&stdout));
        ticket["bundleId"] = json!(bundle_id);
    }

    queue::prepare();
    submit::write_ticket(&ticket);
    let addressed = tell::addressee(&environment).filter(|who| tell::start(&ticket, who));
    println!("{id}");
    if let Some(who) = &addressed {
        common::say(&tell::note(who, &id));
    }
    window::ensure_panel();
    let filename = format!("{id}.json");
    let done = window::done_folder().join(&filename);
    let queued = window::queue_folder().join(&filename);
    loop {
        if let Some(result) = common::read_json(&done).filter(Value::is_object) {
            if addressed.is_none() {
                println!("{}", verdict::verdict_text(&result, false));
            }
            return if result["how"] == "dropped" { 1 } else { 0 };
        }
        if !queued.exists() {
            return submit::refuse("Проверка исчезла из очереди; результат не найден.");
        }
        lease.0.beat(pid);
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vecs(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn a_simulator_must_be_selected_unambiguously() {
        for args in [&["--sim", ""][..], &["--sim", "One", "--sim", "Two"], &["--sim"]] {
            assert!(parse_build_args(&vecs(args)).is_err());
        }
    }

    #[test]
    fn parse_mac_args_supports_overlay_flags_and_second_separator() {
        let parsed = parse_mac_args(&vecs(&[
            "/tmp/App.xcodeproj", "--scheme", "Realize", "--configuration", "Debug", "--tag", "b/1",
            "--",
            "--check-title", "Заголовок",
            "--about", "Проверка на Маке.",
            "--check", "1. Первый шаг",
            "--check-setup", "seed, demo",
            "--check-button", "reset",
            "--check-link", "realize://one",
            "--check-mac-link", "https://example.com",
            "--", "--app-arg", "yes",
        ])).unwrap();
        assert_eq!(parsed.build_args, vecs(&["/tmp/App.xcodeproj", "--scheme", "Realize", "--configuration", "Debug", "--tag", "b/1"]));
        assert_eq!(parsed.submit_args, vecs(&[
            "--title", "Заголовок", "--about", "Проверка на Маке.",
            "--check", "1. Первый шаг", "--link", "https://example.com",
            "--tag", "b/1",
        ]));
        assert_eq!(parsed.app_item_fields, vec![AppItemFields {
            setup: vecs(&["seed", "demo"]),
            buttons: vecs(&["reset"]),
            link: Some("realize://one".into()),
        }]);
        assert_eq!(parsed.extra_app_args, vecs(&["--app-arg", "yes"]));
        assert!(parsed.has_explicit_tag);
    }

    #[test]
    fn parse_mac_args_reads_checklist_file() {
        let dir = std::env::temp_dir().join(format!("hitl-mac-check-args-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("list.md");
        std::fs::write(&file, "# Плашка\n1. Шаг один\nsetup: one\nbuttons: run, clear\nlink: app://home\nmac-link: https://example.com\n2. Шаг два\n").unwrap();

        let parsed = parse_mac_args(&vecs(&[
            "--",
            "--about", "Чек-лист из файла.",
            "--checklist", file.to_str().unwrap(),
        ])).unwrap();
        assert_eq!(parsed.submit_args, vecs(&[
            "--about", "Чек-лист из файла.", "--title", "Плашка",
            "--check", "1. Шаг один", "--link", "https://example.com",
            "--check", "2. Шаг два",
        ]));
        assert_eq!(parsed.app_item_fields, vec![
            AppItemFields { setup: vecs(&["one"]), buttons: vecs(&["run", "clear"]), link: Some("app://home".into()) },
            AppItemFields::default(),
        ]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_mac_args_rejects_orphan_item_fields() {
        let err = parse_mac_args(&vecs(&["--", "--check-setup", "seed"])).unwrap_err();
        assert!(err.contains("--check-setup"), "{err}");
        let err = parse_mac_args(&vecs(&["--", "--check-button", "tap"])).unwrap_err();
        assert!(err.contains("--check-button"), "{err}");
        let err = parse_mac_args(&vecs(&["--", "--check-link", "app://x"])).unwrap_err();
        assert!(err.contains("--check-link"), "{err}");
    }

    #[test]
    fn parse_launched_pid_extracts_final_pid() {
        assert_eq!(parse_launched_pid("Building...\nLaunched app.realize.ios on Mac, PID 48291\n"), Some(48291));
        assert_eq!(parse_launched_pid("no pid here\n"), None);
    }
}
