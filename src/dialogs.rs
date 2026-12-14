//! Small dialogs: the grid editor, the layout picker, "save layout", the
//! shortcut sheet, and confirmations.

use crate::config::{self, Action, Config, GridPreset};
use crate::layout::{self, Node};
use crate::session::{self, SavedLayout};
use crate::window::Win;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use std::cell::RefCell;
use std::rc::Rc;

pub fn message(win: &Rc<Win>, title: &str, text: &str) {
    let d = gtk::AlertDialog::builder().modal(true).message(title).detail(text).build();
    d.show(Some(&win.window));
}

pub fn confirm(win: &Rc<Win>, title: &str, detail: &str, button: &str, on_yes: impl FnOnce() + 'static) {
    let d = gtk::AlertDialog::builder()
        .modal(true)
        .message(title)
        .detail(detail)
        .buttons(["Cancel", button])
        .cancel_button(0)
        .default_button(0)
        .build();
    d.choose(Some(&win.window), None::<&gio::Cancellable>, move |r| {
        if r == Ok(1) {
            on_yes();
        }
    });
}

/// Find a layout by name: saved layouts first, then config/built-in presets.
pub fn find_layout(cfg: &Config, name: &str) -> Result<Node, String> {
    let lname = name.to_lowercase();
    for (n, l) in session::list_saved_layouts() {
        if n.to_lowercase() == lname {
            return saved_to_node(&l);
        }
    }
    for p in &cfg.presets {
        if p.name.to_lowercase() == lname {
            return layout::preset_to_tree(p);
        }
    }
    Err(format!("No layout named “{name}”. Use --list-layouts to see them."))
}

fn saved_to_node(l: &SavedLayout) -> Result<Node, String> {
    match l {
        SavedLayout::Tree { layout } => Ok(layout.clone()),
        SavedLayout::Grid { preset } => layout::preset_to_tree(preset),
    }
}

