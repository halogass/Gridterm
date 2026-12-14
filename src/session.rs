//! Restoring the last layout. Every running gridterm window holds a lock on a
//! numbered slot (window-1, window-2, ...). A new window takes the lowest free
//! slot and restores what that slot saved last time, so opening three windows
//! brings back the three layouts you had.

use crate::config::{layouts_dir, GridPreset};
use crate::layout::Node;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
pub struct SavedWindow {
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default = "one")]
    pub font_scale: f64,
    pub layout: Node,
}

fn one() -> f64 {
    1.0
}

pub struct Session {
    pub name: String,
    path: PathBuf,
    _lock: Option<File>,
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(crate::procinfo::home()).join(".local/state"));
    base.join("gridterm")
}

fn try_lock(path: &PathBuf) -> Option<File> {
    let f = OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    (r == 0).then_some(f)
}

fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect()
}

impl Session {
    pub fn acquire(explicit: Option<&str>) -> Session {
        let dir = state_dir();
        let _ = fs::create_dir_all(&dir);
        if let Some(name) = explicit {
            let n = safe_name(name);
            let lock = try_lock(&dir.join(format!("{n}.lock")));
            if lock.is_none() {
                eprintln!("gridterm: session \"{name}\" is already open in another window; it will not be saved here");
            }
            return Session { name: name.to_string(), path: dir.join(format!("{n}.json")), _lock: lock };
        }
        for i in 1..1000 {
            if let Some(lock) = try_lock(&dir.join(format!("window-{i}.lock"))) {
                return Session {
                    name: format!("window-{i}"),
                    path: dir.join(format!("window-{i}.json")),
                    _lock: Some(lock),
                };
            }
        }
        Session { name: "scratch".into(), path: dir.join("scratch.json"), _lock: None }
    }

    pub fn writable(&self) -> bool {
        self._lock.is_some()
    }

    pub fn load(&self) -> Option<SavedWindow> {
        let text = fs::read_to_string(&self.path).ok()?;
        match serde_json::from_str(&text) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("gridterm: ignoring {}: {e}", self.path.display());
                None
            }
        }
    }

    pub fn save(&self, w: &SavedWindow) {
        if !self.writable() {
            return;
        }
        if let Ok(text) = serde_json::to_string_pretty(w) {
            write_atomic(&self.path, &text);
        }
    }

    pub fn forget(&self) {
        if self.writable() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn write_atomic(path: &PathBuf, text: &str) {
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

/// A layout preset saved from the app (in ~/.config/gridterm/layouts).
#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SavedLayout {
    /// A snapshot of real panes: split sizes and each pane's tab folders.
    Tree { layout: Node },
    /// A grid template made in the grid editor.
    Grid { preset: GridPreset },
}

pub fn list_saved_layouts() -> Vec<(String, SavedLayout)> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(layouts_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(name) = p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()) else { continue };
            if let Ok(text) = fs::read_to_string(&p) {
                if let Ok(l) = serde_json::from_str::<SavedLayout>(&text) {
                    out.push((name, l));
                }
            }
        }
    }
    out.sort_by_key(|a| a.0.to_lowercase());
    out
}

pub fn save_layout(name: &str, layout: &SavedLayout) -> Result<PathBuf, String> {
    let dir = layouts_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.json", safe_name(name)));
    let text = serde_json::to_string_pretty(layout).map_err(|e| e.to_string())?;
    write_atomic(&path, &text);
    Ok(path)
}

pub fn delete_layout(name: &str) {
    let _ = fs::remove_file(layouts_dir().join(format!("{}.json", safe_name(name))));
}
