//! One open terminal in the browser: a WebSocket bridged to `tmux attach`
//! running in a pseudo-terminal.
//!
//! Browser → server (text, JSON): `{"t":"in","d":"..."}` keys (control
//! only), `{"t":"resize","cols":80,"rows":24}` (fit-to-phone only),
//! `{"t":"ping"}` every 30 s while the page is visible.
//! Server → browser: binary = terminal output; text = `{"t":"size",...}`
//! whenever the terminal size changes, and `{"t":"screen",...}` when a
//! full-screen program starts or ends (the page scrolls those differently).

use crate::auth::Use;
use crate::web::AppState;
use crate::{audit, panes};
use axum::extract::ws::{Message, WebSocket};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde::Deserialize;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const PING_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_BATCH: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
#[allow(clippy::enum_variant_names)] // `In::In` mirrors the wire format {"t":"in"}
enum In {
    In { d: String },
    Resize { cols: u16, rows: u16 },
    Ping,
}

pub struct Open {
    pub session: String,
    pub email: String,
    pub token: String,
    pub control: bool,
    pub fit: bool,
    pub ip: String,
    /// When the Cloudflare Access token used to connect expires (Unix
    /// seconds). The socket closes then, and the page reconnects with a
    /// fresh token, so a user removed from Access loses an open terminal too.
    pub access_exp: u64,
}

/// Takes the connection off the viewer list however `run` ends.
struct Registered<'a>(&'a AppState, u64);

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.0.viewers.remove(self.1);
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.clamp(10, 1000), rows: rows.clamp(4, 500), pixel_width: 0, pixel_height: 0 }
}

