//! One gridterm window: the split tree of panes and everything that changes it.

use crate::config::{Action, Config};
use crate::dialogs;
use crate::layout::{Node, PaneState};
use crate::pane::{Pane, Tab, Zone};
use crate::session::{SavedWindow, Session};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;
use vte4::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

pub struct Win {
    pub window: gtk::ApplicationWindow,
    host: gtk::Box,
    pub cfg: Rc<Config>,
    panes: RefCell<Vec<Rc<Pane>>>,
    focused: Cell<u32>,
    zoomed: Cell<Option<u32>>,
    swap_mode: Cell<bool>,
    font_scale: Cell<f64>,
    next_id: Cell<u32>,
    session: Session,
    close_confirmed: Cell<bool>,
    header: RefCell<Option<gtk::HeaderBar>>,
    font: pango::FontDescription,
    /// tmux config path when tabs run in tmux (`[remote] tmux = true`).
    pub tmux_conf: Option<std::path::PathBuf>,
    remote_on: Cell<Option<bool>>,
    remote_button: RefCell<Option<gtk::ToggleButton>>,
    last_status: RefCell<String>,
    colors: (gdk::RGBA, gdk::RGBA, Option<gdk::RGBA>, Vec<gdk::RGBA>),
}

fn rgba(s: &str, fallback: &str) -> gdk::RGBA {
    gdk::RGBA::parse(s).or_else(|_| gdk::RGBA::parse(fallback)).unwrap()
}

impl Win {
    pub fn new(
        app: &gtk::Application,
        cfg: Rc<Config>,
        session: Session,
        layout_arg: Option<String>,
        restore: bool,
    ) -> Rc<Win> {
        let saved = if restore { session.load() } else { None };
        let window = gtk::ApplicationWindow::new(app);
        window.set_title(Some("gridterm"));
        gtk::Window::set_default_icon_name("io.github.halogass.Gridterm");
        window.set_icon_name(Some("io.github.halogass.Gridterm"));
        let (w, h, max) = saved.as_ref().map(|s| (s.width, s.height, s.maximized)).unwrap_or((1280, 800, false));
        window.set_default_size(w.max(300), h.max(200));
        if max {
            window.maximize();
        }
        if saved.as_ref().is_some_and(|s| s.fullscreen) {
            window.fullscreen();
        }
        let host = gtk::Box::new(gtk::Orientation::Vertical, 0);
        host.add_css_class("gt-host");
        window.set_child(Some(&host));

        let colors = (
            rgba(&cfg.fg, "#ffffff"),
            rgba(&cfg.bg, "#1e1e1e"),
            cfg.cursor.as_deref().map(|c| rgba(c, "#ffffff")),
            cfg.palette.iter().map(|c| rgba(c, "#888888")).collect(),
        );
        let mut tmux_warning = None;
        let tmux_conf = if cfg.tmux {
            match crate::tmux::check() {
                Ok(()) => Some(crate::tmux::write_conf(&crate::session::state_dir(), cfg.scrollback)),
                Err(e) => {
                    tmux_warning = Some(format!("[remote] tmux = true, but {e}. Tabs run without tmux."));
                    None
                }
            }
        } else {
            None
        };
        let win = Rc::new(Win {
            window,
            host,
            tmux_conf,
            remote_on: Cell::new(None),
            remote_button: RefCell::new(None),
            last_status: RefCell::new(String::new()),
            font: pango::FontDescription::from_string(&cfg.font),
            cfg,
            panes: RefCell::new(Vec::new()),
            focused: Cell::new(0),
            zoomed: Cell::new(None),
            swap_mode: Cell::new(false),
            font_scale: Cell::new(saved.as_ref().map(|s| s.font_scale).unwrap_or(1.0).clamp(0.3, 4.0)),
            next_id: Cell::new(1),
            session,
            close_confirmed: Cell::new(false),
            header: RefCell::new(None),
            colors,
        });
        if win.cfg.header_bar {
            win.install_header_bar();
        }
        if let Some(settings) = gtk::Settings::default() {
            let (_, bg, _, _) = &win.colors;
            let lum = 0.2126 * bg.red() + 0.7152 * bg.green() + 0.0722 * bg.blue();
            settings.set_gtk_application_prefer_dark_theme(lum < 0.5);
        }
        win.install_css();
        win.install_keys();
        win.install_close_handler();
        win.install_timers();
        if win.tmux_conf.is_some() {
            crate::remote::watch_clipboard(&win.window);
        }

        let start_dir = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| crate::procinfo::home());
        // A read-only window (its session slot is held by another window)
        // must not attach to that window's tmux sessions.
        let own_slot = win.session.writable();
        let mut node = saved
            .map(|s| if own_slot { s.layout } else { s.layout.without_sessions() })
            .unwrap_or_else(|| Node::Pane(PaneState { tabs: vec![start_dir.clone()], ..Default::default() }));
        let mut warn: Option<String> = None;
        if let Some(name) = layout_arg {
            match dialogs::find_layout(&win.cfg, &name) {
                Ok(n) => node = n.without_sessions(),
                Err(e) => warn = Some(e),
            }
        }
        win.apply_layout(&node, Some(&start_dir));
        win.update_title();
        win.window.present();

