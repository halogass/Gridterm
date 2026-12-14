//! gridterm: a lightweight GTK4 + VTE terminal that hosts many terminals in
//! one window, in a fully customisable grid, each pane with its own tabs.

mod config;
mod dialogs;
mod layout;
mod pane;
mod procinfo;
mod remote;
mod session;
mod tmux;
mod window;

use gtk::gio;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

const HELP: &str = "\
gridterm — many terminals in one window, in a customisable grid

USAGE:
    gridterm [OPTIONS]

OPTIONS:
    -l, --layout <NAME>    Open with a layout preset (built-in, from config.toml, or saved)
    -s, --session <NAME>   Use a named session slot (its layout is restored and saved)
        --fresh            Don't restore the last layout
        --list-layouts     Print the available layouts and exit
    -h, --help             Show this help
    -V, --version          Show the version

Each window remembers its layout. Windows take numbered slots, so opening
three windows restores the three layouts you had last time.

Config:  ~/.config/gridterm/config.toml   (press Ctrl+Shift+? in the app for shortcuts)
";

struct Args {
    layout: Option<String>,
    session: Option<String>,
    fresh: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args { layout: None, session: None, fresh: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-l" | "--layout" => a.layout = Some(it.next().ok_or("--layout needs a name")?),
            "-s" | "--session" => a.session = Some(it.next().ok_or("--session needs a name")?),
            "--fresh" => a.fresh = true,
            "--list-layouts" => {
                let cfg = config::load();
                println!("Saved (~/.config/gridterm/layouts):");
                for (n, _) in session::list_saved_layouts() {
                    println!("  {n}");
                }
                println!("Presets:");
                for p in &cfg.presets {
                    println!("  {:<24} {}", p.name, p.areas.join(" / "));
                }
                std::process::exit(0);
            }
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("gridterm {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            s if s.starts_with("--layout=") => a.layout = Some(s["--layout=".len()..].to_string()),
            s if s.starts_with("--session=") => a.session = Some(s["--session=".len()..].to_string()),
            other => return Err(format!("unknown option: {other} (see --help)")),
        }
    }
    Ok(a)
}

fn main() -> gtk::glib::ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("gridterm: {e}");
            std::process::exit(2);
        }
    };
    let app = gtk::Application::new(Some("io.github.halogass.Gridterm"), gio::ApplicationFlags::NON_UNIQUE);
    let keep: Rc<RefCell<Vec<Rc<window::Win>>>> = Rc::new(RefCell::new(Vec::new()));
    let args = Rc::new(RefCell::new(Some(args)));
    app.connect_activate(move |app| {
        let Some(a) = args.borrow_mut().take() else { return };
        let cfg = Rc::new(config::load());
        let session = session::Session::acquire(a.session.as_deref());
        let win = window::Win::new(app, cfg, session, a.layout, !a.fresh);
        keep.borrow_mut().push(win);
    });
    // GTK must not see our own flags.
    app.run_with_args(&[std::env::args().next().unwrap_or_else(|| "gridterm".into())])
}
