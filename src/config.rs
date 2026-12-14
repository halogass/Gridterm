//! Configuration: `~/.config/gridterm/config.toml`, with defaults taken from
//! the default gnome-terminal profile when it exists.

use gtk::gio;
use gtk::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    font: Option<String>,
    shell: Option<String>,
    scrollback: Option<i64>,
    cursor_shape: Option<String>,
    cursor_blink: Option<bool>,
    bold_is_bright: Option<bool>,
    colors: RawColors,
    ui: RawUi,
    keys: HashMap<String, KeySpec>,
    preset: Vec<GridPreset>,
    remote: RawRemote,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawRemote {
    tmux: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawColors {
    foreground: Option<String>,
    background: Option<String>,
    cursor: Option<String>,
    palette: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawUi {
    accent: Option<String>,
    attention: Option<String>,
    border_width: Option<i32>,
    quiet_alert_seconds: Option<f64>,
    busy_min_seconds: Option<f64>,
    confirm_close: Option<bool>,
    header_bar: Option<bool>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum KeySpec {
    One(String),
    Many(Vec<String>),
}

/// A layout template written like CSS `grid-template-areas`: the same name in
/// several cells merges them into one pane.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct GridPreset {
    pub name: String,
    pub areas: Vec<String>,
    /// Relative column widths, e.g. `[2, 1]`.
    #[serde(default)]
    pub columns: Vec<f64>,
    /// Relative row heights.
    #[serde(default)]
    pub rows: Vec<f64>,
    /// Starting folder per area name.
    #[serde(default)]
    pub cwd: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    SplitRight,
    SplitDown,
    NewTab,
    CloseTab,
    ClosePane,
    NextTab,
    PrevTab,
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    SwapMode,
    Zoom,
    Balance,
    Copy,
    Paste,
    GridDialog,
    LoadPreset,
    SavePreset,
    FontBigger,
    FontSmaller,
    FontReset,
    NewWindow,
    Fullscreen,
    RemotePrivate,
    Remote,
    Help,
}

impl Action {
    pub const ALL: &'static [(Action, &'static str, &'static [&'static str], &'static str)] = &[
        (Action::SplitRight, "split_right", &["<Ctrl><Shift>d"], "Split pane: new pane on the right"),
        (Action::SplitDown, "split_down", &["<Ctrl><Shift>e"], "Split pane: new pane below"),
        (Action::NewTab, "new_tab", &["<Ctrl><Shift>t"], "New tab in this pane (same folder)"),
        (Action::CloseTab, "close_tab", &["<Ctrl><Shift>w"], "Close tab"),
        (Action::ClosePane, "close_pane", &["<Ctrl><Shift>q"], "Close pane (all its tabs)"),
        (Action::NextTab, "next_tab", &["<Ctrl><Shift>Page_Down", "<Ctrl>Page_Down"], "Next tab in pane"),
        (Action::PrevTab, "prev_tab", &["<Ctrl><Shift>Page_Up", "<Ctrl>Page_Up"], "Previous tab in pane"),
        (Action::FocusLeft, "focus_left", &["<Ctrl><Shift>Left"], "Focus pane to the left"),
        (Action::FocusRight, "focus_right", &["<Ctrl><Shift>Right"], "Focus pane to the right"),
        (Action::FocusUp, "focus_up", &["<Ctrl><Shift>Up"], "Focus pane above"),
        (Action::FocusDown, "focus_down", &["<Ctrl><Shift>Down"], "Focus pane below"),
        (Action::SwapMode, "swap", &["<Ctrl><Shift>x"], "Swap: then press an arrow to swap with that neighbour"),
        (Action::Zoom, "zoom", &["<Ctrl><Shift>z"], "Zoom / unzoom pane"),
        (Action::Balance, "balance", &["<Ctrl><Shift>b"], "Make all splits equal"),
        (Action::Copy, "copy", &["<Ctrl><Shift>c"], "Copy"),
        (Action::Paste, "paste", &["<Ctrl><Shift>v"], "Paste"),
        (Action::GridDialog, "grid", &["<Ctrl><Shift>g"], "Grid editor (rows x columns, merged cells)"),
        (Action::LoadPreset, "load_layout", &["<Ctrl><Shift>l"], "Load a layout preset"),
        (Action::SavePreset, "save_layout", &["<Ctrl><Shift>s"], "Save current layout as a preset"),
        (Action::FontBigger, "font_bigger", &["<Ctrl><Shift>plus", "<Ctrl><Shift>equal", "<Ctrl>plus", "<Ctrl>equal"], "Bigger font"),
        (Action::FontSmaller, "font_smaller", &["<Ctrl><Shift>minus", "<Ctrl><Shift>underscore", "<Ctrl>minus"], "Smaller font"),
        (Action::FontReset, "font_reset", &["<Ctrl><Shift>0", "<Ctrl><Shift>parenright", "<Ctrl>0"], "Reset font size"),
        (Action::NewWindow, "new_window", &["<Ctrl><Shift>n"], "New window (separate gridterm)"),
        (Action::Fullscreen, "fullscreen", &["F11", "<Ctrl><Shift>f"], "Full screen on / off (hides the title bar)"),
        (Action::RemotePrivate, "remote_private", &[], "Hide / show the active tab in remote access (tmux mode)"),
        (Action::Remote, "remote", &[], "Remote access on / off (tmux mode)"),
        (Action::Help, "help", &["<Ctrl><Shift>question", "<Ctrl><Shift>slash", "<Ctrl><Shift>F1"], "Show shortcuts"),
    ];
}

