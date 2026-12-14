//! Cloudflare Access: every request must carry a valid Access token for one
//! of the allowed accounts. The server checks it itself, so a mistake in the
//! tunnel or Access setup (or another program on this PC reaching the port)
//! still cannot get in.

use crate::config::Config;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

#[derive(Deserialize)]
struct Claims {
    email: Option<String>,
    exp: u64,
}

struct Keys {
    by_kid: HashMap<String, DecodingKey>,
    fetched: Option<Instant>,
    tried: Option<Instant>,
}

pub struct Access {
    certs_url: String,
    validation: Validation,
    allowed: Vec<String>,
    keys: RwLock<Keys>,
    http: reqwest::Client,
}

const REFRESH: Duration = Duration::from_secs(3600);
const MIN_RETRY: Duration = Duration::from_secs(30);

impl Access {
    pub fn new(cfg: &Config) -> Access {
        let mut v = Validation::new(Algorithm::RS256);
        v.set_audience(&cfg.aud);
        v.set_issuer(&[&cfg.issuer]);
        v.set_required_spec_claims(&["exp", "aud", "iss"]);
        v.validate_nbf = true;
        v.leeway = 30;
        Access {
            certs_url: cfg.certs_url.clone(),
            validation: v,
            allowed: cfg.allowed_emails.clone(),
            keys: RwLock::new(Keys { by_kid: HashMap::new(), fetched: None, tried: None }),
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build().expect("http client"),
        }
    }

    async fn refresh(&self, force: bool) {
        {
            let k = self.keys.read().await;
            let stale = k.fetched.is_none_or(|t| t.elapsed() > REFRESH);
            let may_retry = k.tried.is_none_or(|t| t.elapsed() > MIN_RETRY);
            if !(stale || force) || !may_retry {
                return;
            }
        }
        {
            // Claim this attempt, then fetch without holding the lock, so
            // requests are never held up by a slow or failing fetch.
            let mut k = self.keys.write().await;
            if k.tried.is_some_and(|t| t.elapsed() <= MIN_RETRY) {
                return;
            }
            k.tried = Some(Instant::now());
        }
        let set: Option<JwkSet> = match self.http.get(&self.certs_url).send().await {
            Ok(r) if r.status().is_success() => r.json().await.ok(),
            _ => None,
        };
        let Some(set) = set else {
            eprintln!("gridterm-remote: cannot fetch Access signing keys from {}", self.certs_url);
            return;
        };
        let mut by_kid = HashMap::new();
        for jwk in &set.keys {
            if let (Some(kid), Ok(key)) = (jwk.common.key_id.clone(), DecodingKey::from_jwk(jwk)) {
                by_kid.insert(kid, key);
            }
        }
        if !by_kid.is_empty() {
            let mut k = self.keys.write().await;
            k.by_kid = by_kid;
            k.fetched = Some(Instant::now());
        }
    }

    /// The signed-in account's email and the token's expiry (Unix seconds),
    /// if the token is valid and the account allowed.
    pub async fn verify(&self, token: &str) -> Result<(String, u64), &'static str> {
        if token.is_empty() || token.len() > 8192 {
            return Err("no Access token");
        }
        let header = decode_header(token).map_err(|_| "bad Access token")?;
        if header.alg != Algorithm::RS256 {
            return Err("bad Access token algorithm");
        }
        let kid = header.kid.ok_or("Access token without key id")?;
        self.refresh(false).await;
        let mut key = self.keys.read().await.by_kid.get(&kid).cloned();
        if key.is_none() {
            // Cloudflare rotates its keys; fetch again once.
            self.refresh(true).await;
            key = self.keys.read().await.by_kid.get(&kid).cloned();
        }
        let key = key.ok_or("unknown Access signing key")?;
        let data = decode::<Claims>(token, &key, &self.validation).map_err(|_| "invalid Access token")?;
        let email = data.claims.email.ok_or("Access token without email")?.to_ascii_lowercase();
        if !self.allowed.iter().any(|a| a == &email) {
            return Err("account not allowed");
        }
        Ok((email, data.claims.exp))
    }
}
