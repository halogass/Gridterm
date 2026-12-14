//! A pane: a title bar (tabs, folder, git branch, running command, buttons)
//! above a stack of terminal tabs.

use crate::config::Action;
use crate::procinfo as pi;
use crate::tmux;
use crate::window::Win;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use vte4::prelude::*;

/// Where a dragged pane would land.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zone {
    None,
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Default, Clone)]
pub struct TabInfo {
    pub cwd: String,
    pub branch: Option<String>,
    /// Foreground command when something other than the shell runs.
    pub command: Option<String>,
    pub title: Option<String>,
}

pub struct Tab {
    pub term: vte4::Terminal,
    pub button: gtk::Button,
    label: gtk::Label,
    pub pane_id: Cell<u32>,
    pid: Cell<i32>,
    last_output: Cell<Instant>,
    burst_start: Cell<Option<Instant>>,
    pub attention: Cell<bool>,
    pub info: RefCell<TabInfo>,
    start_cwd: String,
    win: Weak<Win>,
    /// tmux session this tab runs in (tmux mode only).
    pub session: Option<String>,
    /// Shell pid inside the tmux session, found once the session exists.
    inner_pid: Cell<i32>,
    pid_tries: Cell<u32>,
    /// Hidden from remote access.
    pub private: Cell<bool>,
    /// Recent automatic re-attaches (tmux mode), to stop a loop.
    reattaches: RefCell<Vec<Instant>>,
}

const URL_REGEX: &str = r#"(?:https?|ftp|file)://[^\s<>"'`]*[^\s<>"'`.,;:!?)\]}]"#;
const PCRE2_MULTILINE: u32 = 0x0000_0400;

impl Tab {
    pub fn new(win: &Rc<Win>, pane_id: u32, cwd: &str, session: Option<String>) -> Rc<Tab> {
        let cwd = pi::expand_dir(cwd);
        let term = vte4::Terminal::new();
        term.set_hexpand(true);
        term.set_vexpand(true);
        win.style_terminal(&term);
        term.set_allow_hyperlink(true);
        term.set_mouse_autohide(true);
        term.set_scroll_on_keystroke(true);
        term.set_scroll_on_output(false);
        if let Ok(re) = vte4::Regex::for_match(URL_REGEX, PCRE2_MULTILINE) {
            let tag = term.match_add_regex(&re, 0);
            term.match_set_cursor_name(tag, "pointer");
        }
        term.set_context_menu_model(Some(&context_menu(win.tmux_conf.is_some())));

        let label = gtk::Label::new(Some(&pi::basename(&cwd)));
        label.set_max_width_chars(20);
        label.set_ellipsize(pango::EllipsizeMode::End);
        let button = gtk::Button::new();
        button.set_child(Some(&label));
        button.set_has_frame(false);
        button.set_focus_on_click(false);
        button.add_css_class("gt-tab");
        button.set_tooltip_text(Some("Click: switch · Middle-click: close"));

        let tab = Rc::new(Tab {
            term,
            button,
            label,
            pane_id: Cell::new(pane_id),
            pid: Cell::new(0),
            last_output: Cell::new(Instant::now()),
            burst_start: Cell::new(None),
            attention: Cell::new(false),
            info: RefCell::new(TabInfo { cwd: cwd.clone(), ..Default::default() }),
            start_cwd: cwd.clone(),
            win: Rc::downgrade(win),
            session: win.tmux_conf.as_ref().map(|_| session.filter(|s| tmux::valid_name(s)).unwrap_or_else(tmux::new_name)),
            inner_pid: Cell::new(0),
            pid_tries: Cell::new(0),
            private: Cell::new(false),
            reattaches: RefCell::new(Vec::new()),
        });
        tab.connect_signals();
        tab.spawn(&win.cfg.shell, &cwd);
        tab
    }

