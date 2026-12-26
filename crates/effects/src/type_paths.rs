//! The outline of laid-out type as its fills and strokes paint it: fills on the contours of the
//! fonts, strokes around the outside of letters whose contours overlap.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::sync::Arc;

use craft_geom::{Affine, BezPath, Rect, Shape};
use kurbo::PathEl;
use vectorcraft_doc::{AppearanceItem, Effect, Node, NodeKind};

use crate::reshape::{outlines_stroke, paints_a_fill, type_outline};
use crate::type_overlap::{distance, encloses, segments};

/// Glyphs and bars of laid-out type as the path that a fill paints and the path that a stroke
/// follows. A fill takes the contours of the fonts and a stroke takes each glyph's [`type_outline`],
/// as on the canvas.
#[derive(Clone, Debug, Default)]
pub struct TypePaths {
    fill: BezPath,
    /// The path of strokes, when it holds a letter's outside in place of its contours.
    stroke: Option<BezPath>,
    /// Of each glyph and bar, where its elements end in `fill`, and whether `stroke` holds its outside.
    glyphs: Vec<(usize, bool)>,
}

impl TypePaths {
    /// Add `outline`, a glyph or bar. `stroked`: a stroke paints on it.
    pub fn push(&mut self, outline: &BezPath, stroked: bool) {
        self.push_outline(outline, &type_outline(outline, stroked));
    }

    /// Add `outline`, a glyph or bar that strokes paint on `stroked`, its [`type_outline`].
    pub(crate) fn push_outline(&mut self, outline: &BezPath, stroked: &Cow<'_, BezPath>) {
        let outside = matches!(stroked, Cow::Owned(_));
        if outside && self.stroke.is_none() {
            self.stroke = Some(self.fill.clone());
        }
        if let Some(stroke) = &mut self.stroke {
            stroke.extend(stroked.iter());
        }
        self.fill.extend(outline.iter());
        self.glyphs.push((self.fill.elements().len(), outside));
    }

    /// The path that fills paint.
    pub fn fill(&self) -> &BezPath {
        &self.fill
    }

    /// The path that fills paint, by value.
    pub fn into_fill(self) -> BezPath {
        self.fill
    }

    /// The path that strokes follow, by value.
    pub fn into_stroke(self) -> BezPath {
        self.stroke.unwrap_or(self.fill)
    }

    /// The path that strokes follow.
    pub fn stroke(&self) -> &BezPath {
        self.stroke.as_ref().unwrap_or(&self.fill)
    }

    /// The path that a fill paints on type that a stroke paints on too: that of the stroke while a fill
    /// covers the same area on it, so that the two stay one shape.
    pub fn fill_with_stroke(&self) -> &BezPath {
        if self.fills_alike() { self.stroke() } else { &self.fill }
    }

    /// Does the type have no outlines?
    pub fn is_empty(&self) -> bool {
        self.fill.elements().is_empty()
    }

    /// Move the paths by `xf`.
    pub fn apply_affine(&mut self, xf: Affine) {
        self.fill.apply_affine(xf);
        if let Some(stroke) = &mut self.stroke {
            stroke.apply_affine(xf);
        }
    }

