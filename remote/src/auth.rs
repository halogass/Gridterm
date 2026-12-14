//! Second factor: passkeys (Face ID, fingerprint, security key), sign-in
//! sessions and the one-time code that lets a new device add its passkey.
//!
//! passkeys.json is the only copy of the passkeys. The server and the
//! command line (`revoke`) both change it under an flock, and the server
//! checks it (by modification time) on every request, so removing a device
//! ends its sign-ins at once.

use crate::config::Config;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use webauthn_rs::prelude::*;

/// How a request uses the session (decides which timers it refreshes).
#[derive(Clone, Copy, PartialEq)]
pub enum Use {
    /// Only check it (background checks).
    Peek,
    /// The page is open and visible (polls, keep-alive pings).
    Seen,
    /// The person did something (typed, tapped, changed something).
    Active,
}

pub struct Session {
    pub email: String,
    pub csrf: String,
    /// Passkey this session signed in with (None: test builds only).
    pub cred: Option<String>,
    created: u64,
    last_active: u64,
    last_seen: u64,
}

/// What a valid session gives a request.
#[derive(Clone)]
pub struct SessionInfo {
    pub csrf: String,
    pub cred: Option<String>,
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
    /// Account the code is for.
    #[serde(default)]
    email: Option<String>,
}

pub struct Auth {
    webauthn: Webauthn,
    sessions: Mutex<HashMap<String, Session>>,
    ceremonies: Mutex<HashMap<String, (Instant, Ceremony)>>,
    /// Credential ids in passkeys.json, re-read when the file changes.
    keys: Mutex<(Option<SystemTime>, HashSet<String>)>,
    session_secs: u64,
    idle_secs: u64,
    lock_secs: u64,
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

/// Exclusive lock on the passkey store, shared with the command line.
struct StoreLock(std::fs::File);

impl StoreLock {
    fn take() -> Result<StoreLock, String> {
        let dir = util::data_dir();
        util::ensure_private_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("passkeys.lock"))
            .map_err(|e| format!("passkeys.lock: {e}"))?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err("cannot lock passkeys.json".into());
        }
        Ok(StoreLock(f))
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// The store; empty if there is none yet. An unreadable or damaged file is
/// an error, never "no passkeys": writing then would wipe every key.
fn load_store() -> Result<Store, String> {
    match std::fs::read(store_path()) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{} is damaged ({e}); fix or move it", store_path().display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(format!("cannot read {}: {e}", store_path().display())),
    }
}

fn save_store(s: &Store) -> Result<(), String> {
    let b = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
    util::write_private(&store_path(), &b).map_err(|e| format!("cannot save passkeys: {e}"))
}

/// Load, change and save the store under the lock.
fn change_store<R>(f: impl FnOnce(&mut Store) -> Result<R, String>) -> Result<R, String> {
    let _lock = StoreLock::take()?;
    let mut s = load_store()?;
    let r = f(&mut s)?;
    save_store(&s)?;
    Ok(r)
}

fn read_store() -> Result<Store, String> {
    let _lock = StoreLock::take()?;
    load_store()
}

fn normalise_code(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Create a one-time code (valid `minutes`) that lets one new device of
/// `email` add a passkey. Run on the PC: `gridterm-remote enrol`.
pub fn new_enrol_code(minutes: u64, email: &str) -> std::io::Result<String> {
    let raw = util::random_bytes::<10>();
    let code: String = raw.iter().map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char).collect();
    let e = Enrol {
        hash: util::sha256_hex(code.as_bytes()),
        expires: util::now_secs() + minutes * 60,
        tries: 0,
        email: Some(email.to_string()),
    };
    util::write_private(&enrol_path(), &serde_json::to_vec(&e).unwrap_or_default())?;
    Ok(format!("{}-{}", &code[..5], &code[5..]))
}