    fn spawn(self: &Rc<Self>, shell: &str, cwd: &str) {
        let weak = Rc::downgrade(self);
        let shell_owned = shell.to_string();
        let argv: Vec<String> = match (&self.session, self.win.upgrade().and_then(|w| w.tmux_conf.clone())) {
            (Some(name), Some(conf)) => tmux::argv(&conf, name, cwd, shell),
            _ => vec![shell.to_string()],
        };
        let argv: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
        self.term.spawn_async(
            vte4::PtyFlags::DEFAULT,
            Some(cwd),
            &argv,
            &["TERM_PROGRAM=gridterm"],
            glib::SpawnFlags::SEARCH_PATH,
            || {},
            -1,
            None::<&gio::Cancellable>,
            move |res| {
                let Some(tab) = weak.upgrade() else { return };
                match res {
                    Ok(pid) => tab.pid.set(pid.0),
                    Err(e) => tab
                        .term
                        .feed(format!("gridterm: cannot start {shell_owned}: {e}\r\n").as_bytes()),
                }
            },
        );
    }

    fn connect_signals(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.term.connect_child_exited(move |_, status| {
            if let Some(t) = w.upgrade() {
                if let Some(win) = t.win.upgrade() {
                    // Defer: the terminal may be mid-signal.
                    glib::idle_add_local_once(move || {
                        if !t.recover_tmux(status) {
                            win.on_tab_exited(&t);
                        }
                    });
                }
            }
        });

        let w = Rc::downgrade(self);
        self.term.connect_bell(move |_| {
            if let Some(t) = w.upgrade() {
                if let Some(win) = t.win.upgrade() {
                    if !win.is_tab_watched(&t) {
                        t.set_attention(&win, true);
                    }
                }
            }
        });

        let w = Rc::downgrade(self);
        self.term.connect_contents_changed(move |_| {
            if let Some(t) = w.upgrade() {
                let now = Instant::now();
                if now.duration_since(t.last_output.get()).as_secs_f64() > 1.0 || t.burst_start.get().is_none() {
                    t.burst_start.set(Some(now));
                }
                t.last_output.set(now);
            }
        });

        let w = Rc::downgrade(self);
        self.term.connect_window_title_changed(move |_| {
            if let Some(t) = w.upgrade() {
                if let Some(win) = t.win.upgrade() {
                    if let Some(p) = win.pane(t.pane_id.get()) {
                        t.refresh_info();
                        p.update_labels();
                    }
                }
            }
        });

        let focus = gtk::EventControllerFocus::new();
        let w = Rc::downgrade(self);
        focus.connect_enter(move |_| {
            if let Some(t) = w.upgrade() {
                if let Some(win) = t.win.upgrade() {
                    win.on_terminal_focus(&t);
                }
            }
        });
        self.term.add_controller(focus);

        // Ctrl+click opens links.
        let click = gtk::GestureClick::new();
        click.set_button(1);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        click.connect_pressed(move |g, _n, x, y| {
            let Some(t) = w.upgrade() else { return };
            if !g.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                return;
            }
            let uri = t.term.check_hyperlink_at(x, y).or_else(|| t.term.check_match_at(x, y).0);
            if let Some(uri) = uri {
                g.set_state(gtk::EventSequenceState::Claimed);
                let parent = t.term.root().and_then(|r| r.downcast::<gtk::Window>().ok());
                gtk::UriLauncher::new(&uri).launch(parent.as_ref(), None::<&gio::Cancellable>, |_| {});
            }
        });
        self.term.add_controller(click);
        self.setup_file_drop();