pub async fn run(state: Arc<AppState>, mut ws: WebSocket, o: Open) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if !state.viewers.add(id, &o.session, &o.email, o.control, &o.token) {
        audit::log(&o.email, &o.ip, &format!("refused: too many open terminals ({})", o.session));
        let _ = ws
            .send(Message::Close(Some(axum::extract::ws::CloseFrame { code: 1013, reason: "too many open terminals".into() })))
            .await;
        return;
    }
    let _registered = Registered(&state, id);
    let first = panes::screen(&o.session).await.unwrap_or(panes::Screen { cols: 80, rows: 24, alt: false, mouse: false });
    let (mut cols, mut rows) = (first.cols, first.rows);
    let mut kind = (first.alt, first.mouse);
    let pty = match native_pty_system().openpty(size(cols, rows)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("gridterm-remote: openpty: {e}");
            return;
        }
    };
    let mut cmd = CommandBuilder::new("tmux");
    cmd.args(["-L", "gridterm", "attach-session", "-t", &format!("={}", o.session)]);
    // View-only never types and never changes the desktop's size; control
    // keeps the desktop's size unless "fit to phone" is on.
    match (o.control, o.fit) {
        (false, _) => cmd.args(["-f", "read-only,ignore-size"]),
        (true, false) => cmd.args(["-f", "ignore-size"]),
        (true, true) => {}
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env_remove("TMUX");
    let mut child = match pty.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("gridterm-remote: tmux attach: {e}");
            return;
        }
    };
    drop(pty.slave);
    let master = pty.master;
    // Not `take_writer()`: dropping that writer types Enter + Ctrl-D into
    // the terminal, which would end the shell if the bridge stops while
    // the tmux client is still attached (server shutdown, for example).
    let writer = master.as_raw_fd().and_then(|fd| {
        let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        (dup >= 0).then(|| unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(dup) })
    });
    let (Ok(mut reader), Some(mut writer)) = (master.try_clone_reader(), writer) else {
        let _ = child.kill();
        return;
    };

    // Output: blocking reads on a thread → channel.
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    // Input: channel → blocking writes on a thread.
    let (in_tx, in_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        while let Ok(b) = in_rx.recv() {
            if writer.write_all(&b).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });

    let what = if o.control { "control" } else { "view" };
    audit::log(&o.email, &o.ip, &format!("open {} ({what})", o.session));
    if state.viewers.should_notify(&o.email, &o.session, o.control) {
        if o.control {
            panes::notify_desktop("Remote control started", &format!("{} can type in a gridterm tab", o.email));
        } else {
            panes::notify_desktop("Remote viewer", &format!("{} is viewing a gridterm tab", o.email));
        }
    }

    let size_msg = |c: u16, r: u16| Message::Text(format!("{{\"t\":\"size\",\"cols\":{c},\"rows\":{r}}}").into());
    let screen_msg = |(alt, mouse): (bool, bool)| Message::Text(format!("{{\"t\":\"screen\",\"alt\":{alt},\"mouse\":{mouse}}}").into());
    let mut alive = ws.send(size_msg(cols, rows)).await.is_ok() && ws.send(screen_msg(kind)).await.is_ok();
    let mut last_ping = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut ticks: u64 = 0;
    let client_pid = child.process_id();
    let mut seen_attached = false;
    while alive {
        tokio::select! {
            data = out_rx.recv() => {
                let Some(mut data) = data else { break };
                // Batch what is already waiting into one frame.
                while data.len() < MAX_BATCH {
                    match out_rx.try_recv() {
                        Ok(more) => data.extend_from_slice(&more),
                        Err(_) => break,
                    }
                }
                alive = ws.send(Message::Binary(data.into())).await.is_ok();
            }
            msg = ws.recv() => {
                let Some(Ok(msg)) = msg else { break };
                let text = match &msg {
                    Message::Text(t) => t.as_str().to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                match serde_json::from_str::<In>(&text) {
                    Ok(In::In { d }) if o.control => {
                        last_ping = Instant::now();
                        // The page sends big pastes in pieces of 16 KB.
                        if d.len() <= 64 * 1024 && in_tx.send(d.into_bytes()).is_err() {
                            break;
                        }
                        let _ = state.auth.session(&o.token, &o.email, Use::Active);
                    }
                    Ok(In::Resize { cols: c, rows: r }) if o.fit => {
                        let s = size(c, r);
                        let _ = master.resize(s);
                        (cols, rows) = (s.cols, s.rows);
                        alive = ws.send(size_msg(cols, rows)).await.is_ok();
                    }
                    Ok(In::Ping) => {
                        // Keeps the socket and the "page is visible" timer
                        // alive, but is not activity: the idle limit still runs.
                        last_ping = Instant::now();
                        let _ = state.auth.session(&o.token, &o.email, Use::Seen);
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {
                ticks += 1;
                if last_ping.elapsed() > PING_TIMEOUT {
                    break;
                }
                // Signed out, timed out, locked, or the passkey removed.
                if state.auth.session(&o.token, &o.email, Use::Peek).is_none() {
                    break;
                }
                if crate::util::now_secs() >= o.access_exp {
                    break;
                }
                if ticks.is_multiple_of(3) && !panes::may_open(&o.session).await {
                    break;
                }
                // tmux keys (prefix + s, ( and ), :switch-client) can move a
                // control client to another session, maybe a private one.
                // Once attached, it must stay on the tab that was opened.
                if let Some(pid) = client_pid {
                    match panes::client_session(pid).await {
                        Some(s) if s == o.session => seen_attached = true,
                        Some(_) => break,
                        None if seen_attached => break,
                        None => {}
                    }
                }
                // Follow the window's size. In fit mode too: when the desktop
                // was used last, the window is the desktop's size again, and
                // the page shows that until the phone types (it then asks
                // for its own size first).
                {
                    if let Some(s) = panes::screen(&o.session).await {
                        let (c, r) = (s.cols, s.rows);
                        if (s.alt, s.mouse) != kind {
                            kind = (s.alt, s.mouse);
                            alive = ws.send(screen_msg(kind)).await.is_ok();
                        }
                        if (c, r) != (cols, rows) {
                            (cols, rows) = (c, r);
                            let _ = master.resize(size(c, r));
                            alive = alive && ws.send(size_msg(c, r)).await.is_ok();
                        }
                    }
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(in_tx);
    state.viewers.remove(id);
    audit::log(&o.email, &o.ip, &format!("close {}", o.session));
    let _ = ws.send(Message::Close(None)).await;
}