pub struct Config {
    pub font: String,
    pub shell: String,
    pub scrollback: i64,
    pub cursor_shape: String,
    pub cursor_blink: Option<bool>,
    pub bold_is_bright: bool,
    pub fg: String,
    pub bg: String,
    pub cursor: Option<String>,
    pub palette: Vec<String>,
    pub accent: String,
    pub attention: String,
    pub border_width: i32,
    pub quiet_alert: f64,
    pub busy_min: f64,
    pub confirm_close: bool,
    pub header_bar: bool,
    /// (action, keyval lowercased, modifiers)
    pub keys: Vec<(Action, u32, gtk::gdk::ModifierType)>,
    pub presets: Vec<GridPreset>,
    /// Run each tab in its own tmux session (needed for remote access).
    pub tmux: bool,
    pub warnings: Vec<String>,
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(crate::procinfo::home()).join(".config"));
    base.join("gridterm")
}

pub fn layouts_dir() -> PathBuf {
    config_dir().join("layouts")
}

struct Profile {
    font: Option<String>,
    fg: Option<String>,
    bg: Option<String>,
    cursor: Option<String>,
    palette: Option<Vec<String>>,
    scrollback: Option<i64>,
    cursor_shape: Option<String>,
    bold_is_bright: Option<bool>,
}

fn settings_for(id: &str, path: Option<&str>) -> Option<gio::Settings> {
    let src = gio::SettingsSchemaSource::default()?;
    let schema = src.lookup(id, true)?;
    Some(gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, path))
}

fn prefers_dark() -> bool {
    settings_for("org.gnome.desktop.interface", None)
        .map(|s| s.string("color-scheme") == "prefer-dark" || s.string("gtk-theme").ends_with("-dark"))
        .unwrap_or(true)
}

fn system_mono_font() -> Option<String> {
    settings_for("org.gnome.desktop.interface", None).map(|s| s.string("monospace-font-name").to_string())
}

/// Read the default gnome-terminal profile, if gnome-terminal is installed.
fn gnome_terminal_profile() -> Option<Profile> {
    let list = settings_for("org.gnome.Terminal.ProfilesList", None)?;
    let uuid = list.string("default");
    let path = format!("/org/gnome/terminal/legacy/profiles:/:{uuid}/");
    let p = settings_for("org.gnome.Terminal.Legacy.Profile", Some(&path))?;
    let font = if p.boolean("use-system-font") {
        system_mono_font()
    } else {
        Some(p.string("font").to_string())
    };
    let (fg, bg) = if p.boolean("use-theme-colors") {
        if prefers_dark() {
            ("#ffffff".to_string(), "#1e1e1e".to_string())
        } else {
            ("#171421".to_string(), "#ffffff".to_string())
        }
    } else {
        (p.string("foreground-color").to_string(), p.string("background-color").to_string())
    };
    let cursor = p.boolean("cursor-colors-set").then(|| p.string("cursor-background-color").to_string());
    let palette: Vec<String> = p.strv("palette").iter().map(|s| s.to_string()).collect();
    let scrollback = if p.boolean("scrollback-unlimited") { -1 } else { p.int("scrollback-lines") as i64 };
    Some(Profile {
        font,
        fg: Some(fg),
        bg: Some(bg),
        cursor,
        palette: (palette.len() == 16).then_some(palette),
        scrollback: Some(scrollback),
        cursor_shape: Some(p.string("cursor-shape").to_string()),
        bold_is_bright: Some(p.boolean("bold-is-bright")),
    })
}