        let w = Rc::downgrade(self);
        self.button.connect_clicked(move |_| {
            if let Some(t) = w.upgrade() {
                if let Some(win) = t.win.upgrade() {
                    if let Some(p) = win.pane(t.pane_id.get()) {
                        if let Some(i) = p.index_of(&t) {
                            p.set_active(i);
                            win.focus_pane(p.id);
                        }
                    }
                }
            }
        });
        let middle = gtk::GestureClick::new();
        middle.set_button(2);
        let w = Rc::downgrade(self);
        middle.connect_released(move |_, _, _, _| {
            if let Some(t) = w.upgrade() {
                if let Some(win) = t.win.upgrade() {
                    win.close_tab(&t, true);
                }
            }
        });
        self.button.add_controller(middle);
    }

    /// Files dropped on the terminal are typed in as shell-quoted paths and
    /// dropped text is pasted, like gnome-terminal. VTE does not do this
    /// itself. Only COPY is offered, so a file manager never moves the file.
    fn setup_file_drop(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        target.set_types(&[gdk::FileList::static_type(), String::static_type()]);
        let w = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let Some(t) = w.upgrade() else { return false };
            if let Ok(list) = value.get::<gdk::FileList>() {
                let mut text = String::new();
                for f in list.files() {
                    let p = f.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| f.uri().into());
                    text.push_str(&shell_quote(&p));
                    text.push(' ');
                }
                if text.is_empty() {
                    return false;
                }
                t.term.feed_child(text.as_bytes());
            } else if let Ok(s) = value.get::<String>() {
                // A pane dragged by its title bar is handled by the drop zones.
                if s.is_empty() || s.starts_with("gridterm-pane:") {
                    return false;
                }
                t.term.paste_text(&s);
            } else {
                return false;
            }
            if let Some(win) = t.win.upgrade() {
                win.focus_pane(t.pane_id.get());
            }
            t.term.grab_focus();
            true
        });
        self.term.add_controller(target);
    }

    /// tmux mode: the tmux client in this tab ended. If only the client went
    /// away (detached) or tmux's server died, keep the tab: attach again, or
    /// start a new shell. Returns false when the shell itself ended, so the
    /// tab should close as usual.
    fn recover_tmux(self: &Rc<Self>, status: i32) -> bool {
        let Some(name) = self.session.clone() else { return false };
        // tmux's client exits with 0 after "[exited]" and "[detached]", and
        // with 1 after "[server exited]" / "[lost server]".
        let server_lost = status != 0;
        if !server_lost && !tmux::has_session(&name) {
            return false;
        }
        {
            let mut r = self.reattaches.borrow_mut();
            r.retain(|t| t.elapsed() < Duration::from_secs(30));
            if r.len() >= 3 {
                self.term.feed(b"\r\ngridterm: tmux keeps stopping; close this tab (Ctrl+Shift+W) and check tmux.\r\n");
                return true;
            }
            r.push(Instant::now());
        }
        let msg: &[u8] = if server_lost {
            b"\r\ngridterm: tmux stopped; starting a new shell here.\r\n"
        } else {
            b"\r\ngridterm: reattaching...\r\n"
        };
        self.term.feed(msg);
        self.pid.set(0);
        self.inner_pid.set(0);
        self.pid_tries.set(0);
        let cwd = {
            let c = self.info.borrow().cwd.clone();
            if c.is_empty() || !std::path::Path::new(&c).is_dir() { self.start_cwd.clone() } else { c }
        };
        if let Some(win) = self.win.upgrade() {
            let shell = win.cfg.shell.clone();
            self.spawn(&shell, &cwd);
        }
        true
    }

    /// Pid of the shell: the spawned one, or the one inside the tmux session.
    fn shell_pid(&self) -> i32 {
        let Some(name) = &self.session else { return self.pid.get() };
        if self.inner_pid.get() <= 0 && self.pid.get() > 0 && self.pid_tries.get() < 120 {
            self.pid_tries.set(self.pid_tries.get() + 1);
            if let Some(p) = tmux::pane_pid(name) {
                self.inner_pid.set(p);
                self.private.set(tmux::is_private(name));
            }
        }
        self.inner_pid.get()
    }

    fn fg_pgrp(&self) -> Option<i32> {
        if self.session.is_some() {
            let pid = self.shell_pid();
            return if pid > 0 { tmux::tpgid(pid) } else { None };
        }
        let pty = self.term.pty()?;
        pi::foreground_pgrp(pty.fd())
    }

    pub fn set_private(&self, on: bool) {
        if let Some(name) = &self.session {
            tmux::set_private(name, on);
            self.private.set(on);
        }
    }

    /// Something other than the idle shell is running.
    pub fn busy(&self) -> Option<String> {
        let pid = self.shell_pid();
        if pid <= 0 {
            return None;
        }
        let fg = self.fg_pgrp()?;
        (fg != pid).then(|| pi::comm_of(fg).unwrap_or_else(|| "a program".into()))
    }

    pub fn cwd(&self) -> String {
        let pid = self.shell_pid();
        let from_proc = self
            .fg_pgrp()
            .and_then(pi::cwd_of)
            .or_else(|| (pid > 0).then(|| pi::cwd_of(pid)).flatten());
        from_proc.unwrap_or_else(|| self.start_cwd.clone())
    }

    pub fn refresh_info(&self) {
        let pid = self.shell_pid();
        let fg = self.fg_pgrp();
        let cwd = self.cwd();
        let command = match fg {
            Some(g) if pid > 0 && g != pid => pi::comm_of(g),
            _ => None,
        };
        // Hide the shell's own "user@host: dir" title; keep titles set by programs (e.g. a task name).
        let user = std::env::var("USER").unwrap_or_default();
        let title = self
            .term
            .window_title()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty() && !(!user.is_empty() && s.starts_with(&format!("{user}@"))))
            // tmux's default pane title is the host name.
            .filter(|s| self.session.is_none() || s.as_str() != pi::hostname());
        let branch = pi::git_branch(&cwd);
        *self.info.borrow_mut() = TabInfo { cwd, branch, command, title };
        let label = {
            let i = self.info.borrow();
            i.command.clone().unwrap_or_else(|| pi::basename(&i.cwd))
        };
        if self.label.text() != label {
            self.label.set_text(&label);
        }
    }

    pub fn set_attention(&self, win: &Rc<Win>, on: bool) {
        if self.attention.get() == on {
            return;
        }
        self.attention.set(on);
        if on {
            self.button.add_css_class("gt-tab-attention");
        } else {
            self.button.remove_css_class("gt-tab-attention");
        }
        if let Some(p) = win.pane(self.pane_id.get()) {
            p.update_attention();
        }
    }

    /// Called periodically: a tab that produced output for a while and then
    /// went quiet (e.g. an agent finished and waits for you) asks for attention.
    pub fn check_quiet(&self, win: &Rc<Win>, watched: bool, busy_min: f64, quiet: f64) {
        if watched {
            self.burst_start.set(None);
            if self.attention.get() {
                self.set_attention(win, false);
            }
            return;
        }
        if let Some(start) = self.burst_start.get() {
            let last = self.last_output.get();
            let ran = last.duration_since(start).as_secs_f64();
            let idle = last.elapsed().as_secs_f64();
            if idle >= quiet {
                self.burst_start.set(None);
                if ran >= busy_min {
                    self.set_attention(win, true);
                }
            }
        }
    }
}

