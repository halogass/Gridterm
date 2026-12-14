//! What gridterm shows (status files written by each gridterm window), the
//! tmux commands the server runs, and who is viewing what.

use crate::util;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::process::Command;

const SOCKET: &str = "gridterm";

fn pid_is_gridterm(pid: u64) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "gridterm")
}

/// Drop private tabs (and panes left without tabs) from a layout tree.
fn strip_private(node: &Value) -> Option<Value> {
    if node.get("split").is_some() {
        let a = node.get("a").and_then(strip_private);
        let b = node.get("b").and_then(strip_private);
        return match (a, b) {
            (Some(a), Some(b)) => {
                let mut n = node.clone();
                n["a"] = a;
                n["b"] = b;
                Some(n)
            }
            (a, b) => a.or(b),
        };
    }
    let tabs: Vec<Value> = node
        .get("tabs")?
        .as_array()?
        .iter()
        .filter(|t| !t.get("private").and_then(Value::as_bool).unwrap_or(false))
        .filter(|t| t.get("session").and_then(Value::as_str).is_some_and(util::valid_session))
        .cloned()
        .collect();
    if tabs.is_empty() {
        return None;
    }
    let mut n = node.clone();
    let active = n.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
    n["active"] = Value::from(active.min(tabs.len() - 1));
    n["tabs"] = Value::from(tabs);
    Some(n)
}

/// Open gridterm windows (tmux mode), without private tabs.
pub fn windows() -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(util::status_dir()) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(v) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        let Some(pid) = v.get("pid").and_then(Value::as_u64) else { continue };
        if !pid_is_gridterm(pid) {
            continue;
        }
        let Some(layout) = v.get("layout").and_then(strip_private) else { continue };
        out.push(serde_json::json!({
            "window": v.get("window").cloned().unwrap_or(Value::from("")),
            "layout": layout,
        }));
    }
    out.sort_by(|a, b| a["window"].as_str().cmp(&b["window"].as_str()));
    out
}

fn collect_tabs(node: &Value, out: &mut Vec<Value>) {
    if node.get("split").is_some() {
        if let Some(a) = node.get("a") {
            collect_tabs(a, out);
        }
        if let Some(b) = node.get("b") {
            collect_tabs(b, out);
        }
    } else if let Some(tabs) = node.get("tabs").and_then(Value::as_array) {
        out.extend(tabs.iter().cloned());
    }
}

/// Every tab that may be opened remotely.
pub fn tabs() -> Vec<Value> {
    let mut out = Vec::new();
    for w in windows() {
        collect_tabs(&w["layout"], &mut out);
    }
    out
}

pub fn find_tab(session: &str) -> Option<Value> {
    tabs().into_iter().find(|t| t.get("session").and_then(Value::as_str) == Some(session))
}

fn tmux() -> Command {
    let mut c = Command::new("tmux");
    c.arg("-L").arg(SOCKET).stdin(std::process::Stdio::null()).kill_on_drop(true);
    c
}

/// Shown in gridterm, not private, and the tmux session exists.
pub async fn may_open(session: &str) -> bool {
    if !util::valid_session(session) || find_tab(session).is_none() {
        return false;
    }
    // Fails (closed) when the session is gone; prints 1 when private.
    let out = tmux().args(["display-message", "-p", "-t", &format!("={session}:"), "#{session_name}:#{@gt_private}"]).output().await;
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim() == format!("{session}:"),
        _ => false,
    }
}

/// The session a tmux client (by its process id) is showing, if attached.
pub async fn client_session(pid: u32) -> Option<String> {
    let o = tmux().args(["list-clients", "-F", "#{client_pid} #{session_name}"]).output().await.ok()?;
    let want = pid.to_string();
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .find_map(|l| l.split_once(' ').filter(|(p, _)| *p == want).map(|(_, s)| s.to_string()))
}