    /// `items`, fills and strokes in the order they paint, by the path that they paint. All of them
    /// share [`Self::stroke`] while a fill covers the same area on it as on [`Self::fill`].
    pub fn rows<'a>(&'a self, items: &'a [AppearanceItem]) -> Vec<(&'a BezPath, &'a [AppearanceItem])> {
        if !paints_a_fill(items) || self.fills_alike() {
            return vec![(self.stroke(), items)];
        }
        let path = |row: &[AppearanceItem]| if row.iter().any(AppearanceItem::is_fill) { &self.fill } else { self.stroke() };
        items.chunk_by(|a, b| a.is_fill() == b.is_fill()).map(|row| (path(row), row)).collect()
    }

    /// Does a nonzero fill cover the same area on both paths? The outside of a letter counts once
    /// where its contours count twice, so a letter that runs the other way there uncovers the one and
    /// not the other. Letters that wind one way fill alike, and so do letters whose boxes are apart.
    /// Overlapping boxes can require separate paths if a contour crosses itself or the letters
    /// wind differently. It is false past 20 million pairs of boxes and segments.
    pub fn fills_alike(&self) -> bool {
        if self.stroke.is_none() {
            return true;
        }
        let mut start = 0;
        let mut letters = Vec::with_capacity(self.glyphs.len());
        for &(end, outside) in &self.glyphs {
            let contours = self.fill.elements().get(start..end).unwrap_or_default();
            start = end;
            if !contours.is_empty() {
                letters.push(Letter { bounds: contours.bounding_box(), contours, outside, forward: OnceCell::new() });
            }
        }
        // Along the longer side of the type, each letter has the fewest others beside it.
        let all = self.fill.bounding_box();
        let down = all.height() > all.width();
        let along = |b: &Rect| if down { (b.y0, b.y1) } else { (b.x0, b.x1) };
        letters.sort_unstable_by(|a, b| along(&a.bounds).0.total_cmp(&along(&b.bounds).0));
        let mut checks = CHECKS;
        for (i, a) in letters.iter().enumerate() {
            let end = along(&a.bounds).1;
            for b in letters.get(i + 1..).unwrap_or_default().iter().take_while(|b| along(&b.bounds).0 < end) {
                if checks == 0 || a.uncovers(b, &mut checks) {
                    return false;
                }
                checks = checks.saturating_sub(1);
            }
        }
        true
    }
}

/// The most pairs of boxes and segments [`TypePaths::fills_alike`] compares.
const CHECKS: usize = 20_000_000;

/// A glyph or bar of [`TypePaths`].
struct Letter<'a> {
    bounds: Rect,
    contours: &'a [PathEl],
    /// Do strokes follow its outside in place of its contours?
    outside: bool,
    /// Its [`direction`].
    forward: OnceCell<Option<bool>>,
}

impl Letter<'_> {
    /// Can this letter and `other` fill differently together once a stroke's outside replaces the
    /// contours of one of them?
    fn uncovers(&self, other: &Self, checks: &mut usize) -> bool {
        if !(self.outside || other.outside) || self.bounds.intersect(other.bounds).area() <= 0.0 {
            return false;
        }
        let forward = *self.forward.get_or_init(|| direction(self.contours, checks));
        forward.is_none() || forward != *other.forward.get_or_init(|| direction(other.contours, checks))
    }
}

/// A contour that runs with the area of its glyph.
struct Outer {
    area: f64,
    bounds: Rect,
    path: BezPath,
    /// The boxes of the counters in it.
    counters: Vec<Rect>,
}

/// Whether the area of the glyph `contours` is positive, when they all wind one way around what they
/// cover: each contour that runs against the others lies inside one of them, beside its other
/// counters. A self-crossing contour can wind both ways even when its area is nonzero. Returns
/// `None` when a single direction cannot be established within `checks` box and segment pairs.
fn direction(contours: &[PathEl], checks: &mut usize) -> Option<bool> {
    let contours: Vec<(f64, BezPath)> = contours
        .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
        .map(|contour| (contour.area(), contour.iter().copied().collect()))
        .collect();
    let total: f64 = contours.iter().map(|(area, _)| area).sum();
    if total == 0.0 {
        return None;
    }
    for (_, path) in &contours {
        if crosses_itself(path, checks)? {
            return None;
        }
    }
    let (with, against): (Vec<_>, Vec<_>) = contours.into_iter().filter(|(area, _)| *area != 0.0).partition(|(area, _)| area * total > 0.0);
    let mut outers: Vec<Outer> =
        with.into_iter().map(|(area, path)| Outer { area: area.abs(), bounds: path.bounding_box(), path, counters: vec![] }).collect();
    // The smallest contour around a counter is the one it is cut from.
    outers.sort_by(|a, b| a.area.total_cmp(&b.area));
    for (_, inner) in against {
        let bounds = inner.bounding_box();
        let mut inside = false;
        for outer in &mut outers {
            *checks = checks.checked_sub(1 + outer.counters.len())?;
            let beside = outer.counters.iter().all(|counter| counter.intersect(bounds).area() <= 0.0);
            if beside && outer.bounds.union(bounds) == outer.bounds && encloses(&outer.path, &inner, checks)? {
                outer.counters.push(bounds);
                inside = true;
                break;
            }
        }
        if !inside {
            return None;
        }
    }
    Some(total > 0.0)
}