/// Check the enrolment code and use it up: one code adds one device of the
/// account it was made for. Wrong guesses count against it.
fn take_enrol_code(code: &str, email: &str) -> Result<(), &'static str> {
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
    if e.email.as_deref().is_some_and(|m| m != email) {
        // Right code, wrong account: keep it for the right one.
        return Err("this code was made for another account");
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

pub fn list_keys() -> Result<Vec<StoredKey>, String> {
    Ok(read_store()?.keys)
}

/// Remove a passkey by its position in `list_keys` (1-based).
pub fn revoke_key(n: usize) -> Result<Option<StoredKey>, String> {
    change_store(|s| Ok((n >= 1 && n <= s.keys.len()).then(|| s.keys.remove(n - 1))))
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
        // Refuse to start on a damaged store rather than treat it as empty.
        read_store()?;
        Ok(Auth {
            webauthn,
            sessions: Mutex::new(HashMap::new()),
            ceremonies: Mutex::new(HashMap::new()),
            keys: Mutex::new((None, HashSet::new())),
            session_secs: cfg.session_secs,
            idle_secs: cfg.idle_secs,
            lock_secs: cfg.lock_secs,
        })
    }

    pub fn has_passkey(&self, email: &str) -> bool {
        read_store().is_ok_and(|s| s.keys.iter().any(|k| k.email == email))
    }

    /// The passkey `cred` is still in passkeys.json.
    pub fn cred_valid(&self, cred: &str) -> bool {
        self.key_exists(cred)
    }

    fn key_exists(&self, cred: &str) -> bool {
        let mtime = std::fs::metadata(store_path()).and_then(|m| m.modified()).ok();
        let mut k = self.keys.lock().unwrap();
        if k.0.is_none() || k.0 != mtime {
            match read_store() {
                Ok(s) => *k = (mtime, s.keys.into_iter().map(|x| x.id).collect()),
                // Unreadable: no key counts (fail closed); retry next time.
                Err(_) => *k = (None, HashSet::new()),
            }
        }
        k.1.contains(cred)
    }

    fn live(&self, s: &Session, now: u64) -> bool {
        now.saturating_sub(s.created) < self.session_secs
            && now.saturating_sub(s.last_active) < self.idle_secs
            // A visible page is seen every 30 s; longer means it was in the
            // background (or the phone was off): it must unlock again.
            && now.saturating_sub(s.last_seen) < self.lock_secs
            && s.cred.as_deref().is_none_or(|c| self.key_exists(c))
    }

    /// A signed-in session for `email`, refreshing the timers `how` says.
    /// Wall-clock time, so a suspended PC does not stretch sessions.
    pub fn session(&self, token: &str, email: &str, how: Use) -> Option<SessionInfo> {
        if token.is_empty() {
            return None;
        }
        let now = util::now_secs();
        let mut map = self.sessions.lock().unwrap();
        let s = map.get(token)?;
        // Another account presenting this cookie gets nothing, and cannot
        // end the owner's session either.
        if s.email != email {
            return None;
        }
        if !self.live(s, now) {
            map.remove(token);
            return None;
        }
        let s = map.get_mut(token)?;
        if how != Use::Peek {
            s.last_seen = now;
        }
        if how == Use::Active {
            s.last_active = now;
        }
        Some(SessionInfo { csrf: s.csrf.clone(), cred: s.cred.clone() })
    }

    pub fn end_session(&self, token: &str) {
        self.sessions.lock().unwrap().remove(token);
    }

    fn new_session(&self, email: &str, cred: Option<String>) -> String {
        let token = util::token();
        let now = util::now_secs();
        let mut map = self.sessions.lock().unwrap();
        map.retain(|_, s| self.live(s, now));
        map.insert(
            token.clone(),
            Session { email: email.to_string(), csrf: util::token(), cred, created: now, last_active: now, last_seen: now },
        );
        token
    }

    /// Only in test builds (`--features test-login`): skips the passkey.
    #[cfg(feature = "test-login")]
    pub fn test_session(&self, email: &str) -> String {
        self.new_session(email, None)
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
        take_enrol_code(code, email)?;
        let (uid, exclude) = change_store(|st| {
            let uid = *st.users.entry(email.to_string()).or_insert_with(Uuid::new_v4);
            let exclude: Vec<CredentialID> =
                st.keys.iter().filter(|k| k.email == email).map(|k| k.passkey.cred_id().clone()).collect();
            Ok((uid, exclude))
        })?;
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
        let id = util::hex(passkey.cred_id().as_ref());
        change_store(|st| {
            st.keys.push(StoredKey {
                id: id.clone(),
                email: email.to_string(),
                label: if label.is_empty() { "device".into() } else { label },
                created: now,
                last_used: now,
                passkey,
            });
            Ok(())
        })?;
        Ok(self.new_session(email, Some(id)))
    }

    pub fn login_start(&self, email: &str) -> Result<(String, RequestChallengeResponse), String> {
        let keys: Vec<Passkey> = read_store()?.keys.iter().filter(|k| k.email == email).map(|k| k.passkey.clone()).collect();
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
        // Read the file again under the lock: the key may have been revoked
        // since login_start, and must not be written back.
        let id = change_store(|st| {
            let Some(k) = st.keys.iter_mut().find(|k| k.email == email && k.passkey.cred_id() == res.cred_id()) else {
                return Err("this passkey was removed".into());
            };
            k.passkey.update_credential(&res);
            k.last_used = util::now_secs();
            Ok(k.id.clone())
        })?;
        Ok(self.new_session(email, Some(id)))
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
