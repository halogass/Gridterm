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
  gridterm-remote enrol [MINUTES]  make a one-time code to add a phone or laptop (default 10 min)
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
            let minutes = args.get(1).and_then(|m| m.parse().ok()).unwrap_or(10u64).clamp(1, 60);
            match auth::new_enrol_code(minutes) {
                Ok(code) => {
                    println!("One-time code: {code}");
                    println!("Valid for {minutes} minutes, for one device. Open the remote page on the new device,");
                    println!("sign in with Cloudflare, tap \"Add this device\" and enter the code.");
                    audit::log("-", "local", "enrolment code created");
                    0
                }
                Err(e) => {
                    eprintln!("gridterm-remote: {e}");
                    1
                }
            }
        }
        "passkeys" => {
            let keys = auth::list_keys();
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
        "revoke" => match args.get(1).and_then(|n| n.parse::<usize>().ok()).and_then(auth::revoke_key) {
            Some(k) => {
                println!("Removed {} ({}). Restart the service to end its open sessions.", k.label, k.email);
                audit::log(&k.email, "local", &format!("passkey removed ({})", k.label));
                0
            }
            None => {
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
    if !which("tmux") {
        eprintln!("tmux is not installed (sudo apt install tmux)");
        return 1;
    }
    println!("tmux: found");
    0
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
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
    if !which("tmux") {
        eprintln!("gridterm-remote: tmux is not installed (sudo apt install tmux)");
        return 1;
    }
    let listen = cfg.listen;
    let state = Arc::new(web::AppState {
        access: access::Access::new(&cfg),
        auth,
        viewers: panes::Viewers::default(),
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
