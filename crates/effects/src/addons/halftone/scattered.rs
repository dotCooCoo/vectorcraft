//! Scattered screening: round dots at irregular positions, with no grid or angle, whose edges run
//! together into blobs as the tone rises.
//!
//! The dots' centers are a random scatter with none nearer than [`NEAREST`] cells to another,
//! about one per cell. Around each center a bell-shaped field falls off, and the fields of
//! neighbors add up. The ink is where that sum is above a threshold, read from the field's own
//! distribution ([`Thresholds`]) so that the share of an area above it is the tone there. Where two
//! dots come close, the sum between them joins them with a rounded neck. The spread sets how wide
//! the bells are and how strongly neighbors keep apart ([`Law`]).
//!
//! Everything is placed from the document's origin and the seed, so the same art and settings give
//! the same dots whatever part of the screen is drawn. Inside this module lengths are in cells.

use std::collections::{BTreeMap, VecDeque};

use craft_geom::{Affine, BezPath, FillRule, PathData, Point, Rect, shapes};
use vectorcraft_trace::Level;

use super::{Inside, MIN_TONE, Samples};
use crate::util::noise;

/// The least distance between two dots' centers. With [`CANDIDATES`] it gives one dot per cell.
const NEAREST: f64 = 0.76;
/// How many cells from the document's origin dots can be placed: closer in, a place in a cell still
/// has more than three decimals.
pub(super) const FARTHEST: f64 = 1e12;
/// Random places tried for a dot in each cell.
const CANDIDATES: usize = 12;
/// Rounds in which the places are taken ([`scatter`]).
const ROUNDS: usize = 12;
/// Field samples along the side of a cell.
const NODES: usize = 8;
/// How close the outlines follow the field.
const TOLERANCE: f64 = 0.015;
/// The radius of the smallest dot: one of [`MIN_TONE`]'s area is 0.056.
const SPECK: f64 = 0.05;
/// The side in cells of the area [`Thresholds`] are read from.
const REFERENCE: usize = 48;
/// Steps of the table of thresholds.
const TONES: usize = 1024;
/// How far the areas of two colors overlap where they meet inside a blob, so that no light line
/// shows between them.
const OVERLAP: f64 = 0.03;

/// Entry `n` of a table of `w` × `h` entries, row by row, and those next to it on every side.
fn next_to(n: usize, (w, h): (usize, usize)) -> impl Iterator<Item = usize> {
    let (i, j) = (n % w, n / w);
    (j.saturating_sub(1)..(j + 2).min(h)).flat_map(move |j| (i.saturating_sub(1)..(i + 2).min(w)).map(move |i| j * w + i))
}

/// The ink of one screen.
pub(super) struct Ink {
    /// Each piece of ink with its holes and, with the colors asked for, its color as
    /// [`Samples::cell_color`] gives it.
    pub shapes: Vec<(PathData, [u8; 3])>,
    /// How many separate outlines the ink has, holes left out.
    pub count: usize,
}

/// A dot's center and the height of its bell.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dot {
    x: f64,
    y: f64,
    /// 0..1: the larger, the larger the dot for the same tone.
    size: f64,
}

/// The dots of the cells `nx` × `ny` from a corner cell, positions measured from that corner.
struct Scatter {
    nx: usize,
    ny: usize,
    dots: Vec<Dot>,
    /// Where each cell's dots start in `dots`, row by row, and the end.
    starts: Vec<usize>,
}

impl Scatter {
    /// The dots in the cells up to `reach` cells away from the one `x`, `y` is in.
    fn around(&self, x: f64, y: f64, reach: usize) -> impl Iterator<Item = usize> {
        let range = |v: f64, n: usize| {
            let v = (v.max(0.0) as usize).min(n.saturating_sub(1));
            v.saturating_sub(reach)..(v + reach + 1).min(n)
        };
        let columns = range(x, self.nx);
        range(y, self.ny).flat_map(move |j| {
            let at = |i: usize| self.starts.get(j * self.nx + i).copied().unwrap_or(self.dots.len());
            at(columns.start)..at(columns.end)
        })
    }
}

