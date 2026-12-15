//! Two-way sync between a Mac-hosted iOS app ("My Mac (Designed for iPad)") and the `hitl` window.
//!
//! Mirrors the `phone.json` / `mac.json` / `check.json` / `host.json` protocol used by `dispatcher` for iPhone,
//! writing verdicts directly to `hitl`'s queue (`done/<id>.json` and `history.jsonl`).

use crate::base::now;
use crate::device::{HOST_PATH, REPORT_PATH};
use crate::verdict::{for_the_phone, merge_report};
use hitl_host_core::{dumps_line, read_json, truthy, var, write_json};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const TICKET_KEYS: &[&str] = &[
    "id", "tag", "chat", "chatRef", "chatIds", "t3Base", "agent", "provider", "appBundle", "projectName", "title",
    "about", "kind", "project", "branch", "commit", "createdAt",
];

const ITEM_METADATA_KEYS: &[&str] = &["text", "kind", "details", "facts", "links", "copies", "images", "options", "many", "before"];

const MAC_MARK_KEYS: &[&str] = &["choice", "choices", "other", "values", "question", "visualize"];

pub fn report_path(data_dir: &Path) -> PathBuf {
    data_dir.join(REPORT_PATH)
}

pub fn host_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HOST_PATH)
}

/// Resolves the app's sandbox `Data` container on macOS via an explicit env override, open files of `pid`,
/// or container metadata under `~/Library/Containers`.
pub fn find_container_data(bundle_id: &str, pid: Option<u32>) -> Option<PathBuf> {
    if let Some(explicit) = var("HITL_MAC_CONTAINER_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    if let Some(pid) = pid {
        if let Some(found) = container_data_from_lsof(pid) {
            return Some(found);
        }
    }
    if bundle_id.is_empty() {
        return None;
    }
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty()).map(PathBuf::from)?;
    find_container_in(&home.join("Library/Containers"), bundle_id)
}