pub async fn window_size(session: &str) -> Option<(u16, u16)> {
    let o = tmux()
        .args(["display-message", "-p", "-t", &format!("={session}:"), "#{window_width} #{window_height}"])
        .output()
        .await
        .ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    let mut it = s.split_whitespace().map(|x| x.parse::<u16>().ok());
    match (it.next()??, it.next()??) {
        (w, h) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    }
}

/// Recent output with colours, for the scroll-back view.
pub async fn history(session: &str, lines: u32) -> Option<String> {
    let start = format!("-{}", lines.clamp(10, 20_000));
    let o = tmux()
        .args(["capture-pane", "-p", "-e", "-J", "-S", &start, "-t", &format!("={session}:")])
        .output()
        .await
        .ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Paste text like a terminal paste (bracketed when the program wants it),
/// then optionally press Enter.
pub async fn paste(session: &str, text: &str, enter: bool) -> bool {
    let target = format!("={session}:");
    if !text.is_empty() {
        let buf = format!("gtr-{}", util::hex(&util::random_bytes::<6>()));
        let ok = tmux().args(["set-buffer", "-b", &buf, "--", text]).status().await.is_ok_and(|s| s.success());
        if !ok {
            return false;
        }
        let ok = tmux().args(["paste-buffer", "-p", "-d", "-b", &buf, "-t", &target]).status().await.is_ok_and(|s| s.success());
        if !ok {
            let _ = tmux().args(["delete-buffer", "-b", &buf]).status().await;
            return false;
        }
    }
    if enter {
        return tmux().args(["send-keys", "-t", &target, "Enter"]).status().await.is_ok_and(|s| s.success());
    }
    true
}

/// Who has which session open; mirrored to a file gridterm reads for its
/// REMOTE badge.
#[derive(Default)]
pub struct Viewers {
    open: Mutex<HashMap<u64, (String, String, bool)>>,
}

impl Viewers {
    pub fn add(&self, id: u64, session: &str, email: &str, control: bool) {
        self.open.lock().unwrap().insert(id, (session.to_string(), email.to_string(), control));
        self.write();
    }

    pub fn remove(&self, id: u64) {
        self.open.lock().unwrap().remove(&id);
        self.write();
    }

    pub fn watching(&self, session: &str) -> bool {
        self.open.lock().unwrap().values().any(|(s, _, _)| s == session)
    }

    /// `email` has this session open in control mode.
    pub fn controlling(&self, session: &str, email: &str) -> bool {
        self.open.lock().unwrap().values().any(|(s, e, c)| *c && s == session && e == email)
    }

    pub fn snapshot(&self) -> HashMap<String, Vec<String>> {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for (s, e, c) in self.open.lock().unwrap().values() {
            let who = format!("{e} ({})", if *c { "control" } else { "view" });
            let v = m.entry(s.clone()).or_default();
            if !v.contains(&who) {
                v.push(who);
            }
        }
        m
    }

    fn write(&self) {
        let text = serde_json::to_vec(&self.snapshot()).unwrap_or_default();
        let _ = util::write_private(&util::runtime_dir().join("viewers.json"), &text);
    }
}

/// Desktop notification on the PC (best effort).
pub fn notify_desktop(summary: &str, body: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["--app-name=gridterm", "--icon=io.github.halogass.Gridterm", summary, body])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn private_tabs_are_removed() {
        let tree = json!({"split": "h", "ratio": 0.5,
            "a": {"pane": 1, "active": 1, "tabs": [
                {"session": "gt-0000000001", "private": false},
                {"session": "gt-0000000002", "private": true}]},
            "b": {"pane": 2, "active": 0, "tabs": [{"session": "gt-0000000003", "private": true}]}});
        let out = strip_private(&tree).unwrap();
        assert_eq!(out["pane"], 1);
        assert_eq!(out["active"], 0);
        assert_eq!(out["tabs"].as_array().unwrap().len(), 1);
        let bad = json!({"pane": 1, "tabs": [{"session": "../../x"}]});
        assert!(strip_private(&bad).is_none());
    }
}
