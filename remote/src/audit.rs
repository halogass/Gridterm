//! Who connected, when and to what. Never what was typed or shown.

use crate::util;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

pub fn path() -> std::path::PathBuf {
    util::data_dir().join("audit.log")
}

pub fn log(email: &str, ip: &str, event: &str) {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(200).collect::<String>();
    let line = format!("{}  {}  {}  {}\n", util::fmt_utc(util::now_secs()), clean(email), clean(ip), clean(event));
    let _ = util::ensure_private_dir(&util::data_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path()) {
        let _ = f.write_all(line.as_bytes());
    }
}