/// The dots of screen `channel` for `seed` in the cells `nx` × `ny` from cell (`x0`, `y0`) of the
/// document.
///
/// Each cell has [`CANDIDATES`] random places, each with a random rank. In each round every
/// place that ranks above all others within [`NEAREST`] of it gets a dot, and the places that
/// near to a dot are dropped. A round reads no farther than 2 × [`NEAREST`], so with enough cells
/// around the wanted ones the dots do not depend on which cells were asked for.
fn scatter(seed: u64, channel: usize, (x0, y0): (i64, i64), (nx, ny): (usize, usize)) -> Scatter {
    let margin = (ROUNDS as f64 * 2.0 * NEAREST).ceil() as usize + 1;
    let (w, h) = (nx + 2 * margin, ny + 2 * margin);
    let corner = (x0 - margin as i64, y0 - margin as i64);
    // Every random number has its own place in the sequence of its cell.
    let random = |i: usize, j: usize, k: usize, what: u64| {
        let (a, b) = ((corner.0 + i as i64) as u64, (corner.1 + j as i64) as u64);
        (noise(seed, a, b, (channel as u64) << 32 | (k as u64) << 2 | what) + 1.0) / 2.0
    };
    let places: Vec<(Point, f64)> = (0..w * h * CANDIDATES)
        .map(|n| {
            let (cell, k) = (n / CANDIDATES, n % CANDIDATES);
            let (i, j) = (cell % w, cell / w);
            (Point::new(i as f64 + random(i, j, k, 0), j as f64 + random(i, j, k, 1)), random(i, j, k, 2))
        })
        .collect();
    let near = |n: usize| next_to(n / CANDIDATES, (w, h)).flat_map(|c| c * CANDIDATES..(c + 1) * CANDIDATES);
    let close = |a: usize, b: usize| a != b && places[a].0.distance_squared(places[b].0) < NEAREST * NEAREST;
    let mut open = vec![true; places.len()];
    let mut taken = vec![false; places.len()];
    let mut left: Vec<usize> = (0..places.len()).collect();
    for _ in 0..ROUNDS {
        let above = |a: usize, b: usize| (places[a].1, a) > (places[b].1, b);
        // (The rank is the cheapest test and leaves out half of the places.)
        let won: Vec<usize> = left.iter().copied().filter(|&n| near(n).all(|o| !above(o, n) || !open[o] || !close(n, o))).collect();
        for n in won {
            taken[n] = true;
            for o in near(n).filter(|&o| o == n || close(n, o)) {
                open[o] = false;
            }
        }
        left.retain(|&n| open[n]);
        if left.is_empty() {
            break;
        }
    }
    let (mut dots, mut starts) = (vec![], Vec::with_capacity(nx * ny + 1));
    for j in margin..margin + ny {
        for i in margin..margin + nx {
            starts.push(dots.len());
            for k in 0..CANDIDATES {
                let n = (j * w + i) * CANDIDATES + k;
                if taken[n] {
                    let p = places[n].0;
                    dots.push(Dot { x: p.x - margin as f64, y: p.y - margin as f64, size: random(i, j, k, 3) });
                }
            }
        }
    }
    starts.push(dots.len());
    Scatter { nx, ny, dots, starts }
}

/// The shape of the field for a spread.
#[derive(Clone, Copy, Debug)]
struct Law {
    /// How fast a dot's bell falls off: exp(−`fall` × distance²).
    fall: f64,
    /// How much the field drops where two bells are equally high, which keeps neighbors apart.
    apart: f64,
    /// How much the bells' heights differ.
    vary: f64,
}

impl Law {
    /// The law for `spread` (0..1): neighbors keep apart up to dark tones at 0, they join where
    /// their bells meet at 0.5, and wide bells make heavy blobs of several dots at 1.
    fn of(spread: f64) -> Self {
        let s = spread.clamp(0.0, 1.0);
        if s <= 0.5 {
            let u = 1.0 - 2.0 * s;
            Self { fall: 7.5, apart: 2.0 * u.powf(1.5), vary: 0.6 }
        } else {
            let u = 2.0 * s - 1.0;
            Self { fall: 7.5 - 4.2 * u, apart: 0.0, vary: 0.6 - 0.2 * u }
        }
    }

    /// The distance past which a bell is too low to matter.
    fn reach(self) -> f64 {
        (14.0 / self.fall).sqrt()
    }

    fn height(self, d: &Dot) -> f64 {
        (self.vary * (d.size - 0.5)).exp()
    }

    /// The field where the bells add up to `sum` and their squares to `squares`.
    fn field(self, sum: f64, squares: f64) -> f64 {
        let sum = sum.max(1e-30).ln();
        sum + self.apart * (squares.max(1e-60).ln() - 2.0 * sum)
    }

    /// The field at `x`, `y`.
    fn at(self, dots: &Scatter, x: f64, y: f64) -> f64 {
        let (sum, squares) = dots.around(x, y, 3).map(|n| &dots.dots[n]).fold((0.0, 0.0), |(sum, squares), d| {
            let e = self.height(d) * (-self.fall * ((d.x - x).powi(2) + (d.y - y).powi(2))).exp();
            (sum + e, squares + e * e)
        });
        self.field(sum, squares)
    }

    /// The field at the nodes ([`NODES`] per cell) from (`from`, `from`) cells in, over `nx` × `ny`
    /// cells with both ends, row by row.
    fn nodes(self, dots: &Scatter, from: usize, (nx, ny): (usize, usize)) -> Vec<f32> {
        let (w, h) = (nx * NODES + 1, ny * NODES + 1);
        let mut sums = vec![(0.0f32, 0.0f32); w * h];
        let reach = self.reach();
        // The nodes `reach` around `v`, with the bell's factor at each.
        let along = |v: f64, n: usize| {
            let v = v - from as f64;
            let lo = ((v - reach) * NODES as f64).ceil().max(0.0) as usize;
            let hi = ((v + reach) * NODES as f64).floor().min(n as f64 - 1.0);
            let hi = if hi < 0.0 { 0 } else { hi as usize + 1 };
            (lo, (lo..hi).map(|k| (-self.fall * (k as f64 / NODES as f64 - v).powi(2)).exp() as f32).collect::<Vec<f32>>())
        };
        for d in &dots.dots {
            let ((x, across), (y, down)) = (along(d.x, w), along(d.y, h));
            let height = self.height(d) as f32;
            for (j, b) in down.iter().enumerate() {
                let start = (y + j) * w + x;
                let Some(row) = sums.get_mut(start..start + across.len()) else { continue };
                for (s, a) in row.iter_mut().zip(&across) {
                    let e = height * a * b;
                    s.0 += e;
                    s.1 += e * e;
                }
            }
        }
        sums.into_iter().map(|(sum, squares)| self.field(f64::from(sum), f64::from(squares)) as f32).collect()
    }
}

