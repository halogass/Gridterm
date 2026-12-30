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
    let all = node.get("tabs")?.as_array()?;
    let active = node.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
    let keep = |t: &Value| {
        !t.get("private").and_then(Value::as_bool).unwrap_or(false)
            && t.get("session").and_then(Value::as_str).is_some_and(util::valid_session)
    };
    let tabs: Vec<Value> = all.iter().filter(|t| keep(t)).cloned().collect();
    if tabs.is_empty() {
        return None;
    }
    // The active tab's new position: the tabs before it that were kept
    // (if it was removed itself, the one that now takes its place).
    let before = all.iter().take(active).filter(|t| keep(t)).count();
    let mut n = node.clone();
    n["active"] = Value::from(before.min(tabs.len() - 1));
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

/// What the page needs to know about a tab's screen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    /// A full-screen program (its history is its own, not tmux's).
    pub alt: bool,
    /// The program takes mouse events, so it can be scrolled with the wheel.
    pub mouse: bool,
}

pub async fn screen(session: &str) -> Option<Screen> {
    let o = tmux()
        .args(["display-message", "-p", "-t", &format!("={session}:"), "#{window_width} #{window_height} #{alternate_on} #{mouse_any_flag}"])
        .output()
        .await
        .ok()?;
    let s = String::from_utf8_lossy(&o.stdout);
    let mut it = s.split_whitespace().map(|x| x.parse::<u16>().ok());
    let (cols, rows) = (it.next()??, it.next()??);
    let mut flag = || it.next().flatten() == Some(1);
    let (alt, mouse) = (flag(), flag());
    (cols > 0 && rows > 0).then_some(Screen { cols, rows, alt, mouse })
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
    use tokio::io::AsyncWriteExt;
    let target = format!("={session}:");
    if !text.is_empty() {
        // Through stdin (load-buffer -), not as an argument: tmux's parser
        // would eat a trailing ";" or turn "\;" into ";".
        let buf = format!("gtr-{}", util::hex(&util::random_bytes::<6>()));
        let Ok(mut child) = Command::new("tmux")
            .arg("-L")
            .arg(SOCKET)
            .args(["load-buffer", "-b", &buf, "-"])
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(text.as_bytes()).await.is_err() {
                return false;
            }
        }
        if !child.wait().await.is_ok_and(|s| s.success()) {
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
pub struct Viewers {
    open: Mutex<HashMap<u64, Viewer>>,
    /// Last desktop notification per (email, session, control).
    notified: Mutex<HashMap<(String, String, bool), std::time::Instant>>,
}

struct Viewer {
    session: String,
    email: String,
    control: bool,
    /// Sign-in session (cookie) of the connection.
    token: String,
}

/// Open terminals allowed per account, and in all.
pub const MAX_PER_EMAIL: usize = 24;
pub const MAX_TOTAL: usize = 64;

impl Viewers {
    /// Starts empty, and says so to gridterm: a badge left by a crashed
    /// server must not stay on.
    pub fn new() -> Viewers {
        let v = Viewers { open: Mutex::new(HashMap::new()), notified: Mutex::new(HashMap::new()) };
        v.write();
        v
    }

    /// Register a connection, unless the limits are reached.
    pub fn add(&self, id: u64, session: &str, email: &str, control: bool, token: &str) -> bool {
        {
            let mut m = self.open.lock().unwrap();
            if m.len() >= MAX_TOTAL || m.values().filter(|v| v.email == email).count() >= MAX_PER_EMAIL {
                return false;
            }
            m.insert(id, Viewer { session: session.into(), email: email.into(), control, token: token.into() });
        }
        self.write();
        true
    }

    pub fn remove(&self, id: u64) {
        self.open.lock().unwrap().remove(&id);
        self.write();
    }

    pub fn watching(&self, session: &str) -> bool {
        self.open.lock().unwrap().values().any(|v| v.session == session)
    }

    /// This sign-in (cookie) has the session open in control mode.
    pub fn controlling(&self, session: &str, token: &str) -> bool {
        self.open.lock().unwrap().values().any(|v| v.control && v.session == session && v.token == token)
    }

    /// Whether to send a desktop notification for this opening: once per
    /// account, tab and mode in 10 minutes (reconnects stay quiet).
    pub fn should_notify(&self, email: &str, session: &str, control: bool) -> bool {
        let mut n = self.notified.lock().unwrap();
        n.retain(|_, t| t.elapsed() < std::time::Duration::from_secs(600));
        let key = (email.to_string(), session.to_string(), control);
        if n.contains_key(&key) {
            return false;
        }
        n.insert(key, std::time::Instant::now());
        true
    }

    pub fn snapshot(&self) -> HashMap<String, Vec<String>> {
        let mut m: HashMap<String, Vec<String>> = HashMap::new();
        for v in self.open.lock().unwrap().values() {
            let who = format!("{} ({})", v.email, if v.control { "control" } else { "view" });
            let e = m.entry(v.session.clone()).or_default();
            if !e.contains(&who) {
                e.push(who);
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
