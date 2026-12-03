//! Pie widgets: two handles just outside a selected live ellipse, at its Pie Start Angle and Pie
//! End Angle. Where the two coincide, as on a whole ellipse (0° to 360°), a press takes the End
//! widget. The Selection tool shows them while the bounding box shows. Dragging one sets its angle
//! (`object.setLiveShape`'s `pieStart` or `pieEnd`) to the angle of the outline's point that lies
//! in the direction of the pointer from the ellipse's center, in one undo step; double-clicking
//! either makes the shape a whole ellipse again. With Smart Guides on, a drag shows angle ticks
//! around the outline and snaps to a tick it comes near. The Selection tool hits the widgets and the canvas
//! draws them from the same geometry.

use serde_json::json;
use vectorcraft_doc::{Document, LiveShape, NodeId, NodeKind, Selection};
use vectorcraft_geom::{Affine, Point};

use crate::{Action, Overlay, PointerEvent, ToolContext};

/// A widget's center sits this far (screen px) outside the outline, on the line from the
/// ellipse's center through the outline's point at its angle.
const OFFSET_PX: f64 = 12.0;
/// The widget's radius (screen px), as the canvas draws it.
pub const RADIUS_PX: f32 = 3.5;
/// How near (screen px) the pointer must be to hit a widget.
const HIT_PX: f64 = 5.0;
/// While a widget is dragged with Smart Guides on, ticks ring the outline every `TICK_DEG`
/// degrees, starting `TICK_GAP_PX` (screen px) outside it: long ones every `TICK_MAJOR_DEG`.
const TICK_DEG: f64 = 5.0;
const TICK_MAJOR_DEG: f64 = 10.0;
const TICK_GAP_PX: f64 = 3.0;
const TICK_LONG_PX: f64 = 10.0;
const TICK_SHORT_PX: f64 = 5.0;

/// Which of a pie's two angles a widget sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieEnd {
    Start,
    End,
}

impl PieEnd {
    /// The `object.setLiveShape` param that sets this angle.
    fn key(self) -> &'static str {
        match self {
            PieEnd::Start => "pieStart",
            PieEnd::End => "pieEnd",
        }
    }
}

/// One pie widget of a selected live ellipse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PieWidget {
    pub id: NodeId,
    pub end: PieEnd,
    /// The outline's point at the widget's angle, in the document.
    pub on: Point,
    /// The widget's center in the document.
    pub at: Point,
}

/// A live ellipse: `w` × `h` with its top-left at the origin, mapped into the document by `xf`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ellipse {
    w: f64,
    h: f64,
    xf: Affine,
}

impl Ellipse {
    /// Object `id`'s live ellipse and its pie angles, unless it has no area or `xf` can't be
    /// inverted.
    fn of(doc: &Document, id: NodeId) -> Option<(Self, (f64, f64))> {
        let NodeKind::Path { live, .. } = &doc.node(id)?.kind else { return None };
        let Some(LiveShape::Ellipse { w, h, pie, xf }) = live.as_deref() else { return None };
        let finite = w.is_finite() && h.is_finite() && xf.as_coeffs().iter().all(|c| c.is_finite());
        let usable = finite && w.abs() > 1e-9 && h.abs() > 1e-9 && xf.determinant().abs() > 1e-12;
        usable.then_some((Self { w: *w, h: *h, xf: *xf }, *pie))
    }

    fn radii(&self) -> (f64, f64) {
        (self.w.abs() / 2.0, self.h.abs() / 2.0)
    }

    fn center(&self) -> Point {
        self.xf * Point::new(self.w / 2.0, self.h / 2.0)
    }

    /// The outline's point at pie angle `deg` (degrees counterclockwise from the right, as
    /// `shapes::ellipse_pie` measures them), in the document. 360° gives the very point 0° does.
    fn point_at(&self, deg: f64) -> Point {
        let ((rx, ry), t) = (self.radii(), deg.rem_euclid(360.0).to_radians());
        self.xf * Point::new(self.w / 2.0 + rx * t.cos(), self.h / 2.0 - ry * t.sin())
    }