/// How many cells of dots around an area its field reads.
const AROUND: usize = 3;

/// The field's shape for a spread, and its level above which a share `tone` of an area lies, from a
/// reference area. All screens of a halftone share one.
pub(super) struct Thresholds {
    law: Law,
    /// The levels for the tones k / [`TONES`].
    levels: Vec<f64>,
}

impl Thresholds {
    /// The thresholds for `spread` (0..1).
    pub fn new(spread: f64) -> Self {
        let law = Law::of(spread);
        // The same scatter for every seed, so the seed moves the dots and not the levels.
        let side = REFERENCE + 2 * AROUND;
        let mut levels = law.nodes(&scatter(0, usize::from(u16::MAX), (0, 0), (side, side)), AROUND, (REFERENCE, REFERENCE));
        levels.sort_by(f32::total_cmp);
        let last = levels.len().saturating_sub(1);
        let levels = (0..=TONES).map(|k| f64::from(levels.get(last - last * k / TONES).copied().unwrap_or(0.0))).collect();
        Self { law, levels }
    }

    /// The level for `tone` (0..1). Tones below [`MIN_TONE`] fade to none, and tones that near to
    /// full to solid.
    fn level(&self, tone: f64) -> f64 {
        let t = tone.clamp(0.0, 1.0);
        let at = t * TONES as f64;
        let k = (at as usize).min(TONES - 1);
        let (a, b) = (self.levels[k], self.levels[k + 1]);
        let fade = |t: f64| (1.0 - t / MIN_TONE).max(0.0);
        a + (b - a) * (at - k as f64) + 2.0 * fade(t) - 8.0 * fade(1.0 - t)
    }
}

/// The art's tones for one screen: three samples along the side of a cell, as [`Samples::cell_points`]
/// takes them, each the mean of the cell around it.
struct Tones {
    /// The column and row of the first sample.
    first: (i64, i64),
    w: usize,
    h: usize,
    means: Vec<f64>,
    /// Which samples are inside the outline the dots are clipped to; `None` without one.
    inside: Option<Vec<bool>>,
}

impl Tones {
    /// The tones over the cells `nx` × `ny` from cell (`x0`, `y0`) of side `cell`. With an
    /// `outline`, a mean leaves out the samples outside it while it has some inside, so the white
    /// around the art does not lighten the dots on its edge.
    fn new(
        samples: &Samples,
        cell: f64,
        channel: usize,
        (x0, y0): (i64, i64),
        (nx, ny): (usize, usize),
        outline: Option<&(BezPath, FillRule)>,
    ) -> Self {
        // A cell around the area for the means and for reading between samples.
        let (cx, cy) = (x0 - 1, y0 - 1);
        let (w, h) = (3 * (nx + 2), 3 * (ny + 2));
        let first = (3 * cx, 3 * cy);
        let grid = outline.map(|o| Inside::new(o, Affine::IDENTITY, cell, cy, cy + ny as i64 + 1));
        let inside = grid.map(|g| {
            (0..w * h)
                .map(|n| {
                    let (i, j) = (n % w, n / w);
                    g.contains(cx + (i / 3) as i64, cy + (j / 3) as i64, (i % 3) * 3 + j % 3)
                })
                .collect::<Vec<bool>>()
        });
        let tones: Vec<f64> = (0..w * h).map(|n| samples.tone(Self::place(first, n % w, n / w, cell), channel).clamp(0.0, 1.0)).collect();
        let means = (0..w * h)
            .map(|n| {
                let mean = |of: &dyn Fn(usize) -> bool| {
                    let (sum, n) = next_to(n, (w, h)).filter(|&n| of(n)).fold((0.0, 0u32), |(sum, n), k| (sum + tones[k], n + 1));
                    (n > 0).then(|| sum / f64::from(n))
                };
                inside.as_ref().and_then(|inside| mean(&|n| inside[n])).or_else(|| mean(&|_| true)).unwrap_or(0.0)
            })
            .collect();
        Self { first, w, h, means, inside }
    }

    /// Sample `i`, `j`'s place in the document.
    fn place(first: (i64, i64), i: usize, j: usize, cell: f64) -> Point {
        let at = |first: i64, i: usize| ((first + i as i64) as f64 + 0.5) * cell / 3.0;
        Point::new(at(first.0, i), at(first.1, j))
    }

