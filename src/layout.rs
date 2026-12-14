//! The layout model (a binary split tree) and the grid-template parser that
//! turns `areas = ["a b", "a c"]` into such a tree.

use crate::config::GridPreset;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Node {
    Split {
        /// true: children side by side (vertical divider).
        horizontal: bool,
        /// Share of the first child, 0..1.
        ratio: f64,
        a: Box<Node>,
        b: Box<Node>,
    },
    Pane(PaneState),
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct PaneState {
    /// Working folder of each tab (empty: one tab in `cwd` or the default).
    #[serde(default)]
    pub tabs: Vec<String>,
    /// tmux session of each tab (tmux mode), in the same order as `tabs`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
    #[serde(default)]
    pub active: usize,
    /// Start folder for a fresh pane (from a preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl Node {
    /// The same layout without tmux session names: for saved layouts and
    /// presets, which must start new shells instead of attaching to the
    /// ones another pane or window is using.
    pub fn without_sessions(&self) -> Node {
        match self {
            Node::Split { horizontal, ratio, a, b } => Node::Split {
                horizontal: *horizontal,
                ratio: *ratio,
                a: Box::new(a.without_sessions()),
                b: Box::new(b.without_sessions()),
            },
            Node::Pane(st) => Node::Pane(PaneState { sessions: Vec::new(), ..st.clone() }),
        }
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            Node::Pane(_) => 1,
            Node::Split { a, b, .. } => a.leaf_count() + b.leaf_count(),
        }
    }
}

/// Parse a grid template into a cell matrix of area names.
pub fn parse_areas(areas: &[String]) -> Result<Vec<Vec<String>>, String> {
    let grid: Vec<Vec<String>> = areas
        .iter()
        .map(|r| r.split_whitespace().map(|s| s.to_string()).collect::<Vec<_>>())
        .filter(|r| !r.is_empty())
        .collect();
    if grid.is_empty() {
        return Err("the grid is empty".into());
    }
    let cols = grid[0].len();
    if let Some(i) = grid.iter().position(|r| r.len() != cols) {
        return Err(format!("row {} has {} cells, row 1 has {cols}", i + 1, grid[i].len()));
    }
    // Every name must cover a filled rectangle.
    let mut seen: HashMap<&str, (usize, usize, usize, usize, usize)> = HashMap::new();
    for (r, row) in grid.iter().enumerate() {
        for (c, name) in row.iter().enumerate() {
            let e = seen.entry(name.as_str()).or_insert((r, r, c, c, 0));
            e.0 = e.0.min(r);
            e.1 = e.1.max(r);
            e.2 = e.2.min(c);
            e.3 = e.3.max(c);
            e.4 += 1;
        }
    }
    for (name, (r0, r1, c0, c1, n)) in seen {
        if (r1 - r0 + 1) * (c1 - c0 + 1) != n {
            return Err(format!("\"{name}\" is not a rectangle"));
        }
    }
    Ok(grid)
}

pub fn preset_to_tree(p: &GridPreset) -> Result<Node, String> {
    let grid = parse_areas(&p.areas)?;
    let weights = |given: &[f64], n: usize| -> Vec<f64> {
        (0..n).map(|i| given.get(i).copied().filter(|w| *w > 0.0).unwrap_or(1.0)).collect()
    };
    let cw = weights(&p.columns, grid[0].len());
    let rw = weights(&p.rows, grid.len());
    let ctx = Ctx { grid: &grid, cw: &cw, rw: &rw, cwd: &p.cwd };
    ctx.build(0, grid.len(), 0, grid[0].len())
}

struct Ctx<'a> {
    grid: &'a [Vec<String>],
    cw: &'a [f64],
    rw: &'a [f64],
    cwd: &'a HashMap<String, String>,
}

impl Ctx<'_> {
    /// Recursively cut the region [r0,r1) x [c0,c1) along lines that no
    /// merged area crosses.
    fn build(&self, r0: usize, r1: usize, c0: usize, c1: usize) -> Result<Node, String> {
        let g = self.grid;
        let first = &g[r0][c0];
        if (r0..r1).all(|r| (c0..c1).all(|c| &g[r][c] == first)) {
            return Ok(Node::Pane(PaneState { cwd: self.cwd.get(first).cloned(), ..Default::default() }));
        }
        let sum = |w: &[f64], a: usize, b: usize| w[a..b].iter().sum::<f64>();
        for c in c0 + 1..c1 {
            if (r0..r1).all(|r| g[r][c - 1] != g[r][c]) {
                return Ok(Node::Split {
                    horizontal: true,
                    ratio: sum(self.cw, c0, c) / sum(self.cw, c0, c1),
                    a: Box::new(self.build(r0, r1, c0, c)?),
                    b: Box::new(self.build(r0, r1, c, c1)?),
                });
            }
        }
        for r in r0 + 1..r1 {
            if (c0..c1).all(|c| g[r - 1][c] != g[r][c]) {
                return Ok(Node::Split {
                    horizontal: false,
                    ratio: sum(self.rw, r0, r) / sum(self.rw, r0, r1),
                    a: Box::new(self.build(r0, r, c0, c1)?),
                    b: Box::new(self.build(r, r1, c0, c1)?),
                });
            }
        }
        Err("this arrangement can't be built from straight splits (pinwheel shape)".into())
    }
}