        let mut warnings = win.cfg.warnings.clone();
        warnings.extend(warn);
        warnings.extend(tmux_warning);
        if !win.session.writable() {
            warnings.push(format!("Session \"{}\" is open in another window; this window's layout will not be saved.", win.session.name));
        }
        if !warnings.is_empty() {
            let w2 = win.clone();
            glib::idle_add_local_once(move || dialogs::message(&w2, "gridterm", &warnings.join("\n")));
        }
        win
    }

    // ---------- look ----------

    fn install_css(&self) {
        let c = &self.cfg;
        let css = format!(
            r#"
            .gt-host {{ background: {bg}; }}
            .gt-pane {{ border: {bw}px solid alpha({fg}, 0.10); background: {bg}; }}
            .gt-pane.gt-focused {{ border-color: {accent}; }}
            .gt-pane.gt-attention {{ border-color: {attn}; }}
            .gt-titlebar {{ min-height: 20px; padding: 0 4px; background: alpha({fg}, 0.05); font-size: 0.85em; }}
            .gt-focused .gt-titlebar {{ background: alpha({accent}, 0.22); }}
            .gt-attention .gt-titlebar {{ background: alpha({attn}, 0.30); }}
            .gt-info {{ color: alpha({fg}, 0.75); padding: 0 6px; }}
            .gt-focused .gt-info {{ color: {fg}; }}
            .gt-btn, .gt-tab {{ min-height: 18px; min-width: 18px; padding: 0 5px; margin: 1px 0; border-radius: 4px; color: alpha({fg}, 0.7); }}
            .gt-btn:hover, .gt-tab:hover {{ background: alpha({fg}, 0.12); color: {fg}; }}
            .gt-tab {{ border-bottom: 2px solid transparent; border-radius: 4px 4px 0 0; }}
            .gt-tab.gt-tab-active {{ color: {fg}; background: alpha({fg}, 0.10); border-bottom-color: {accent}; }}
            .gt-tab.gt-tab-attention {{ border-bottom-color: {attn}; background: alpha({attn}, 0.25); }}
            .gt-badge {{ font-size: 0.8em; font-weight: bold; color: {bg}; background: {accent}; border-radius: 3px; padding: 0 4px; }}
            .gt-badge-remote {{ background: #2a7bde; color: #ffffff; margin-left: 4px; }}
            paned > separator {{ min-width: 3px; min-height: 3px; background: alpha({fg}, 0.08); }}
            paned > separator:hover {{ background: {accent}; }}
            .gt-pane *:drop(active) {{ box-shadow: none; outline: none; }}
            "#,
            bg = c.bg,
            fg = c.fg,
            accent = c.accent,
            attn = c.attention,
            bw = c.border_width,
        );
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css);
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&self.window),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    pub fn style_terminal(&self, term: &vte4::Terminal) {
        let (fg, bg, cursor, palette) = &self.colors;
        let pal: Vec<&gdk::RGBA> = palette.iter().collect();
        term.set_colors(Some(fg), Some(bg), &pal);
        term.set_color_cursor(cursor.as_ref());
        term.set_font(Some(&self.font));
        term.set_font_scale(self.font_scale.get());
        term.set_scrollback_lines(self.cfg.scrollback as _);
        term.set_bold_is_bright(self.cfg.bold_is_bright);
        term.set_audible_bell(false);
        term.set_cursor_shape(match self.cfg.cursor_shape.as_str() {
            "ibeam" => vte4::CursorShape::Ibeam,
            "underline" => vte4::CursorShape::Underline,
            _ => vte4::CursorShape::Block,
        });
        term.set_cursor_blink_mode(match self.cfg.cursor_blink {
            Some(true) => vte4::CursorBlinkMode::On,
            Some(false) => vte4::CursorBlinkMode::Off,
            None => vte4::CursorBlinkMode::System,
        });
    }

    // ---------- lookups ----------

    pub fn pane(&self, id: u32) -> Option<Rc<Pane>> {
        self.panes.borrow().iter().find(|p| p.id == id).cloned()
    }

    fn pane_by_widget(&self, w: &gtk::Widget) -> Option<Rc<Pane>> {
        self.panes.borrow().iter().find(|p| p.root.upcast_ref::<gtk::Widget>() == w).cloned()
    }

    pub fn focused_id(&self) -> u32 {
        self.focused.get()
    }

    fn focused_pane(&self) -> Option<Rc<Pane>> {
        self.pane(self.focused.get()).or_else(|| self.panes.borrow().first().cloned())
    }

    fn tree_root(&self) -> Option<gtk::Widget> {
        self.host.first_child()
    }

    /// Panes in reading order (left-to-right, top-to-bottom through the tree).
    pub fn panes_in_order(&self) -> Vec<Rc<Pane>> {
        let mut out = Vec::new();
        if let Some(r) = self.tree_root() {
            self.collect(&r, &mut out);
        }
        out
    }

    fn collect(&self, w: &gtk::Widget, out: &mut Vec<Rc<Pane>>) {
        if let Some(p) = w.downcast_ref::<gtk::Paned>() {
            if let Some(a) = p.start_child() {
                self.collect(&a, out);
            }
            if let Some(b) = p.end_child() {
                self.collect(&b, out);
            }
        } else if let Some(p) = self.pane_by_widget(w) {
            out.push(p);
        }
    }

    // ---------- tree surgery ----------

    fn new_paned(horizontal: bool) -> gtk::Paned {
        let p = gtk::Paned::new(if horizontal { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical });
        p.set_wide_handle(false);
        p.set_resize_start_child(true);
        p.set_resize_end_child(true);
        p.set_shrink_start_child(false);
        p.set_shrink_end_child(false);
        // GtkPaned grabs presses a few pixels around its divider in the
        // capture phase, which would steal drags that start on the pane title
        // bar right below it. Let the children see events first.
        let ctrls = p.observe_controllers();
        for i in 0..ctrls.n_items() {
            if let Some(c) = ctrls.item(i).and_downcast::<gtk::EventController>() {
                if c.is::<gtk::GestureDrag>() {
                    c.set_propagation_phase(gtk::PropagationPhase::Bubble);
                }
            }
        }
        p
    }

    /// Set a divider to a share of the available size once it has a size.
    fn set_ratio(p: &gtk::Paned, ratio: f64) {
        let ratio = ratio.clamp(0.05, 0.95);
        p.add_tick_callback(move |p, _| {
            let size = if p.orientation() == gtk::Orientation::Horizontal { p.width() } else { p.height() };
            if size > 0 {
                p.set_position((size as f64 * ratio).round() as i32);
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn detach(&self, w: &gtk::Widget) {
        let Some(parent) = w.parent() else { return };
        if let Some(p) = parent.downcast_ref::<gtk::Paned>() {
            if p.start_child().as_ref() == Some(w) {
                p.set_start_child(None::<&gtk::Widget>);
            } else {
                p.set_end_child(None::<&gtk::Widget>);
            }
        } else if let Some(b) = parent.downcast_ref::<gtk::Box>() {
            b.remove(w);
        }
    }

    /// Put `new` where `old` is in the tree.
    fn replace(&self, old: &gtk::Widget, new: &gtk::Widget) {
        let Some(parent) = old.parent() else { return };
        if let Some(p) = parent.downcast_ref::<gtk::Paned>() {
            if p.start_child().as_ref() == Some(old) {
                p.set_start_child(None::<&gtk::Widget>);
                p.set_start_child(Some(new));
            } else {
                p.set_end_child(None::<&gtk::Widget>);
                p.set_end_child(Some(new));
            }
        } else if let Some(b) = parent.downcast_ref::<gtk::Box>() {
            b.remove(old);
            b.append(new);
        }
    }

    /// Take a pane out of the tree; its sibling takes the parent's place.
    fn remove_from_tree(&self, pane: &Pane) {
        let w: gtk::Widget = pane.root.clone().upcast();
        let Some(parent) = w.parent() else { return };
        if let Ok(paned) = parent.clone().downcast::<gtk::Paned>() {
            let sibling = if paned.start_child().as_ref() == Some(&w) { paned.end_child() } else { paned.start_child() };
            paned.set_start_child(None::<&gtk::Widget>);
            paned.set_end_child(None::<&gtk::Widget>);
            if let Some(s) = sibling {
                self.replace(paned.upcast_ref(), &s);
            } else {
                self.detach(paned.upcast_ref());
            }
        } else {
            self.detach(&w);
        }
    }

    fn create_pane(self: &Rc<Self>, tabs: &[String], sessions: &[String], active: usize) -> Rc<Pane> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let p = Pane::new(self, id, tabs, sessions, active);
        self.panes.borrow_mut().push(p.clone());
        p
    }

    /// Replace the whole layout. Existing panes are reused in reading order;
    /// panes left over have their tabs moved into the last pane, so nothing
    /// that is running gets killed.
    pub fn apply_layout(self: &Rc<Self>, node: &Node, default_dir: Option<&str>) {
        self.unzoom();
        let existing = self.panes_in_order();
        for p in &existing {
            self.detach(p.root.upcast_ref());
        }
        if let Some(old) = self.tree_root() {
            self.host.remove(&old);
        }
        let fallback = default_dir
            .map(|s| s.to_string())
            .or_else(|| self.focused_pane().and_then(|p| p.active_tab()).map(|t| t.cwd()))
            .unwrap_or_else(crate::procinfo::home);
        let mut queue: VecDeque<Rc<Pane>> = existing.into();
        let mut placed: Vec<Rc<Pane>> = Vec::new();
        let root = self.build(node, &mut queue, &mut placed, &fallback);
        self.host.append(&root);
        if let Some(last) = placed.last().cloned() {
            for extra in queue {
                while let Some(t) = extra.take_tab(0) {
                    last.adopt_tab(t, false);
                }
                self.panes.borrow_mut().retain(|p| p.id != extra.id);
            }
        }
        let keep = if placed.iter().any(|p| p.id == self.focused.get()) { self.focused.get() } else { placed[0].id };
        self.focus_pane(keep);
    }

    fn build(
        self: &Rc<Self>,
        node: &Node,
        queue: &mut VecDeque<Rc<Pane>>,
        placed: &mut Vec<Rc<Pane>>,
        fallback: &str,
    ) -> gtk::Widget {
        match node {
            Node::Pane(st) => {
                let pane = queue.pop_front().unwrap_or_else(|| {
                    let tabs = if !st.tabs.is_empty() {
                        st.tabs.clone()
                    } else {
                        vec![st.cwd.clone().unwrap_or_else(|| fallback.to_string())]
                    };
                    self.create_pane(&tabs, &st.sessions, st.active)
                });
                placed.push(pane.clone());
                pane.root.clone().upcast()
            }
            Node::Split { horizontal, ratio, a, b } => {
                let p = Self::new_paned(*horizontal);
                let wa = self.build(a, queue, placed, fallback);
                let wb = self.build(b, queue, placed, fallback);
                p.set_start_child(Some(&wa));
                p.set_end_child(Some(&wb));
                Self::set_ratio(&p, *ratio);
                p.upcast()
            }
        }
    }

    pub fn snapshot(&self) -> Option<Node> {
        self.tree_root().and_then(|r| self.snap(&r))
    }

    fn snap(&self, w: &gtk::Widget) -> Option<Node> {
        if let Some(p) = w.downcast_ref::<gtk::Paned>() {
            let horizontal = p.orientation() == gtk::Orientation::Horizontal;
            let size = if horizontal { p.width() } else { p.height() };
            let ratio = if size > 0 { (p.position() as f64 / size as f64).clamp(0.05, 0.95) } else { 0.5 };
            let a = p.start_child().and_then(|c| self.snap(&c));
            let b = p.end_child().and_then(|c| self.snap(&c));
            match (a, b) {
                (Some(a), Some(b)) => Some(Node::Split { horizontal, ratio, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            }
        } else {
            let pane = self.pane_by_widget(w)?;
            Some(Node::Pane(PaneState { tabs: pane.tab_cwds(), sessions: pane.tab_sessions(), active: pane.active.get(), cwd: None }))
        }
    }

    // ---------- focus ----------

    pub fn focus_pane(self: &Rc<Self>, id: u32) {
        let Some(pane) = self.pane(id) else { return };
        let prev = self.focused.replace(id);
        if prev != id {
            if let Some(p) = self.pane(prev) {
                p.set_focused(false);
            }
        }
        pane.set_focused(true);
        if let Some(t) = pane.active_tab() {
            t.set_attention(self, false);
            self.grab_terminal_focus(&t);
        }
        self.update_title();
    }

    pub fn grab_terminal_focus(&self, tab: &Rc<Tab>) {
        if tab.term.has_focus() {
            return;
        }
        if !tab.term.grab_focus() {
            let t = tab.clone();
            glib::idle_add_local_once(move || {
                t.term.grab_focus();
            });
        }
    }

    pub fn on_terminal_focus(self: &Rc<Self>, tab: &Rc<Tab>) {
        let id = tab.pane_id.get();
        if self.focused.get() != id {
            self.focus_pane(id);
        }
        tab.set_attention(self, false);
    }

    /// The user is looking at this tab right now.
    pub fn is_tab_watched(&self, tab: &Rc<Tab>) -> bool {
        if !self.window.is_active() {
            return false;
        }
        let id = tab.pane_id.get();
        id == self.focused.get() && self.pane(id).and_then(|p| p.active_tab()).is_some_and(|t| Rc::ptr_eq(&t, tab))
    }

    fn update_title(&self) {
        let t = self
            .focused_pane()
            .and_then(|p| p.active_tab())
            .map(|t| {
                let i = t.info.borrow();
                match &i.command {
                    Some(c) => format!("{c} — {}", crate::procinfo::tildify(&i.cwd)),
                    None => crate::procinfo::tildify(&i.cwd),
                }
            })
            .unwrap_or_default();
        self.window.set_title(Some(&format!("{t} · gridterm")));
    }

    fn neighbour(&self, id: u32, dir: Dir) -> Option<Rc<Pane>> {
        let cur = self.pane(id)?;
        let rc = cur.root.compute_bounds(&self.window)?;
        let (cx, cy, cw, ch) = (rc.x() as f64, rc.y() as f64, rc.width() as f64, rc.height() as f64);
        let mut best: Option<(f64, f64, Rc<Pane>)> = None;
        for p in self.panes.borrow().iter() {
            if p.id == id || !p.root.is_drawable() {
                continue;
            }
            let Some(r) = p.root.compute_bounds(&self.window) else { continue };
            let (x, y, w, h) = (r.x() as f64, r.y() as f64, r.width() as f64, r.height() as f64);
            let overlap_v = (cy + ch).min(y + h) - cy.max(y);
            let overlap_h = (cx + cw).min(x + w) - cx.max(x);
            let (gap, overlap, perp) = match dir {
                Dir::Left => (cx - (x + w), overlap_v, ((y + h / 2.0) - (cy + ch / 2.0)).abs()),
                Dir::Right => (x - (cx + cw), overlap_v, ((y + h / 2.0) - (cy + ch / 2.0)).abs()),
                Dir::Up => (cy - (y + h), overlap_h, ((x + w / 2.0) - (cx + cw / 2.0)).abs()),
                Dir::Down => (y - (cy + ch), overlap_h, ((x + w / 2.0) - (cx + cw / 2.0)).abs()),
            };
            if gap < -8.0 || overlap <= 0.0 {
                continue;
            }
            let better = match &best {
                None => true,
                Some((bg, bp, _)) => gap < *bg - 1.0 || ((gap - *bg).abs() <= 1.0 && perp < *bp),
            };
            if better {
                best = Some((gap, perp, p.clone()));
            }
        }
        best.map(|b| b.2)
    }

    // ---------- operations ----------

    pub fn split(self: &Rc<Self>, horizontal: bool) {
        self.unzoom();
        let Some(pane) = self.focused_pane() else { return };
        let cwd = pane.active_tab().map(|t| t.cwd()).unwrap_or_else(crate::procinfo::home);
        let newp = self.create_pane(&[cwd], &[], 0);
        let w: gtk::Widget = pane.root.clone().upcast();
        let paned = Self::new_paned(horizontal);
        self.replace(&w, paned.upcast_ref());
        paned.set_start_child(Some(&w));
        paned.set_end_child(Some(&newp.root));
        Self::set_ratio(&paned, 0.5);
        self.focus_pane(newp.id);
    }

    fn new_tab(self: &Rc<Self>) {
        let Some(pane) = self.focused_pane() else { return };
        let cwd = pane.active_tab().map(|t| t.cwd()).unwrap_or_else(crate::procinfo::home);
        let tab = Tab::new(self, pane.id, &cwd, None);
        pane.adopt_tab(tab, true);
    }

    pub fn close_tab(self: &Rc<Self>, tab: &Rc<Tab>, confirm: bool) {
        if confirm && self.cfg.confirm_close {
            if let Some(cmd) = tab.busy() {
                let (me, t) = (self.clone(), tab.clone());
                dialogs::confirm(
                    self,
                    "Close this tab?",
                    &format!("“{cmd}” is still running in it and will be stopped."),
                    "Close Tab",
                    move || me.close_tab(&t, false),
                );
                return;
            }
        }
        let Some(pane) = self.pane(tab.pane_id.get()) else { return };
        let Some(idx) = pane.index_of(tab) else { return };
        pane.take_tab(idx);
        if let Some(s) = &tab.session {
            crate::tmux::kill(s);
        }
        if pane.tabs.borrow().is_empty() {
            self.close_pane(pane.id, false);
        } else if self.focused.get() == pane.id {
            if let Some(t) = pane.active_tab() {
                self.grab_terminal_focus(&t);
            }
        }
    }

    pub fn on_tab_exited(self: &Rc<Self>, tab: &Rc<Tab>) {
        if self.pane(tab.pane_id.get()).is_some_and(|p| p.index_of(tab).is_some()) {
            self.close_tab(tab, false);
        }
    }

    pub fn close_pane(self: &Rc<Self>, id: u32, confirm: bool) {
        let Some(pane) = self.pane(id) else { return };
        if confirm && self.cfg.confirm_close {
            let busy = pane.busy();
            if !busy.is_empty() {
                let me = self.clone();
                dialogs::confirm(
                    self,
                    "Close this pane?",
                    &format!("Still running: {}. They will be stopped.", busy.join(", ")),
                    "Close Pane",
                    move || me.close_pane(id, false),
                );
                return;
            }
        }
        if self.zoomed.get().is_some() {
            self.unzoom();
        }
        // Next focus: the first pane of the sibling subtree.
        let next = pane.root.parent().and_then(|par| par.downcast::<gtk::Paned>().ok()).and_then(|paned| {
            let w: gtk::Widget = pane.root.clone().upcast();
            let sib = if paned.start_child().as_ref() == Some(&w) { paned.end_child() } else { paned.start_child() };
            sib.and_then(|s| {
                let mut v = Vec::new();
                self.collect(&s, &mut v);
                v.into_iter().next()
            })
        });
        for t in pane.tabs.borrow().iter() {
            if let Some(s) = &t.session {
                crate::tmux::kill(s);
            }
        }
        self.remove_from_tree(&pane);
        self.panes.borrow_mut().retain(|p| p.id != id);
        drop(pane);
        if self.panes.borrow().is_empty() {
            self.session.forget();
            self.close_confirmed.set(true);
            self.window.close();
            return;
        }
        let next = next.or_else(|| self.panes.borrow().first().cloned());
        if let Some(n) = next {
            self.focus_pane(n.id);
        }
    }

    fn toggle_zoom(self: &Rc<Self>) {
        if self.zoomed.get().is_some() {
            self.unzoom();
            return;
        }
        let Some(pane) = self.focused_pane() else { return };
        if self.panes.borrow().len() < 2 {
            return;
        }
        let mut w: gtk::Widget = pane.root.clone().upcast();
        while let Some(parent) = w.parent() {
            if let Some(p) = parent.downcast_ref::<gtk::Paned>() {
                let other = if p.start_child().as_ref() == Some(&w) { p.end_child() } else { p.start_child() };
                if let Some(o) = other {
                    o.set_visible(false);
                }
            } else {
                break;
            }
            w = parent;
        }
        self.zoomed.set(Some(pane.id));
        pane.set_zoom_badge(true);
        if let Some(t) = pane.active_tab() {
            self.grab_terminal_focus(&t);
        }
    }

    fn unzoom(&self) {
        let Some(id) = self.zoomed.take() else { return };
        fn show_all(w: &gtk::Widget) {
            if let Some(p) = w.downcast_ref::<gtk::Paned>() {
                for c in [p.start_child(), p.end_child()].into_iter().flatten() {
                    c.set_visible(true);
                    show_all(&c);
                }
            }
        }
        if let Some(r) = self.tree_root() {
            show_all(&r);
        }
        if let Some(p) = self.pane(id) {
            p.set_zoom_badge(false);
        }
    }

    fn swap(self: &Rc<Self>, a: &Rc<Pane>, b: &Rc<Pane>) {
        if a.id == b.id {
            return;
        }
        self.unzoom();
        let wa: gtk::Widget = a.root.clone().upcast();
        let wb: gtk::Widget = b.root.clone().upcast();
        let pa = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let pb = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.replace(&wa, pa.upcast_ref());
        self.replace(&wb, pb.upcast_ref());
        self.replace(pa.upcast_ref(), &wb);
        self.replace(pb.upcast_ref(), &wa);
    }

    fn swap_dir(self: &Rc<Self>, dir: Dir) {
        let Some(cur) = self.focused_pane() else { return };
        self.unzoom();
        if let Some(other) = self.neighbour(cur.id, dir) {
            self.swap(&cur, &other);
            self.focus_pane(cur.id);
        }
    }

    fn move_focus(self: &Rc<Self>, dir: Dir) {
        let Some(cur) = self.focused_pane() else { return };
        self.unzoom();
        if let Some(n) = self.neighbour(cur.id, dir) {
            self.focus_pane(n.id);
        }
    }

    pub fn set_dragging(&self, on: bool) {
        for p in self.panes.borrow().iter() {
            p.show_catcher(on);
        }
    }

    pub fn drop_pane(self: &Rc<Self>, src: u32, tgt: u32, zone: Zone) {
        self.set_dragging(false);
        if src == tgt || zone == Zone::None {
            return;
        }
        let (Some(s), Some(t)) = (self.pane(src), self.pane(tgt)) else { return };
        self.unzoom();
        if zone == Zone::Center {
            self.swap(&s, &t);
            self.focus_pane(src);
            return;
        }
        self.remove_from_tree(&s);
        let horizontal = matches!(zone, Zone::Left | Zone::Right);
        let w: gtk::Widget = t.root.clone().upcast();
        let paned = Self::new_paned(horizontal);
        self.replace(&w, paned.upcast_ref());
        if matches!(zone, Zone::Left | Zone::Top) {
            paned.set_start_child(Some(&s.root));
            paned.set_end_child(Some(&w));
        } else {
            paned.set_start_child(Some(&w));
            paned.set_end_child(Some(&s.root));
        }
        Self::set_ratio(&paned, 0.5);
        self.focus_pane(src);
    }

    fn balance(&self) {
        fn span(w: &gtk::Widget, horizontal: bool) -> f64 {
            match w.downcast_ref::<gtk::Paned>() {
                Some(p) => {
                    let a = p.start_child().map(|c| span(&c, horizontal)).unwrap_or(1.0);
                    let b = p.end_child().map(|c| span(&c, horizontal)).unwrap_or(1.0);
                    if (p.orientation() == gtk::Orientation::Horizontal) == horizontal { a + b } else { a.max(b) }
                }
                None => 1.0,
            }
        }
        fn walk(w: &gtk::Widget) {
            if let Some(p) = w.downcast_ref::<gtk::Paned>() {
                let h = p.orientation() == gtk::Orientation::Horizontal;
                let (Some(a), Some(b)) = (p.start_child(), p.end_child()) else { return };
                let (sa, sb) = (span(&a, h), span(&b, h));
                let size = if h { p.width() } else { p.height() };
                if size > 0 {
                    p.set_position((size as f64 * sa / (sa + sb)).round() as i32);
                }
                walk(&a);
                walk(&b);
            }
        }
        self.unzoom();
        if let Some(r) = self.tree_root() {
            walk(&r);
        }
    }

    fn set_font_scale(&self, s: f64) {
        let s = s.clamp(0.3, 4.0);
        self.font_scale.set(s);
        for p in self.panes.borrow().iter() {
            for t in p.tabs.borrow().iter() {
                t.term.set_font_scale(s);
            }
        }
    }

    pub fn run(self: &Rc<Self>, action: Action) {
        let tab = || self.focused_pane().and_then(|p| p.active_tab());
        match action {
            Action::SplitRight => self.split(true),
            Action::SplitDown => self.split(false),
            Action::NewTab => self.new_tab(),
            Action::CloseTab => {
                if let Some(t) = tab() {
                    self.close_tab(&t, true);
                }
            }
            Action::ClosePane => {
                if let Some(p) = self.focused_pane() {
                    self.close_pane(p.id, true);
                }
            }
            Action::NextTab | Action::PrevTab => {
                if let Some(p) = self.focused_pane() {
                    let n = p.tabs.borrow().len();
                    if n > 1 {
                        let a = p.active.get();
                        let next = if action == Action::NextTab { (a + 1) % n } else { (a + n - 1) % n };
                        p.set_active(next);
                    }
                }
            }
            Action::FocusLeft => self.move_focus(Dir::Left),
            Action::FocusRight => self.move_focus(Dir::Right),
            Action::FocusUp => self.move_focus(Dir::Up),
            Action::FocusDown => self.move_focus(Dir::Down),
            Action::SwapMode => {
                self.swap_mode.set(true);
                if let Some(p) = self.focused_pane() {
                    p.root.add_css_class("gt-attention");
                }
            }
            Action::Zoom => self.toggle_zoom(),
            Action::Balance => self.balance(),
            Action::Copy => {
                if let Some(t) = tab() {
                    t.term.copy_clipboard_format(vte4::Format::Text);
                }
            }
            Action::Paste => {
                if let Some(t) = tab() {
                    t.term.paste_clipboard();
                }
            }
            Action::GridDialog => dialogs::grid_editor(self),
            Action::LoadPreset => dialogs::load_layout(self),
            Action::SavePreset => dialogs::save_layout(self),
            Action::FontBigger => self.set_font_scale(self.font_scale.get() * 1.1),
            Action::FontSmaller => self.set_font_scale(self.font_scale.get() / 1.1),
            Action::FontReset => self.set_font_scale(1.0),
            Action::NewWindow => {
                let exe = std::env::current_exe().unwrap_or_else(|_| "gridterm".into());
                let cwd = tab().map(|t| t.cwd()).unwrap_or_else(crate::procinfo::home);
                if let Err(e) = std::process::Command::new(exe).current_dir(cwd).spawn() {
                    dialogs::message(self, "Cannot open a new window", &e.to_string());
                }
            }
            Action::Fullscreen => {
                if self.window.is_fullscreen() {
                    self.window.unfullscreen();
                } else {
                    self.window.fullscreen();
                }
            }
            Action::RemotePrivate => {
                if let Some(t) = tab() {
                    if t.session.is_some() {
                        t.set_private(!t.private.get());
                        if let Some(p) = self.focused_pane() {
                            p.update_labels();
                        }
                    } else {
                        dialogs::message(self, "Remote access", "This tab does not run in tmux. Set [remote] tmux = true in config.toml, then open a new tab.");
                    }
                }
            }
            Action::Remote => self.toggle_remote(),
            Action::Help => dialogs::help(self),
        }
    }

    // ---------- setup ----------

    fn install_header_bar(self: &Rc<Self>) {
        let hb = gtk::HeaderBar::new();
        let mk = |icon: &str, label: &str, tip: &str, action: Action| {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.append(&gtk::Image::from_icon_name(icon));
            content.append(&gtk::Label::new(Some(label)));
            let b = gtk::Button::new();
            b.set_child(Some(&content));
            b.set_tooltip_text(Some(tip));
            b.set_focus_on_click(false);
            let w = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(win) = w.upgrade() {
                    win.run(action);
                }
            });
            b
        };
        hb.pack_start(&mk("view-grid-symbolic", "Grid", "Design a grid: merge cells, resize, set folders (Ctrl+Shift+G)", Action::GridDialog));
        hb.pack_start(&mk("view-list-symbolic", "Layouts", "Load a layout preset (Ctrl+Shift+L)", Action::LoadPreset));
        hb.pack_start(&mk("document-save-symbolic", "Save", "Save this layout as a preset (Ctrl+Shift+S)", Action::SavePreset));
        let help = gtk::Button::from_icon_name("help-about-symbolic");
        help.set_tooltip_text(Some("Shortcuts (Ctrl+Shift+?)"));
        help.set_focus_on_click(false);
        let w = Rc::downgrade(self);
        help.connect_clicked(move |_| {
            if let Some(win) = w.upgrade() {
                win.run(Action::Help);
            }
        });
        hb.pack_end(&help);
        let balance = gtk::Button::from_icon_name("view-dual-symbolic");
        balance.set_tooltip_text(Some("Make all panes equal (Ctrl+Shift+B)"));
        balance.set_focus_on_click(false);
        let w = Rc::downgrade(self);
        balance.connect_clicked(move |_| {
            if let Some(win) = w.upgrade() {
                win.run(Action::Balance);
            }
        });
        hb.pack_end(&balance);
        let neww = gtk::Button::from_icon_name("window-new-symbolic");
        neww.set_tooltip_text(Some("New window (Ctrl+Shift+N)"));
        neww.set_focus_on_click(false);
        let w = Rc::downgrade(self);
        neww.connect_clicked(move |_| {
            if let Some(win) = w.upgrade() {
                win.run(Action::NewWindow);
            }
        });
        hb.pack_end(&neww);
        let full = gtk::Button::from_icon_name("view-fullscreen-symbolic");
        full.set_tooltip_text(Some("Full screen (F11 or Ctrl+Shift+F; same key to leave)"));
        full.set_focus_on_click(false);
        let w = Rc::downgrade(self);
        full.connect_clicked(move |_| {
            if let Some(win) = w.upgrade() {
                win.run(Action::Fullscreen);
            }
        });
        hb.pack_end(&full);
        if self.tmux_conf.is_some() {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.append(&gtk::Image::from_icon_name("network-wireless-symbolic"));
            content.append(&gtk::Label::new(Some("Remote")));
            let rb = gtk::ToggleButton::new();
            rb.set_child(Some(&content));
            rb.set_tooltip_text(Some("Remote access on / off (gridterm-remote and its Cloudflare tunnel)"));
            rb.set_focus_on_click(false);
            rb.set_sensitive(false);
            let w = Rc::downgrade(self);
            rb.connect_clicked(move |b| {
                if let Some(win) = w.upgrade() {
                    // The button shows the service state, not the click.
                    let want = b.is_active();
                    b.set_active(win.remote_on.get().unwrap_or(false));
                    if want != win.remote_on.get().unwrap_or(false) {
                        win.toggle_remote();
                    }
                }
            });
            hb.pack_start(&rb);
            *self.remote_button.borrow_mut() = Some(rb);
        }
        self.window.set_titlebar(Some(&hb));
        *self.header.borrow_mut() = Some(hb);
        // The title bar disappears in full screen; it comes back on leaving it.
        let w = Rc::downgrade(self);
        self.window.connect_fullscreened_notify(move |win_| {
            if let Some(win) = w.upgrade() {
                if let Some(hb) = win.header.borrow().as_ref() {
                    hb.set_visible(!win_.is_fullscreen());
                }
            }
        });
    }

    fn install_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, keyval, _code, state| {
            let Some(win) = w.upgrade() else { return glib::Propagation::Proceed };
            let mods = state
                & (gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::SHIFT_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK);
            if win.swap_mode.get() {
                let dir = match keyval {
                    gdk::Key::Left => Some(Dir::Left),
                    gdk::Key::Right => Some(Dir::Right),
                    gdk::Key::Up => Some(Dir::Up),
                    gdk::Key::Down => Some(Dir::Down),
                    gdk::Key::Shift_L | gdk::Key::Shift_R | gdk::Key::Control_L | gdk::Key::Control_R => {
                        return glib::Propagation::Stop;
                    }
                    _ => None,
                };
                win.swap_mode.set(false);
                if let Some(p) = win.focused_pane() {
                    p.root.remove_css_class("gt-attention");
                    p.update_attention();
                }
                if let Some(d) = dir {
                    win.swap_dir(d);
                }
                return glib::Propagation::Stop;
            }
            use gtk::glib::translate::IntoGlib;
            let kv = keyval.to_lower().into_glib();
            for (action, k, m) in &win.cfg.keys {
                if *k == kv && *m == mods {
                    win.run(*action);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    fn install_close_handler(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(win) = w.upgrade() else { return glib::Propagation::Proceed };
            if win.close_confirmed.get() {
                return glib::Propagation::Proceed;
            }
            win.save_session();
            let busy: Vec<String> = win.panes.borrow().iter().flat_map(|p| p.busy()).collect();
            if busy.is_empty() || !win.cfg.confirm_close {
                win.end_sessions();
                return glib::Propagation::Proceed;
            }
            let me = win.clone();
            dialogs::confirm(
                &win,
                "Close this window?",
                &format!("Still running: {}. They will be stopped.", busy.join(", ")),
                "Close Window",
                move || {
                    me.end_sessions();
                    me.close_confirmed.set(true);
                    me.window.close();
                },
            );
            glib::Propagation::Stop
        });
    }

    fn install_timers(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        let tick = Cell::new(0u32);
        glib::timeout_add_local(Duration::from_millis(500), move || {
            let Some(win) = w.upgrade() else { return glib::ControlFlow::Break };
            let n = tick.get().wrapping_add(1);
            tick.set(n);
            let panes = win.panes.borrow().clone();
            for p in &panes {
                for t in p.tabs.borrow().clone().iter() {
                    let watched = win.is_tab_watched(t);
                    t.check_quiet(&win, watched, win.cfg.busy_min, win.cfg.quiet_alert);
                }
            }
            if n.is_multiple_of(2) {
                for p in &panes {
                    p.refresh();
                }
                win.update_title();
                if win.tmux_conf.is_some() {
                    win.write_remote_status();
                    win.update_remote_badges();
                }
            }
            if win.tmux_conf.is_some() && n.is_multiple_of(6) {
                win.poll_remote_state();
            }
            if n.is_multiple_of(60) {
                win.save_session();
            }
            glib::ControlFlow::Continue
        });
        // Focus comes back to the window: clear the alert on what you look at.
        let w = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |_| {
            if let Some(win) = w.upgrade() {
                if win.window.is_active() {
                    if let Some(t) = win.focused_pane().and_then(|p| p.active_tab()) {
                        t.set_attention(&win, false);
                    }
                }
            }
        });
    }

    // ---------- remote access (tmux mode) ----------

    /// The window is closing for good: end its tmux sessions too.
    fn end_sessions(&self) {
        for p in self.panes.borrow().iter() {
            for t in p.tabs.borrow().iter() {
                if let Some(s) = &t.session {
                    crate::tmux::kill(s);
                }
            }
        }
        crate::remote::remove_status(&self.session.name);
    }

    fn status_node(&self, w: &gtk::Widget) -> Option<serde_json::Value> {
        use serde_json::json;
        if let Some(p) = w.downcast_ref::<gtk::Paned>() {
            let horizontal = p.orientation() == gtk::Orientation::Horizontal;
            let size = if horizontal { p.width() } else { p.height() };
            let ratio = if size > 0 { (p.position() as f64 / size as f64).clamp(0.05, 0.95) } else { 0.5 };
            let a = p.start_child().and_then(|c| self.status_node(&c));
            let b = p.end_child().and_then(|c| self.status_node(&c));
            return match (a, b) {
                (Some(a), Some(b)) => Some(json!({"split": if horizontal { "h" } else { "v" }, "ratio": ratio, "a": a, "b": b})),
                (a, b) => a.or(b),
            };
        }
        let pane = self.pane_by_widget(w)?;
        let tabs: Vec<serde_json::Value> = pane
            .tabs
            .borrow()
            .iter()
            .filter_map(|t| {
                let s = t.session.as_ref()?;
                let i = t.info.borrow();
                Some(json!({
                    "session": s,
                    "cwd": crate::procinfo::tildify(&i.cwd),
                    "branch": i.branch,
                    "command": i.command,
                    "title": i.title,
                    "attention": t.attention.get(),
                    "private": t.private.get(),
                }))
            })
            .collect();
        Some(json!({"pane": pane.id, "active": pane.active.get(), "focused": pane.id == self.focused.get(), "tabs": tabs}))
    }

    /// Tell gridterm-remote what this window shows (written when it changes).
    fn write_remote_status(&self) {
        let Some(root) = self.tree_root() else { return };
        let Some(layout) = self.status_node(&root) else { return };
        let v = serde_json::json!({
            "version": 1,
            "pid": std::process::id(),
            "window": self.session.name,
            "layout": layout,
        });
        let text = v.to_string();
        if *self.last_status.borrow() != text {
            crate::remote::write_status(&self.session.name, &text);
            *self.last_status.borrow_mut() = text;
        }
    }

    fn update_remote_badges(&self) {
        let viewers = crate::remote::viewers();
        for p in self.panes.borrow().iter() {
            let mut who: Vec<String> = Vec::new();
            for t in p.tabs.borrow().iter() {
                if let Some(v) = t.session.as_ref().and_then(|s| viewers.get(s)) {
                    who.extend(v.iter().cloned());
                }
            }
            p.set_remote_badge(&who);
        }
    }

    fn poll_remote_state(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        crate::remote::service_active(move |on| {
            if let Some(win) = w.upgrade() {
                win.remote_on.set(on);
                if let Some(b) = win.remote_button.borrow().as_ref() {
                    b.set_sensitive(on.is_some());
                    b.set_active(on.unwrap_or(false));
                    if on.is_none() {
                        b.set_tooltip_text(Some("Remote access is not installed (see docs/remote.md)"));
                    }
                }
            }
        });
    }

    fn toggle_remote(self: &Rc<Self>) {
        let Some(on) = self.remote_on.get() else {
            dialogs::message(self, "Remote access", "gridterm-remote is not installed. See docs/remote.md.");
            return;
        };
        let w = Rc::downgrade(self);
        crate::remote::set_service(!on, move |err| {
            if let Some(win) = w.upgrade() {
                if let Some(e) = err {
                    dialogs::message(&win, "Remote access", &e);
                }
                win.poll_remote_state();
            }
        });
    }

    pub fn save_session(&self) {
        let Some(layout) = self.snapshot() else { return };
        let maximized = self.window.is_maximized();
        let fullscreen = self.window.is_fullscreen();
        let (width, height) = if maximized || fullscreen {
            self.window.default_size()
        } else {
            (self.window.width(), self.window.height())
        };
        self.session.save(&SavedWindow { width, height, maximized, fullscreen, font_scale: self.font_scale.get(), layout });
    }
}
