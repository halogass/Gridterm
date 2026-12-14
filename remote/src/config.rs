//! `~/.config/gridterm/remote.toml`

use serde::Deserialize;
use std::net::SocketAddr;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default = "default_listen")]
    listen: String,
    public_url: String,
    allowed_emails: Vec<String>,
    access: RawAccess,
    #[serde(default)]
    security: RawSecurity,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAccess {
    team_domain: String,
    aud: OneOrMany,
    /// Only for testing: fetch signing keys from here instead of Cloudflare.
    certs_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSecurity {
    session_hours: Option<f64>,
    idle_minutes: Option<f64>,
    lock_minutes: Option<f64>,
    push: Option<bool>,
}

fn default_listen() -> String {
    "127.0.0.1:7681".into()
}

pub struct Config {
    pub listen: SocketAddr,
    /// `https://term.example.com` (no trailing slash).
    pub public_origin: String,
    pub public_host: String,
    pub secure: bool,
    pub allowed_emails: Vec<String>,
    pub team_domain: String,
    pub aud: Vec<String>,
    pub certs_url: String,
    pub issuer: String,
    pub session_secs: u64,
    pub idle_secs: u64,
    pub lock_secs: u64,
    pub push: bool,
}

pub const EXAMPLE: &str = r#"# gridterm-remote: remote access to gridterm's terminals.
# Put this in ~/.config/gridterm/remote.toml. See docs/remote.md.

# Only a loopback address is accepted: cloudflared connects to it.
listen = "127.0.0.1:7681"

# The address you open on your phone (the Cloudflare Access application).
public_url = "https://term.example.com"

# Accounts allowed in. Cloudflare Access must allow the same ones.
allowed_emails = ["me@example.com"]

[access]
# Your Cloudflare Zero Trust team domain.
team_domain = "myteam.cloudflareaccess.com"
# "Application Audience (AUD) Tag" of the Access application.
aud = "0123456789abcdef..."

[security]
# session_hours = 12    # passkey sign-in lasts at most this long (max 24)
# idle_minutes = 30     # ...or ends after this long without use (max 60)
# lock_minutes = 5      # ...or after this long in the background (2 to 60)
# push = true           # phone notifications when a pane needs you
"#;

impl Config {
    pub fn load(path: &std::path::Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}\nExample config:\n\n{EXAMPLE}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| e.to_string())?;
        let listen: SocketAddr = raw.listen.parse().map_err(|_| format!("listen: not an address: {}", raw.listen))?;
        if !listen.ip().is_loopback() {
            return Err("listen must be a loopback address (127.0.0.1 or ::1); cloudflared connects to it".into());
        }
        let url = url::Url::parse(&raw.public_url).map_err(|e| format!("public_url: {e}"))?;
        let host = url.host_str().ok_or("public_url: no host")?.to_ascii_lowercase();
        let local = host == "localhost" || host == "127.0.0.1";
        let secure = url.scheme() == "https";
        if !secure && !(local && url.scheme() == "http") {
            return Err("public_url must start with https:// (http:// only for localhost testing)".into());
        }
        if url.path() != "/" || url.query().is_some() {
            return Err("public_url must be just the origin, e.g. https://term.example.com".into());
        }
        let public_origin = url.origin().ascii_serialization();
        let public_host = match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        let allowed_emails: Vec<String> =
            raw.allowed_emails.iter().map(|e| e.trim().to_ascii_lowercase()).filter(|e| e.contains('@')).collect();
        if allowed_emails.is_empty() {
            return Err("allowed_emails: give at least one email address".into());
        }
        let aud = match raw.access.aud {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        };
        let aud: Vec<String> = aud.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if aud.is_empty() {
            return Err("access.aud: give the Access application's AUD tag".into());
        }
        let team = raw.access.team_domain.trim().trim_start_matches("https://").trim_end_matches('/').to_ascii_lowercase();
        if team.is_empty() || team.contains('/') {
            return Err("access.team_domain: e.g. myteam.cloudflareaccess.com".into());
        }
        if raw.access.certs_url.is_none() && !team.ends_with(".cloudflareaccess.com") {
            return Err("access.team_domain must end with .cloudflareaccess.com".into());
        }
        let certs_url = raw.access.certs_url.unwrap_or_else(|| format!("https://{team}/cdn-cgi/access/certs"));
        let s = raw.security;
        let mins = |v: Option<f64>, d: f64, lo: f64, hi: f64| (v.unwrap_or(d).clamp(lo, hi) * 60.0) as u64;
        Ok(Config {
            listen,
            public_origin,
            public_host,
            secure,
            allowed_emails,
            issuer: format!("https://{team}"),
            team_domain: team,
            aud,
            certs_url,
            // Upper limits follow NIST SP 800-63B (AAL2): re-authenticate
            // at least every 24 hours, and after 1 hour of inactivity.
            session_secs: mins(s.session_hours.map(|h| h * 60.0), 12.0 * 60.0, 5.0, 24.0 * 60.0),
            idle_secs: mins(s.idle_minutes, 30.0, 1.0, 60.0),
            // At least 2 minutes: a visible page checks in every 30 s.
            lock_secs: mins(s.lock_minutes, 5.0, 2.0, 60.0),
            push: s.push.unwrap_or(true),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(extra: &str) -> Result<Config, String> {
        Config::parse(&format!(
            "public_url = \"https://Term.Example.com\"\nallowed_emails = [\"Me@Example.com\"]\n{extra}\n[access]\nteam_domain = \"t.cloudflareaccess.com\"\naud = \"abc\"\n"
        ))
    }

    #[test]
    fn parses_example_shape() {
        let c = cfg("").unwrap();
        assert_eq!(c.public_origin, "https://term.example.com");
        assert_eq!(c.public_host, "term.example.com");
        assert_eq!(c.allowed_emails, vec!["me@example.com"]);
        assert_eq!(c.certs_url, "https://t.cloudflareaccess.com/cdn-cgi/access/certs");
        assert_eq!(c.issuer, "https://t.cloudflareaccess.com");
        assert_eq!(c.idle_secs, 1800);
        assert!(Config::parse(EXAMPLE).is_ok());
    }

    #[test]
    fn refuses_unsafe_settings() {
        assert!(cfg("listen = \"0.0.0.0:7681\"").is_err());
        assert!(Config::parse("public_url = \"http://term.example.com\"\nallowed_emails=[\"a@b\"]\n[access]\nteam_domain=\"t.cloudflareaccess.com\"\naud=\"x\"").is_err());
        assert!(Config::parse("public_url = \"https://x.com\"\nallowed_emails=[]\n[access]\nteam_domain=\"t.cloudflareaccess.com\"\naud=\"x\"").is_err());
        assert!(Config::parse("public_url = \"https://x.com\"\nallowed_emails=[\"a@b\"]\n[access]\nteam_domain=\"evil.com\"\naud=\"x\"").is_err());
        assert!(cfg("bogus = 1").is_err());
    }
}
