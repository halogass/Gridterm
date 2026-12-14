//! Phone notifications (Web Push) when a pane starts needing attention.
//! Messages are end-to-end encrypted to the browser; they carry only the
//! folder and command, never terminal contents.

use crate::util;
use base64::Engine;
use jwt_simple::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use web_push_native::WebPushBuilder;

/// One device's subscription: only what sending needs, tied to the
/// account and the passkey that signed in when it was made.
#[derive(Serialize, Deserialize, Clone)]
pub struct Sub {
    pub email: String,
    /// Passkey of the device (None: made by a test build).
    #[serde(default)]
    pub cred: Option<String>,
    endpoint: String,
    p256dh: String,
    auth: String,
}

impl Sub {
    fn builder(&self) -> Option<WebPushBuilder> {
        serde_json::from_value(serde_json::json!({
            "endpoint": self.endpoint,
            "keys": {"p256dh": self.p256dh, "auth": self.auth},
        }))
        .ok()
    }
}

const MAX_PER_EMAIL: usize = 10;
const MAX_TOTAL: usize = 50;

/// Notification text: no control characters, at most `max` characters.
pub fn clean(s: &str, max: usize) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = t.trim();
    if t.chars().count() > max {
        format!("{}…", t.chars().take(max - 1).collect::<String>())
    } else {
        t.to_string()
    }
}

pub struct Push {
    key: ES256KeyPair,
    pub public_key: String,
    contact: String,
    subs: Mutex<Vec<Sub>>,
    http: reqwest::Client,
}

fn subs_path() -> std::path::PathBuf {
    util::data_dir().join("push.json")
}

fn key_path() -> std::path::PathBuf {
    util::data_dir().join("vapid.pem")
}

/// Push services browsers use. Anything else is refused, so a subscription
/// cannot make the server send requests elsewhere.
fn allowed_endpoint(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    let Some(host) = u.host_str() else { return false };
    u.scheme() == "https"
        && u.port().is_none()
        && [
            "fcm.googleapis.com",
            "android.googleapis.com",
            "updates.push.services.mozilla.com",
            "push.services.mozilla.com",
            "web.push.apple.com",
            "notify.windows.com",
        ]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

impl Push {
    pub fn load(public_origin: &str) -> Push {
        let key = std::fs::read_to_string(key_path()).ok().and_then(|p| ES256KeyPair::from_pem(&p).ok()).unwrap_or_else(|| {
            let k = ES256KeyPair::generate();
            if let Ok(pem) = k.to_pem() {
                let _ = util::write_private(&key_path(), pem.as_bytes());
            }
            k
        });
        let raw = key.public_key().public_key().to_bytes_uncompressed();
        let public_key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        let subs = std::fs::read(subs_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Push {
            key,
            public_key,
            contact: public_origin.to_string(),
            subs: Mutex::new(subs),
            http: reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).build().expect("http client"),
        }
    }

    fn save(&self, subs: &[Sub]) {
        if let Ok(b) = serde_json::to_vec(subs) {
            let _ = util::write_private(&subs_path(), &b);
        }
    }

    pub fn subscribe(&self, email: &str, cred: Option<String>, sub: serde_json::Value) -> Result<(), &'static str> {
        let field = |path: &[&str]| {
            let mut v = &sub;
            for p in path {
                v = v.get(*p)?;
            }
            v.as_str().filter(|s| !s.is_empty() && s.len() <= 2048).map(str::to_string)
        };
        let endpoint = field(&["endpoint"]).ok_or("no endpoint")?;
        if !allowed_endpoint(&endpoint) {
            return Err("unknown push service");
        }
        let s = Sub {
            email: email.to_string(),
            cred,
            endpoint,
            p256dh: field(&["keys", "p256dh"]).ok_or("bad subscription")?,
            auth: field(&["keys", "auth"]).ok_or("bad subscription")?,
        };
        s.builder().ok_or("bad subscription")?;
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|x| x.endpoint != s.endpoint);
        // Limits: an account only ever pushes out its own oldest devices.
        while subs.iter().filter(|x| x.email == s.email).count() >= MAX_PER_EMAIL {
            if let Some(i) = subs.iter().position(|x| x.email == s.email) {
                subs.remove(i);
            }
        }
        if subs.len() >= MAX_TOTAL {
            return Err("too many devices have notifications on");
        }
        subs.push(s);
        self.save(&subs);
        Ok(())
    }

    pub fn unsubscribe(&self, email: &str, endpoint: &str) {
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|s| !(s.email == email && s.endpoint == endpoint));
        self.save(&subs);
    }

    /// A device signed out or its passkey was removed.
    pub fn forget_device(&self, cred: &str) {
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|s| s.cred.as_deref() != Some(cred));
        self.save(&subs);
    }

    /// Send to every subscription `keep` accepts (still-allowed account,
    /// passkey still there); drop the others and the ones that expired.
    pub async fn send_all(&self, title: &str, body: &str, session: &str, keep: impl Fn(&Sub) -> bool) {
        let payload = serde_json::json!({"title": clean(title, 60), "body": clean(body, 120), "session": session}).to_string();
        let (subs, stale): (Vec<Sub>, Vec<Sub>) = self.subs.lock().unwrap().clone().into_iter().partition(|s| keep(s));
        let mut gone: Vec<String> = stale.into_iter().map(|s| s.endpoint).collect();
        for s in subs {
            let Some(builder) = s.builder() else { continue };
            let req = match builder.with_vapid(&self.key, &self.contact).build(payload.clone()) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("gridterm-remote: push not sent: {e}");
                    continue;
                }
            };
            let Ok(req) = reqwest::Request::try_from(req) else { continue };
            match self.http.execute(req).await {
                Ok(r) if r.status().as_u16() == 404 || r.status().as_u16() == 410 => gone.push(s.endpoint.clone()),
                Ok(r) if !r.status().is_success() => eprintln!("gridterm-remote: push failed: {}", r.status()),
                Err(e) => eprintln!("gridterm-remote: push failed: {e}"),
                _ => {}
            }
        }
        if !gone.is_empty() {
            let mut subs = self.subs.lock().unwrap();
            subs.retain(|s| !gone.contains(&s.endpoint));
            self.save(&subs);
        }
    }
}