/// Quote a path for the shell: plain names stay as they are, anything else
/// goes in single quotes (`it's` -> `'it'\''s'`).
fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%=~".contains(c))
        && !s.starts_with('~')
        && !s.starts_with('=');
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn context_menu(tmux_mode: bool) -> gio::Menu {
    let m = gio::Menu::new();
    let s1 = gio::Menu::new();
    s1.append(Some("Copy"), Some("pane.copy"));
    s1.append(Some("Paste"), Some("pane.paste"));
    m.append_section(None, &s1);
    let s2 = gio::Menu::new();
    s2.append(Some("New Tab"), Some("pane.new-tab"));
    s2.append(Some("Split Right"), Some("pane.split-right"));
    s2.append(Some("Split Down"), Some("pane.split-down"));
    s2.append(Some("Zoom / Unzoom"), Some("pane.zoom"));
    s2.append(Some("Full Screen On / Off"), Some("pane.fullscreen"));
    m.append_section(None, &s2);
    if tmux_mode {
        let s4 = gio::Menu::new();
        s4.append(Some("Hide / Show in Remote Access"), Some("pane.private"));
        m.append_section(None, &s4);
    }
    let s3 = gio::Menu::new();
    s3.append(Some("Close Tab"), Some("pane.close-tab"));
    s3.append(Some("Close Pane"), Some("pane.close-pane"));
    m.append_section(None, &s3);
    m
}

