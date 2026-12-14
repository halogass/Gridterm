//! Optional tmux backend (`[remote] tmux = true`). Each tab runs in its own
//! session on gridterm's own tmux server (`tmux -L gridterm`), so terminals
//! outlive a crashed window and gridterm-remote can attach to them.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SOCKET: &str = "gridterm";
/// tmux user option that keeps a session away from remote access.
pub const PRIVATE_OPT: &str = "@gt_private";

pub fn available() -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join("tmux").is_file()))
        .unwrap_or(false)
}

/// `gt-` + 10 random hex digits.
pub fn new_name() -> String {
    let mut b = [0u8; 5];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let v = t.as_nanos() as u64 ^ ((std::process::id() as u64) << 20);
        b.copy_from_slice(&v.to_le_bytes()[..5]);
    }
    format!("gt-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

/// A session name gridterm made (safe to pass to tmux and to use in paths).
pub fn valid_name(s: &str) -> bool {
    s.len() == 13 && s.starts_with("gt-") && s[3..].chars().all(|c| c.is_ascii_hexdigit())
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// File tmux writes copied text to; gridterm puts it on the clipboard.
pub fn clip_path() -> PathBuf {
    runtime_dir().join("gridterm-clip")
}

fn has_terminfo(name: &str) -> bool {
    let first = &name[..1];
    ["/usr/share/terminfo", "/lib/terminfo", "/etc/terminfo"]
        .iter()
        .map(PathBuf::from)
        .chain(std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".terminfo")))
        .any(|d| d.join(first).join(name).exists())
}

/// Write the tmux config gridterm's server starts with. tmux's own look is
/// switched off so a tab looks like a plain terminal.
pub fn write_conf(state_dir: &Path, history: i64) -> PathBuf {
    let term = if has_terminfo("tmux-256color") { "tmux-256color" } else { "screen-256color" };
    let history = if history < 0 { 100_000 } else { history.clamp(1000, 1_000_000) };
    let clip = clip_path();
    let user_conf = crate::config::config_dir().join("tmux.conf");
    let text = format!(
        "# Written by gridterm on every start; put your own settings in {user}\n\
         set -g status off\n\
         set -s escape-time 0\n\
         set -g mouse on\n\
         set -g history-limit {history}\n\
         set -g default-terminal \"{term}\"\n\
         set -as terminal-features \",xterm-256color:RGB:usstyle:strikethrough\"\n\
         set -g set-titles on\n\
         set -g set-titles-string \"#{{pane_title}}\"\n\
         set -g focus-events on\n\
         set -g bell-action any\n\
         set -g visual-bell off\n\
         set -g allow-passthrough on\n\
         set -s set-clipboard off\n\
         set -s copy-command \"cat > '{clip}'\"\n\
         set -g window-size latest\n\
         set -g aggressive-resize on\n\
         set -g destroy-unattached off\n\
         set -g exit-empty on\n\
         set -g remain-on-exit off\n\
         source-file -q \"{user}\"\n",
        user = user_conf.display(),
        clip = clip.display(),
    );
    let _ = std::fs::create_dir_all(state_dir);
    let path = state_dir.join("tmux.conf");
    let _ = std::fs::write(&path, text);
    path
}

/// Command line for a tab: attach to `name`, or create it in `cwd`.
pub fn argv(conf: &Path, name: &str, cwd: &str, shell: &str) -> Vec<String> {
    [
        "tmux", "-L", SOCKET, "-f", &conf.to_string_lossy(), "new-session", "-A", "-s", name, "-c", cwd, "-e",
        "TERM_PROGRAM=gridterm", "-e", &format!("GRIDTERM_SESSION={name}"), shell,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn tmux(args: &[&str]) -> Command {
    let mut c = Command::new("tmux");
    c.arg("-L").arg(SOCKET).args(args).stdin(Stdio::null()).stderr(Stdio::null());
    c
}

/// Pid of the shell inside the session (None until the session exists).
pub fn pane_pid(name: &str) -> Option<i32> {
    let out = tmux(&["display-message", "-p", "-t", &format!("={name}:"), "#{pane_pid}"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok().filter(|p: &i32| *p > 0)
}

pub fn is_private(name: &str) -> bool {
    tmux(&["show-options", "-qv", "-t", &format!("={name}:"), PRIVATE_OPT])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
        .unwrap_or(false)
}

pub fn set_private(name: &str, on: bool) {
    let target = format!("={name}:");
    let _ = if on {
        tmux(&["set-option", "-q", "-t", &target, PRIVATE_OPT, "1"]).stdout(Stdio::null()).status()
    } else {
        tmux(&["set-option", "-qu", "-t", &target, PRIVATE_OPT]).stdout(Stdio::null()).status()
    };
}

/// End a session (the tab or pane holding it was closed).
pub fn kill(name: &str) {
    if let Ok(mut child) = tmux(&["kill-session", "-t", &format!("={name}")]).stdout(Stdio::null()).spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// Foreground process group of the terminal a process is attached to
/// (field `tpgid` of /proc/PID/stat).
pub fn tpgid(pid: i32) -> Option<i32> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &s[s.rfind(')')? + 1..];
    let v: i32 = rest.split_whitespace().nth(5)?.parse().ok()?;
    (v > 0).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let n = new_name();
        assert!(valid_name(&n), "{n}");
        assert_ne!(n, new_name());
        assert!(!valid_name("gt-12345"));
        assert!(!valid_name("gt-zzzzzzzzzz"));
        assert!(!valid_name("xx-0123456789"));
    }

    #[test]
    fn tpgid_of_self() {
        // Readable for our own process; may be None without a terminal.
        let _ = tpgid(std::process::id() as i32);
    }
}