/// Whether nonadjacent segments of the flattened contour meet, allowing lobes with opposite winding.
/// Returns `None` if comparing the segment pairs exceeds `checks`.
fn crosses_itself(path: &BezPath, checks: &mut usize) -> Option<bool> {
    let bounds = path.bounding_box();
    if bounds.area() <= 0.0 {
        return Some(false);
    }
    let tolerance = bounds.width().max(bounds.height()) / 1000.0;
    let mut lines = segments(path, tolerance);
    lines.retain(|line| line.p0 != line.p1);
    let closing = lines.first().zip(lines.last()).map(|(first, last)| kurbo::Line::new(last.p1, first.p0));
    lines.extend(closing.filter(|line| line.p0 != line.p1));
    let edges: Vec<_> = lines.iter().map(|line| (line, Rect::from_points(line.p0, line.p1))).collect();
    for (i, (a, ab)) in edges.iter().enumerate() {
        let end = edges.len() - usize::from(i == 0);
        for (b, bb) in edges.get(i + 2..end).unwrap_or_default() {
            *checks = checks.checked_sub(1)?;
            if ab.x0 <= bb.x1 && bb.x0 <= ab.x1 && ab.y0 <= bb.y1 && bb.y0 <= ab.y1 && distance(a, b) == 0.0 {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// Do the fills and strokes of the type `n` stay on one path once it is outlined? A geometry effect
/// of the type reshapes both alike only there. A visible 3D effect on the type or on a visible fill
/// or stroke takes its profile and its paints from that path, and an effect of one can read the
/// others there ([`reads_sibling_rows`]).
pub fn outlines_as_one_path(n: &Node) -> bool {
    crate::has_geometry(&n.appearance.effects) || crate::has_solid(n) || crate::has_revolve(n) || reads_sibling_rows(&n.appearance.items)
}

/// Does a visible effect of a visible fill or stroke among `items` read the others? Outline Stroke
/// on a fill takes the settings of the stroke, and a plug-in is given all the fills and strokes.
pub(crate) fn reads_sibling_rows(items: &[AppearanceItem]) -> bool {
    let plugin = |effects: &[Effect]| effects.iter().any(|e| e.visible && vectorcraft_plugins::effect::plugin_id(&e.id).is_some());
    items.iter().filter(|item| item.visible()).any(|item| plugin(item.effects()) || (item.is_fill() && outlines_stroke(item.effects())))
}

/// How many pieces at the end of `pieces`, the members of outlined type ([`crate::outline_text`]),
/// draw `items`, the object's own fills and strokes over its characters. They are one path, or one
/// for each row of [`TypePaths::rows`].
pub fn pieces_of_rows(pieces: &[Arc<Node>], items: &[AppearanceItem]) -> usize {
    let mut left = items.len();
    let mut count = 0;
    for piece in pieces.iter().rev().take_while(|piece| matches!(piece.kind, NodeKind::Path { .. })) {
        let held = piece.appearance.items.len();
        if held == 0 || held > left {
            break;
        }
        left -= held;
        count += 1;
    }
    if left == 0 { count } else { 0 }
}