    /// The tone at `x`, `y` cells from the area's corner, between the samples around it.
    fn at(&self, x: f64, y: f64) -> f64 {
        // (The first sample is five sixths of a cell before the corner.)
        let (u, v) = (((x + 1.0) * 3.0 - 0.5).max(0.0), ((y + 1.0) * 3.0 - 0.5).max(0.0));
        let (i, j) = ((u as usize).min(self.w - 2), (v as usize).min(self.h - 2));
        let (u, v) = (u - i as f64, v - j as f64);
        let m = |i: usize, j: usize| self.means[j * self.w + i];
        (m(i, j) * (1.0 - u) + m(i + 1, j) * u) * (1.0 - v) + (m(i, j + 1) * (1.0 - u) + m(i + 1, j + 1) * u) * v
    }

    /// The art's color under a dot at `x`, `y`: the mean of the samples of the cell around it that
    /// are inside the outline.
    fn color(&self, samples: &Samples, cell: f64, x: f64, y: f64) -> [u8; 3] {
        let (i, j) = ((((x + 1.0) * 3.0) as usize).clamp(1, self.w - 2), (((y + 1.0) * 3.0) as usize).clamp(1, self.h - 2));
        let mask = self.inside.as_ref().map_or(super::ALL_SAMPLES, |inside| {
            (0..9).filter(|k| inside[(j + k % 3 - 1) * self.w + i + k / 3 - 1]).fold(0, |mask, k| mask | 1 << k)
        });
        samples.cell_color(Self::place(self.first, i, j, cell), cell, Affine::IDENTITY, mask)
    }
}

/// The settings of one scattered screen.
pub(super) struct Screen<'a> {
    pub cell: f64,
    /// The sampled channel, which also picks the screen's own scatter.
    pub channel: usize,
    pub thresholds: &'a Thresholds,
    pub seed: u64,
    /// The outline the dots are clipped to later.
    pub outline: Option<&'a (BezPath, FillRule)>,
    /// Take each piece of ink's color from the art under its dots.
    pub colors: bool,
}

impl Screen<'_> {
    /// The ink of the art `samples` show over `bounds`.
    pub fn ink(&self, samples: &Samples, bounds: Rect) -> Ink {
        let cell = self.cell;
        // Whole cells, so the nodes have the same places whatever the bounds. Nothing reaches two
        // cells past the bounds ([`super::reach`]).
        // (The limit is past [`FARTHEST`], for bounds nothing was planned for.)
        let whole = |v: f64| v.clamp(-1e15, 1e15) as i64;
        let from = |v: f64| whole((v / cell - 0.9).floor());
        let to = |v: f64| whole((v / cell + 0.9).ceil());
        let (x0, y0) = (from(bounds.x0), from(bounds.y0));
        let count = |lo: i64, hi: i64| usize::try_from(hi - lo).unwrap_or(0).max(1);
        let (nx, ny) = (count(x0, to(bounds.x1)), count(y0, to(bounds.y1)));
        let around = AROUND as i64;
        let dots = scatter(self.seed, self.channel, (x0 - around, y0 - around), (nx + 2 * AROUND, ny + 2 * AROUND));
        let map = InkMap {
            tones: Tones::new(samples, cell, self.channel, (x0, y0), (nx, ny), self.outline),
            thresholds: self.thresholds,
            dots,
            w: nx * NODES + 3,
            h: ny * NODES + 3,
        };
        let in_cells = Affine::scale(1.0 / NODES as f64) * Affine::translate((-1.0, -1.0));
        let place = Affine::scale(cell) * Affine::translate((x0 as f64, y0 as f64)) * in_cells;
        let field = map.field((nx, ny));
        let mut ink = if self.colors { map.colored(&field, samples, cell) } else { map.plain(&field) };
        for (path, _) in &mut ink.shapes {
            *path = path.transformed(place);
        }
        ink
    }
}

/// A screen's ink as a field of `w` × `h` nodes, positive where there is ink: the dots' field less
/// the threshold of the tone. Node (1, 1) is the area's corner; the nodes around the area close the
/// outlines.
struct InkMap<'a> {
    tones: Tones,
    thresholds: &'a Thresholds,
    /// Positions from [`AROUND`] cells before the corner.
    dots: Scatter,
    w: usize,
    h: usize,
}

