//! Small helpers that read process and git state from /proc and the file
//! system. Everything here is cheap and never blocks for long.

use std::fs;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};

/// Foreground process group of a pty (the job the user is interacting with).
pub fn foreground_pgrp(fd: BorrowedFd<'_>) -> Option<i32> {
    let pg = unsafe { libc::tcgetpgrp(fd.as_raw_fd()) };
    (pg > 0).then_some(pg)
}

pub fn cwd_of(pid: i32) -> Option<String> {
    fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

pub fn comm_of(pid: i32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Current git branch (or short commit) for a directory, found by walking up
/// to the nearest `.git`. Handles worktrees and submodules (`.git` files).
pub fn git_branch(dir: &str) -> Option<String> {
    let mut cur: Option<&Path> = Some(Path::new(dir));
    while let Some(d) = cur {
        let dotgit = d.join(".git");
        if let Ok(meta) = fs::metadata(&dotgit) {
            let gitdir: PathBuf = if meta.is_dir() {
                dotgit
            } else {
                let s = fs::read_to_string(&dotgit).ok()?;
                let p = s.trim().strip_prefix("gitdir:")?.trim().to_string();
                let p = PathBuf::from(p);
                if p.is_absolute() { p } else { d.join(p) }
            };
            let head = fs::read_to_string(gitdir.join("HEAD")).ok()?;
            let head = head.trim();
            return Some(match head.strip_prefix("ref: refs/heads/") {
                Some(b) => b.to_string(),
                None => head.chars().take(7).collect(),
            });
        }
        cur = d.parent();
    }
    None
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

/// `/home/me/x` -> `~/x`
pub fn tildify(path: &str) -> String {
    let h = home();
    if path == h {
        "~".into()
    } else if let Some(rest) = path.strip_prefix(&(h + "/")) {
        format!("~/{rest}")
    } else {
        path.to_string()
    }
}

/// `~/x` -> `/home/me/x`; falls back to $HOME when the directory is missing.
pub fn expand_dir(path: &str) -> String {
    let p = if path == "~" {
        home()
    } else if let Some(rest) = path.strip_prefix("~/") {
        format!("{}/{rest}", home())
    } else {
        path.to_string()
    };
    if Path::new(&p).is_dir() { p } else { home() }
}

pub fn basename(path: &str) -> String {
    if path == home() {
        return "~".into();
    }
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// This machine's host name.
pub fn hostname() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(|| fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_default())
}