fn dialog_window(win: &Rc<Win>, title: &str, w: i32, h: i32) -> gtk::Window {
    let d = gtk::Window::builder()
        .title(title)
        .transient_for(&win.window)
        .modal(true)
        .default_width(w)
        .default_height(h)
        .build();
    let keys = gtk::EventControllerKey::new();
    let dd = d.clone();
    keys.connect_key_pressed(move |_, k, _, _| {
        if k == gdk::Key::Escape {
            dd.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    d.add_controller(keys);
    d
}

fn margins(w: &impl IsA<gtk::Widget>, m: i32) {
    w.set_margin_top(m);
    w.set_margin_bottom(m);
    w.set_margin_start(m);
    w.set_margin_end(m);
}

fn parse_weights(s: &str) -> Vec<f64> {
    s.split(|c: char| c.is_whitespace() || c == ',')
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .collect()
}

// ---------------- grid editor ----------------

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Select((usize, usize), (usize, usize)),
    Col(usize),
    Row(usize),
}

const PAD: f64 = 6.0;

/// Pixel positions of the column and row lines for a canvas of w x h.
fn grid_lines(m: &layout::GridModel, w: f64, h: f64) -> (Vec<f64>, Vec<f64>) {
    let pos = |wts: &[f64], total: f64| -> Vec<f64> {
        let s: f64 = wts.iter().sum();
        let mut acc = PAD;
        let mut v = vec![PAD];
        for x in wts {
            acc += x / s * (total - 2.0 * PAD);
            v.push(acc);
        }
        v
    };
    (pos(&m.cols, w), pos(&m.rows, h))
}

fn cell_at(xs: &[f64], ys: &[f64], x: f64, y: f64) -> (usize, usize) {
    let find = |v: &[f64], p: f64| -> usize {
        let n = v.len() - 1;
        (0..n).find(|&i| p < v[i + 1]).unwrap_or(n - 1)
    };
    (find(ys, y), find(xs, x))
}

/// An inner grid line near the pointer that separates two panes there.
fn line_at(m: &layout::GridModel, xs: &[f64], ys: &[f64], x: f64, y: f64) -> Drag {
    let (r, c) = cell_at(xs, ys, x, y);
    for i in 1..m.ncols() {
        if (x - xs[i]).abs() <= 5.0 && m.cells[r][i - 1] != m.cells[r][i] {
            return Drag::Col(i);
        }
    }
    for i in 1..m.nrows() {
        if (y - ys[i]).abs() <= 5.0 && m.cells[i - 1][c] != m.cells[i][c] {
            return Drag::Row(i);
        }
    }
    Drag::None
}

fn sel_rect(a: (usize, usize), b: (usize, usize)) -> layout::CellRect {
    (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1))
}

fn fmt_weights(v: &[f64]) -> String {
    if v.iter().all(|x| (x - v[0]).abs() < 1e-6) {
        String::new()
    } else {
        v.iter().map(|x| format!("{:.2}", x).trim_end_matches('0').trim_end_matches('.').to_string()).collect::<Vec<_>>().join(" ")
    }
}

pub fn grid_editor(win: &Rc<Win>) {
    let d = dialog_window(win, "Grid layout", 640, 680);
    let vb = gtk::Box::new(gtk::Orientation::Vertical, 8);
    margins(&vb, 14);

    // Start: a grid that matches the current number of panes.
    let (r0, c0) = match win.panes_in_order().len() {
        0..=1 | 4 => (2, 2),
        2 => (1, 2),
        3 => (1, 3),
        n if n <= 6 => (2, 3),
        _ => (3, 3),
    };
    let model = Rc::new(RefCell::new(layout::GridModel::new(r0, c0)));
    let drag = Rc::new(std::cell::Cell::new(Drag::None));
    let syncing = Rc::new(std::cell::Cell::new(false));

    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mut names: Vec<String> = vec!["Start from…".into()];
    names.extend(win.cfg.presets.iter().map(|p| p.name.clone()));
    let saved_grids: Vec<GridPreset> = session::list_saved_layouts()
        .into_iter()
        .filter_map(|(n, l)| match l {
            SavedLayout::Grid { mut preset } => {
                preset.name = n;
                Some(preset)
            }
            _ => None,
        })
        .collect();
    names.extend(saved_grids.iter().map(|p| format!("{} (saved)", p.name)));
    let name_refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let start = gtk::DropDown::from_strings(&name_refs);
    let rows = gtk::SpinButton::with_range(1.0, 12.0, 1.0);
    let cols = gtk::SpinButton::with_range(1.0, 12.0, 1.0);
    rows.set_value(r0 as f64);
    cols.set_value(c0 as f64);
    top.append(&start);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top.append(&spacer);
    top.append(&gtk::Label::new(Some("Rows")));
    top.append(&rows);
    top.append(&gtk::Label::new(Some("Columns")));
    top.append(&cols);
    vb.append(&top);

    let canvas = gtk::DrawingArea::new();
    canvas.set_content_height(320);
    canvas.set_vexpand(true);
    canvas.set_hexpand(true);
    let frame = gtk::Frame::new(None);
    frame.set_child(Some(&canvas));
    vb.append(&frame);

    let hint = gtk::Label::new(Some(
        "Drag across cells to merge them into one pane  ·  Click a merged pane to split it\n\
         Drag a line between panes to resize  ·  Right-click a pane to set its start folder",
    ));
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    vb.append(&hint);

    let status = gtk::Label::new(None);
    status.set_xalign(0.0);
    status.set_wrap(true);
    vb.append(&status);

    // Advanced: the same grid as text.
    let exp = gtk::Expander::new(Some("Edit as text"));
    let ev = gtk::Box::new(gtk::Orientation::Vertical, 6);
    ev.set_margin_top(6);
    let text = gtk::TextView::new();
    text.set_monospace(true);
    text.set_top_margin(6);
    text.set_left_margin(6);
    let sc = gtk::ScrolledWindow::builder().min_content_height(80).child(&text).build();
    sc.add_css_class("frame");
    let wrow = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let cw = gtk::Entry::builder().placeholder_text("Column widths, e.g. 2 1").hexpand(true).build();
    let rw = gtk::Entry::builder().placeholder_text("Row heights, e.g. 1 1").hexpand(true).build();
    wrow.append(&cw);
    wrow.append(&rw);
    ev.append(&sc);
    ev.append(&wrow);
    exp.set_child(Some(&ev));
    vb.append(&exp);

    let brow = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = gtk::Entry::builder().placeholder_text("Preset name (to save it)").hexpand(true).build();
    let save = gtk::Button::with_label("Save Preset");
    let apply = gtk::Button::with_label("Apply");
    apply.add_css_class("suggested-action");
    brow.append(&name);
    brow.append(&save);
    brow.append(&apply);
    vb.append(&brow);
    d.set_child(Some(&vb));

    // Push the model into every widget except the one that changed it.
    #[derive(Clone, Copy, PartialEq)]
    enum From {
        Canvas,
        Text,
        Weights,
    }
    let sync: Rc<dyn Fn(From)> = {
        let (model, syncing, rows, cols, text, cw, rw, status, apply, save, canvas) = (
            model.clone(), syncing.clone(), rows.clone(), cols.clone(), text.clone(), cw.clone(), rw.clone(),
            status.clone(), apply.clone(), save.clone(), canvas.clone(),
        );
        Rc::new(move |from: From| {
            syncing.set(true);
            {
                let m = model.borrow();
                rows.set_value(m.nrows() as f64);
                cols.set_value(m.ncols() as f64);
                if from != From::Text {
                    text.buffer().set_text(&m.areas_text().join("\n"));
                }
                if from != From::Weights {
                    cw.set_text(&fmt_weights(&m.cols));
                    rw.set_text(&fmt_weights(&m.rows));
                }
                match layout::preset_to_tree(&m.to_preset("")) {
                    Ok(t) => {
                        status.set_text(&format!("{} panes", t.leaf_count()));
                        status.remove_css_class("error");
                        apply.set_sensitive(true);
                        save.set_sensitive(true);
                    }
                    Err(e) => {
                        status.set_text(&format!("{e} — click a merged pane to split it"));
                        status.add_css_class("error");
                        apply.set_sensitive(false);
                        save.set_sensitive(false);
                    }
                }
            }
            syncing.set(false);
            canvas.queue_draw();
        })
    };

    // Drawing.
    let accent = gdk::RGBA::parse(&win.cfg.accent).unwrap_or(gdk::RGBA::new(0.9, 0.33, 0.13, 1.0));
    {
        let (model, drag) = (model.clone(), drag.clone());
        canvas.set_draw_func(move |area, cr, w, h| {
            let m = model.borrow();
            let (xs, ys) = grid_lines(&m, w as f64, h as f64);
            let fg = area.color();
            let (ar, ag, ab) = (accent.red() as f64, accent.green() as f64, accent.blue() as f64);
            let mut seen = std::collections::HashSet::new();
            for row in &m.cells {
                for n in row {
                    if !seen.insert(n.clone()) {
                        continue;
                    }
                    let Some((r0, r1, c0, c1)) = m.bbox(n) else { continue };
                    let (x, y) = (xs[c0] + 2.0, ys[r0] + 2.0);
                    let (bw, bh) = (xs[c1 + 1] - xs[c0] - 4.0, ys[r1 + 1] - ys[r0] - 4.0);
                    cr.set_source_rgba(ar, ag, ab, 0.16);
                    cr.rectangle(x, y, bw, bh);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgba(ar, ag, ab, 0.85);
                    cr.set_line_width(1.5);
                    let _ = cr.stroke();
                    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.9);
                    cr.set_font_size(15.0);
                    let label = n.as_str();
                    if let Ok(ext) = cr.text_extents(label) {
                        cr.move_to(x + bw / 2.0 - ext.width() / 2.0, y + bh / 2.0);
                        let _ = cr.show_text(label);
                    }
                    if let Some(dir) = m.cwd.get(n) {
                        cr.set_font_size(11.0);
                        let t = format!("📁 {}", crate::procinfo::tildify(dir));
                        if let Ok(ext) = cr.text_extents(&t) {
                            cr.move_to(x + (bw / 2.0 - ext.width() / 2.0).max(4.0), y + bh / 2.0 + 18.0);
                            let _ = cr.show_text(&t);
                        }
                    }
                }
            }
            match drag.get() {
                Drag::Select(a, b) => {
                    let (r0, r1, c0, c1) = m.expand(sel_rect(a, b));
                    cr.set_source_rgba(ar, ag, ab, 0.35);
                    cr.rectangle(xs[c0], ys[r0], xs[c1 + 1] - xs[c0], ys[r1 + 1] - ys[r0]);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgba(ar, ag, ab, 1.0);
                    cr.set_line_width(3.0);
                    let _ = cr.stroke();
                }
                Drag::Col(i) => {
                    cr.set_source_rgba(ar, ag, ab, 1.0);
                    cr.rectangle(xs[i] - 2.0, 0.0, 4.0, h as f64);
                    let _ = cr.fill();
                }
                Drag::Row(i) => {
                    cr.set_source_rgba(ar, ag, ab, 1.0);
                    cr.rectangle(0.0, ys[i] - 2.0, w as f64, 4.0);
                    let _ = cr.fill();
                }
                Drag::None => {}
            }
        });
    }

    // Resize cursor near lines.
    {
        let motion = gtk::EventControllerMotion::new();
        let (model, canvas2) = (model.clone(), canvas.clone());
        motion.connect_motion(move |_, x, y| {
            let m = model.borrow();
            let (xs, ys) = grid_lines(&m, canvas2.width() as f64, canvas2.height() as f64);
            let cursor = match line_at(&m, &xs, &ys, x, y) {
                Drag::Col(_) => "col-resize",
                Drag::Row(_) => "row-resize",
                _ => "cell",
            };
            canvas2.set_cursor_from_name(Some(cursor));
        });
        canvas.add_controller(motion);
    }

    // Drag: merge cells, or move a line.
    {
        let (model0, drag0) = (model.clone(), drag.clone());
        let g = gtk::GestureDrag::new();
        g.set_button(1);
        let (model, drag, canvas2) = (model0.clone(), drag0.clone(), canvas.clone());
        g.connect_drag_begin(move |_, x, y| {
            let m = model.borrow();
            let (xs, ys) = grid_lines(&m, canvas2.width() as f64, canvas2.height() as f64);
            let d = match line_at(&m, &xs, &ys, x, y) {
                Drag::None => {
                    let c = cell_at(&xs, &ys, x, y);
                    Drag::Select(c, c)
                }
                other => other,
            };
            drag.set(d);
            canvas2.queue_draw();
        });
        let (model, drag, canvas2, sync2) = (model0.clone(), drag0.clone(), canvas.clone(), sync.clone());
        g.connect_drag_update(move |g, dx, dy| {
            let Some((sx, sy)) = g.start_point() else { return };
            let (x, y) = (sx + dx, sy + dy);
            let (w, h) = (canvas2.width() as f64, canvas2.height() as f64);
            match drag.get() {
                Drag::Select(a, _) => {
                    let m = model.borrow();
                    let (xs, ys) = grid_lines(&m, w, h);
                    drag.set(Drag::Select(a, cell_at(&xs, &ys, x, y)));
                    drop(m);
                    canvas2.queue_draw();
                }
                Drag::Col(i) | Drag::Row(i) => {
                    let is_col = matches!(drag.get(), Drag::Col(_));
                    let mut m = model.borrow_mut();
                    let (xs, ys) = grid_lines(&m, w, h);
                    let (lines, p) = if is_col { (xs, x) } else { (ys, y) };
                    let (lo, hi) = (lines[i - 1], lines[i + 1]);
                    let p = p.clamp(lo + 24.0, hi - 24.0);
                    let wts = if is_col { &mut m.cols } else { &mut m.rows };
                    let pair = wts[i - 1] + wts[i];
                    wts[i - 1] = pair * (p - lo) / (hi - lo);
                    wts[i] = pair - wts[i - 1];
                    drop(m);
                    sync2(From::Canvas);
                }
                Drag::None => {}
            }
        });
        let (model, drag, sync2) = (model0.clone(), drag0.clone(), sync.clone());
        g.connect_drag_end(move |_, _, _| {
            if let Drag::Select(a, b) = drag.get() {
                let mut m = model.borrow_mut();
                if a == b {
                    let n = m.cells[a.0][a.1].clone();
                    if let Some((r0, r1, c0, c1)) = m.bbox(&n) {
                        if r0 != r1 || c0 != c1 {
                            m.unmerge(&n);
                        }
                    }
                } else {
                    m.merge(sel_rect(a, b));
                }
            }
            drag.set(Drag::None);
            sync2(From::Canvas);
        });
        canvas.add_controller(g);
    }

    // Right-click: start folder / split.
    {
        let rc = gtk::GestureClick::new();
        rc.set_button(3);
        let (model, canvas2, sync2, dlg) = (model.clone(), canvas.clone(), sync.clone(), d.clone());
        rc.connect_pressed(move |_, _, x, y| {
            let (cell_name, merged, has_dir) = {
                let m = model.borrow();
                let (xs, ys) = grid_lines(&m, canvas2.width() as f64, canvas2.height() as f64);
                let (r, c) = cell_at(&xs, &ys, x, y);
                let n = m.cells[r][c].clone();
                let merged = m.bbox(&n).is_some_and(|(a, b, c0, c1)| a != b || c0 != c1);
                let has = m.cwd.contains_key(&n);
                (n, merged, has)
            };
            let pop = gtk::Popover::new();
            pop.set_parent(&canvas2);
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            pop.set_has_arrow(true);
            let pb = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let mk = |label: &str| {
                let b = gtk::Button::with_label(label);
                b.set_has_frame(false);
                if let Some(l) = b.child().and_then(|c| c.downcast::<gtk::Label>().ok()) { l.set_xalign(0.0) }
                pb.append(&b);
                b
            };
            let b_dir = mk(&format!("Set start folder for “{cell_name}”…"));
            {
                let (model, sync3, dlg, pop2, n) = (model.clone(), sync2.clone(), dlg.clone(), pop.clone(), cell_name.clone());
                b_dir.connect_clicked(move |_| {
                    pop2.popdown();
                    let fd = gtk::FileDialog::builder().title("Start folder").modal(true).build();
                    let (model, sync4, n) = (model.clone(), sync3.clone(), n.clone());
                    fd.select_folder(Some(&dlg), None::<&gio::Cancellable>, move |res| {
                        if let Ok(f) = res {
                            if let Some(p) = f.path() {
                                model.borrow_mut().cwd.insert(n, crate::procinfo::tildify(&p.to_string_lossy()));
                                sync4(From::Canvas);
                            }
                        }
                    });
                });
            }
            if has_dir {
                let b = mk("Clear start folder");
                let (model, sync3, pop2, n) = (model.clone(), sync2.clone(), pop.clone(), cell_name.clone());
                b.connect_clicked(move |_| {
                    pop2.popdown();
                    model.borrow_mut().cwd.remove(&n);
                    sync3(From::Canvas);
                });
            }
            if merged {
                let b = mk("Split back into cells");
                let (model, sync3, pop2, n) = (model.clone(), sync2.clone(), pop.clone(), cell_name.clone());
                b.connect_clicked(move |_| {
                    pop2.popdown();
                    model.borrow_mut().unmerge(&n);
                    sync3(From::Canvas);
                });
            }
            pop.set_child(Some(&pb));
            pop.connect_closed(|p| {
                let p = p.clone();
                glib::idle_add_local_once(move || p.unparent());
            });
            pop.popup();
        });
        canvas.add_controller(rc);
    }

    // Rows/columns, start-from, text and weight edits.
    {
        let (model, syncing, sync2, rows2, cols2) = (model.clone(), syncing.clone(), sync.clone(), rows.clone(), cols.clone());
        let on_dims = Rc::new(move || {
            if syncing.get() {
                return;
            }
            model.borrow_mut().resize(rows2.value() as usize, cols2.value() as usize);
            sync2(From::Canvas);
        });
        let f = on_dims.clone();
        rows.connect_value_changed(move |_| f());
        let f = on_dims.clone();
        cols.connect_value_changed(move |_| f());
    }
    {
        let (model, sync2, presets) = (model.clone(), sync.clone(), win.cfg.presets.clone());
        start.connect_selected_notify(move |dd| {
            let i = dd.selected() as usize;
            if i == 0 {
                return;
            }
            let p = presets.get(i - 1).cloned().or_else(|| saved_grids.get(i - 1 - presets.len()).cloned());
            if let Some(p) = p {
                if let Ok(m) = layout::GridModel::from_preset(&p) {
                    *model.borrow_mut() = m;
                    sync2(From::Canvas);
                }
            }
        });
    }
    {
        let (model, syncing, sync2, status) = (model.clone(), syncing.clone(), sync.clone(), status.clone());
        text.buffer().connect_changed(move |buf| {
            if syncing.get() {
                return;
            }
            let s = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
            let areas: Vec<String> = s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            match layout::parse_areas(&areas) {
                Ok(cells) => {
                    let mut m = model.borrow_mut();
                    let (nr, nc) = (cells.len(), cells[0].len());
                    m.cells = cells;
                    m.cols.resize(nc, 1.0);
                    m.rows.resize(nr, 1.0);
                    drop(m);
                    sync2(From::Text);
                }
                Err(e) => {
                    status.set_text(&e);
                    status.add_css_class("error");
                }
            }
        });
    }
    for (entry, is_col) in [(cw.clone(), true), (rw.clone(), false)] {
        let (model, syncing, sync2) = (model.clone(), syncing.clone(), sync.clone());
        entry.connect_changed(move |e| {
            if syncing.get() {
                return;
            }
            let v = parse_weights(&e.text());
            let mut m = model.borrow_mut();
            let n = if is_col { m.ncols() } else { m.nrows() };
            let new = if v.is_empty() { vec![1.0; n] } else if v.len() == n && v.iter().all(|x| *x > 0.0) { v } else { return };
            if is_col { m.cols = new } else { m.rows = new }
            drop(m);
            sync2(From::Weights);
        });
    }

    {
        let (model, w, dd) = (model.clone(), win.clone(), d.clone());
        apply.connect_clicked(move |_| {
            if let Ok(tree) = layout::preset_to_tree(&model.borrow().to_preset("")) {
                dd.close();
                w.apply_layout(&tree, None);
            }
        });
    }
    {
        let (model, status, name) = (model.clone(), status.clone(), name.clone());
        save.connect_clicked(move |_| {
            let n = name.text().trim().to_string();
            if n.is_empty() {
                status.set_text("Type a preset name first.");
                name.grab_focus();
                return;
            }
            let p = model.borrow().to_preset(&n);
            match session::save_layout(&n, &SavedLayout::Grid { preset: p }) {
                Ok(_) => status.set_text(&format!("Saved preset “{n}” — find it under Layouts")),
                Err(e) => status.set_text(&format!("Could not save: {e}")),
            }
        });
    }
    sync(From::Canvas);
    GtkWindowExt::set_focus(&d, Some(&apply));
    d.present();
}

