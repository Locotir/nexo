//! The canvas: braille or ASCII cells the figure is plotted into.

/// One cell of the figure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FigCell {
    pub ch: char,
    /// 0..1: how near and how lit (the colour follows it).
    pub level: f32,
    /// Part of a bright node.
    pub node: bool,
    /// Part of the galaxy's bright core.
    pub core: bool,
    /// A soft dot (a faint star or a comet): its colour comes up from nothing with the level, no floor.
    pub soft: bool,
}

/// The figure as cells, `cols` x `rows`, row by row.
#[derive(Debug, Clone)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<FigCell>,
}

impl Grid {
    /// The characters of row `y`.
    pub fn line(&self, y: u16) -> String {
        let w = self.cols as usize;
        self.cells[y as usize * w..(y as usize + 1) * w].iter().map(|c| c.ch).collect()
    }
}

pub(crate) struct Canvas {
    pub(super) cols: usize,
    pub(super) rows: usize,
    /// Dots per cell, horizontally and vertically.
    pub(super) dx: usize,
    pub(super) dy: usize,
    pub(super) ascii: bool,
    pub(super) bits: Vec<u8>,
    pub(super) level: Vec<f32>,
    pub(super) node: Vec<bool>,
    pub(super) core: Vec<bool>,
    pub(super) soft: Vec<bool>,
}

impl Canvas {
    pub(crate) fn new(cols: u16, rows: u16, ascii: bool) -> Canvas {
        let (cols, rows) = (cols as usize, rows as usize);
        let (dx, dy) = if ascii { (1, 2) } else { (2, 4) };
        Canvas {
            cols,
            rows,
            dx,
            dy,
            ascii,
            bits: vec![0; cols * rows],
            level: vec![0.0; cols * rows],
            node: vec![false; cols * rows],
            core: vec![false; cols * rows],
            soft: vec![false; cols * rows],
        }
    }

    pub(crate) fn dots(&self) -> (f32, f32) {
        ((self.cols * self.dx) as f32, (self.rows * self.dy) as f32)
    }

    pub(super) fn plot(&mut self, x: f32, y: f32, level: f32, node: bool) {
        self.plot_kind(x, y, level, node, false);
    }

    /// A dot that is part of a bright node and/or of the galaxy's core (the colour follows).
    pub(crate) fn plot_kind(&mut self, x: f32, y: f32, level: f32, node: bool, core: bool) {
        self.put(x, y, level, node, core, false);
    }

    /// Like `plot_kind`, for a faint star or a comet: if the dot opens the cell (or the cell is already soft)
    /// its colour follows the level from nothing, with no floor.
    pub(crate) fn plot_soft(&mut self, x: f32, y: f32, level: f32, node: bool, core: bool) {
        self.put(x, y, level, node, core, true);
    }

    fn put(&mut self, x: f32, y: f32, level: f32, node: bool, core: bool, soft: bool) {
        let (w, h) = self.dots();
        if !(x >= 0.0 && y >= 0.0 && x < w && y < h) || level <= 0.0 {
            return;
        }
        let (px, py) = (x as usize, y as usize);
        let i = (py / self.dy) * self.cols + px / self.dx;
        let (ix, iy) = (px % self.dx, py % self.dy);
        // braille dot numbers: column 0 is 1, 2, 3, 7 and column 1 is 4, 5, 6, 8
        const BIT: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        self.soft[i] = soft && (self.bits[i] == 0 || self.soft[i]);
        self.bits[i] |= if self.ascii { 1 } else { BIT[ix][iy] };
        if level > self.level[i] {
            self.level[i] = level;
        }
        self.node[i] |= node;
        self.core[i] |= core;
    }

    pub(crate) fn finish(self) -> Grid {
        let cells = (0..self.cols * self.rows)
            .map(|i| {
                let ch = match (self.bits[i], self.ascii) {
                    (0, _) => ' ',
                    (_, true) if self.node[i] || self.core[i] || self.level[i] >= 0.72 => '*',
                    (_, true) if self.level[i] >= 0.42 => ':',
                    (_, true) => '.',
                    (b, false) => char::from_u32(0x2800 + b as u32).unwrap_or(' '),
                };
                FigCell { ch, level: self.level[i], node: self.node[i], core: self.core[i], soft: self.soft[i] }
            })
            .collect();
        Grid { cols: self.cols as u16, rows: self.rows as u16, cells }
    }
}

/// The brightness of a dot at depth `z` (-1 far, +1 near).
pub(crate) fn lit(z: f32) -> f32 {
    let d = ((z + 1.0) / 2.0).clamp(0.0, 1.0);
    0.12 + 0.88 * d
}
