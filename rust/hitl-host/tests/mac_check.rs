//! End-to-end integration tests for `hitl mac` (overlay sync, window finish, and legacy fallback).

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn hitl_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_hitl-host"))
}

fn entry() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hitl").canonicalize().expect("entry")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("conveyor-mac-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn write_fake_app(app_dir: &Path, supports_checklist: bool) {
    let macos = app_dir.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    let mut binary = vec![0xcf, 0xfa, 0xed, 0xfe, 0x00, 0x00, 0x00, 0x00];
    if supports_checklist {
        binary.extend_from_slice(b"--ios-run-checklist");
    } else {
        binary.extend_from_slice(b"--some-other-arg");
    }
    std::fs::write(macos.join("FakeApp"), binary).unwrap();
}

fn write_fake_ios_run(script_path: &Path, app_dir: &Path, project_dir: &Path, args_log: &Path) {
    let body = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
mode=""
for arg in "$@"; do
  if [[ "$arg" == "--build-only" ]]; then mode="build"; fi
  if [[ "$arg" == "--run" ]]; then mode="run"; fi
done
printf '%s\n' "$@" >> "{log}"
if [[ "$mode" == "build" ]]; then
  if [[ " $* " == *" --sim "* ]]; then
    printf '{{"app":"%s","bundleId":"dev.example.maccheck","target":"Simulator","deviceId":"12345678-1234-1234-1234-1234567890AB","deviceName":"Test Phone","project":"%s","tag":"sim"}}\n' "{app}" "{proj}"
    exit 0
  fi
  printf '{{"app":"%s","bundleId":"dev.example.maccheck","target":"Mac","deviceId":"Designed for iPad","deviceName":"My Mac","coreDeviceId":"","project":"%s","scheme":"Demo","configuration":"Debug","branch":"feat","commit":"abc123","tag":"r/mac · feat"}}\n' "{app}" "{proj}"
  exit 0
fi
if [[ "$mode" == "run" ]]; then echo 'Launched dev.example.maccheck on Mac, PID 12345'; fi
exit 0
"#,
        app = app_dir.display(),
        proj = project_dir.display(),
        log = args_log.display(),
    );
    std::fs::write(script_path, body).unwrap();
    std::fs::set_permissions(script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn spawn_hitl_mac(home: &Path, container: &Path, ios_run: &Path, args: &[&str]) -> Child {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("root");
    let entry_path = entry();
    let mut cmd = Command::new(hitl_bin());
    cmd.arg("mac").args(args);
    for key in ["T3CODE_THREAD_ID", "CLAUDECODE", "CODEX_THREAD_ID", "OPENCODE", "IOS_RUN_TAG_PREFIX"] {
        cmd.env_remove(key);
    }
    cmd.env("HITL_HOME", home)
        .env("PATH", format!("{}:{}", ios_run.parent().unwrap().display(), std::env::var("PATH").unwrap()))
        .env("CONVEYOR_HOME", home)
        .env("HITL_TOOL", "hitl-host")
        .env("HITL_ROOT", &root)
        .env("HITL_ENTRY", &entry_path)
        .env("HITL_COMMAND", &entry_path)
        .env("IOS_RUN_COMMAND", ios_run)
        .env("HITL_MAC_CONTAINER_DIR", container)
        .env("CONVEYOR_MAC_TEST_SCAN", "0")
        .env("CONVEYOR_WINDOW", "")
        .env("CONVEYOR_NOTIFY", "0")
        .env("CONVEYOR_NO_MESSENGER", "1")
        .env("CONVEYOR_CHAT", "Проверка Mac")
        .env("CONVEYOR_JOURNAL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.spawn().expect("spawn hitl mac")
}

fn wait_until<T>(timeout: Duration, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(found) = poll() {
            return found;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("condition not met within {timeout:?}");
}

fn single_queued_ticket(home: &Path) -> (String, Value) {
    let queue_dir = home.join("queue");
    let entries: Vec<PathBuf> = std::fs::read_dir(&queue_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    if entries.len() != 1 {
        panic!("expected 1 queued ticket, found {entries:?}");
    }
    let ticket: Value = serde_json::from_str(&std::fs::read_to_string(&entries[0]).unwrap()).unwrap();
    let id = ticket["id"].as_str().unwrap().to_string();
    (id, ticket)
}

fn decode_base64url(input: &str) -> Vec<u8> {
    let table = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let a = table(chunk[0]).unwrap();
        let b = table(chunk[1]).unwrap();
        out.push(((a << 2) | (b >> 4)) as u8);
        if chunk.len() > 2 {
            let c = table(chunk[2]).unwrap();
            out.push((((b & 0xf) << 4) | (c >> 2)) as u8);
            if chunk.len() > 3 {
                let d = table(chunk[3]).unwrap();
                out.push((((c & 0x3) << 6) | d) as u8);
            }
        }
    }
    out
}

#[test]
fn synced_mac_check_finishes_from_app_and_syncs_both_ways() {
    let root = temp_dir("app-finish");
    let home = root.join("home");
    let container = root.join("container/Data");
    let project = root.join("project");
    let fake_app = root.join("FakeApp.app");
    let fake_ios_run = root.join("ios-run.sh");
    let args_log = root.join("ios-run-args.log");
    std::fs::create_dir_all(&project).unwrap();
    write_fake_app(&fake_app, true);
    write_fake_ios_run(&fake_ios_run, &fake_app, &project, &args_log);

    let child = spawn_hitl_mac(&home, &container, &fake_ios_run, &[
        project.to_str().unwrap(),
        "--scheme", "Demo",
        "--",
        "--title", "Плашка Mac",
        "--about", "Интеграционный тест синхронизации плашки.",
        "--check", "1. Открой экран",
        "--check-setup", "seed",
        "--check-button", "tap",
        "--check-link", "demo://screen",
        "--", "--extra-app-flag",
    ]);

    let (id, ticket) = wait_until(Duration::from_secs(10), || {
        let queue_dir = home.join("queue");
        let has_one = std::fs::read_dir(&queue_dir).ok()?.flatten().any(|e| e.path().extension().is_some_and(|x| x == "json"));
        has_one.then(|| single_queued_ticket(&home))
    });
    assert_eq!(ticket["screen"], "mac-app");
    assert_eq!(ticket["device"], "Mac");
    assert_eq!(ticket["kindTitle"], "на Маке");
    assert_eq!(ticket["bundleId"], "dev.example.maccheck");
    assert_eq!(ticket["capturePID"], 12345);

    let logged: Vec<String> = std::fs::read_to_string(&args_log).unwrap().lines().map(str::to_string).collect();
    let payload_pos = logged.iter().position(|arg| arg == "--ios-run-checklist").expect("checklist arg");
    let decoded: Value = serde_json::from_slice(&decode_base64url(&logged[payload_pos + 1])).unwrap();
    assert_eq!(decoded["id"], id);
    assert_eq!(decoded["tag"], "r/mac · feat");
    assert_eq!(decoded["items"][0]["setup"], json!(["seed"]));
    assert_eq!(decoded["items"][0]["buttons"], json!(["tap"]));
    assert_eq!(decoded["items"][0]["link"], "demo://screen");
    assert!(logged.contains(&"--extra-app-flag".to_string()));

    let sync_dir = home.join("mac-sync").join(&id);
    let mac_side = json!({
        "id": id,
        "current": "1",
        "currentAt": 50.0,
        "run": {"label": "1", "action": "tap", "at": 51.0},
        "results": [{"label": "1", "state": "unclear", "note": "поясни кнопку", "at": 52.0}]
    });
    std::fs::write(sync_dir.join("mac.json"), mac_side.to_string()).unwrap();

    let host_file = container.join("Library/Application Support/ios-run/host.json");
    let host: Value = wait_until(Duration::from_secs(5), || {
        let raw = std::fs::read_to_string(&host_file).ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        (parsed.get("run").and_then(|r| r.get("action")) == Some(&json!("tap"))).then_some(parsed)
    });
    assert_eq!(host["results"][0]["state"], "skipped");
    assert_eq!(host["results"][0]["unclear"], true);

    let report_file = container.join("Library/Application Support/ios-run/check.json");
    std::fs::create_dir_all(report_file.parent().unwrap()).unwrap();
    let app_finish = json!({
        "id": id,
        "finishedAt": "2026-12-10T10:15:00Z",
        "results": [{"label": "1", "state": "skipped", "unclear": true, "note": "поясни кнопку", "at": 52.0}]
    });
    std::fs::write(&report_file, app_finish.to_string()).unwrap();

    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains(&id), "{stdout}");
    assert!(stdout.contains("в приложении на Маке"), "{stdout}");

    let done: Value = serde_json::from_str(&std::fs::read_to_string(home.join("done").join(format!("{id}.json"))).unwrap()).unwrap();
    assert_eq!(done["screen"], "mac");
    assert_eq!(done["endedOn"], "mac-app");
    assert_eq!(done["results"][0]["state"], "problem");
    assert_eq!(done["results"][0]["unclear"], true);
    assert!(!home.join("queue").join(format!("{id}.json")).exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn synced_mac_check_finishes_from_window_rework() {
    let root = temp_dir("window-finish");
    let home = root.join("home");
    let container = root.join("container/Data");
    let project = root.join("project");
    let fake_app = root.join("FakeApp.app");
    let fake_ios_run = root.join("ios-run.sh");
    let args_log = root.join("ios-run-args.log");
    std::fs::create_dir_all(&project).unwrap();
    write_fake_app(&fake_app, true);
    write_fake_ios_run(&fake_ios_run, &fake_app, &project, &args_log);

    let child = spawn_hitl_mac(&home, &container, &fake_ios_run, &[
        "--", "--title", "Окно Mac", "--about", "Завершение со стороны окна.", "--check", "1. Шаг",
    ]);

    let (id, _) = wait_until(Duration::from_secs(10), || {
        let queue_dir = home.join("queue");
        let has_one = std::fs::read_dir(&queue_dir).ok()?.flatten().any(|e| e.path().extension().is_some_and(|x| x == "json"));
        has_one.then(|| single_queued_ticket(&home))
    });

    let report_file = container.join("Library/Application Support/ios-run/check.json");
    std::fs::create_dir_all(report_file.parent().unwrap()).unwrap();
    std::fs::write(&report_file, json!({
        "id": id,
        "results": [{"label": "1", "state": "ok", "at": 10.0}]
    }).to_string()).unwrap();

    let sync_dir = home.join("mac-sync").join(&id);
    wait_until(Duration::from_secs(5), || {
        let raw = std::fs::read_to_string(sync_dir.join("phone.json")).ok()?;
        let phone: Value = serde_json::from_str(&raw).ok()?;
        (phone["results"][0]["state"] == "ok").then_some(())
    });

    std::fs::write(sync_dir.join("mac.json"), json!({
        "id": id,
        "finish": "rework",
        "results": [{"label": "1", "state": "ok", "note": "", "at": 10.0}]
    }).to_string()).unwrap();

    let host_file = container.join("Library/Application Support/ios-run/host.json");
    wait_until(Duration::from_secs(5), || {
        let raw = std::fs::read_to_string(&host_file).ok()?;
        let host: Value = serde_json::from_str(&raw).ok()?;
        (host["finished"] == true).then_some(())
    });
    // Simulate app writing finishedAt ack so MacSync exits quickly instead of waiting the full ack timeout.
    std::fs::write(&report_file, json!({
        "id": id,
        "finishedAt": "2026-12-10T10:16:00Z",
        "results": [{"label": "1", "state": "ok", "at": 10.0}]
    }).to_string()).unwrap();

    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("в окне на Маке"), "{stdout}");
    let done: Value = serde_json::from_str(&std::fs::read_to_string(home.join("done").join(format!("{id}.json"))).unwrap()).unwrap();
    assert_eq!(done["how"], "rework");
    assert_eq!(done["endedOn"], "mac");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn simulator_actions_and_capture_use_the_resolved_device_not_the_mac_container() {
    let root = temp_dir("simulator");
    let home = root.join("home");
    let sim = root.join("sim/Library/Application Support/ios-run");
    let mac = root.join("mac");
    let ios_run = root.join("ios-run.sh");
    let app = root.join("Demo.app");
    let args = root.join("args");
    let xcrun = root.join("xcrun");
    std::fs::create_dir_all(&sim).unwrap();
    write_fake_app(&app, true);
    write_fake_ios_run(&ios_run, &app, &root, &args);
    std::fs::write(&xcrun, r#"#!/bin/sh
set -eu
test "$1" = simctl && test "$3" = 12345678-1234-1234-1234-1234567890AB || exit 92
case "$2" in
    install) test -d "$4" ;;
    get_app_container) test "$4 $5" = "dev.example.maccheck data"; echo "$(dirname "$0")/sim" ;;
    *) exit 93 ;;
esac
"#).unwrap();
    std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
    let child = spawn_hitl_mac(&home, &mac, &ios_run, &[
        "--sim", "Test Phone", "--", "--title", "Экран", "--about", "Проверяю действия на симуляторе.",
        "--check", "1. Сбросить", "--check-button", "reset",
    ]);
    let (id, ticket) = wait_until(Duration::from_secs(10), || {
        std::fs::read_dir(home.join("queue")).ok()?.flatten().next()?;
        Some(single_queued_ticket(&home))
    });
    assert_eq!(ticket["simulatorUDID"], "12345678-1234-1234-1234-1234567890AB");
    assert!(ticket["capturePID"].is_null());
    assert_eq!(ticket["device"], "Test Phone");
    let argv = std::fs::read_to_string(args).unwrap();
    assert!(!argv.contains("--mac") && argv.contains("--ios-run-checklist"));
    assert!(argv.contains("--sim\n12345678-1234-1234-1234-1234567890AB\n--launch-only"), "{argv}");
    let sync = home.join("mac-sync").join(&id);
    let read = |file: PathBuf| serde_json::from_slice::<Value>(&std::fs::read(file).ok()?).ok();
    let report = json!({"id": id, "offers": [{"label": "1", "actions": [{"id": "reset", "title": "Сбросить", "kind": "action"}]}]});
    std::fs::write(sim.join("check.json"), report.to_string()).unwrap();
    wait_until(Duration::from_secs(5), || (read(sync.join("phone.json"))?["offers"] == report["offers"]).then_some(()));
    std::fs::write(sync.join("mac.json"), json!({
        "id": id, "run": {"label": "1", "action": "reset", "at": 1.0},
        "results": [{"label": "1", "shots": ["/tmp/video.mp4"]}]
    }).to_string()).unwrap();
    wait_until(Duration::from_secs(5), || (read(sim.join("host.json"))?["run"]["action"] == "reset").then_some(()));
    assert!(!mac.exists());
    std::fs::write(sim.join("check.json"), json!({"id": id, "finishedAt": "2026-12-10T10:16:00Z",
        "results": [{"label": "1", "state": "ok", "at": 2.0}]}).to_string()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("1. /tmp/video.mp4"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("в приложении на симуляторе"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mac_check_falls_back_when_binary_lacks_checklist_support() {
    let root = temp_dir("fallback");
    let home = root.join("home");
    let container = root.join("container/Data");
    let project = root.join("project");
    let fake_app = root.join("LegacyApp.app");
    let fake_ios_run = root.join("ios-run.sh");
    let args_log = root.join("ios-run-args.log");
    std::fs::create_dir_all(&project).unwrap();
    write_fake_app(&fake_app, false);
    write_fake_ios_run(&fake_ios_run, &fake_app, &project, &args_log);

    let child = spawn_hitl_mac(&home, &container, &fake_ios_run, &[
        "--", "--title", "Без плашки", "--about", "Проверка старой сборки.", "--check", "1. Пункт", "--", "--legacy-arg",
    ]);

    let (id, ticket) = wait_until(Duration::from_secs(10), || {
        let queue_dir = home.join("queue");
        let has_one = std::fs::read_dir(&queue_dir).ok()?.flatten().any(|e| e.path().extension().is_some_and(|x| x == "json"));
        has_one.then(|| single_queued_ticket(&home))
    });
    assert_eq!(ticket["screen"], "mac");
    assert_eq!(ticket["capturePID"], 12345);
    assert_eq!(ticket["bundleId"], "dev.example.maccheck");
    let logged = std::fs::read_to_string(&args_log).unwrap();
    assert!(!logged.contains("--ios-run-checklist"), "{logged}");
    assert!(logged.contains("--legacy-arg"), "{logged}");

    std::fs::create_dir_all(home.join("done")).unwrap();
    std::fs::write(home.join("done").join(format!("{id}.json")), json!({
        "id": id,
        "screen": "mac",
        "title": "Без плашки",
        "kind": "checklist",
        "how": "done",
        "results": [{"label": "1", "state": "ok", "note": ""}]
    }).to_string()).unwrap();

    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("в окне на Маке"), "{stdout}");

    let _ = std::fs::remove_dir_all(&root);
}