    /// The pie angle (0 to 360 degrees) whose outline point lies on the ray from the center
    /// toward `p` (0 when `p` is the center).
    fn angle_toward(&self, p: Point) -> f64 {
        let ((rx, ry), q) = (self.radii(), self.xf.inverse() * p);
        let a = (-(q.y - self.h / 2.0) / ry).atan2((q.x - self.w / 2.0) / rx).to_degrees();
        if a.is_finite() { a.rem_euclid(360.0) + 0.0 } else { 0.0 }
    }

    /// The tick angle nearest the angle toward `p` when, on the outline where the ticks are drawn,
    /// the two points lie within `tol` (document units) of each other. A tick at `other` is skipped:
    /// snapping onto the other angle would make a slice a whole ellipse.
    fn snap_tick(&self, p: Point, tol: f64, other: f64) -> Option<f64> {
        let raw = self.angle_toward(p);
        let on = self.point_at(raw);
        let steps = (360.0 / TICK_DEG) as u32;
        let same = |a: f64, b: f64| (a - b).rem_euclid(360.0).min((b - a).rem_euclid(360.0)) <= 1e-9;
        (0..steps)
            .map(|i| f64::from(i) * TICK_DEG)
            .filter(|deg| !same(*deg, other))
            .map(|deg| (deg, self.point_at(deg).distance(on)))
            .filter(|(_, d)| *d <= tol)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(deg, _)| deg)
    }
}

impl PieWidget {
    /// The widgets of the selected live ellipses at `zoom` (screen px per document point), each
    /// ellipse's End widget before its Start widget. Empty while anchors are Direct-Selected.
    pub fn of(doc: &Document, selection: &Selection, zoom: f64) -> Vec<Self> {
        if !selection.anchors.is_empty() || !zoom.is_finite() || zoom <= 0.0 {
            return vec![];
        }
        // Made for the first ellipse, then shared: on a locked artboard it measures the art of the
        // layer object that holds each ellipse.
        let editable = std::cell::OnceCell::new();
        let mut out = vec![];
        for id in selection.objects.iter().filter(|id| !selection.segments.contains_key(*id)) {
            let Some((e, (start, end))) = Ellipse::of(doc, *id) else { continue };
            if !editable.get_or_init(|| doc.editable())(*id) {
                continue;
            }
            let c = e.center();
            for (which, deg) in [(PieEnd::End, end), (PieEnd::Start, start)] {
                let on = e.point_at(deg);
                let len = (on - c).hypot();
                if len > 1e-9 {
                    out.push(Self { id: *id, end: which, on, at: on + (on - c) * (OFFSET_PX / zoom / len) });
                }
            }
        }
        out
    }

    /// The widgets the Selection tool can drag (its bounding box and the shape widgets showing).
    pub fn for_tool(cx: &ToolContext) -> Vec<Self> {
        if !cx.show_bbox || !cx.shape_widgets {
            return vec![];
        }
        Self::of(cx.doc, cx.selection, cx.zoom)
    }

    /// The widget of `cx` nearest `p` within reach; of two at one spot, the first listed.
    fn at_point(cx: &ToolContext, p: Point) -> Option<Self> {
        let d = |w: &Self| w.at.distance(p);
        Self::for_tool(cx).into_iter().filter(|w| d(w) <= cx.tol(HIT_PX)).min_by(|a, b| d(a).total_cmp(&d(b)))
    }
}

/// Is `p` over a pie widget?
pub fn over_widget(cx: &ToolContext, p: Point) -> bool {
    PieWidget::at_point(cx, p).is_some()
}

