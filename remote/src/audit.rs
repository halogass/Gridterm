//! Who connected, when and to what. Never what was typed or shown.
//!
//! Each line goes to audit.log and also to stderr, which the systemd
//! service sends to the journal (`journalctl --user -u gridterm-remote`).
//! Someone in control mode can edit audit.log (it is a file of the same
//! user), but not the journal's copy.

use crate::util;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

pub fn path() -> std::path::PathBuf {
    util::data_dir().join("audit.log")
}

pub fn log(email: &str, ip: &str, event: &str) {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(200).collect::<String>();
    let (email, ip, event) = (clean(email), clean(ip), clean(event));
    eprintln!("audit: {email}  {ip}  {event}");
    let line = format!("{}  {email}  {ip}  {event}\n", util::fmt_utc(util::now_secs()));
    let written = util::ensure_private_dir(&util::data_dir())
        .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path()))
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = written {
        eprintln!("gridterm-remote: cannot write the audit log: {e}");
    }
}
