//! gridterm-remote: open gridterm's terminals from a phone or laptop browser,
//! through a Cloudflare Tunnel, behind Cloudflare Access and a passkey.

mod access;
mod audit;
mod auth;
mod config;
mod panes;
mod push;
mod term;
mod util;
mod web;

use std::sync::Arc;

const HELP: &str = "gridterm-remote: open gridterm's terminals in a browser (see docs/remote.md)

Usage:
  gridterm-remote [serve]          run the web server (normally a systemd user service)
  gridterm-remote enrol [EMAIL] [MINUTES]
                                   make a one-time code to add a phone or laptop for EMAIL
                                   (needed when several emails are allowed; default 10 min)
  gridterm-remote passkeys         list the devices that can sign in
  gridterm-remote revoke N         remove device N from that list
  gridterm-remote check            check the config and Cloudflare's signing keys
  gridterm-remote example-config   print an example ~/.config/gridterm/remote.toml

Options:
  --config PATH    config file (default ~/.config/gridterm/remote.toml)
";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut config_path = util::config_path();
    if let Some(i) = args.iter().position(|a| a == "--config") {
        if i + 1 < args.len() {
            config_path = args[i + 1].clone().into();
            args.drain(i..=i + 1);
        }
    }
    let cmd = args.first().map(String::as_str).unwrap_or("serve");
    let code = match cmd {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            0
        }
        "-V" | "--version" => {
            println!("gridterm-remote {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "example-config" => {
            print!("{}", config::EXAMPLE);
            0
        }
        "enrol" | "enroll" => {
            let minutes = args[1..].iter().find_map(|m| m.parse().ok()).unwrap_or(10u64).clamp(1, 60);
            let allowed = match config::Config::load(&config_path) {
                Ok(c) => c.allowed_emails,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            let email = match args[1..].iter().find(|a| a.contains('@')) {
                Some(e) => e.to_ascii_lowercase(),
                None if allowed.len() == 1 => allowed[0].clone(),
                None => {
                    eprintln!("gridterm-remote: say which account the code is for: gridterm-remote enrol EMAIL");
                    std::process::exit(2);
                }
            };
            if !allowed.contains(&email) {
                eprintln!("gridterm-remote: {email} is not in allowed_emails");
                std::process::exit(2);
            }
            match auth::new_enrol_code(minutes, &email) {
                Ok(code) => {
                    println!("One-time code: {code}");
                    println!("For {email}. Valid for {minutes} minutes, for one device. Open the remote page on the new device,");
                    println!("sign in with Cloudflare, tap \"Add this device\" and enter the code.");
                    audit::log(&email, "local", "enrolment code created");
                    0
                }
                Err(e) => {
                    eprintln!("gridterm-remote: {e}");
                    1
                }
            }
        }
        "passkeys" => {
            let keys = match auth::list_keys() {
                Ok(k) => k,
                Err(e) => {
                    eprintln!("gridterm-remote: {e}");
                    std::process::exit(1);
                }
            };
            if keys.is_empty() {
                println!("No devices yet. Add one with: gridterm-remote enrol");
            }
            for (i, k) in keys.iter().enumerate() {
                println!(
                    "{:>2}. {}  {}  added {}  last used {}",
                    i + 1,
                    k.email,
                    k.label,
                    util::fmt_utc(k.created),
                    util::fmt_utc(k.last_used)
                );
            }
            0
        }
        "revoke" => match args.get(1).and_then(|n| n.parse::<usize>().ok()).map(auth::revoke_key) {
            Some(Ok(Some(k))) => {
                println!("Removed {} ({}). Its open sessions have ended.", k.label, k.email);
                audit::log(&k.email, "local", &format!("passkey removed ({})", k.label));
                0
            }
            Some(Err(e)) => {
                eprintln!("gridterm-remote: {e}");
                1
            }
            _ => {
                eprintln!("gridterm-remote: give a number from `gridterm-remote passkeys`");
                1
            }
        },
        "check" => check(&config_path),
        "serve" => serve(&config_path),
        other => {
            eprintln!("gridterm-remote: unknown command \"{other}\"\n\n{HELP}");
            2
        }
    };
    std::process::exit(code);
}

fn check(path: &std::path::Path) -> i32 {
    let cfg = match config::Config::load(path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    println!("Config OK: {} -> {} (Access team {})", cfg.public_origin, cfg.listen, cfg.team_domain);
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let ok = rt.block_on(async {
        match reqwest::get(&cfg.certs_url).await {
            Ok(r) if r.status().is_success() => r.json::<jsonwebtoken::jwk::JwkSet>().await.map(|s| s.keys.len()).unwrap_or(0),
            _ => 0,
        }
    });
    if ok == 0 {
        eprintln!("Cannot read Cloudflare Access signing keys from {}", cfg.certs_url);
        return 1;
    }
    println!("Cloudflare Access signing keys: {ok} found");
    match tmux_check() {
        Ok(v) => println!("tmux: {v}"),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    }
    if let Err(e) = auth::list_keys() {
        eprintln!("{e}");
        return 1;
    }
    0
}

/// tmux 3.2 or newer (attach-session -f read-only,ignore-size).
fn tmux_check() -> Result<String, String> {
    let out = std::process::Command::new("tmux")
        .arg("-V")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|_| "tmux is not installed (sudo apt install tmux)".to_string())?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let num = v.split_whitespace().nth(1).unwrap_or("").trim_start_matches(|c: char| !c.is_ascii_digit());
    let mut it = num.split('.');
    let major: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let minor: u32 = it.next().unwrap_or("0").chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0);
    if (major, minor) < (3, 2) {
        return Err(format!("{v} is too old; gridterm-remote needs tmux 3.2 or newer"));
    }
    Ok(v)
}

fn serve(path: &std::path::Path) -> i32 {
    let cfg = match config::Config::load(path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let auth = match auth::Auth::new(&cfg) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("gridterm-remote: {e}");
            return 1;
        }
    };
    if let Err(e) = tmux_check() {
        eprintln!("gridterm-remote: {e}");
        return 1;
    }
    let listen = cfg.listen;
    let state = Arc::new(web::AppState {
        access: access::Access::new(&cfg),
        auth,
        viewers: panes::Viewers::new(),
        push: cfg.push.then(|| push::Push::load(&cfg.public_origin)),
        cfg,
    });
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(listen).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("gridterm-remote: cannot listen on {listen}: {e}");
                return 1;
            }
        };
        eprintln!("gridterm-remote {} listening on {listen} for {}", env!("CARGO_PKG_VERSION"), state.cfg.public_origin);
        audit::log("-", "local", "server started");
        if state.push.is_some() {
            tokio::spawn(push::watch(state.clone()));
        }
        let app = web::router(state.clone());
        let shutdown = async {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        };
        let r = axum::serve(listener, app).with_graceful_shutdown(shutdown).await;
        let _ = std::fs::remove_file(util::runtime_dir().join("viewers.json"));
        audit::log("-", "local", "server stopped");
        if let Err(e) = r {
            eprintln!("gridterm-remote: {e}");
            return 1;
        }
        0
    })
}