/// A double-click on a pie widget makes its ellipse whole: 0° to 360°.
pub fn double_click(cx: &ToolContext, p: Point) -> Option<Action> {
    let w = PieWidget::at_point(cx, p)?;
    Some(Action::Exec("object.setLiveShape".into(), json!({ "id": w.id.0, "pieStart": 0, "pieEnd": 360 })))
}

/// Dragging a pie widget: its angle follows the outline's point that lies in the direction of the
/// pointer from the ellipse's center.
#[derive(Clone, Debug)]
pub struct PieDrag {
    widget: PieWidget,
    ellipse: Ellipse,
    start: Point,
    began: bool,
    angle: f64,
    at: Point,
}

impl PieDrag {
    /// The drag has left the click: the angle is changing.
    pub fn adjusting(&self) -> bool {
        self.began
    }

    /// Start a drag when the press `ev` is on a pie widget of the selection.
    pub fn hit(cx: &ToolContext, ev: &PointerEvent) -> Option<Self> {
        let widget = PieWidget::at_point(cx, ev.pos)?;
        let (ellipse, _) = Ellipse::of(cx.doc, widget.id)?;
        Some(Self { widget, ellipse, start: ev.pos, began: false, angle: 0.0, at: ev.pos })
    }

    pub fn drag(&mut self, cx: &ToolContext, p: Point) -> Vec<Action> {
        let mut out = vec![];
        if !self.began {
            if p.distance(self.start) < cx.tol(3.0) {
                return out;
            }
            self.began = true;
            out.push(Action::Begin("Live Shape".into()));
        }
        // The ellipse and the other angle come from the current document.
        let current = Ellipse::of(cx.doc, self.widget.id);
        let ellipse = current.map(|(ellipse, _)| ellipse).unwrap_or(self.ellipse);
        let other = current.map(|(_, (from, to))| match self.widget.end {
            PieEnd::Start => to,
            PieEnd::End => from,
        });
        let snapped = match other {
            Some(other) if cx.smart_guides => ellipse.snap_tick(p, cx.snap_tol(), other),
            _ => None,
        };
        self.angle = snapped.unwrap_or_else(|| ellipse.angle_toward(p));
        self.at = p;
        let mut params = json!({ "id": self.widget.id.0 });
        params[self.widget.end.key()] = json!(self.angle);
        out.push(Action::Preview("object.setLiveShape".into(), params));
        out
    }

    pub fn finish(self) -> Vec<Action> {
        if self.began { vec![Action::Commit] } else { vec![] }
    }

    /// With Smart Guides on, the angle ticks around the outline; with measurement labels on, the
    /// angle readout next to the pointer.
    pub fn overlays(&self, cx: &ToolContext) -> Vec<Overlay> {
        if !self.began {
            return vec![];
        }
        let mut out = if cx.smart_guides { self.ticks(cx) } else { vec![] };
        if cx.measurement_labels {
            out.push(Overlay::Measure { p: self.at, text: format!("{:.1}°", self.angle) });
        }
        out
    }