// ---------------- load layout ----------------

enum Item {
    Saved(String, SavedLayout),
    Preset(GridPreset),
}

pub fn load_layout(win: &Rc<Win>) {
    let d = dialog_window(win, "Load layout", 440, 520);
    let vb = gtk::Box::new(gtk::Orientation::Vertical, 8);
    margins(&vb, 12);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Filter layouts…"));
    vb.append(&search);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.set_activate_on_single_click(true);
    let sc = gtk::ScrolledWindow::builder().vexpand(true).child(&list).build();
    sc.add_css_class("frame");
    vb.append(&sc);
    let hint = gtk::Label::new(Some(
        "Running panes are kept and placed into the new layout in order.\nExtra panes become tabs of the last pane.",
    ));
    hint.add_css_class("dim-label");
    hint.set_xalign(0.0);
    vb.append(&hint);
    d.set_child(Some(&vb));

    let mut items: Vec<Item> = session::list_saved_layouts().into_iter().map(|(n, l)| Item::Saved(n, l)).collect();
    items.extend(win.cfg.presets.iter().cloned().map(Item::Preset));
    let items = Rc::new(items);

    for (i, it) in items.iter().enumerate() {
        let (title, desc, saved_name) = match it {
            Item::Saved(n, SavedLayout::Tree { layout }) => {
                (n.clone(), format!("saved · {} panes with their folders", layout.leaf_count()), Some(n.clone()))
            }
            Item::Saved(n, SavedLayout::Grid { preset }) => (n.clone(), format!("saved grid · {}", preset.areas.join(" / ")), Some(n.clone())),
            Item::Preset(p) => (p.name.clone(), p.areas.join(" / "), None),
        };
        let hb = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        margins(&hb, 6);
        let tb = gtk::Box::new(gtk::Orientation::Vertical, 2);
        tb.set_hexpand(true);
        let t = gtk::Label::new(Some(&title));
        t.set_xalign(0.0);
        let s = gtk::Label::new(Some(&desc));
        s.set_xalign(0.0);
        s.set_ellipsize(pango::EllipsizeMode::End);
        s.add_css_class("dim-label");
        tb.append(&t);
        tb.append(&s);
        hb.append(&tb);
        let row = gtk::ListBoxRow::new();
        row.set_child(Some(&hb));
        row.set_widget_name(&format!("{i}|{}", title.to_lowercase()));
        if let Some(n) = saved_name {
            let del = gtk::Button::from_icon_name("user-trash-symbolic");
            del.set_has_frame(false);
            del.set_tooltip_text(Some("Delete this saved layout"));
            del.set_valign(gtk::Align::Center);
            let (list2, row2) = (list.clone(), row.clone());
            del.connect_clicked(move |_| {
                session::delete_layout(&n);
                list2.remove(&row2);
            });
            hb.append(&del);
        }
        list.append(&row);
    }

    let q = Rc::new(RefCell::new(String::new()));
    {
        let q = q.clone();
        list.set_filter_func(move |row| {
            let name = row.widget_name();
            let title = name.split_once('|').map(|x| x.1).unwrap_or("");
            title.contains(q.borrow().as_str())
        });
    }
    {
        let (q, list) = (q.clone(), list.clone());
        search.connect_search_changed(move |s| {
            *q.borrow_mut() = s.text().to_lowercase();
            list.invalidate_filter();
        });
    }
    {
        let list2 = list.clone();
        search.connect_activate(move |_| {
            let mut c = list2.first_child();
            while let Some(w) = c {
                if let Ok(row) = w.clone().downcast::<gtk::ListBoxRow>() {
                    if row.is_child_visible() {
                        row.emit_activate();
                        return;
                    }
                }
                c = w.next_sibling();
            }
        });
    }
    {
        let (w, dd, items) = (win.clone(), d.clone(), items.clone());
        list.connect_row_activated(move |_, row| {
            let name = row.widget_name();
            let Some(i) = name.split('|').next().and_then(|s| s.parse::<usize>().ok()) else { return };
            let node = match &items[i] {
                Item::Saved(_, l) => saved_to_node(l),
                Item::Preset(p) => layout::preset_to_tree(p),
            };
            match node {
                Ok(n) => {
                    dd.close();
                    w.apply_layout(&n.without_sessions(), None);
                }
                Err(e) => message(&w, "Cannot use this layout", &e),
            }
        });
    }
    GtkWindowExt::set_focus(&d, Some(&search));
    d.present();
}

