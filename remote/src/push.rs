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

#[derive(Serialize, Deserialize, Clone)]
struct Sub {
    email: String,
    sub: serde_json::Value,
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

    pub fn subscribe(&self, email: &str, sub: serde_json::Value) -> Result<(), &'static str> {
        let endpoint = sub.get("endpoint").and_then(|e| e.as_str()).ok_or("no endpoint")?.to_string();
        if !allowed_endpoint(&endpoint) {
            return Err("unknown push service");
        }
        serde_json::from_value::<WebPushBuilder>(sub.clone()).map_err(|_| "bad subscription")?;
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|s| s.sub.get("endpoint").and_then(|e| e.as_str()) != Some(endpoint.as_str()));
        subs.push(Sub { email: email.to_string(), sub });
        if subs.len() > 50 {
            subs.remove(0);
        }
        self.save(&subs);
        Ok(())
    }

    pub fn unsubscribe(&self, endpoint: &str) {
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|s| s.sub.get("endpoint").and_then(|e| e.as_str()) != Some(endpoint));
        self.save(&subs);
    }

    pub async fn send_all(&self, title: &str, body: &str, session: &str) {
        let payload = serde_json::json!({"title": title, "body": body, "session": session}).to_string();
        let subs = self.subs.lock().unwrap().clone();
        let mut gone = Vec::new();
        for s in subs {
            let Ok(builder) = serde_json::from_value::<WebPushBuilder>(s.sub.clone()) else { continue };
            let Ok(req) = builder.with_vapid(&self.key, &self.contact).build(payload.clone()) else { continue };
            let Ok(req) = reqwest::Request::try_from(req) else { continue };
            match self.http.execute(req).await {
                Ok(r) if r.status().as_u16() == 404 || r.status().as_u16() == 410 => {
                    if let Some(e) = s.sub.get("endpoint").and_then(|e| e.as_str()) {
                        gone.push(e.to_string());
                    }
                }
                Ok(r) if !r.status().is_success() => eprintln!("gridterm-remote: push failed: {}", r.status()),
                Err(e) => eprintln!("gridterm-remote: push failed: {e}"),
                _ => {}
            }
        }
        for e in gone {
            self.unsubscribe(&e);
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
        let mut now = HashMap::new();
        for t in crate::panes::tabs() {
            let Some(s) = t.get("session").and_then(|s| s.as_str()) else { continue };
            let att = t.get("attention").and_then(|a| a.as_bool()).unwrap_or(false);
            now.insert(s.to_string(), att);
            if att && !first && !before.get(s).copied().unwrap_or(false) && !state.viewers.watching(s) {
                let cwd = t.get("cwd").and_then(|c| c.as_str()).unwrap_or("");
                let what = t
                    .get("command")
                    .and_then(|c| c.as_str())
                    .or_else(|| t.get("title").and_then(|c| c.as_str()))
                    .unwrap_or("shell");
                push.send_all("A pane needs you", &format!("{cwd} ▸ {what}"), s).await;
            }
        }
        before = now;
        first = false;
    }
}

#[cfg(test)]
mod tests {
    use super::allowed_endpoint;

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