impl InkMap<'_> {
    fn field(&self, size: (usize, usize)) -> Vec<f32> {
        let (w, h) = (self.w, self.h);
        let nodes = self.thresholds.law.nodes(&self.dots, AROUND, size);
        let inner = |i: usize, j: usize| {
            let level = self.thresholds.level(self.tones.at(i as f64 / NODES as f64, j as f64 / NODES as f64));
            nodes.get(j * (w - 2) + i).map_or(-1.0, |v| v - level as f32)
        };
        (0..w * h)
            .map(|n| {
                let (i, j) = (n % w, n / w);
                // A node around the area is as light as its neighbor in it is dark.
                let v = inner(i.clamp(1, w - 2) - 1, j.clamp(1, h - 2) - 1);
                if i == 0 || j == 0 || i == w - 1 || j == h - 1 { -v.abs() } else { v }
            })
            .collect()
    }

    /// A dot's center in nodes; `None` outside the area.
    fn node(&self, d: &Dot) -> Option<Point> {
        let at = |v: f64| (v - AROUND as f64) * NODES as f64 + 1.0;
        let p = Point::new(at(d.x), at(d.y));
        (p.x >= 1.0 && p.y >= 1.0 && p.x < (self.w - 2) as f64 && p.y < (self.h - 2) as f64).then_some(p)
    }

    /// The dots too small for any node to see, by their index, as circles: those that reach above
    /// their threshold between four nodes that are light.
    fn specks(&self, field: &[f32]) -> Vec<(usize, PathData)> {
        let mut out = vec![];
        for (n, d) in self.dots.dots.iter().enumerate() {
            let Some(p) = self.node(d) else { continue };
            let at = p.y as usize * self.w + p.x as usize;
            if [at, at + 1, at + self.w, at + self.w + 1].iter().any(|k| field.get(*k).is_none_or(|v| *v > 0.0)) {
                continue;
            }
            let tone = self.tones.at((p.x - 1.0) / NODES as f64, (p.y - 1.0) / NODES as f64);
            let above = self.thresholds.law.at(&self.dots, d.x, d.y) - self.thresholds.level(tone);
            // Around the center the field falls off as the bell does.
            let r = (above.max(0.0) / self.thresholds.law.fall).sqrt() * NODES as f64;
            if r > SPECK * NODES as f64 {
                out.push((n, shapes::ellipse(Rect::from_center_size(p, (2.0 * r, 2.0 * r)))));
            }
        }
        out
    }

    /// Each connected piece of ink's number, by node; 0 for light.
    fn pieces(&self, field: &[f32]) -> Vec<u32> {
        let mut piece = vec![0u32; field.len()];
        let (mut last, mut queue) = (0, VecDeque::new());
        for n in 0..field.len() {
            if field[n] <= 0.0 || piece[n] != 0 {
                continue;
            }
            last += 1;
            piece[n] = last;
            queue.push_back(n);
            while let Some(n) = queue.pop_front() {
                for k in next_to(n, (self.w, self.h)) {
                    if field[k] > 0.0 && piece[k] == 0 {
                        piece[k] = last;
                        queue.push_back(k);
                    }
                }
            }
        }
        piece
    }

    /// The ink in one color.
    fn plain(&self, field: &[f32]) -> Ink {
        let pieces = self.pieces(field);
        let mut shapes: BTreeMap<u32, BezPath> = BTreeMap::new();
        let mut count = 0;
        for o in Level::new(field, self.w, self.h).map(|l| l.outlines(TOLERANCE * NODES as f64)).unwrap_or_default() {
            count += usize::from(!o.hole);
            let piece = pieces.get(o.sample.1 * self.w + o.sample.0).copied().unwrap_or(0);
            shapes.entry(piece).or_default().extend(o.path);
        }
        let mut shapes: Vec<(PathData, [u8; 3])> = shapes.into_values().map(|p| (PathData::from_bezpath(&p), [0; 3])).collect();
        let specks = self.specks(field);
        count += specks.len();
        shapes.extend(specks.into_iter().map(|(_, path)| (path, [0; 3])));
        Ink { shapes, count }
    }

    /// The ink with each dot in the color of the art under it: a piece of ink whose dots have
    /// several colors is cut halfway between the dots of different colors.
    fn colored(&self, field: &[f32], samples: &Samples, cell: f64) -> Ink {
        let (w, h) = (self.w, self.h);
        let color: Vec<[u8; 3]> = self.dots.dots.iter().map(|d| self.tones.color(samples, cell, d.x - AROUND as f64, d.y - AROUND as f64)).collect();
        let pieces = self.pieces(field);
        // A node's place among the dots.
        let place = |i: usize, j: usize| {
            let at = |i: usize| (i as f64 - 1.0) / NODES as f64 + AROUND as f64;
            (at(i), at(j))
        };
        let away = |n: usize, (x, y): (f64, f64)| (self.dots.dots[n].x - x).powi(2) + (self.dots.dots[n].y - y).powi(2);
        let nearest = |p: (f64, f64), of: &dyn Fn(usize) -> bool| {
            self.dots.around(p.0, p.1, 2).filter(|&n| of(n)).map(|n| (away(n, p), n)).min_by(|a, b| a.0.total_cmp(&b.0))
        };
        // The color of the nearest dot by node, for the nodes in or next to ink.
        let colors: Vec<Option<[u8; 3]>> = (0..w * h)
            .map(|n| {
                let by_ink = next_to(n, (w, h)).any(|k| field[k] > 0.0);
                by_ink.then(|| nearest(place(n % w, n / w), &|_| true)).flatten().map(|(_, dot)| color[dot])
            })
            .collect();
        // The pieces of one color, and the colors of the others.
        let mut of_piece: BTreeMap<u32, Option<[u8; 3]>> = BTreeMap::new();
        for (n, &piece) in pieces.iter().enumerate().filter(|p| *p.1 != 0) {
            let Some(c) = colors[n] else { continue };
            of_piece.entry(piece).and_modify(|one| *one = one.filter(|one| *one == c)).or_insert(Some(c));
        }
        let mut shapes: BTreeMap<([u8; 3], u32), BezPath> = BTreeMap::new();
        let mut count = 0;
        let mut add = |color: [u8; 3], o: vectorcraft_trace::LevelOutline| {
            let piece = pieces.get(o.sample.1 * w + o.sample.0).copied().unwrap_or(0);
            shapes.entry((color, piece)).or_default().extend(o.path);
        };
        let tolerance = TOLERANCE * NODES as f64;
        let Some(level) = Level::new(field, w, h) else { return Ink { shapes: vec![], count: 0 } };
        for o in level.outlines(tolerance) {
            // Dots that have run together count as one, whatever their colors.
            count += usize::from(!o.hole);
            let piece = pieces.get(o.sample.1 * w + o.sample.0).copied().unwrap_or(0);
            if let Some(Some(color)) = of_piece.get(&piece) {
                add(*color, o);
            }
        }
        // The squares each color of the other pieces may have an outline in: those with the color
        // at a corner or one node away.
        let mut squares: BTreeMap<[u8; 3], Vec<(usize, usize)>> = BTreeMap::new();
        for j in 0..h - 1 {
            for i in 0..w - 1 {
                let mixed = |n: &usize| matches!(of_piece.get(&pieces[*n]), Some(None));
                if ![j * w + i, j * w + i + 1, (j + 1) * w + i, (j + 1) * w + i + 1].iter().any(mixed) {
                    continue;
                }
                let mut seen: Vec<[u8; 3]> = vec![];
                let near = (j.saturating_sub(1)..(j + 3).min(h)).flat_map(|j| (i.saturating_sub(1)..(i + 3).min(w)).map(move |i| j * w + i));
                for c in near.filter_map(|n| colors[n]) {
                    if !seen.contains(&c) {
                        seen.push(c);
                        squares.entry(c).or_default().push((i, j));
                    }
                }
            }
        }
        for (c, squares) in squares {
            // How far node `i`, `j` is inside the area nearer to a dot of this color than to
            // another, in cells, and [`OVERLAP`].
            let cut = |i: usize, j: usize| {
                // Only the pieces of several colors have an outline here.
                if matches!(of_piece.get(&pieces[j * w + i]), Some(Some(_))) {
                    return -1.0;
                }
                if next_to(j * w + i, (w, h)).all(|n| colors[n] == Some(c)) {
                    return 1.0;
                }
                let p = place(i, j);
                match (nearest(p, &|n| color[n] == c), nearest(p, &|n| color[n] != c)) {
                    (Some((a, m)), Some((b, n))) => {
                        let (d, e) = (&self.dots.dots[m], &self.dots.dots[n]);
                        ((b - a) / (2.0 * (d.x - e.x).hypot(d.y - e.y).max(1e-6)) + OVERLAP) as f32
                    }
                    (Some(_), None) => 1.0,
                    _ => -1.0,
                }
            };
            for o in level.outlines_cut(&squares, &cut, tolerance) {
                add(c, o);
            }
        }
        let mut shapes: Vec<(PathData, [u8; 3])> = shapes.into_iter().map(|((c, _), p)| (PathData::from_bezpath(&p), c)).collect();
        let specks = self.specks(field);
        count += specks.len();
        shapes.extend(specks.into_iter().map(|(n, path)| (path, color[n])));
        Ink { shapes, count }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use vectorcraft_doc::color::Color;

    use super::super::tests::{dark_in, effect, flat_art, ramp};
    use super::super::{Halftone, Screening};
    use super::*;

    const ART: Rect = Rect { x0: 0.0, y0: 0.0, x1: 160.0, y1: 160.0 };

    /// Scattered screening in cells of 4 points, unclipped.
    fn screen(spread: f64, seed: u64) -> Halftone {
        Halftone::of(&effect(json!({"frequency": 18, "screening": "scattered", "spread": spread, "seed": seed, "clip": false}))).unwrap()
    }

    /// The ink and the dot count of art of one `tone` over [`ART`] and past it.
    fn flat(h: &Halftone, tone: f64) -> (PathData, usize) {
        let s = flat_art(ART, tone, h, |_| true);
        let (mut layers, count) = h.layers(&s, ART, None);
        (layers.pop().map(|l| l.0).unwrap_or_default(), count)
    }

    #[test]
    fn coverage_follows_the_tone_at_every_spread() {
        for spread in [0.0, 50.0, 100.0] {
            for tone in [0.03, 0.2, 0.5, 0.8, 0.95] {
                let (ink, _) = flat(&screen(spread, 3), tone);
                let coverage = dark_in(&ink, ART) / ART.area();
                assert!((coverage - tone).abs() < 0.025, "spread {spread}: {coverage} for {tone}");
            }
        }
    }

    #[test]
    fn coverage_rises_along_a_ramp() {
        let h = screen(50.0, 0);
        let (s, b) = ramp(160.0, 0.0, 1.0);
        let ink = &h.layers(&s, b, None).0[0].0;
        for k in 0..4 {
            let strip = Rect::new(f64::from(k) * 40.0, 0.0, f64::from(k + 1) * 40.0, 24.0).intersect(b);
            let (coverage, tone) = (dark_in(ink, strip) / strip.area(), strip.center().x / 160.0);
            assert!((coverage - tone).abs() < 0.08, "{coverage} for {tone}");
        }
    }

    #[test]
    fn white_gets_no_ink_and_black_is_solid() {
        let h = screen(50.0, 0);
        assert_eq!(flat(&h, 0.0).1, 0);
        let solid = flat(&h, 1.0).0;
        assert!((dark_in(&solid, ART) - ART.area()).abs() < 1e-6 * ART.area());
        let inside = |s: &&craft_geom::SubPath| s.anchors.iter().any(|a| ART.contains(a.p));
        assert_eq!(solid.subpaths.iter().filter(inside).count(), 0, "no outline inside the art");
        let negative = Halftone { invert: true, ..h };
        assert_eq!(dark_in(&flat(&negative, 1.0).0, ART), 0.0);
        assert!((dark_in(&flat(&negative, 0.2).0, ART) / ART.area() - 0.8).abs() < 0.025);
    }

    /// The dots' centers keep their distance, number about one per cell, and have no period of a
    /// cell along the axes or the diagonal: a grid's waves would add up over the dots.
    #[test]
    fn dots_are_scattered_without_a_grid() {
        let dots = scatter(7, 0, (-20, 5), (40, 40));
        let n = dots.dots.len() as f64;
        assert!((n / 1600.0 - 1.0).abs() < 0.06, "{n} dots in 1600 cells");
        for (i, a) in dots.dots.iter().enumerate() {
            assert!(dots.dots[i + 1..].iter().all(|b| (a.x - b.x).hypot(a.y - b.y) >= NEAREST));
        }
        for wave in [(1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            let (re, im) = dots.dots.iter().fold((0.0, 0.0), |(re, im), d| {
                let t = std::f64::consts::TAU * (wave.0 * d.x + wave.1 * d.y);
                (re + t.cos(), im + t.sin())
            });
            let power = (re * re + im * im) / n;
            assert!(power < 10.0, "{wave:?}: {power} of {n} for a grid");
        }
    }

    /// The dots are the same whichever cells are asked for.
    #[test]
    fn dots_do_not_depend_on_the_area_asked_for() {
        let all = scatter(7, 2, (0, 0), (30, 30));
        let part = scatter(7, 2, (11, 4), (6, 9));
        for (i, j) in (0..54).map(|n| (n % 6, n / 6)) {
            let of = |s: &Scatter, i: usize, j: usize, (dx, dy): (f64, f64)| -> Vec<(i64, i64)> {
                let cell = j * s.nx + i;
                let round = |v: f64| (v * 1e6).round() as i64;
                s.dots[s.starts[cell]..s.starts[cell + 1]].iter().map(|d| (round(d.x + dx), round(d.y + dy))).collect()
            };
            assert_eq!(of(&part, i, j, (11.0, 4.0)), of(&all, i + 11, j + 4, (0.0, 0.0)), "cell {i}, {j}");
        }
    }

    /// Dots run together as the tone rises, sooner the larger the spread; at no spread they still
    /// stand apart at half tone.
    #[test]
    fn dots_join_as_the_tone_and_the_spread_rise() {
        let dots = |spread: f64, tone: f64| flat(&screen(spread, 0), tone).1;
        let light = dots(50.0, 0.15);
        assert!(light > 1200, "{light} separate dots in about 1700 cells");
        assert!(dots(50.0, 0.65) < light / 4, "{}", dots(50.0, 0.65));
        let (apart, joined, heavy) = (dots(0.0, 0.5), dots(50.0, 0.5), dots(100.0, 0.3));
        assert!(apart > 1300 && joined < apart / 2 && heavy < light / 3, "{apart}, {joined}, {heavy}");
    }

    /// A dot that stands alone has four anchors, and joined dots have about as many each.
    #[test]
    fn outlines_have_few_anchors() {
        let (light, dots) = flat(&screen(0.0, 0), 0.2);
        let anchors = |p: &PathData| p.subpaths.iter().map(|s| s.anchors.len()).sum::<usize>() as f64;
        assert!(anchors(&light) / (dots as f64) < 4.3, "{} anchors for {dots} dots", anchors(&light));
        let (dark, _) = flat(&screen(50.0, 0), 0.6);
        let cells = ART.area() / 16.0;
        assert!(anchors(&dark) / cells < 8.0, "{} anchors in {cells} cells", anchors(&dark));
    }

    #[test]
    fn settings_repeat_and_the_seed_and_the_ink_move_the_dots() {
        let h = screen(50.0, 4);
        let first = flat(&h, 0.4).0;
        assert_eq!(flat(&h, 0.4).0, first);
        assert_ne!(flat(&screen(50.0, 5), 0.4).0, first);
        // Equal cyan, magenta, yellow and black: four scatters of their own.
        let cmyk = Halftone { mono: false, ..h };
        let (region, scale) = cmyk.plan(ART).unwrap();
        let (w, hh) = ((region.width() * scale).round() as usize, (region.height() * scale).round() as usize);
        let s = Samples::new([90u8; 4].repeat(w * hh), (w, hh), region, scale, false, false).unwrap();
        let (layers, _) = cmyk.layers(&s, ART, None);
        assert_eq!(layers.len(), 4);
        for (i, a) in layers.iter().enumerate() {
            for b in &layers[i + 1..] {
                // Unrelated screens share the product of their coverages.
                let both = super::super::tests::dark_within(&a.0, &b.0) / region.area();
                assert!((both - (90.0f64 / 255.0).powi(2)).abs() < 0.04, "{:?} over {:?}: {both}", a.1, b.1);
            }
        }
    }

    #[test]
    fn ink_stays_within_two_cells_of_the_bounds() {
        for invert in [false, true] {
            let h = Halftone { invert, ..screen(100.0, 0) };
            for b in [Rect::new(3.1, 2.2, 39.9, 41.7), Rect::new(0.0, 0.0, 40.0, 40.0)] {
                let s = flat_art(b, 0.5, &h, |p| b.contains(p));
                let ink = h.layers(&s, b, None).0[0].0.control_bounds().unwrap();
                assert!(b.inflate(8.0, 8.0).contains_rect(ink), "{ink:?} around {b:?}");
            }
        }
    }

    /// Clipped to the art, the ink on its edge is as dark as inside.
    #[test]
    fn clipped_art_keeps_its_tone_to_the_edge() {
        let h = Halftone { clip: true, ..screen(50.0, 0) };
        let s = flat_art(ART, 0.6, &h, |p| ART.contains(p));
        let outline = (shapes::rectangle(ART).to_bezpath(), FillRule::NonZero);
        let ink = &h.layers(&s, ART, Some(&outline)).0[0].0;
        let inner = ART.inset(-4.0);
        let edge = (dark_in(ink, ART) - dark_in(ink, inner)) / (ART.area() - inner.area());
        assert!((edge - 0.6).abs() < 0.05, "{edge}");
        let bounds = ink.bounds().unwrap();
        assert!(ART.inflate(1e-3, 1e-3).contains_rect(bounds), "{bounds:?}");
    }

    /// With the art's colors, joined dots over two colors are cut between the dots: both colors
    /// stay on their side, and together they are the ink of one color.
    #[test]
    fn dots_from_the_art_are_cut_where_its_colors_meet() {
        let h = Halftone { from_art: true, ..screen(50.0, 0) };
        let (region, scale) = h.plan(ART).unwrap();
        let (w, hh) = ((region.width() * scale).round() as usize, (region.height() * scale).round() as usize);
        // Red and blue of about the same lightness, meeting at x = 80.
        let red_side = |n: usize| region.x0 + (n % w) as f64 / scale < 80.0;
        let px: Vec<u8> = (0..w * hh).flat_map(|n| if red_side(n) { [204, 0, 0, 255] } else { [0, 34, 255, 255] }).collect();
        let s = Samples::new(px, (w, hh), region, scale, true, false).unwrap();
        let (layers, dots) = h.layers(&s, ART, None);
        let (one, one_dots) = Halftone { from_art: false, ..h.clone() }.layers(&s, ART, None);
        assert_eq!(dots, one_dots, "joined dots count as one whatever their colors");
        let one = &one[0].0;
        let of = |c: Color| layers.iter().find(|l| l.1 == c).map(|l| &l.0).unwrap();
        let (red, blue) = (of(Color::rgb(0.8, 0.0, 0.0)), of(Color::rgb(0.0, 2.0 / 15.0, 1.0)));
        let cell = h.cell();
        let (left, right) = (Rect::new(0.0, 0.0, 80.0 - 2.0 * cell, 160.0), Rect::new(80.0 + 2.0 * cell, 0.0, 160.0, 160.0));
        assert!(dark_in(red, right) < 1e-6 && dark_in(blue, left) < 1e-6);
        assert!((dark_in(red, left) - dark_in(one, left)).abs() < 0.01 * left.area(), "{} against {}", dark_in(red, left), dark_in(one, left));
        let all: f64 = layers.iter().map(|l| dark_in(&l.0, ART)).sum();
        assert!((all / dark_in(one, ART) - 1.0).abs() < 0.01, "{all} against {}", dark_in(one, ART));
    }

    #[test]
    fn art_too_far_from_the_origin_to_place_dots_in_is_refused() {
        let far = Rect::new(1e13, 0.0, 1e13 + 40.0, 40.0);
        assert!(screen(50.0, 0).plan(far).is_none());
        assert!(Halftone { screening: Screening::Am, ..screen(50.0, 0) }.plan(far).is_some());
    }

    #[test]
    fn scattered_settings_are_read_and_brought_into_range() {
        let of = |p: serde_json::Value| Halftone::of(&effect(p)).unwrap().screening;
        assert_eq!(of(json!({"screening": "Scattered"})), Screening::Scattered { spread: 0.5, seed: 0 });
        assert_eq!(of(json!({"screening": "scattered", "spread": 180, "seed": -3})), Screening::Scattered { spread: 1.0, seed: 0 });
        assert_eq!(of(json!({"screening": "scattered", "spread": -1, "seed": 1e300})), Screening::Scattered { spread: 0.0, seed: 999_999 });
    }
}