    /// A tick every 5° just outside the outline, longer every 10°, each on the ray from the center
    /// through the outline's point at its angle.
    fn ticks(&self, cx: &ToolContext) -> Vec<Overlay> {
        let ellipse = Ellipse::of(cx.doc, self.widget.id).map(|(ellipse, _)| ellipse).unwrap_or(self.ellipse);
        let c = ellipse.center();
        let steps = (360.0 / TICK_DEG) as u32;
        (0..steps)
            .filter_map(|i| {
                let deg = f64::from(i) * TICK_DEG;
                let on = ellipse.point_at(deg);
                let len = (on - c).hypot();
                if len <= 1e-9 {
                    return None;
                }
                let dir = (on - c) / len;
                let long = (deg % TICK_MAJOR_DEG).abs() < 1e-9;
                let reach = if long { TICK_LONG_PX } else { TICK_SHORT_PX };
                let a = on + dir * cx.tol(TICK_GAP_PX);
                Some(Overlay::Line { a, b: a + dir * cx.tol(reach), color: cx.smart_guide_color, dashed: false })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select::SelectionTool;
    use crate::testutil::*;
    use crate::{Cursor, Mods, PointerKind, Tool};
    use vectorcraft_doc::{Appearance, Node};

    /// A document holding a live 200 × 100 ellipse at (100, 100) with pie angles `pie`, and a
    /// selection of it.
    fn doc_with_ellipse(pie: (f64, f64)) -> (Document, NodeId, Selection) {
        ellipse_doc(200.0, 100.0, pie, Affine::translate((100.0, 100.0)))
    }

    /// A document holding a live `w` × `h` ellipse placed by `xf` with pie angles `pie`, and a
    /// selection of it.
    fn ellipse_doc(w: f64, h: f64, pie: (f64, f64), xf: Affine) -> (Document, NodeId, Selection) {
        let live = LiveShape::Ellipse { w, h, pie, xf };
        let mut d = Document::new(500.0, 500.0);
        let l = d.layers[0].id;
        let id = d.alloc_id();
        let mut n = Node::path(id, live.to_path(), Appearance::default_art());
        if let NodeKind::Path { live: slot, .. } = &mut n.kind {
            *slot = Some(Box::new(live));
        }
        d.insert(Some(l), 0, n).unwrap();
        let mut s = Selection::default();
        s.add(id);
        (d, id, s)
    }

    fn ev(kind: PointerKind, p: Point) -> PointerEvent {
        PointerEvent::new(kind, p.x, p.y)
    }

    fn near(a: Point, b: Point) -> bool {
        a.distance(b) < 1e-9
    }

    #[test]
    fn the_widgets_sit_outside_the_outline_at_the_pie_angles() {
        // A whole ellipse: both at 0°, 12 px right of the outline at any zoom.
        let (d, id, s) = doc_with_ellipse((0.0, 360.0));
        let w = PieWidget::of(&d, &s, 1.0);
        assert_eq!(w.iter().map(|w| w.end).collect::<Vec<_>>(), [PieEnd::End, PieEnd::Start]);
        assert!(w.iter().all(|w| w.id == id && near(w.on, Point::new(300.0, 150.0)) && near(w.at, Point::new(312.0, 150.0))), "{w:?}");
        assert!(near(PieWidget::of(&d, &s, 4.0)[0].at, Point::new(303.0, 150.0)));
        // A quarter: the End widget above the center, the Start widget right of it.
        let (d, _, s) = doc_with_ellipse((0.0, 90.0));
        let w = PieWidget::of(&d, &s, 1.0);
        assert!(near(w[0].on, Point::new(200.0, 100.0)) && near(w[0].at, Point::new(200.0, 88.0)), "{w:?}");
        assert!(near(w[1].at, Point::new(312.0, 150.0)), "{w:?}");
        // No widgets with the bounding box or the shape widgets hidden, with nothing selected, or on
        // another shape.
        let p = paint();
        assert_eq!(PieWidget::for_tool(&cx(&d, &s, &p)).len(), 2);
        assert!(PieWidget::for_tool(&ToolContext { show_bbox: false, ..cx(&d, &s, &p) }).is_empty());
        let hidden = ToolContext { shape_widgets: false, ..cx(&d, &s, &p) };
        assert!(PieWidget::for_tool(&hidden).is_empty());
        assert!(!over_widget(&hidden, w[1].at) && double_click(&hidden, w[1].at).is_none());
        assert!(PieWidget::of(&d, &Selection::default(), 1.0).is_empty());
        let (d, id) = doc_with_rect();
        let mut s = Selection::default();
        s.add(id);
        assert!(PieWidget::of(&d, &s, 1.0).is_empty());
    }

    /// Dragging the End widget of a whole ellipse from 0° to straight up sets Pie End Angle to 90
    /// in one step, with the angle shown next to the pointer.
    #[test]
    fn dragging_the_end_widget_sets_the_end_angle() {
        let (d, id, s) = doc_with_ellipse((0.0, 360.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let mut t = SelectionTool::default();
        assert_eq!(t.cursor(&c, Point::new(312.0, 150.0), Mods::default()), Cursor::ArrowHollow);
        assert!(t.pointer(&c, &ev(PointerKind::Down, Point::new(312.0, 150.0))).is_empty());
        let a = t.pointer(&c, &ev(PointerKind::Drag, Point::new(200.0, 20.0)));
        assert_eq!(a[0], Action::Begin("Live Shape".into()));
        let Action::Preview(cmd, v) = &a[1] else { panic!("{a:?}") };
        assert_eq!((cmd.as_str(), &v["id"]), ("object.setLiveShape", &json!(id.0)));
        assert!((v["pieEnd"].as_f64().unwrap() - 90.0).abs() < 1e-9, "{v}");
        assert!(v.get("pieStart").is_none(), "{v}");
        assert!(t.transforming());
        assert!(t.overlays(&c).iter().any(|o| matches!(o, Overlay::Measure { text, .. } if text == "90.0°")));
        let quiet = ToolContext { measurement_labels: false, ..cx(&d, &s, &p) };
        assert!(!t.overlays(&quiet).iter().any(|o| matches!(o, Overlay::Measure { .. })));
        // Below the center and to the left: 225°, on the ellipse's own angles (not the page's).
        let a = t.pointer(&c, &ev(PointerKind::Drag, Point::new(100.0, 200.0)));
        assert!(matches!(&a[0], Action::Preview(_, v) if (v["pieEnd"].as_f64().unwrap() - 225.0).abs() < 1e-9), "{a:?}");
        assert_eq!(t.pointer(&c, &ev(PointerKind::Up, Point::new(100.0, 200.0))), vec![Action::Commit]);
        // A click that doesn't move sends no action.
        assert!(t.pointer(&c, &ev(PointerKind::Down, Point::new(312.0, 150.0))).is_empty());
        assert!(t.pointer(&c, &ev(PointerKind::Up, Point::new(312.0, 150.0))).is_empty());
    }

    /// Escape during a pie widget drag with the Selection tool cancels it: the angle readout is removed,
    /// and the release after it commits nothing.
    #[test]
    fn escape_cancels_a_pie_widget_drag() {
        let (d, _, s) = doc_with_ellipse((0.0, 360.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let mut t = SelectionTool::default();
        assert!(t.pointer(&c, &ev(PointerKind::Down, Point::new(312.0, 150.0))).is_empty());
        let a = t.pointer(&c, &ev(PointerKind::Drag, Point::new(200.0, 20.0)));
        assert_eq!(a[0], Action::Begin("Live Shape".into()));
        assert_eq!(t.key(&c, crate::ToolKey::Escape, Mods::default()), vec![Action::Cancel], "Escape cancels the drag");
        assert!(!t.busy() && !t.transforming());
        assert!(!t.overlays(&c).iter().any(|o| matches!(o, Overlay::Measure { .. })), "the readout is removed");
        assert!(t.pointer(&c, &ev(PointerKind::Drag, Point::new(100.0, 200.0))).is_empty(), "the drag is over");
        assert!(t.pointer(&c, &ev(PointerKind::Up, Point::new(100.0, 200.0))).is_empty(), "the release commits nothing");
    }

    /// A pie widget drag with the Selection tool reads where it is released, and a tool switch
    /// cancels it.
    #[test]
    fn a_pie_widget_drag_reads_its_release_and_a_tool_switch_cancels_it() {
        let (d, _, s) = doc_with_ellipse((0.0, 360.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        check_widget_release_and_tool_switch(&c, Point::new(312.0, 150.0), Point::new(200.0, 20.0), Point::new(100.0, 150.0));
    }

    /// On a whole ellipse the two widgets sit at the very same point, whatever its size, place or
    /// angle, so a press there always takes the End widget.
    #[test]
    fn a_whole_ellipse_gives_a_press_its_end_widget() {
        let p = paint();
        for (w, h, xf) in [
            (100.0, 100.0, Affine::IDENTITY),
            (37.5, 81.25, Affine::translate((13.0, 7.0))),
            (120.0, 60.0, Affine::translate((200.0, 150.0)) * Affine::rotate(0.7)),
        ] {
            let (d, _, s) = ellipse_doc(w, h, (0.0, 360.0), xf);
            let ws = PieWidget::of(&d, &s, 1.0);
            assert_eq!(ws[0].at, ws[1].at, "{ws:?}");
            let c = cx(&d, &s, &p);
            let mut t = SelectionTool::default();
            t.pointer(&c, &ev(PointerKind::Down, ws[0].at));
            let center = xf * Point::new(w / 2.0, h / 2.0);
            let a = t.pointer(&c, &ev(PointerKind::Drag, center + (xf * Point::new(w / 2.0, 0.0) - center) * 2.0));
            assert!(matches!(&a[1], Action::Preview(_, v) if v.get("pieEnd").is_some() && v.get("pieStart").is_none()), "{a:?}");
        }
    }

    /// The Start widget sets Pie Start Angle and leaves the end where it is.
    #[test]
    fn dragging_the_start_widget_sets_the_start_angle() {
        let (d, _, s) = doc_with_ellipse((0.0, 90.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let mut t = SelectionTool::default();
        t.pointer(&c, &ev(PointerKind::Down, Point::new(312.0, 150.0)));
        let a = t.pointer(&c, &ev(PointerKind::Drag, Point::new(50.0, 150.0)));
        let Action::Preview(_, v) = &a[1] else { panic!("{a:?}") };
        assert!((v["pieStart"].as_f64().unwrap() - 180.0).abs() < 1e-9, "{v}");
        assert!(v.get("pieEnd").is_none(), "{v}");
    }

    /// Drags the End widget of a whole 200 × 100 ellipse to twice the outline's distance at pie angle
    /// `deg`, and returns the `pieEnd` it previews.
    fn drag_end_toward(c: &ToolContext, deg: f64) -> f64 {
        let (d, id, _) = doc_with_ellipse((0.0, 360.0));
        let (e, _) = Ellipse::of(&d, id).unwrap();
        let center = e.center();
        let mut t = SelectionTool::default();
        t.pointer(c, &ev(PointerKind::Down, Point::new(312.0, 150.0)));
        let a = t.pointer(c, &ev(PointerKind::Drag, center + (e.point_at(deg) - center) * 2.0));
        let Some(Action::Preview(_, v)) = a.last() else { panic!("{a:?}") };
        v["pieEnd"].as_f64().unwrap()
    }

    /// Near a 5° tick the angle snaps to it; away from every tick, or with Smart Guides off, it
    /// stays where the pointer is.
    #[test]
    fn a_pie_widget_drag_snaps_to_the_angle_ticks() {
        let (d, _, s) = doc_with_ellipse((0.0, 360.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        assert_eq!(drag_end_toward(&c, 30.3), 30.0);
        assert_eq!(drag_end_toward(&c, 44.8), 45.0);
        // At a 1 px tolerance, 2.5° from the nearest ticks (about 2.9 px along the outline) stays put.
        let tight = ToolContext { snapping_tolerance: 1.0, ..cx(&d, &s, &p) };
        assert_eq!(drag_end_toward(&tight, 30.3), 30.0);
        assert!((drag_end_toward(&tight, 32.5) - 32.5).abs() < 1e-9);
        let off = ToolContext { smart_guides: false, ..cx(&d, &s, &p) };
        assert!((drag_end_toward(&off, 30.3) - 30.3).abs() < 1e-9);
        // Smart Guides › Snapping Tolerance sets the reach: at 0 nothing snaps.
        let exact = ToolContext { snapping_tolerance: 0.0, ..cx(&d, &s, &p) };
        assert!((drag_end_toward(&exact, 30.3) - 30.3).abs() < 1e-9);
    }

    /// The End widget dragged next to the Start angle does not snap onto it, which would make the
    /// slice a whole ellipse.
    #[test]
    fn a_pie_widget_drag_does_not_snap_onto_the_other_angle() {
        let (d, _, s) = doc_with_ellipse((30.0, 120.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let (e, _) = Ellipse::of(&d, s.objects[0]).unwrap();
        let center = e.center();
        let end = PieWidget::of(&d, &s, 1.0)[0];
        assert_eq!(end.end, PieEnd::End);
        let mut t = SelectionTool::default();
        t.pointer(&c, &ev(PointerKind::Down, end.at));
        let a = t.pointer(&c, &ev(PointerKind::Drag, center + (e.point_at(30.3) - center) * 2.0));
        let Some(Action::Preview(_, v)) = a.last() else { panic!("{a:?}") };
        assert!((v["pieEnd"].as_f64().unwrap() - 30.3).abs() < 1e-9, "{v}");
        // Within reach of both 30° and 35°: the next tick takes the snap.
        let a = t.pointer(&c, &ev(PointerKind::Drag, center + (e.point_at(32.0) - center) * 2.0));
        let Some(Action::Preview(_, v)) = a.last() else { panic!("{a:?}") };
        assert_eq!(v["pieEnd"].as_f64(), Some(35.0), "{v}");
    }

    /// With the bracketing tick on the other angle, the next tick out still takes the snap when it
    /// is within reach.
    #[test]
    fn a_pie_widget_drag_snaps_beyond_the_ticks_bracketing_the_pointer() {
        let p = paint();
        for (other, raw, expected, farther) in [(30.0, 30.1, 25.0, 35.0), (330.0, 329.9, 335.0, 325.0)] {
            let (d, id, s) = ellipse_doc(180.0, 20.0, (other, 120.0), Affine::IDENTITY);
            let c = ToolContext { zoom: 1.0, snapping_tolerance: 4.0, ..cx(&d, &s, &p) };
            let (e, _) = Ellipse::of(&d, id).unwrap();
            let on = e.point_at(raw);
            assert!(on.distance(e.point_at(expected)) < c.snap_tol());
            assert!(on.distance(e.point_at(farther)) > c.snap_tol());
            let end = PieWidget::of(&d, &s, c.zoom)[0];
            let mut drag = PieDrag::hit(&c, &ev(PointerKind::Down, end.at)).unwrap();
            let a = drag.drag(&c, e.center() + (on - e.center()) * 2.0);
            let Some(Action::Preview(_, v)) = a.last() else { panic!("{a:?}") };
            assert_eq!(v["pieEnd"].as_f64(), Some(expected), "{v}");
        }
    }

    /// When a command changes the ellipse during a drag, the ticks and the snap follow the ellipse
    /// as it is now.
    #[test]
    fn a_pie_widget_drag_uses_the_current_ellipse_for_ticks_and_angles() {
        let (mut d, id, s) = doc_with_ellipse((0.0, 360.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let end = PieWidget::of(&d, &s, c.zoom)[0];
        let mut drag = PieDrag::hit(&c, &ev(PointerKind::Down, end.at)).unwrap();
        drag.drag(&c, Point::new(200.0, 20.0));
        let live = LiveShape::Ellipse { w: 180.0, h: 20.0, pie: (30.0, 120.0), xf: Affine::translate((250.0, 200.0)) * Affine::rotate(0.7) };
        let NodeKind::Path { path, live: slot, .. } = &mut d.node_mut(id).unwrap().kind else { panic!("expected a path") };
        *path = live.to_path();
        *slot = Some(Box::new(live));
        let c = ToolContext { zoom: 1.0, snapping_tolerance: 4.0, ..cx(&d, &s, &p) };
        let (e, _) = Ellipse::of(&d, id).unwrap();
        let ticks = drag.overlays(&c);
        let lines: Vec<_> = ticks
            .iter()
            .filter_map(|o| match o {
                Overlay::Line { a, b, .. } => Some((*a, *b)),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 72);
        for (i, (a, b)) in lines.iter().enumerate() {
            let on = e.point_at(i as f64 * TICK_DEG);
            let dir = (on - e.center()) / (on - e.center()).hypot();
            let reach = if i % 2 == 0 { TICK_LONG_PX } else { TICK_SHORT_PX };
            assert!(near(*a, on + dir * c.tol(TICK_GAP_PX)), "{i}: {a:?}");
            assert!(near(*b, *a + dir * c.tol(reach)), "{i}: {b:?}");
        }
        let pointer = e.center() + (e.point_at(30.1) - e.center()) * 2.0;
        let a = drag.drag(&c, pointer);
        let Some(Action::Preview(_, v)) = a.last() else { panic!("{a:?}") };
        assert_eq!(v["pieEnd"].as_f64(), Some(25.0), "{v}");
        let off = ToolContext { smart_guides: false, ..c };
        let a = drag.drag(&off, pointer);
        let Some(Action::Preview(_, v)) = a.last() else { panic!("{a:?}") };
        assert!((v["pieEnd"].as_f64().unwrap() - 30.1).abs() < 1e-9, "{v}");
    }

    /// While a widget is dragged, 72 ticks ring the outline, 36 of them long; none show before the
    /// drag leaves the click, or with Smart Guides off.
    #[test]
    fn a_pie_widget_drag_shows_angle_ticks() {
        let (d, _, s) = doc_with_ellipse((0.0, 360.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let ticks = |t: &SelectionTool, c: &ToolContext| -> Vec<f64> {
            t.overlays(c)
                .iter()
                .filter_map(|o| match o {
                    Overlay::Line { a, b, color, .. } if *color == c.smart_guide_color => Some(a.distance(*b)),
                    _ => None,
                })
                .collect()
        };
        let mut t = SelectionTool::default();
        t.pointer(&c, &ev(PointerKind::Down, Point::new(312.0, 150.0)));
        assert!(ticks(&t, &c).is_empty(), "no ticks before the drag leaves the click");
        t.pointer(&c, &ev(PointerKind::Drag, Point::new(200.0, 20.0)));
        let lens = ticks(&t, &c);
        assert_eq!(lens.len(), 72, "{lens:?}");
        assert_eq!(lens.iter().filter(|l| (**l - TICK_LONG_PX).abs() < 1e-9).count(), 36);
        assert_eq!(lens.iter().filter(|l| (**l - TICK_SHORT_PX).abs() < 1e-9).count(), 36);
        // The tick at 90° starts just above the top of the outline.
        assert!(t.overlays(&c).iter().any(|o| matches!(o, Overlay::Line { a, .. } if near(*a, Point::new(200.0, 97.0)))));
        let off = ToolContext { smart_guides: false, ..cx(&d, &s, &p) };
        assert!(ticks(&t, &off).is_empty());
    }

    /// A double-click on either widget makes the ellipse whole again.
    #[test]
    fn a_double_click_on_a_widget_resets_the_pie() {
        let (d, id, s) = doc_with_ellipse((30.0, 120.0));
        let p = paint();
        let c = cx(&d, &s, &p);
        let reset = vec![Action::Exec("object.setLiveShape".into(), json!({ "id": id.0, "pieStart": 0, "pieEnd": 360 }))];
        for w in PieWidget::of(&d, &s, 1.0) {
            let mut t = SelectionTool::default();
            for k in [PointerKind::Down, PointerKind::Up, PointerKind::Down, PointerKind::Up] {
                assert_eq!(t.pointer(&c, &ev(k, w.at)), vec![], "{k:?}");
            }
            assert_eq!(t.pointer(&c, &ev(PointerKind::DoubleClick, w.at)), reset);
        }
    }
}