/// A plain rows x cols template with one letter per cell.
pub fn simple_areas(rows: usize, cols: usize) -> Vec<String> {
    let mut n = 0;
    (0..rows)
        .map(|_| {
            (0..cols)
                .map(|_| {
                    let s = cell_name(n);
                    n += 1;
                    s
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn cell_name(n: usize) -> String {
    let letters = b"abcdefghijklmnopqrstuvwxyz";
    if n < 26 {
        (letters[n] as char).to_string()
    } else {
        format!("{}{}", letters[n / 26 - 1] as char, letters[n % 26] as char)
    }
}

/// An editable grid for the visual editor: cell names, sizes, start folders.
#[derive(Clone, Debug)]
pub struct GridModel {
    pub cells: Vec<Vec<String>>,
    pub cols: Vec<f64>,
    pub rows: Vec<f64>,
    pub cwd: HashMap<String, String>,
}

/// Inclusive cell rectangle: (row0, row1, col0, col1).
pub type CellRect = (usize, usize, usize, usize);

impl GridModel {
    pub fn new(rows: usize, cols: usize) -> Self {
        let areas = simple_areas(rows.max(1), cols.max(1));
        GridModel {
            cells: areas.iter().map(|r| r.split_whitespace().map(String::from).collect()).collect(),
            cols: vec![1.0; cols.max(1)],
            rows: vec![1.0; rows.max(1)],
            cwd: HashMap::new(),
        }
    }

    pub fn from_preset(p: &GridPreset) -> Result<Self, String> {
        let cells = parse_areas(&p.areas)?;
        let w = |given: &[f64], n: usize| -> Vec<f64> {
            (0..n).map(|i| given.get(i).copied().filter(|x| *x > 0.0).unwrap_or(1.0)).collect()
        };
        Ok(GridModel { cols: w(&p.columns, cells[0].len()), rows: w(&p.rows, cells.len()), cells, cwd: p.cwd.clone() })
    }

    pub fn to_preset(&self, name: &str) -> GridPreset {
        let round = |v: &[f64]| -> Vec<f64> {
            if v.iter().all(|x| (x - v[0]).abs() < 1e-6) {
                vec![]
            } else {
                v.iter().map(|x| (x * 100.0).round() / 100.0).collect()
            }
        };
        let names: std::collections::HashSet<&String> = self.cells.iter().flatten().collect();
        GridPreset {
            name: name.to_string(),
            areas: self.areas_text(),
            columns: round(&self.cols),
            rows: round(&self.rows),
            cwd: self.cwd.iter().filter(|(k, _)| names.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }

    pub fn nrows(&self) -> usize {
        self.cells.len()
    }

    pub fn ncols(&self) -> usize {
        self.cells[0].len()
    }

    pub fn areas_text(&self) -> Vec<String> {
        let width = self.cells.iter().flatten().map(|s| s.chars().count()).max().unwrap_or(1);
        self.cells
            .iter()
            .map(|r| r.iter().map(|s| format!("{s:<width$}")).collect::<Vec<_>>().join(" ").trim_end().to_string())
            .collect()
    }

    fn fresh_name(&self) -> String {
        let used: std::collections::HashSet<&String> = self.cells.iter().flatten().collect();
        (0..).map(cell_name).find(|n| !used.contains(n)).unwrap()
    }

    pub fn bbox(&self, name: &str) -> Option<CellRect> {
        let mut b: Option<CellRect> = None;
        for (r, row) in self.cells.iter().enumerate() {
            for (c, n) in row.iter().enumerate() {
                if n == name {
                    b = Some(match b {
                        None => (r, r, c, c),
                        Some((r0, r1, c0, c1)) => (r0.min(r), r1.max(r), c0.min(c), c1.max(c)),
                    });
                }
            }
        }
        b
    }

    /// Grow a rectangle until no area sticks out of it.
    pub fn expand(&self, rect: CellRect) -> CellRect {
        let (mut r0, mut r1, mut c0, mut c1) = rect;
        loop {
            let before = (r0, r1, c0, c1);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    if let Some((a0, a1, b0, b1)) = self.bbox(&self.cells[r][c]) {
                        r0 = r0.min(a0);
                        r1 = r1.max(a1);
                        c0 = c0.min(b0);
                        c1 = c1.max(b1);
                    }
                }
            }
            if (r0, r1, c0, c1) == before {
                return before;
            }
        }
    }

    /// Merge the cells of a rectangle (grown to whole areas) into one pane.
    pub fn merge(&mut self, rect: CellRect) -> CellRect {
        let (r0, r1, c0, c1) = self.expand(rect);
        let keep = self.cells[r0][c0].clone();
        for r in r0..=r1 {
            for c in c0..=c1 {
                self.cells[r][c] = keep.clone();
            }
        }
        (r0, r1, c0, c1)
    }

    /// Split a merged area back into single cells.
    pub fn unmerge(&mut self, name: &str) {
        let Some((r0, r1, c0, c1)) = self.bbox(name) else { return };
        for r in r0..=r1 {
            for c in c0..=c1 {
                if (r, c) != (r0, c0) {
                    self.cells[r][c] = self.fresh_name();
                }
            }
        }
    }

    /// Change the number of rows/columns, keeping what still fits.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let (rows, cols) = (rows.max(1), cols.max(1));
        self.cells.truncate(rows);
        self.rows.truncate(rows);
        for row in &mut self.cells {
            row.truncate(cols);
        }
        self.cols.truncate(cols);
        while self.cols.len() < cols {
            self.cols.push(1.0);
            for r in 0..self.cells.len() {
                let n = self.fresh_name();
                self.cells[r].push(n);
            }
        }
        while self.cells.len() < rows {
            self.rows.push(1.0);
            self.cells.push(Vec::new());
            let last = self.cells.len() - 1;
            for _ in 0..cols {
                let n = self.fresh_name();
                self.cells[last].push(n);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_merge_expands_and_unmerges() {
        let mut m = GridModel::new(3, 3);
        // Merge the left column.
        m.merge((0, 2, 0, 0));
        assert_eq!(m.areas_text(), vec!["a b c", "a e f", "a h i"]);
        // A merge touching part of that area grows to cover all of it.
        let r = m.merge((0, 0, 0, 1));
        assert_eq!(r, (0, 2, 0, 1));
        assert!(preset_to_tree(&m.to_preset("x")).is_ok());
        m.unmerge("a");
        assert_eq!(m.cells.iter().flatten().collect::<std::collections::HashSet<_>>().len(), 9);
    }

    #[test]
    fn model_resize_keeps_cells() {
        let mut m = GridModel::new(2, 2);
        m.merge((0, 1, 0, 0));
        m.resize(3, 3);
        assert_eq!(m.nrows(), 3);
        assert_eq!(m.ncols(), 3);
        assert_eq!(m.cells[1][0], "a");
        assert!(parse_areas(&m.areas_text()).is_ok());
        m.resize(1, 1);
        assert_eq!(m.areas_text(), vec!["a"]);
    }

    fn preset(areas: &[&str]) -> GridPreset {
        GridPreset {
            name: "t".into(),
            areas: areas.iter().map(|s| s.to_string()).collect(),
            columns: vec![],
            rows: vec![],
            cwd: HashMap::new(),
        }
    }

    #[test]
    fn grid_2x2() {
        let t = preset_to_tree(&preset(&["a b", "c d"])).unwrap();
        assert_eq!(t.leaf_count(), 4);
    }

    #[test]
    fn merged_left() {
        let t = preset_to_tree(&preset(&["a b", "a c", "a d"])).unwrap();
        assert_eq!(t.leaf_count(), 4);
        match t {
            Node::Split { horizontal, ratio, .. } => {
                assert!(horizontal);
                assert!((ratio - 0.5).abs() < 1e-9);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn weights() {
        let mut p = preset(&["a b"]);
        p.columns = vec![3.0, 1.0];
        match preset_to_tree(&p).unwrap() {
            Node::Split { ratio, .. } => assert!((ratio - 0.75).abs() < 1e-9),
            _ => panic!(),
        }
    }

    #[test]
    fn not_rectangle() {
        assert!(preset_to_tree(&preset(&["a b", "b a"])).is_err());
    }

    #[test]
    fn pinwheel() {
        let e = preset_to_tree(&preset(&["a a b", "d e b", "d c c"])).unwrap_err();
        assert!(e.contains("pinwheel"));
    }

    #[test]
    fn ragged() {
        assert!(preset_to_tree(&preset(&["a b", "c"])).is_err());
    }

    #[test]
    fn simple() {
        assert_eq!(simple_areas(2, 3), vec!["a b c", "d e f"]);
    }
}
