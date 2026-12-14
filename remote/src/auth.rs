//! Second factor: passkeys (Face ID, fingerprint, security key), sign-in
//! sessions and the one-time code that lets a new device add its passkey.

use crate::config::Config;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use webauthn_rs::prelude::*;

pub struct Session {
    pub email: String,
    pub csrf: String,
    created: Instant,
    last: Instant,
}

enum Ceremony {
    Register { email: String, state: PasskeyRegistration },
    Login { email: String, state: PasskeyAuthentication },
}

impl Ceremony {
    fn email(&self) -> &str {
        match self {
            Ceremony::Register { email, .. } | Ceremony::Login { email, .. } => email,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct StoredKey {
    pub id: String,
    pub email: String,
    pub label: String,
    pub created: u64,
    pub last_used: u64,
    pub passkey: Passkey,
}

#[derive(Serialize, Deserialize, Default)]
struct Store {
    users: HashMap<String, Uuid>,
    keys: Vec<StoredKey>,
}

#[derive(Serialize, Deserialize)]
struct Enrol {
    hash: String,
    expires: u64,
    tries: u32,
}

pub struct Auth {
    webauthn: Webauthn,
    sessions: Mutex<HashMap<String, Session>>,
    ceremonies: Mutex<HashMap<String, (Instant, Ceremony)>>,
    /// Serialises changes to passkeys.json (the file is the only copy, so
    /// `gridterm-remote revoke` takes effect at once).
    store: Mutex<()>,
    session_ttl: Duration,
    idle_ttl: Duration,
}

const CEREMONY_TTL: Duration = Duration::from_secs(300);
const MAX_ENROL_TRIES: u32 = 5;
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn store_path() -> std::path::PathBuf {
    util::data_dir().join("passkeys.json")
}

fn enrol_path() -> std::path::PathBuf {
    util::data_dir().join("enrol.json")
}

fn load_store() -> Store {
    std::fs::read(store_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_store(s: &Store) {
    if let Ok(b) = serde_json::to_vec_pretty(s) {
        if let Err(e) = util::write_private(&store_path(), &b) {
            eprintln!("gridterm-remote: cannot save passkeys: {e}");
        }
    }
}

fn normalise_code(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Create a one-time code (valid `minutes`) that lets one new device add a
/// passkey. Run on the PC: `gridterm-remote enrol`.
pub fn new_enrol_code(minutes: u64) -> std::io::Result<String> {
    let raw = util::random_bytes::<10>();
    let code: String = raw.iter().map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char).collect();
    let e = Enrol { hash: util::sha256_hex(code.as_bytes()), expires: util::now_secs() + minutes * 60, tries: 0 };
    util::write_private(&enrol_path(), &serde_json::to_vec(&e).unwrap_or_default())?;
    Ok(format!("{}-{}", &code[..5], &code[5..]))
}

/// Check the enrolment code and use it up: one code adds one device.
/// Wrong guesses count against it (at most MAX_ENROL_TRIES).
fn take_enrol_code(code: &str) -> Result<(), &'static str> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = enrol_path();
    let mut e: Enrol =
        std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("no enrolment code is open; run `gridterm-remote enrol` on the PC")?;
    if util::now_secs() > e.expires || e.tries >= MAX_ENROL_TRIES {
        let _ = std::fs::remove_file(&path);
        return Err("the enrolment code has expired; make a new one");
    }
    let ok = util::ct_eq(util::sha256_hex(normalise_code(code).as_bytes()).as_bytes(), e.hash.as_bytes());
    if !ok {
        e.tries += 1;
        if e.tries >= MAX_ENROL_TRIES {
            let _ = std::fs::remove_file(&path);
        } else {
            let _ = util::write_private(&path, &serde_json::to_vec(&e).unwrap_or_default());
        }
        return Err("wrong code");
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

pub fn enrol_open() -> bool {
    std::fs::read(enrol_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<Enrol>(&b).ok())
        .is_some_and(|e| util::now_secs() <= e.expires && e.tries < MAX_ENROL_TRIES)
}

pub fn list_keys() -> Vec<StoredKey> {
    load_store().keys
}

/// Remove a passkey by its position in `list_keys` (1-based).
pub fn revoke_key(n: usize) -> Option<StoredKey> {
    let mut s = load_store();
    if n == 0 || n > s.keys.len() {
        return None;
    }
    let k = s.keys.remove(n - 1);
    save_store(&s);
    Some(k)
}

impl Auth {
    pub fn new(cfg: &Config) -> Result<Auth, String> {
        let origin = Url::parse(&cfg.public_origin).map_err(|e| e.to_string())?;
        let rp_id = origin.host_str().ok_or("public_url has no host")?.to_string();
        let webauthn = WebauthnBuilder::new(&rp_id, &origin)
            .map_err(|e| format!("passkeys: {e}"))?
            .rp_name("gridterm")
            .build()
            .map_err(|e| format!("passkeys: {e}"))?;
        Ok(Auth {
            webauthn,
            sessions: Mutex::new(HashMap::new()),
            ceremonies: Mutex::new(HashMap::new()),
            store: Mutex::new(()),
            session_ttl: Duration::from_secs(cfg.session_secs),
            idle_ttl: Duration::from_secs(cfg.idle_secs),
        })
    }

    pub fn has_passkey(&self, email: &str) -> bool {
        let _lock = self.store.lock().unwrap();
        load_store().keys.iter().any(|k| k.email == email)
    }

    /// A signed-in session for `email`; refreshes its idle timer.
    pub fn session(&self, token: &str, email: &str, touch: bool) -> Option<(String, String)> {
        let mut map = self.sessions.lock().unwrap();
        let s = map.get(token)?;
        let (live, same) = (s.created.elapsed() < self.session_ttl && s.last.elapsed() < self.idle_ttl, s.email == email);
        if !live {
            map.remove(token);
            return None;
        }
        // Another account presenting this cookie gets nothing, and cannot
        // end the owner's session either.
        if !same {
            return None;
        }
        let s = map.get_mut(token)?;
        if touch {
            s.last = Instant::now();
        }
        Some((s.email.clone(), s.csrf.clone()))
    }

    pub fn end_session(&self, token: &str) {
        self.sessions.lock().unwrap().remove(token);
    }

    fn new_session(&self, email: &str) -> String {
        let token = util::token();
        let now = Instant::now();
        let mut map = self.sessions.lock().unwrap();
        map.retain(|_, s| s.created.elapsed() < self.session_ttl && s.last.elapsed() < self.idle_ttl);
        map.insert(token.clone(), Session { email: email.to_string(), csrf: util::token(), created: now, last: now });
        token
    }

    /// Only in test builds (`--features test-login`): skips the passkey.
    #[cfg(feature = "test-login")]
    pub fn test_session(&self, email: &str) -> String {
        self.new_session(email)
    }

    /// Pending sign-ins are capped (per account and in all) so a flood of
    /// "start" requests cannot use up memory; the oldest give way.
    fn put_ceremony(&self, c: Ceremony) -> String {
        const PER_EMAIL: usize = 8;
        const TOTAL: usize = 256;
        let id = util::token();
        let email = c.email().to_string();
        let mut m = self.ceremonies.lock().unwrap();
        m.retain(|_, (t, _)| t.elapsed() < CEREMONY_TTL);
        loop {
            let mine: Vec<(&String, &Instant)> = m.iter().filter(|(_, (_, c))| c.email() == email).map(|(k, (t, _))| (k, t)).collect();
            let over = if mine.len() >= PER_EMAIL {
                mine.iter().min_by_key(|(_, t)| **t).map(|(k, _)| (*k).clone())
            } else if m.len() >= TOTAL {
                m.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone())
            } else {
                None
            };
            match over {
                Some(k) => {
                    m.remove(&k);
                }
                None => break,
            }
        }
        m.insert(id.clone(), (Instant::now(), c));
        id
    }

    fn take_ceremony(&self, id: &str) -> Option<Ceremony> {
        let (t, c) = self.ceremonies.lock().unwrap().remove(id)?;
        (t.elapsed() < CEREMONY_TTL).then_some(c)
    }

    /// Step 1 of adding a device: needs the one-time code from the PC.
    pub fn register_start(&self, email: &str, code: &str) -> Result<(String, CreationChallengeResponse), String> {
        take_enrol_code(code)?;
        let (uid, exclude) = {
            let _lock = self.store.lock().unwrap();
            let mut st = load_store();
            let uid = *st.users.entry(email.to_string()).or_insert_with(Uuid::new_v4);
            let exclude: Vec<CredentialID> =
                st.keys.iter().filter(|k| k.email == email).map(|k| k.passkey.cred_id().clone()).collect();
            save_store(&st);
            (uid, exclude)
        };
        let (ccr, state) = self
            .webauthn
            .start_passkey_registration(uid, email, email, Some(exclude))
            .map_err(|e| format!("passkey: {e}"))?;
        Ok((self.put_ceremony(Ceremony::Register { email: email.to_string(), state }), ccr))
    }

    /// Step 2: store the new passkey and sign in.
    pub fn register_finish(&self, email: &str, ceremony: &str, cred: &RegisterPublicKeyCredential, label: &str) -> Result<String, String> {
        let Some(Ceremony::Register { email: e, state }) = self.take_ceremony(ceremony) else {
            return Err("this sign-up attempt expired; start again".into());
        };
        if e != email {
            return Err("account changed during sign-up".into());
        }
        let passkey = self.webauthn.finish_passkey_registration(cred, &state).map_err(|e| format!("passkey not accepted: {e}"))?;
        let label: String = label.chars().filter(|c| !c.is_control()).take(60).collect();
        let now = util::now_secs();
        {
            let _lock = self.store.lock().unwrap();
            let mut st = load_store();
            st.keys.push(StoredKey {
                id: util::hex(passkey.cred_id().as_ref()),
                email: email.to_string(),
                label: if label.is_empty() { "device".into() } else { label },
                created: now,
                last_used: now,
                passkey,
            });
            save_store(&st);
        }
        Ok(self.new_session(email))
    }

    pub fn login_start(&self, email: &str) -> Result<(String, RequestChallengeResponse), String> {
        let keys: Vec<Passkey> = {
            let _lock = self.store.lock().unwrap();
            load_store().keys.iter().filter(|k| k.email == email).map(|k| k.passkey.clone()).collect()
        };
        if keys.is_empty() {
            return Err("no passkey for this account yet".into());
        }
        let (rcr, state) = self.webauthn.start_passkey_authentication(&keys).map_err(|e| format!("passkey: {e}"))?;
        Ok((self.put_ceremony(Ceremony::Login { email: email.to_string(), state }), rcr))
    }

    pub fn login_finish(&self, email: &str, ceremony: &str, cred: &PublicKeyCredential) -> Result<String, String> {
        let Some(Ceremony::Login { email: e, state }) = self.take_ceremony(ceremony) else {
            return Err("this sign-in attempt expired; try again".into());
        };
        if e != email {
            return Err("account changed during sign-in".into());
        }
        let res = self.webauthn.finish_passkey_authentication(cred, &state).map_err(|e| format!("passkey not accepted: {e}"))?;
        if !res.user_verified() {
            return Err("the passkey did not verify you (PIN, face or fingerprint)".into());
        }
        {
            // Read the file again: the key may have been revoked since
            // login_start, and must not be written back.
            let _lock = self.store.lock().unwrap();
            let mut st = load_store();
            let Some(k) = st.keys.iter_mut().find(|k| k.email == email && k.passkey.cred_id() == res.cred_id()) else {
                return Err("this passkey was removed".into());
            };
            k.passkey.update_credential(&res);
            k.last_used = util::now_secs();
            save_store(&st);
        }
        Ok(self.new_session(email))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_normalise() {
        assert_eq!(normalise_code(" abcde-fgh23 "), "ABCDEFGH23");
    }
}