const DEFAULT_PALETTE: [&str; 16] = [
    "#171421", "#c01c28", "#26a269", "#a2734c", "#12488b", "#a347ba", "#2aa1b3", "#d0cfcc",
    "#5e5c64", "#f66151", "#33da7a", "#e9ad0c", "#2a7bde", "#c061cb", "#33c7de", "#ffffff",
];

pub fn builtin_presets() -> Vec<GridPreset> {
    let p = |name: &str, areas: &[&str], columns: &[f64]| GridPreset {
        name: name.into(),
        areas: areas.iter().map(|s| s.to_string()).collect(),
        columns: columns.to_vec(),
        rows: vec![],
        cwd: HashMap::new(),
    };
    vec![
        p("1x2 side by side", &["a b"], &[]),
        p("2x2", &["a b", "c d"], &[]),
        p("2x3", &["a b c", "d e f"], &[]),
        p("3x3", &["a b c", "d e f", "g h i"], &[]),
        p("big left + 2 right", &["a b", "a c"], &[3.0, 2.0]),
        p("big left + 3 right", &["a b", "a c", "a d"], &[3.0, 2.0]),
        p("big top + 2 below", &["a a", "b c"], &[]),
        p("portrait 3 rows", &["a", "b", "c"], &[]),
        p("portrait 2 + 2x2", &["a a", "b c", "d e"], &[]),
    ]
}

fn parse_accel(s: &str) -> Option<(u32, gtk::gdk::ModifierType)> {
    let (key, mods) = gtk::accelerator_parse(s)?;
    Some((key.to_lower().into_glib_u32(), mods))
}

trait KeyvalU32 {
    fn into_glib_u32(self) -> u32;
}
impl KeyvalU32 for gtk::gdk::Key {
    fn into_glib_u32(self) -> u32 {
        use gtk::glib::translate::IntoGlib;
        self.into_glib()
    }
}

pub fn path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn load() -> Config {
    let mut warnings = Vec::new();
    let path = path();
    if !path.exists() {
        let _ = std::fs::create_dir_all(config_dir());
        let _ = std::fs::write(&path, DEFAULT_CONFIG_TEXT);
    }
    let raw: RawConfig = match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str(&text) {
            Ok(r) => r,
            Err(e) => {
                warnings.push(format!("{}: {e}", path.display()));
                RawConfig::default()
            }
        },
        Err(_) => RawConfig::default(),
    };
    let prof = gnome_terminal_profile();
    let dark = prefers_dark();

    let font = raw
        .font
        .or_else(|| prof.as_ref().and_then(|p| p.font.clone()))
        .or_else(system_mono_font)
        .unwrap_or_else(|| "Monospace 12".into());
    let fg = raw.colors.foreground.or_else(|| prof.as_ref().and_then(|p| p.fg.clone()))
        .unwrap_or_else(|| if dark { "#ffffff".into() } else { "#171421".into() });
    let bg = raw.colors.background.or_else(|| prof.as_ref().and_then(|p| p.bg.clone()))
        .unwrap_or_else(|| if dark { "#1e1e1e".into() } else { "#ffffff".into() });
    let cursor = raw.colors.cursor.or_else(|| prof.as_ref().and_then(|p| p.cursor.clone()));
    let palette = raw
        .colors
        .palette
        .filter(|p| {
            let ok = p.len() == 16 || p.len() == 8;
            if !ok {
                warnings.push("colors.palette must have 8 or 16 colours; ignored".into());
            }
            ok
        })
        .or_else(|| prof.as_ref().and_then(|p| p.palette.clone()))
        .unwrap_or_else(|| DEFAULT_PALETTE.iter().map(|s| s.to_string()).collect());

    let mut keys = Vec::new();
    for (action, name, defaults, _) in Action::ALL {
        let specs: Vec<String> = match raw.keys.get(*name) {
            Some(KeySpec::One(s)) => vec![s.clone()],
            Some(KeySpec::Many(v)) => v.clone(),
            None => defaults.iter().map(|s| s.to_string()).collect(),
        };
        for s in specs {
            if s.is_empty() {
                continue;
            }
            match parse_accel(&s) {
                Some((k, m)) => keys.push((*action, k, m)),
                None => warnings.push(format!("keys.{name}: cannot parse \"{s}\"")),
            }
        }
    }
    for k in raw.keys.keys() {
        if !Action::ALL.iter().any(|(_, n, _, _)| n == k) {
            warnings.push(format!("keys.{k}: unknown action"));
        }
    }

    let mut presets = builtin_presets();
    for p in raw.preset {
        presets.retain(|b| b.name != p.name);
        presets.push(p);
    }

    Config {
        font,
        shell: raw.shell.unwrap_or_else(|| std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into())),
        scrollback: raw.scrollback.or(prof.as_ref().and_then(|p| p.scrollback)).unwrap_or(10000),
        cursor_shape: raw.cursor_shape.or(prof.as_ref().and_then(|p| p.cursor_shape.clone())).unwrap_or_else(|| "block".into()),
        cursor_blink: raw.cursor_blink,
        bold_is_bright: raw.bold_is_bright.or(prof.as_ref().and_then(|p| p.bold_is_bright)).unwrap_or(false),
        fg,
        bg,
        cursor,
        palette,
        accent: raw.ui.accent.unwrap_or_else(|| "#e95420".into()),
        attention: raw.ui.attention.unwrap_or_else(|| "#f6d32d".into()),
        border_width: raw.ui.border_width.unwrap_or(2).clamp(0, 10),
        quiet_alert: raw.ui.quiet_alert_seconds.unwrap_or(3.0),
        busy_min: raw.ui.busy_min_seconds.unwrap_or(2.0),
        confirm_close: raw.ui.confirm_close.unwrap_or(true),
        header_bar: raw.ui.header_bar.unwrap_or(true),
        keys,
        presets,
        tmux: raw.remote.tmux.unwrap_or(false),
        warnings,
    }
}