// ---------------- save layout ----------------

pub fn save_layout(win: &Rc<Win>) {
    let d = dialog_window(win, "Save layout", 420, 140);
    let vb = gtk::Box::new(gtk::Orientation::Vertical, 8);
    margins(&vb, 14);
    let l = gtk::Label::new(Some("Saves the split sizes and each pane's tab folders.\nA layout with the same name is replaced."));
    l.set_xalign(0.0);
    l.add_css_class("dim-label");
    let name = gtk::Entry::builder().placeholder_text("Layout name").build();
    let hb = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    hb.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Save");
    save.add_css_class("suggested-action");
    hb.append(&cancel);
    hb.append(&save);
    vb.append(&l);
    vb.append(&name);
    vb.append(&hb);
    d.set_child(Some(&vb));

    let do_save = {
        let (w, dd, name) = (win.clone(), d.clone(), name.clone());
        Rc::new(move || {
            let n = name.text().trim().to_string();
            if n.is_empty() {
                return;
            }
            if let Some(layout) = w.snapshot().map(|l| l.without_sessions()) {
                dd.close();
                if let Err(e) = session::save_layout(&n, &SavedLayout::Tree { layout }) {
                    message(&w, "Could not save the layout", &e);
                }
            }
        })
    };
    let s1 = do_save.clone();
    save.connect_clicked(move |_| s1());
    let s2 = do_save.clone();
    name.connect_activate(move |_| s2());
    let dd = d.clone();
    cancel.connect_clicked(move |_| dd.close());
    GtkWindowExt::set_focus(&d, Some(&name));
    d.present();
}