pub struct Pane {
    pub id: u32,
    pub root: gtk::Box,
    tabstrip: gtk::Box,
    info: gtk::Label,
    zoom_badge: gtk::Label,
    remote_badge: gtk::Label,
    stack: gtk::Stack,
    catcher: gtk::DrawingArea,
    zone: Rc<Cell<Zone>>,
    pub tabs: RefCell<Vec<Rc<Tab>>>,
    pub active: Cell<usize>,
    win: Weak<Win>,
}

fn title_button(label: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::with_label(label);
    b.set_has_frame(false);
    b.set_focus_on_click(false);
    b.set_tooltip_text(Some(tip));
    b.add_css_class("gt-btn");
    b
}

impl Pane {
    pub fn new(win: &Rc<Win>, id: u32, tab_cwds: &[String], sessions: &[String], active: usize) -> Rc<Pane> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("gt-pane");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let titlebar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        titlebar.add_css_class("gt-titlebar");
        let tabstrip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tabstrip.add_css_class("gt-tabstrip");
        let info = gtk::Label::new(None);
        info.set_hexpand(true);
        info.set_xalign(0.0);
        info.set_ellipsize(pango::EllipsizeMode::Middle);
        info.add_css_class("gt-info");
        let zoom_badge = gtk::Label::new(Some("ZOOM"));
        zoom_badge.add_css_class("gt-badge");
        zoom_badge.set_visible(false);
        let remote_badge = gtk::Label::new(Some("REMOTE"));
        remote_badge.add_css_class("gt-badge");
        remote_badge.add_css_class("gt-badge-remote");
        remote_badge.set_visible(false);
        titlebar.append(&tabstrip);
        titlebar.append(&info);
        titlebar.append(&zoom_badge);
        titlebar.append(&remote_badge);
        let b_tab = title_button("+", "New tab here (Ctrl+Shift+T)");
        let b_right = title_button("◫", "Split right (Ctrl+Shift+D)");
        let b_down = title_button("⊟", "Split down (Ctrl+Shift+E)");
        let b_zoom = title_button("⤢", "Zoom / unzoom (Ctrl+Shift+Z)");
        let b_close = title_button("✕", "Close pane (Ctrl+Shift+Q)");
        for b in [&b_tab, &b_right, &b_down, &b_zoom, &b_close] {
            titlebar.append(b);
        }

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        let catcher = gtk::DrawingArea::new();
        catcher.set_visible(false);
        catcher.set_hexpand(true);
        catcher.set_vexpand(true);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        overlay.add_overlay(&catcher);
        root.append(&titlebar);
        root.append(&overlay);

        let pane = Rc::new(Pane {
            id,
            root,
            tabstrip,
            info,
            zoom_badge,
            remote_badge,
            stack,
            catcher,
            zone: Rc::new(Cell::new(Zone::None)),
            tabs: RefCell::new(Vec::new()),
            active: Cell::new(0),
            win: Rc::downgrade(win),
        });

        let cwds: Vec<String> = if tab_cwds.is_empty() { vec![pi::home()] } else { tab_cwds.to_vec() };
        for (i, cwd) in cwds.iter().enumerate() {
            let tab = Tab::new(win, id, cwd, sessions.get(i).filter(|s| !s.is_empty()).cloned());
            pane.adopt_tab(tab, false);
        }
        pane.set_active(active.min(cwds.len() - 1));

        // Title-bar buttons and the right-click menu dispatch actions on this pane.
        let wire = |b: &gtk::Button, action: Action| {
            let ww = Rc::downgrade(win);
            b.connect_clicked(move |_| {
                if let Some(win) = ww.upgrade() {
                    win.focus_pane(id);
                    win.run(action);
                }
            });
        };
        wire(&b_tab, Action::NewTab);
        wire(&b_right, Action::SplitRight);
        wire(&b_down, Action::SplitDown);
        wire(&b_zoom, Action::Zoom);
        wire(&b_close, Action::ClosePane);