pub const DEFAULT_CONFIG_TEXT: &str = r##"# gridterm configuration
# Anything left commented out is taken from your default gnome-terminal
# profile (font, colours, scrollback), or from gridterm's built-in defaults.
# Changes apply to new gridterm windows.

# font = "Ubuntu Sans Mono 13"
# shell = "/bin/bash"
# scrollback = 10000          # -1 = unlimited
# cursor_shape = "block"      # block | ibeam | underline
# cursor_blink = true
# bold_is_bright = false

[colors]
# foreground = "#ffffff"
# background = "#1e1e1e"
# cursor = "#ffffff"
# palette = ["#171421", "#c01c28", "#26a269", "#a2734c", "#12488b", "#a347ba", "#2aa1b3", "#d0cfcc",
#            "#5e5c64", "#f66151", "#33da7a", "#e9ad0c", "#2a7bde", "#c061cb", "#33c7de", "#ffffff"]

[ui]
# accent = "#e95420"           # border and title of the focused pane
# attention = "#f6d32d"        # border of a pane that needs you
# border_width = 2
# quiet_alert_seconds = 3.0    # a busy pane that goes quiet this long gets highlighted
# busy_min_seconds = 2.0       # ...but only if it had been producing output this long
# confirm_close = true         # ask before closing a pane/tab that runs something
# header_bar = true            # title bar with Grid / Layouts / Save buttons

[remote]
# tmux = false                 # run each tab in its own tmux session: tabs survive a
#                              # crash, and gridterm-remote can show them in a browser

[keys]
# Any action can be rebound; give one accelerator or a list. "" disables.
# split_right = "<Ctrl><Shift>d"
# split_down = "<Ctrl><Shift>e"
# new_tab = "<Ctrl><Shift>t"
# close_tab = "<Ctrl><Shift>w"
# close_pane = "<Ctrl><Shift>q"
# next_tab = ["<Ctrl><Shift>Page_Down", "<Ctrl>Page_Down"]
# prev_tab = ["<Ctrl><Shift>Page_Up", "<Ctrl>Page_Up"]
# focus_left = "<Ctrl><Shift>Left"     # also focus_right, focus_up, focus_down
# swap = "<Ctrl><Shift>x"              # then an arrow key
# zoom = "<Ctrl><Shift>z"
# balance = "<Ctrl><Shift>b"
# copy = "<Ctrl><Shift>c"
# paste = "<Ctrl><Shift>v"
# grid = "<Ctrl><Shift>g"
# load_layout = "<Ctrl><Shift>l"
# save_layout = "<Ctrl><Shift>s"
# new_window = "<Ctrl><Shift>n"
# fullscreen = ["F11", "<Ctrl><Shift>f"]
# help = "<Ctrl><Shift>question"

# Layout presets. Write the grid like CSS grid-template-areas: one string per
# row, one name per cell; repeat a name to merge cells into one pane.
# columns / rows are optional relative sizes; cwd sets a pane's start folder.
#
# [[preset]]
# name = "work"
# areas = ["main side1",
#          "main side2"]
# columns = [2, 1]
# cwd = { main = "~/code/my-project", side1 = "~", side2 = "/tmp" }
"##;