fn container_data_from_lsof(pid: u32) -> Option<PathBuf> {
    let output = Command::new("/usr/sbin/lsof").args(["-p", &pid.to_string(), "-Fn"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.lines().filter_map(|line| line.strip_prefix('n')).find_map(container_data_from_lsof_line)
}

fn container_data_from_lsof_line(path: &str) -> Option<PathBuf> {
    let marker = "/Library/Containers/";
    let start = path.find(marker)?;
    let rest = &path[start + marker.len()..];
    let container_name = rest.split('/').next().filter(|part| !part.is_empty())?;
    let after_container = &rest[container_name.len()..];
    if after_container == "/Data" || after_container.starts_with("/Data/") {
        let end = start + marker.len() + container_name.len() + "/Data".len();
        let candidate = PathBuf::from(&path[..end]);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn find_container_in(containers_dir: &Path, bundle_id: &str) -> Option<PathBuf> {
    let direct = containers_dir.join(bundle_id).join("Data");
    if direct.is_dir() {
        return Some(direct);
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(containers_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("Data").is_dir())
        .collect();
    for entry in &entries {
        if container_identity_xattr(entry).as_deref() == Some(bundle_id) {
            return Some(entry.join("Data"));
        }
    }
    for entry in &entries {
        let plist = entry.join(".com.apple.containermanagerd.metadata.plist");
        if plist.is_file() && plist_bundle_identifier(&plist).as_deref() == Some(bundle_id) {
            return Some(entry.join("Data"));
        }
    }
    None
}

fn container_identity_xattr(entry: &Path) -> Option<String> {
    let path_c = CString::new(entry.as_os_str().as_bytes()).ok()?;
    let attr_c = CString::new("com.apple.containermanager.identity").ok()?;
    let mut buf = [0u8; 512];
    let len = unsafe { libc::getxattr(path_c.as_ptr(), attr_c.as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0, 0) };
    if len <= 0 {
        return None;
    }
    let slice = &buf[..len as usize];
    let trimmed = match slice.iter().position(|&byte| byte == 0) {
        Some(nul) => &slice[..nul],
        None => slice,
    };
    std::str::from_utf8(trimmed).ok().map(str::to_string)
}

fn plist_bundle_identifier(plist: &Path) -> Option<String> {
    let output = Command::new("/usr/libexec/PlistBuddy").arg("-c").arg("Print :MCMMetadataIdentifier").arg(plist).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn process_alive(pid: u32) -> bool {
    let ok = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if ok == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Same lateness tuple as `dispatcher::lateness`: `(finished, max(results[*].at, currentAt), ran.at)`.
fn lateness(report: &Value) -> (bool, f64, f64) {
    let stamps = report
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.is_object())
        .map(|entry| entry.get("at").and_then(Value::as_f64).unwrap_or(0.0));
    let latest = stamps.chain(std::iter::once(report.get("currentAt").and_then(Value::as_f64).unwrap_or(0.0))).fold(0.0, f64::max);
    let ran = report.get("ran").filter(|ran| ran.is_object()).map_or(0.0, |ran| ran.get("at").and_then(Value::as_f64).unwrap_or(0.0));
    (truthy(report.get("finishedAt")), latest, ran)
}

fn later(left: (bool, f64, f64), right: (bool, f64, f64)) -> std::cmp::Ordering {
    left.0
        .cmp(&right.0)
        .then(left.1.partial_cmp(&right.1).unwrap_or(std::cmp::Ordering::Equal))
        .then(left.2.partial_cmp(&right.2).unwrap_or(std::cmp::Ordering::Equal))
}

fn text_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Keeps `phone.json` / `mac.json` in `sync_folder` and `check.json` / `host.json` in the app's container synchronized.
pub struct MacSync {
    ticket: Value,
    sync_folder: PathBuf,
    bundle_id: String,
    pid: Option<u32>,
    container_data: Option<PathBuf>,
    last_report: Option<Value>,
    last_told: Option<String>,
    finish_ack_timeout: Duration,
}

impl MacSync {
    pub fn new(ticket: Value, sync_folder: PathBuf, bundle_id: String, pid: Option<u32>) -> Self {
        let data = find_container_data(&bundle_id, pid);
        Self::in_container(ticket, sync_folder, bundle_id, pid, data)
    }

    /// The simulator's data directory is resolved by device and app, never by a Mac bundle lookup.
    pub fn for_simulator(ticket: Value, sync_folder: PathBuf, data: PathBuf) -> Self {
        Self::in_container(ticket, sync_folder, String::new(), None, Some(data))
    }

    fn in_container(ticket: Value, sync_folder: PathBuf, bundle_id: String, pid: Option<u32>, container_data: Option<PathBuf>) -> Self {
        let _ = std::fs::create_dir_all(&sync_folder);
        let _ = std::fs::remove_file(sync_folder.join("phone.json"));
        let _ = std::fs::remove_file(sync_folder.join("mac.json"));
        Self {
            ticket,
            sync_folder,
            bundle_id,
            pid,
            container_data,
            last_report: None,
            last_told: None,
            finish_ack_timeout: Duration::from_millis(1500),
        }
    }

    pub fn with_finish_ack_timeout(mut self, timeout: Duration) -> Self {
        self.finish_ack_timeout = timeout;
        self
    }

    pub fn ticket_id(&self) -> &str {
        text_field(&self.ticket, "id")
    }

    fn read_mac(&self) -> Option<Value> {
        read_json(&self.sync_folder.join("mac.json")).filter(|mine| mine.is_object() && mine.get("id") == self.ticket.get("id"))
    }

    fn read_app_report(&self) -> Option<Value> {
        let dir = self.container_data.as_ref()?;
        read_json(&report_path(dir)).filter(|report| report.is_object() && report.get("id") == self.ticket.get("id"))
    }

    fn write_host_payload(&mut self, saying: &Value) {
        let Some(dir) = &self.container_data else { return };
        let line = dumps_line(saying);
        if self.last_told.as_ref() == Some(&line) {
            return;
        }
        let dest = host_path(dir);
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if write_json(&dest, saying).is_ok() {
            self.last_told = Some(line);
        }
    }

    fn absorb_report(&mut self, report: Value) {
        if let Some(known) = &self.last_report {
            if later(lateness(&report), lateness(known)) == std::cmp::Ordering::Less {
                return;
            }
        }
        if self.last_report.as_ref() != Some(&report) {
            let marks: Vec<Value> = merge_report(&self.ticket, Some(&report), None)
                .into_iter()
                .map(|entry| {
                    json!({
                        "label": entry["label"],
                        "state": entry["state"],
                        "note": entry["note"],
                        "at": entry.get("at").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            let mut said = json!({
                "id": self.ticket["id"],
                "results": marks,
                "current": report.get("current").cloned().unwrap_or(Value::Null),
                "currentAt": report.get("currentAt").cloned().unwrap_or(Value::Null),
                "readAt": now(),
            });
            for (key, is_kind) in [("offers", Value::is_array as fn(&Value) -> bool), ("ran", Value::is_object)] {
                if let Some(value) = report.get(key).filter(|value| is_kind(value)) {
                    said[key] = value.clone();
                }
            }
            let _ = write_json(&self.sync_folder.join("phone.json"), &said);
            self.last_report = Some(report);
        }
    }

    /// Performs one synchronization pass. Returns `Some(verdict)` once the check has finished or been resolved externally.
    pub fn step(&mut self) -> Option<Value> {
        let ticket_id = self.ticket_id().to_string();
        let done_path = hitl::window::done_folder().join(format!("{ticket_id}.json"));
        if let Some(existing) = read_json(&done_path).filter(Value::is_object) {
            self.dismiss_app();
            return Some(existing);
        }

        if self.container_data.is_none() {
            self.container_data = find_container_data(&self.bundle_id, self.pid);
        }

        let mine = self.read_mac();
        if let Some(ref mine_value) = mine {
            let saying = for_the_phone(mine_value);
            let something = truthy(saying.get("results"))
                || truthy(saying.get("finished"))
                || truthy(saying.get("current"))
                || truthy(saying.get("run"));
            if something {
                self.write_host_payload(&saying);
            }
        }

        if let Some(report) = self.read_app_report() {
            self.absorb_report(report);
        }

        if let Some(ref mine_value) = mine {
            if truthy(mine_value.get("finish")) {
                if self.container_data.is_some() {
                    let finish_saying = for_the_phone(mine_value);
                    self.write_host_payload(&finish_saying);
                    let deadline = Instant::now() + self.finish_ack_timeout;
                    while Instant::now() < deadline {
                        if let Some(report) = self.read_app_report() {
                            let finished = truthy(report.get("finishedAt"));
                            self.absorb_report(report);
                            if finished {
                                break;
                            }
                        }
                        if self.pid.is_some_and(|pid| !process_alive(pid)) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                if let Some(report) = self.read_app_report() {
                    self.absorb_report(report);
                }
                let final_mine = self.read_mac().or(mine);
                let how = if final_mine.as_ref().and_then(|value| value.get("finish")).and_then(Value::as_str) == Some("rework") {
                    "rework"
                } else {
                    "done"
                };
                return Some(self.finalize(how, "mac", final_mine.as_ref()));
            }
        }

        if self.last_report.as_ref().is_some_and(|report| truthy(report.get("finishedAt"))) {
            let final_mine = self.read_mac().or(mine);
            let merged = merge_report(&self.ticket, self.last_report.as_ref(), final_mine.as_ref());
            let how = if merged.iter().all(|entry| truthy(entry.get("state"))) { "done" } else { "rework" };
            let source = if self.ticket.get("simulatorUDID").is_some() { "simulator" } else { "mac-app" };
            return Some(self.finalize(how, source, final_mine.as_ref()));
        }

        None
    }

    /// Tells the Mac app that the check has ended (e.g., dropped from outside) and cleans up the sync folder.
    pub fn dismiss_app(&mut self) {
        if self.container_data.is_none() {
            self.container_data = find_container_data(&self.bundle_id, self.pid);
        }
        if let Some(dir) = &self.container_data {
            let dest = host_path(dir);
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let payload = json!({"id": self.ticket["id"], "finished": true});
            let _ = write_json(&dest, &payload);
        }
        let _ = std::fs::remove_dir_all(&self.sync_folder);
    }

    fn finalize(&mut self, how: &str, ended_on: &str, mine: Option<&Value>) -> Value {
        let verdict = build_verdict(&self.ticket, self.last_report.as_ref(), mine, how, ended_on);
        let ticket_id = self.ticket_id().to_string();
        let queue_path = hitl::window::queue_folder().join(format!("{ticket_id}.json"));
        let done_path = hitl::window::done_folder().join(format!("{ticket_id}.json"));
        let claimed = hitl::queue::claim_done(&ticket_id, &verdict);
        if claimed {
            hitl::common::record(&verdict);
        }
        let _ = std::fs::remove_file(&queue_path);
        let _ = std::fs::remove_dir_all(&self.sync_folder);
        if claimed {
            verdict
        } else {
            read_json(&done_path).filter(Value::is_object).unwrap_or(verdict)
        }
    }
}

/// Builds a `hitl` verdict object from a Mac-app check ticket and synchronized answers.
/// Keeps `"screen": "mac"` so `hitl queue`, `last-check`, and `said_before` treat it identically to Mac checks,
/// and records where it ended (app, simulator or window). Maps `"unclear"` to `state: "problem", unclear: true`.
pub fn build_verdict(ticket: &Value, report: Option<&Value>, mine: Option<&Value>, how: &str, ended_on: &str) -> Value {
    let mut verdict = Map::new();
    for key in TICKET_KEYS {
        if let Some(value) = ticket.get(*key).filter(|value| !value.is_null()) {
            verdict.insert((*key).into(), value.clone());
        }
    }
    verdict.insert("screen".into(), json!("mac"));
    verdict.insert("endedOn".into(), json!(ended_on));
    verdict.insert("how".into(), json!(how));
    verdict.insert("finishedAt".into(), json!(now()));

    let mut mac_by_label: HashMap<&str, &Value> = HashMap::new();
    if let Some(mine) = mine.filter(|mine| mine.get("id") == ticket.get("id") && mine.get("id").is_some()) {
        for entry in mine.get("results").and_then(Value::as_array).into_iter().flatten() {
            if let Some(label) = entry.get("label").and_then(Value::as_str) {
                mac_by_label.insert(label, entry);
            }
        }
    }
    let mut app_by_label: HashMap<&str, &Value> = HashMap::new();
    if let Some(report) = report.filter(|report| report.get("id") == ticket.get("id") && report.get("id").is_some()) {
        for entry in report.get("results").and_then(Value::as_array).into_iter().flatten() {
            if let Some(label) = entry.get("label").and_then(Value::as_str) {
                app_by_label.insert(label, entry);
            }
        }
    }

    let ticket_items = ticket.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let merged = merge_report(ticket, report, mine);
    let results: Vec<Value> = merged
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let label = text_field(&entry, "label").to_string();
            let mut out = Map::new();
            out.insert("label".into(), json!(label));
            if let Some(item) = ticket_items.get(index) {
                for key in ITEM_METADATA_KEYS {
                    if let Some(value) = item.get(*key).filter(|value| !value.is_null()) {
                        out.insert((*key).into(), value.clone());
                    }
                }
            }
            let raw_state = entry.get("state").and_then(Value::as_str);
            let mac_entry = mac_by_label.get(label.as_str()).copied();
            let app_entry = app_by_label.get(label.as_str()).copied();
            let echo_unclear = raw_state == Some("skipped")
                && app_entry.is_some_and(|item| truthy(item.get("unclear")));
            if raw_state == Some("unclear") || echo_unclear {
                out.insert("state".into(), json!("problem"));
                out.insert("unclear".into(), json!(true));
            } else {
                out.insert("state".into(), entry.get("state").cloned().unwrap_or(Value::Null));
            }
            let note = entry.get("note").and_then(Value::as_str).unwrap_or("");
            out.insert("note".into(), json!(note));
            if let Some(at) = entry.get("at").filter(|value| !value.is_null()) {
                out.insert("at".into(), at.clone());
            }
            if let Some(shots) = entry.get("shots").filter(|value| value.is_array() && truthy(Some(*value))) {
                out.insert("shots".into(), shots.clone());
            }
            if let Some(mac_entry) = mac_entry {
                for key in MAC_MARK_KEYS {
                    if let Some(value) = mac_entry.get(*key).filter(|value| truthy(Some(*value))) {
                        out.insert((*key).into(), value.clone());
                    }
                }
            }
            Value::Object(out)
        })
        .collect();

    verdict.insert("results".into(), Value::Array(results));
    Value::Object(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        prev_hitl_home: Option<String>,
        prev_conveyor_home: Option<String>,
        prev_container: Option<String>,
    }

    impl EnvGuard {
        fn new(home: &Path, container: Option<&Path>) -> Self {
            let prev_hitl_home = std::env::var("HITL_HOME").ok();
            let prev_conveyor_home = std::env::var("CONVEYOR_HOME").ok();
            let prev_container = std::env::var("HITL_MAC_CONTAINER_DIR").ok();
            unsafe {
                std::env::set_var("HITL_HOME", home);
                std::env::set_var("CONVEYOR_HOME", home);
                match container {
                    Some(path) => std::env::set_var("HITL_MAC_CONTAINER_DIR", path),
                    None => std::env::remove_var("HITL_MAC_CONTAINER_DIR"),
                }
            }
            Self { prev_hitl_home, prev_conveyor_home, prev_container }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev_hitl_home {
                    Some(val) => std::env::set_var("HITL_HOME", val),
                    None => std::env::remove_var("HITL_HOME"),
                }
                match &self.prev_conveyor_home {
                    Some(val) => std::env::set_var("CONVEYOR_HOME", val),
                    None => std::env::remove_var("CONVEYOR_HOME"),
                }
                match &self.prev_container {
                    Some(val) => std::env::set_var("HITL_MAC_CONTAINER_DIR", val),
                    None => std::env::remove_var("HITL_MAC_CONTAINER_DIR"),
                }
            }
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("hitl-mac-sync-{name}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn sample_ticket(id: &str) -> Value {
        json!({
            "id": id,
            "screen": "mac-app",
            "device": "Mac",
            "kindTitle": "на Маке",
            "tag": "r/test",
            "chat": "Тест",
            "agent": "Claude",
            "projectName": "demo",
            "title": "Проверка плашки",
            "about": "Описание проверки",
            "kind": "check",
            "project": "/tmp/demo",
            "branch": "main",
            "commit": "abc123",
            "createdAt": 100.0,
            "items": [
                {"label": "1", "text": "Первый шаг", "details": "Подробно"},
                {"label": "2", "text": "Второй шаг", "facts": ["Факт"]}
            ]
        })
    }

    #[test]
    fn lateness_prefers_finished_then_latest_stamp_then_ran() {
        let empty = json!({"id": "1", "results": []});
        let moved = json!({"id": "1", "results": [], "currentAt": 10.0});
        let marked = json!({"id": "1", "results": [{"label": "1", "state": "ok", "at": 12.0}]});
        let ran = json!({"id": "1", "results": [{"label": "1", "state": "ok", "at": 12.0}], "ran": {"at": 13.0}});
        let finished = json!({"id": "1", "results": [], "finishedAt": "2026-12-10T10:00:00Z"});
        assert_eq!(later(lateness(&moved), lateness(&empty)), Ordering::Greater);
        assert_eq!(later(lateness(&marked), lateness(&moved)), Ordering::Greater);
        assert_eq!(later(lateness(&ran), lateness(&marked)), Ordering::Greater);
        assert_eq!(later(lateness(&finished), lateness(&ran)), Ordering::Greater);
    }

    #[test]
    fn lsof_line_extracts_sandbox_data_dir() {
        let dir = temp_dir("lsof");
        let data = dir.join("Library/Containers/9C883602-TEST/Data");
        std::fs::create_dir_all(data.join("Library/Application Support/ios-run")).unwrap();
        let file = data.join("Library/Application Support/ios-run/check.json");
        assert_eq!(container_data_from_lsof_line(&file.to_string_lossy()), Some(data.clone()));
        assert_eq!(container_data_from_lsof_line(&data.to_string_lossy()), Some(data.clone()));
        let wrong = dir.join("Library/Containers/9C883602-TEST/DataOther/foo");
        std::fs::create_dir_all(&wrong).unwrap();
        assert_eq!(container_data_from_lsof_line(&wrong.to_string_lossy()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_transfers_both_directions_and_maps_unclear_in_verdict() {
        let _lock = ENV_LOCK.lock().unwrap();
        let root = temp_dir("two-way");
        let container = root.join("container/Data");
        let sync_folder = root.join("home/mac-sync/t1");
        let _guard = EnvGuard::new(&root.join("home"), Some(&container));

        let ticket = sample_ticket("t1");
        std::fs::create_dir_all(hitl::window::queue_folder()).unwrap();
        write_json(&hitl::window::queue_folder().join("t1.json"), &ticket).unwrap();

        let mut sync = MacSync::new(ticket.clone(), sync_folder.clone(), "dev.example.demo".into(), None)
            .with_finish_ack_timeout(Duration::from_millis(50));

        // 1. App writes check.json -> phone.json updates with marks, current, offers, ran.
        write_json(&report_path(&container), &json!({
            "id": "t1",
            "current": "2",
            "currentAt": 50.0,
            "offers": [{"label": "1", "actions": [{"id": "reset", "title": "Сбросить", "kind": "action"}]}],
            "ran": {"at": 45.0, "failure": null},
            "results": [{"label": "1", "state": "ok", "note": "норм", "at": 40.0}]
        })).unwrap();
        assert!(sync.step().is_none());

        let phone = read_json(&sync_folder.join("phone.json")).unwrap();
        assert_eq!(phone["current"], "2");
        assert_eq!(phone["results"][0]["state"], "ok");
        assert_eq!(phone["results"][0]["note"], "норм");
        assert_eq!(phone["offers"][0]["actions"][0]["id"], "reset");
        assert_eq!(phone["ran"]["at"], 45.0);

        // Stale older report is ignored and never overwrites phone.json's newer state.
        write_json(&report_path(&container), &json!({
            "id": "t1",
            "current": "1",
            "currentAt": 10.0,
            "results": []
        })).unwrap();
        assert!(sync.step().is_none());
        let phone_after = read_json(&sync_folder.join("phone.json")).unwrap();
        assert_eq!(phone_after["current"], "2");

        // 2. Window writes mac.json with unclear -> host.json gets skipped + unclear: true.
        write_json(&sync_folder.join("mac.json"), &json!({
            "id": "t1",
            "current": "1",
            "currentAt": 60.0,
            "run": {"label": "1", "action": "reset", "at": 61.0},
            "results": [
                {"label": "1", "state": "ok", "note": "норм", "at": 40.0},
                {"label": "2", "state": "unclear", "note": "поясни", "at": 62.0, "shots": ["/tmp/s.png"]}
            ]
        })).unwrap();
        assert!(sync.step().is_none());

        let host = read_json(&host_path(&container)).unwrap();
        assert_eq!(host["current"], "1");
        assert_eq!(host["run"]["action"], "reset");
        assert_eq!(host["results"][1]["state"], "skipped");
        assert_eq!(host["results"][1]["unclear"], true);
        assert_eq!(host["finished"], false);

        // 3. App finishes (leaving item 2 marked unclear by Mac) -> verdict has endedOn = mac-app, screen = mac.
        write_json(&report_path(&container), &json!({
            "id": "t1",
            "finishedAt": "2026-12-10T10:05:00Z",
            "results": [
                {"label": "1", "state": "ok", "note": "норм", "at": 40.0},
                {"label": "2", "state": "skipped", "unclear": true, "note": "поясни", "at": 62.0}
            ]
        })).unwrap();
        let verdict = sync.step().expect("finished from app");
        assert_eq!(verdict["screen"], "mac");
        assert_eq!(verdict["endedOn"], "mac-app");
        assert_eq!(verdict["how"], "done");
        assert_eq!(verdict["results"][1]["state"], "problem");
        assert_eq!(verdict["results"][1]["unclear"], true);
        assert_eq!(verdict["results"][1]["note"], "поясни");
        assert_eq!(verdict["results"][1]["shots"], json!(["/tmp/s.png"]));
        assert!(hitl::window::done_folder().join("t1.json").is_file());
        assert!(!hitl::window::queue_folder().join("t1.json").exists());
        assert!(!sync_folder.exists());
        let text = hitl::verdict::verdict_text(&verdict, false);
        assert!(text.contains("в приложении на Маке"), "{text}");
        assert!(hitl::verdict::verdict_text(&verdict, true).contains("в приложении на Маке"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn window_finish_prefers_mac_json_over_simultaneous_app_finish_and_writes_host_finished() {
        let _lock = ENV_LOCK.lock().unwrap();
        let root = temp_dir("win-finish");
        let container = root.join("container/Data");
        let sync_folder = root.join("home/mac-sync/t2");
        let _guard = EnvGuard::new(&root.join("home"), Some(&container));

        let ticket = sample_ticket("t2");
        std::fs::create_dir_all(hitl::window::queue_folder()).unwrap();
        write_json(&hitl::window::queue_folder().join("t2.json"), &ticket).unwrap();

        let mut sync = MacSync::new(ticket, sync_folder.clone(), "dev.example.demo".into(), None)
            .with_finish_ack_timeout(Duration::from_millis(60));

        // Simultaneous finish in both mac.json and check.json -> mac window wins.
        write_json(&report_path(&container), &json!({
            "id": "t2",
            "finishedAt": "2026-12-10T10:05:00Z",
            "results": [{"label": "1", "state": "ok", "at": 10.0}]
        })).unwrap();
        write_json(&sync_folder.join("mac.json"), &json!({
            "id": "t2",
            "finish": "rework",
            "results": [{"label": "1", "state": "ok", "note": "", "at": 10.0}]
        })).unwrap();

        let verdict = sync.step().expect("finished from window");
        assert_eq!(verdict["endedOn"], "mac");
        assert_eq!(verdict["how"], "rework");
        let host = read_json(&host_path(&container)).unwrap();
        assert_eq!(host["finished"], true);
        assert!(hitl::window::done_folder().join("t2.json").is_file());
        assert!(!hitl::window::queue_folder().join("t2.json").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_done_file_dismisses_mac_app() {
        let _lock = ENV_LOCK.lock().unwrap();
        let root = temp_dir("drop");
        let container = root.join("container/Data");
        let sync_folder = root.join("home/mac-sync/t3");
        let _guard = EnvGuard::new(&root.join("home"), Some(&container));

        let ticket = sample_ticket("t3");
        std::fs::create_dir_all(hitl::window::done_folder()).unwrap();
        let dropped = json!({"id": "t3", "how": "dropped", "screen": "mac", "results": []});
        write_json(&hitl::window::done_folder().join("t3.json"), &dropped).unwrap();

        let mut sync = MacSync::new(ticket, sync_folder.clone(), "dev.example.demo".into(), None);
        let result = sync.step().expect("external verdict returned");
        assert_eq!(result["how"], "dropped");
        assert_eq!(read_json(&host_path(&container)).unwrap()["finished"], true);
        assert!(!sync_folder.exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