// ---------------- help ----------------

pub fn help(win: &Rc<Win>) {
    let d = dialog_window(win, "gridterm shortcuts", 560, 640);
    let grid = gtk::Grid::new();
    grid.set_column_spacing(18);
    grid.set_row_spacing(4);
    margins(&grid, 16);
    let mut r = 0;
    for (action, _, _, desc) in Action::ALL {
        let accels: Vec<String> = win
            .cfg
            .keys
            .iter()
            .filter(|(a, _, _)| a == action)
            .map(|(_, k, m)| gtk::accelerator_get_label(unsafe { gtk::glib::translate::from_glib::<u32, gdk::Key>(*k) }, *m).to_string())
            .collect();
        let k = gtk::Label::new(Some(&accels.join("   ")));
        k.set_xalign(0.0);
        k.add_css_class("monospace");
        let dl = gtk::Label::new(Some(desc));
        dl.set_xalign(0.0);
        grid.attach(&k, 0, r, 1, 1);
        grid.attach(&dl, 1, r, 1, 1);
        r += 1;
    }
    let mouse = [
        ("Drag a title bar", "Drop in the middle of a pane to swap, on an edge to dock beside it"),
        ("Drag a divider", "Resize panes"),
        ("Double-click title", "Zoom / unzoom"),
        ("Ctrl+click a link", "Open it"),
        ("Middle-click a tab", "Close it"),
        ("Right-click", "Menu: copy, paste, split, tabs"),
    ];
    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sep.set_margin_top(6);
    sep.set_margin_bottom(6);
    grid.attach(&sep, 0, r, 2, 1);
    r += 1;
    for (a, b) in mouse {
        let k = gtk::Label::new(Some(a));
        k.set_xalign(0.0);
        let dl = gtk::Label::new(Some(b));
        dl.set_xalign(0.0);
        dl.set_wrap(true);
        grid.attach(&k, 0, r, 1, 1);
        grid.attach(&dl, 1, r, 1, 1);
        r += 1;
    }
    let cfgl = gtk::Label::new(Some(&format!("Config: {}", config::path().display())));
    cfgl.set_xalign(0.0);
    cfgl.add_css_class("dim-label");
    cfgl.set_selectable(true);
    cfgl.set_margin_top(10);
    grid.attach(&cfgl, 0, r, 2, 1);
    let sc = gtk::ScrolledWindow::builder().child(&grid).build();
    d.set_child(Some(&sc));
    d.present();
}
