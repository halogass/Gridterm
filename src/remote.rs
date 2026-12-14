//! gridterm's side of remote access (tmux mode): the status file that
//! gridterm-remote reads, the viewers file it writes back, the clipboard
//! bridge for tmux, and the systemd user services behind the Remote button.

use gtk::prelude::*;
use gtk::gio;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

pub const SERVER_UNIT: &str = "gridterm-remote.service";
pub const TUNNEL_UNIT: &str = "gridterm-tunnel.service";

/// One JSON file per gridterm window, read by gridterm-remote.
pub fn status_dir() -> PathBuf {
    crate::session::state_dir().join("remote")
}

fn file_name(window: &str) -> String {
    let safe: String = window.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{safe}.json")
}

pub fn write_status(window: &str, text: &str) {
    let dir = status_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    let path = dir.join(file_name(window));
    let tmp = path.with_extension("json.tmp");
    let ok = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()));
    if ok.is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn remove_status(window: &str) {
    let _ = std::fs::remove_file(status_dir().join(file_name(window)));
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// tmux session → who has it open remotely ("name@example.com (control)").
pub fn viewers() -> HashMap<String, Vec<String>> {
    std::fs::read_to_string(runtime_dir().join("gridterm-remote").join("viewers.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

thread_local! {
    static CLIP_MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
}

/// tmux writes text copied with the mouse to a file (VTE has no OSC 52);
/// put it on the clipboard.
pub fn watch_clipboard(window: &gtk::ApplicationWindow) {
    if CLIP_MONITOR.with(|m| m.borrow().is_some()) {
        return;
    }
    let file = gio::File::for_path(crate::tmux::clip_path());
    let Ok(mon) = file.monitor_file(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) else { return };
    let display = WidgetExt::display(window);
    mon.connect_changed(move |_, f, _, ev| {
        if matches!(ev, gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::Created) {
            if let Some(p) = f.path() {
                if let Ok(text) = std::fs::read_to_string(p) {
                    if !text.is_empty() {
                        display.clipboard().set_text(&text);
                    }
                }
            }
        }
    });
    CLIP_MONITOR.with(|m| *m.borrow_mut() = Some(mon));
}

fn run_async(argv: &[&str], done: impl FnOnce(Option<String>, bool) + 'static) {
    let args: Vec<&std::ffi::OsStr> = argv.iter().map(std::ffi::OsStr::new).collect();
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_MERGE;
    match gio::Subprocess::newv(&args, flags) {
        Ok(p) => {
            let p2 = p.clone();
            p.communicate_utf8_async(None, None::<&gio::Cancellable>, move |res| {
                let out = res.ok().and_then(|(o, _)| o.map(|s| s.to_string()));
                done(out, p2.is_successful());
            });
        }
        Err(_) => done(None, false),
    }
}

/// Some(on/off) when gridterm-remote is installed as a user service.
pub fn service_active(cb: impl FnOnce(Option<bool>) + 'static) {
    run_async(&["systemctl", "--user", "show", "-p", "LoadState", "-p", "ActiveState", SERVER_UNIT], move |out, _| {
        let out = out.unwrap_or_default();
        let loaded = out.lines().any(|l| l == "LoadState=loaded");
        let active = out.lines().any(|l| l == "ActiveState=active" || l == "ActiveState=activating");
        cb(loaded.then_some(active));
    });
}

/// Start or stop the server and, if installed, its Cloudflare tunnel.
pub fn set_service(on: bool, cb: impl FnOnce(Option<String>) + 'static) {
    let script = if on {
        format!(
            "systemctl --user start {SERVER_UNIT} && \
             if systemctl --user cat {TUNNEL_UNIT} >/dev/null 2>&1; then systemctl --user start {TUNNEL_UNIT}; fi"
        )
    } else {
        format!(
            "if systemctl --user cat {TUNNEL_UNIT} >/dev/null 2>&1; then systemctl --user stop {TUNNEL_UNIT}; fi; \
             systemctl --user stop {SERVER_UNIT}"
        )
    };
    run_async(&["sh", "-c", &script], move |out, ok| {
        cb((!ok).then(|| {
            let o = out.unwrap_or_default();
            if o.trim().is_empty() { "systemctl failed".to_string() } else { o }
        }));
    });
}