        let group = gio::SimpleActionGroup::new();
        for (name, action) in [
            ("copy", Action::Copy),
            ("paste", Action::Paste),
            ("new-tab", Action::NewTab),
            ("split-right", Action::SplitRight),
            ("split-down", Action::SplitDown),
            ("zoom", Action::Zoom),
            ("fullscreen", Action::Fullscreen),
            ("close-tab", Action::CloseTab),
            ("close-pane", Action::ClosePane),
            ("private", Action::RemotePrivate),
        ] {
            let a = gio::SimpleAction::new(name, None);
            let ww = Rc::downgrade(win);
            a.connect_activate(move |_, _| {
                if let Some(win) = ww.upgrade() {
                    win.focus_pane(id);
                    win.run(action);
                }
            });
            group.add_action(&a);
        }
        pane.root.insert_action_group("pane", Some(&group));

        // Clicking the title bar focuses the pane; double-click zooms. This
        // rides on the drag source's own gesture so dragging still works.
        pane.setup_drag(win, &titlebar);
        pane
    }

    fn setup_drag(self: &Rc<Self>, win: &Rc<Win>, titlebar: &gtk::Box) {
        let id = self.id;
        let src = gtk::DragSource::new();
        src.set_actions(gdk::DragAction::MOVE);
        let ww = Rc::downgrade(win);
        let last_press: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        src.connect_begin(move |_, _| {
            let Some(win) = ww.upgrade() else { return };
            win.focus_pane(id);
            let now = Instant::now();
            let dbl = last_press.get().is_some_and(|t| now.duration_since(t).as_millis() < 400);
            last_press.set(if dbl { None } else { Some(now) });
            if dbl {
                let w2 = win.clone();
                glib::idle_add_local_once(move || w2.run(Action::Zoom));
            }
        });
        src.connect_prepare(move |_, _, _| {
            let token = format!("gridterm-pane:{}:{id}", std::process::id());
            Some(gdk::ContentProvider::for_value(&token.to_value()))
        });
        let tb = titlebar.clone();
        let ww = Rc::downgrade(win);
        src.connect_drag_begin(move |s, _| {
            s.set_icon(Some(&gtk::WidgetPaintable::new(Some(&tb))), 10, 10);
            if let Some(win) = ww.upgrade() {
                win.set_dragging(true);
            }
        });
        let ww = Rc::downgrade(win);
        src.connect_drag_end(move |_, _, _| {
            if let Some(win) = ww.upgrade() {
                win.set_dragging(false);
            }
        });
        // Claim presses on the title bar right away (shared with the drag
        // source through a gesture group) so the split divider just above
        // can't take them over.
        // Presses on the title bar's own buttons (tabs, +, split, zoom,
        // close) are left alone so those buttons still get their clicks.
        let hold = gtk::GestureClick::new();
        hold.connect_pressed(|g, _, x, y| {
            let Some(bar) = g.widget() else { return };
            let mut hit = bar.pick(x, y, gtk::PickFlags::DEFAULT);
            while let Some(w) = hit {
                if w == bar {
                    break;
                }
                if w.is::<gtk::Button>() {
                    g.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                hit = w.parent();
            }
            g.set_state(gtk::EventSequenceState::Claimed);
        });
        titlebar.add_controller(src.clone());
        titlebar.add_controller(hold.clone());
        hold.group_with(&src);

        // Drop zones, drawn over the terminal while a pane is being dragged.
        let zone = self.zone.clone();
        let accent = gdk::RGBA::parse(&win.cfg.accent).unwrap_or(gdk::RGBA::new(0.9, 0.33, 0.13, 1.0));
        self.catcher.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            let (x, y, rw, rh) = match zone.get() {
                Zone::None => return,
                Zone::Center => (w * 0.2, h * 0.2, w * 0.6, h * 0.6),
                Zone::Left => (0.0, 0.0, w / 2.0, h),
                Zone::Right => (w / 2.0, 0.0, w / 2.0, h),
                Zone::Top => (0.0, 0.0, w, h / 2.0),
                Zone::Bottom => (0.0, h / 2.0, w, h / 2.0),
            };
            cr.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, 0.30);
            cr.rectangle(x, y, rw, rh);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, 0.9);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        });

        let target = gtk::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
        let zone = self.zone.clone();
        let catcher = self.catcher.clone();
        let pick = move |x: f64, y: f64| -> Zone {
            let (w, h) = (catcher.width() as f64, catcher.height() as f64);
            if w <= 0.0 || h <= 0.0 {
                return Zone::Center;
            }
            let (fx, fy) = (x / w, y / h);
            let edge = 0.25;
            let d = [(fx, Zone::Left), (1.0 - fx, Zone::Right), (fy, Zone::Top), (1.0 - fy, Zone::Bottom)];
            let (m, z) = d.iter().cloned().fold((f64::MAX, Zone::Center), |a, b| if b.0 < a.0 { b } else { a });
            if m < edge { z } else { Zone::Center }
        };
        let pick = Rc::new(pick);
        let (z1, c1, p1) = (zone.clone(), self.catcher.clone(), pick.clone());
        target.connect_motion(move |_, x, y| {
            let z = p1(x, y);
            if z1.get() != z {
                z1.set(z);
                c1.queue_draw();
            }
            gdk::DragAction::MOVE
        });
        let (z2, c2) = (zone.clone(), self.catcher.clone());
        target.connect_leave(move |_| {
            z2.set(Zone::None);
            c2.queue_draw();
        });
        let ww = Rc::downgrade(win);
        let (z3, p3) = (zone.clone(), pick.clone());
        target.connect_drop(move |_, value, x, y| {
            z3.set(Zone::None);
            let Ok(s) = value.get::<String>() else { return false };
            let mut parts = s.split(':');
            if parts.next() != Some("gridterm-pane") {
                return false;
            }
            if parts.next().and_then(|p| p.parse::<u32>().ok()) != Some(std::process::id()) {
                return false;
            }
            let Some(src) = parts.next().and_then(|p| p.parse::<u32>().ok()) else { return false };
            let z = p3(x, y);
            if let Some(win) = ww.upgrade() {
                glib::idle_add_local_once(move || win.drop_pane(src, id, z));
            }
            true
        });
        self.catcher.add_controller(target);
    }

    pub fn show_catcher(&self, on: bool) {
        self.zone.set(Zone::None);
        self.catcher.set_visible(on);
        self.catcher.queue_draw();
    }

    pub fn index_of(&self, tab: &Rc<Tab>) -> Option<usize> {
        self.tabs.borrow().iter().position(|t| Rc::ptr_eq(t, tab))
    }

    pub fn active_tab(&self) -> Option<Rc<Tab>> {
        let tabs = self.tabs.borrow();
        tabs.get(self.active.get().min(tabs.len().saturating_sub(1))).cloned()
    }

    pub fn adopt_tab(&self, tab: Rc<Tab>, make_active: bool) {
        tab.pane_id.set(self.id);
        self.stack.add_child(&tab.term);
        self.tabstrip.append(&tab.button);
        self.tabs.borrow_mut().push(tab);
        let n = self.tabs.borrow().len();
        if make_active {
            self.set_active(n - 1);
        } else {
            self.sync_tabs();
        }
    }

    pub fn take_tab(&self, idx: usize) -> Option<Rc<Tab>> {
        let tab = {
            let mut tabs = self.tabs.borrow_mut();
            if idx >= tabs.len() {
                return None;
            }
            tabs.remove(idx)
        };
        self.stack.remove(&tab.term);
        self.tabstrip.remove(&tab.button);
        let n = self.tabs.borrow().len();
        if n > 0 {
            let a = self.active.get();
            let a = if a > idx || a >= n { a.saturating_sub(1) } else { a };
            self.set_active(a.min(n - 1));
        }
        Some(tab)
    }

    pub fn set_active(&self, idx: usize) {
        let tab = {
            let tabs = self.tabs.borrow();
            let Some(t) = tabs.get(idx) else { return };
            t.clone()
        };
        self.active.set(idx);
        self.stack.set_visible_child(&tab.term);
        self.sync_tabs();
        tab.refresh_info();
        self.update_labels();
        if let Some(win) = self.win.upgrade() {
            if win.focused_id() == self.id {
                win.grab_terminal_focus(&tab);
            }
        }
    }

    fn sync_tabs(&self) {
        let tabs = self.tabs.borrow();
        self.tabstrip.set_visible(tabs.len() > 1);
        for (i, t) in tabs.iter().enumerate() {
            if i == self.active.get() {
                t.button.add_css_class("gt-tab-active");
            } else {
                t.button.remove_css_class("gt-tab-active");
            }
        }
    }

    pub fn refresh(&self) {
        let tabs = self.tabs.borrow().clone();
        for t in &tabs {
            t.refresh_info();
        }
        self.update_labels();
    }

    pub fn update_labels(&self) {
        let Some(t) = self.active_tab() else { return };
        let i = t.info.borrow();
        let mut s = pi::tildify(&i.cwd);
        if let Some(b) = &i.branch {
            s.push_str(&format!("   ⎇ {b}"));
        }
        if let Some(c) = &i.command {
            s.push_str(&format!("   ▸ {c}"));
            if let Some(title) = &i.title {
                s.push_str(&format!(" · {title}"));
            }
        }
        if t.private.get() {
            s.push_str("   · hidden from remote");
        }
        if self.info.text() != s {
            self.info.set_text(&s);
            self.info.set_tooltip_text(Some(&s));
        }
    }

    pub fn update_attention(&self) {
        if self.tabs.borrow().iter().any(|t| t.attention.get()) {
            self.root.add_css_class("gt-attention");
        } else {
            self.root.remove_css_class("gt-attention");
        }
    }

    pub fn set_focused(&self, on: bool) {
        if on {
            self.root.add_css_class("gt-focused");
        } else {
            self.root.remove_css_class("gt-focused");
        }
    }

    /// Shown while someone views or controls a tab of this pane remotely.
    pub fn set_remote_badge(&self, who: &[String]) {
        let on = !who.is_empty();
        if self.remote_badge.is_visible() != on {
            self.remote_badge.set_visible(on);
        }
        let tip = format!("Open remotely: {}", who.join(", "));
        if on && self.remote_badge.tooltip_text().as_deref() != Some(tip.as_str()) {
            self.remote_badge.set_tooltip_text(Some(&tip));
        }
    }

    pub fn set_zoom_badge(&self, on: bool) {
        self.zoom_badge.set_visible(on);
    }

    /// tmux session of each tab; empty when no tab uses tmux.
    pub fn tab_sessions(&self) -> Vec<String> {
        let v: Vec<String> = self.tabs.borrow().iter().map(|t| t.session.clone().unwrap_or_default()).collect();
        if v.iter().all(|s| s.is_empty()) { Vec::new() } else { v }
    }

    pub fn tab_cwds(&self) -> Vec<String> {
        self.tabs.borrow().iter().map(|t| t.cwd()).collect()
    }

    /// Names of programs running in this pane's tabs.
    pub fn busy(&self) -> Vec<String> {
        self.tabs.borrow().iter().filter_map(|t| t.busy()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::shell_quote;

    #[test]
    fn quotes_paths_for_the_shell() {
        assert_eq!(shell_quote("/home/me/shot.png"), "/home/me/shot.png");
        assert_eq!(shell_quote("/home/me/My Pics/a b.png"), "'/home/me/My Pics/a b.png'");
        assert_eq!(shell_quote("/tmp/it's.txt"), r"'/tmp/it'\''s.txt'");
        assert_eq!(shell_quote("/tmp/$HOME;rm"), "'/tmp/$HOME;rm'");
        assert_eq!(shell_quote("~x"), "'~x'");
    }
}