/// Watch for panes that start needing attention and notify the phone,
/// unless that pane is already open remotely.
pub async fn watch(state: std::sync::Arc<crate::web::AppState>) {
    let mut before: HashMap<String, bool> = HashMap::new();
    let mut first = true;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let Some(push) = state.push.as_ref() else { return };
        let mut now: HashMap<String, bool> = HashMap::new();
        for t in crate::panes::tabs() {
            let Some(s) = t.get("session").and_then(|s| s.as_str()) else { continue };
            let att = t.get("attention").and_then(|a| a.as_bool()).unwrap_or(false);
            // A session listed twice (two windows) is announced once.
            if now.contains_key(s) {
                continue;
            }
            now.insert(s.to_string(), att);
            if att && !first && !before.get(s).copied().unwrap_or(false) && !state.viewers.watching(s) {
                let cwd = t.get("cwd").and_then(|c| c.as_str()).unwrap_or("");
                // The command's name only: a title is set by terminal
                // output, which must not be able to write notifications.
                let what = t.get("command").and_then(|c| c.as_str()).unwrap_or("shell");
                let keep = |sub: &Sub| {
                    state.cfg.allowed_emails.contains(&sub.email) && sub.cred.as_deref().is_none_or(|c| state.auth.cred_valid(c))
                };
                push.send_all("A pane needs you", &format!("{cwd} ▸ {what}"), s, keep).await;
            }
        }
        before = now;
        first = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{allowed_endpoint, clean};

    #[test]
    fn cleaned() {
        assert_eq!(clean("a\x1b[31mb\nc", 60), "a [31mb c");
        assert_eq!(clean(&"x".repeat(200), 10).chars().count(), 10);
    }

    #[test]
    fn endpoints() {
        assert!(allowed_endpoint("https://fcm.googleapis.com/fcm/send/abc"));
        assert!(allowed_endpoint("https://web.push.apple.com/QWER"));
        assert!(allowed_endpoint("https://wns2-par02p.notify.windows.com/w/?token=x"));
        assert!(!allowed_endpoint("http://fcm.googleapis.com/x"));
        assert!(!allowed_endpoint("https://127.0.0.1/x"));
        assert!(!allowed_endpoint("https://evil.com/fcm.googleapis.com"));
        assert!(!allowed_endpoint("https://fcm.googleapis.com.evil.com/x"));
        assert!(!allowed_endpoint("https://fcm.googleapis.com:8443/x"));
    }
}
