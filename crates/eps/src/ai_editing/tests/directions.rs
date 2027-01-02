//! Paragraphs that run right to left, by their letters or by their set direction, written, then read
//! back by the reader.

use craft_geom::Point;
use vectorcraft_doc::{Justify, NodeId, ParaDirection, ParaStyle, TextKind, TextObject};

use super::*;

const LTR: Option<ParaDirection> = Some(ParaDirection::LeftToRight);
const RTL: Option<ParaDirection> = Some(ParaDirection::RightToLeft);

const HEBREW: &str = "\u{5e9}\u{5dc}\u{5d5}\u{5dd}";
const ARABIC: &str = "\u{645}\u{631}\u{62d}\u{628}\u{627}";

/// The family of a font with Hebrew letters: Noto Sans Hebrew where craft-fonts is built in, or an
/// installed one. `None` where there is none, and an error where craft-fonts is required.
fn hebrew_family() -> Option<String> {
    let db = vectorcraft_text::FontDb::global();
    let families = ["Arial", "Noto Sans Hebrew", "DejaVu Sans", "Liberation Sans"];
    let face = families.into_iter().filter_map(|f| db.face(f, "Regular")).find(|f| f.covers('\u{5e9}'));
    assert!(face.is_some() || std::env::var("CRAFT_FONTS_REQUIRED").as_deref() != Ok("1"), "Noto Sans Hebrew is required");
    face.map(|f| f.family.clone())
}

/// Point type `text` at x 210, in paragraphs of `direction` aligned as `justify` says.
fn point_type(text: &str, direction: Option<ParaDirection>, justify: Justify) -> TextObject {
    let mut t = TextObject::point(Point::new(210.0, 60.0), text, style(14.0, Color::BLACK));
    t.set_all_paras(ParaStyle { direction, justify, ..ParaStyle::default() });
    t
}

/// [`point_type`] in a frame 120 points wide.
fn area_type(text: &str, direction: Option<ParaDirection>, justify: Justify) -> TextObject {
    let mut t = point_type(text, direction, justify);
    (t.kind, t.xf) = (TextKind::Area { frame: shapes::rectangle(Rect::new(40.0, 20.0, 160.0, 180.0)) }, Affine::IDENTITY);
    t
}

/// [`point_type`] on a path.
fn path_type(text: &str) -> TextObject {
    let mut t = point_type(text, None, Justify::Auto);
    t.kind = TextKind::OnPath { path: shapes::line(Point::new(20.0, 90.0), Point::new(260.0, 110.0)), start: 0.1, end: None };
    t.xf = Affine::IDENTITY;
    t
}

/// Where the glyphs of `t` are in the document.
fn glyph_places(t: &TextObject) -> Vec<Point> {
    vectorcraft_text::layout(vectorcraft_text::FontDb::global(), t).glyphs.iter().map(|g| t.xf * g.origin).collect()
}

fn assert_same_places(read: &TextObject, drawn: &TextObject, what: &str) {
    let (read, drawn) = (glyph_places(read), glyph_places(drawn));
    assert!(!drawn.is_empty(), "{what}");
    assert_eq!(read.len(), drawn.len(), "{what}");
    for (i, (read, drawn)) in read.iter().zip(&drawn).enumerate() {
        assert!(read.distance(*drawn) < 0.02, "{what}, glyph {i}: read at {read:?}, drawn at {drawn:?}");
    }
}

/// The direction and the alignment of each paragraph of `t`.
fn sides(t: &TextObject) -> Vec<(Option<ParaDirection>, Justify)> {
    t.paragraph_styles().iter().map(|p| (p.direction, p.justify)).collect()
}

/// `t` in `family`, saved with nothing reported and read back, with its glyphs where they were.
fn assert_keeps_its_places(mut t: TextObject, family: &str, what: &str) {
    for run in &mut t.runs {
        run.style.font_family = family.into();
    }
    let doc = one_text(t.clone());
    assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, Vec::<String>::new(), "{what}");
    assert_same_places(&only_text(&read_back(&doc)), &t, what);
}

/// Type whose direction follows from its letters opens where it was drawn: point type, a frame, type on
/// a path and vertical type, also with paragraphs that run left to right.
#[test]
fn type_that_runs_by_its_letters_keeps_its_place() {
    let Some(family) = hebrew_family() else {
        eprintln!("SKIPPED: type_that_runs_by_its_letters_keeps_its_place; no font covers Hebrew");
        return;
    };
    // The line ends at the point it was typed at.
    let drawn = glyph_places(&point_type(HEBREW, None, Justify::Auto));
    assert!(drawn.iter().map(|p| p.x).fold(f64::INFINITY, f64::min) < 200.0, "{drawn:?}");

    let mixed = format!("{HEBREW} {HEBREW}\nLatin type\n\n12 {HEBREW}\n123");
    for text in [HEBREW, ARABIC, mixed.as_str()] {
        assert_keeps_its_places(point_type(text, None, Justify::Auto), &family, &format!("point type {text}"));
        assert_keeps_its_places(area_type(text, None, Justify::Auto), &family, &format!("frame {text}"));
        let mut down = point_type(text, None, Justify::Auto);
        down.vertical = true;
        assert_keeps_its_places(down, &family, &format!("vertical type {text}"));
    }
    assert_keeps_its_places(path_type(HEBREW), &family, "type on a path");
    // Vertical type on a path starts at its start bracket in either direction.
    for direction in [None, RTL] {
        let mut down = path_type(HEBREW);
        down.vertical = true;
        down.para.direction = direction;
        assert_keeps_its_places(down, &family, &format!("vertical type on a path, {direction:?}"));
    }
}

/// Each alignment keeps the lines of wrapped type where they were, in each direction, set or by the
/// letters.
#[test]
fn every_alignment_keeps_its_lines_in_both_directions() {
    let Some(family) = hebrew_family() else {
        eprintln!("SKIPPED: every_alignment_keeps_its_lines_in_both_directions; no font covers Hebrew");
        return;
    };
    let hebrew = [HEBREW; 9].join(" ");
    let latin = ["word"; 9].join(" ");
    for (text, direction) in [(&hebrew, None), (&hebrew, RTL), (&hebrew, LTR), (&latin, None), (&latin, RTL)] {
        for justify in [
            Justify::Auto,
            Justify::Left,
            Justify::Center,
            Justify::Right,
            Justify::JustifyLeft,
            Justify::JustifyCenter,
            Justify::JustifyRight,
            Justify::JustifyAll,
        ] {
            assert_keeps_its_places(area_type(text, direction, justify), &family, &format!("{text}, {direction:?}, {justify:?}"));
        }
    }
}

/// A story in threaded frames opens with its lines in their places.
#[test]
fn a_threaded_story_that_runs_by_its_letters_keeps_its_place() {
    let Some(family) = hebrew_family() else {
        eprintln!("SKIPPED: a_threaded_story_that_runs_by_its_letters_keeps_its_place; no font covers Hebrew");
        return;
    };
    let text = format!("{HEBREW}\nLatin");
    let (mut doc, ids) = threaded_slices(&[&text, ""]);
    align_by_direction(&mut doc, &ids);
    let NodeKind::Text(t) = &mut doc.node_mut(ids[0]).unwrap().kind else { panic!("type") };
    t.runs[0].style.font_family = family;
    let drawn = (**t).clone();
    assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, Vec::<String>::new());
    assert_same_places(&first_type(&read_back(&doc)), &drawn, "the first frame");
}

/// Gives the paragraphs of the type `ids` the alignment of new type and no direction.
fn align_by_direction(doc: &mut Document, ids: &[NodeId]) {
    for id in ids {
        let NodeKind::Text(t) = &mut doc.node_mut(*id).unwrap().kind else { panic!("type") };
        t.set_all_paras(ParaStyle { justify: Justify::Auto, ..ParaStyle::default() });
    }
}

/// Each paragraph without a set direction opens in the direction its letters give it: right to left is
/// set where the first letter is Hebrew or Arabic, also after digits. An empty paragraph and one of
/// digits or punctuation alone have no direction, as Latin type has none.
#[test]
fn each_paragraph_opens_in_the_direction_of_its_letters() {
    let paragraphs = [
        (HEBREW.to_string(), (RTL, Justify::Right)),
        ("Latin".to_string(), (None, Justify::Left)),
        (String::new(), (None, Justify::Left)),
        (ARABIC.to_string(), (RTL, Justify::Right)),
        ("123".to_string(), (None, Justify::Left)),
        ("?!".to_string(), (None, Justify::Left)),
        (format!("12 {HEBREW}"), (RTL, Justify::Right)),
        (format!("Latin {HEBREW}"), (None, Justify::Left)),
        (format!("{HEBREW} Latin"), (RTL, Justify::Right)),
    ];
    let text = paragraphs.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join("\n");
    for (what, t) in [("point type", point_type(&text, None, Justify::Auto)), ("a frame", area_type(&text, None, Justify::Auto))] {
        let doc = one_text(t);
        assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, Vec::<String>::new(), "{what}");
        let back = only_text(&read_back(&doc));
        assert_eq!(back.plain_text(), text, "{what}");
        assert_eq!(sides(&back), paragraphs.each_ref().map(|(_, side)| *side), "{what}");
    }
}

/// Paragraphs that share a style and all run right to left open with one shared direction.
#[test]
fn paragraphs_that_run_the_same_way_share_a_direction() {
    let text = format!("{HEBREW}\n{ARABIC}");
    let doc = one_text(point_type(&text, None, Justify::Auto));
    assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, Vec::<String>::new());
    let back = only_text(&read_back(&doc));
    assert_eq!(back.plain_text(), text);
    assert!(back.paras.is_empty());
    assert_eq!(sides(&back), [(RTL, Justify::Right); 2]);
}

/// An automatic paragraph takes its written direction from its first bidi part. A later part that
/// takes a different direction from its own letters is reported when the written direction changes it.
#[test]
fn a_paragraph_with_bidi_parts_that_change_direction_is_reported() {
    for (first, second, direction, reported) in [
        (HEBREW, "Latin", None, true),
        (HEBREW, "123", None, true),
        (HEBREW, HEBREW, None, false),
        (HEBREW, "", None, false),
        ("Latin", HEBREW, None, false),
        (HEBREW, "Latin", RTL, false),
    ] {
        let text = format!("{first}\u{2029}{second}");
        let doc = one_text(point_type(&text, direction, Justify::Auto));
        let want: &[&str] = if reported { &[writer::TYPE_ATTRIBUTES] } else { &[] };
        assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, want, "{text:?}, {direction:?}");
    }
}

/// Hebrew set left to right opens left to right with nothing reported, also where the document's Normal
/// paragraph style is right to left. In data without the header comment on directions, the same number
/// stands for no set direction.
#[test]
fn hebrew_set_left_to_right_stays_so() {
    let normal = [(NORMAL_PARAGRAPH, serde_json::json!({"direction": ParaDirection::RightToLeft}))];
    for (what, styles) in [("no style", &normal[..0]), ("a right-to-left Normal style", &normal[..])] {
        let mut t = point_type(&format!("{HEBREW}\n{HEBREW}"), LTR, Justify::Left);
        t.set_paragraph_styles([LTR, RTL].map(|direction| ParaStyle { direction, ..ParaStyle::default() }).to_vec());
        let mut doc = one_text(t);
        doc.para_styles = in_paragraph_styles((300.0, 200.0), styles, &[]).para_styles;
        assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, Vec::<String>::new(), "{what}");
        assert_eq!(sides(&first_type(&read_back(&doc))), [(LTR, Justify::Left), (RTL, Justify::Left)], "{what}");

        let data = program(&doc);
        let mark = format!("%{SET_DIRECTIONS}\n");
        assert_eq!(data.matches(&mark).count(), 1, "{what}");
        let (earlier, _) = crate::ai_alone(data.replacen(&mark, "", 1).as_bytes()).unwrap();
        assert_eq!(sides(&first_type(&earlier)), [(None, Justify::Left), (RTL, Justify::Left)], "{what}");
    }
}

/// A set left-to-right direction survives when a bidi part it controls runs right to left by its letters.
#[test]
fn left_to_right_direction_applies_to_later_bidi_parts() {
    let on_path = |text: &str| {
        let mut t = path_type(text);
        t.set_paragraph_styles(vec![ParaStyle { direction: LTR, ..ParaStyle::default() }, ParaStyle::default()]);
        t
    };
    for (t, direction) in [
        (point_type(&format!("Latin\u{2029}{HEBREW}"), LTR, Justify::Auto), LTR),
        (on_path(&format!("Latin\n123 {HEBREW}")), LTR),
        (point_type("Latin", LTR, Justify::Auto), None),
        (on_path("Latin"), None),
    ] {
        let text = t.plain_text();
        let doc = one_text(t);
        let warnings: &[&str] = if direction.is_some() { &[] } else { &[writer::TYPE_ATTRIBUTES] };
        assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, warnings, "{text:?}");
        let back = only_text(&read_back(&doc));
        assert_eq!(back.plain_text(), text);
        assert_eq!(back.para_at(0).direction, direction, "{text:?}");
    }
}

/// Under a right-to-left Normal style, and in a named style that sets the direction to none, type without
/// a set direction that starts left to right opens with that direction set where a later part runs right
/// to left by its letters. Save reports it. Under the same style without a direction it stays automatic.
#[test]
fn an_automatic_direction_that_a_style_changes_is_reported_where_it_is_lost() {
    let right_to_left = serde_json::json!({"space_after": 0.0, "direction": ParaDirection::RightToLeft});
    let none = serde_json::json!({"space_after": 0.0, "direction": null});
    for (style, attrs) in [(NORMAL_PARAGRAPH, right_to_left), ("Body", none)] {
        for (mut t, reported) in [
            (path_type(&format!("Latin\n123 {HEBREW}")), true),
            (point_type(&format!("Latin\u{2029}123 {HEBREW}"), None, Justify::Auto), true),
            (path_type("Latin\nLatin"), false),
            (point_type(&format!("Latin\n{HEBREW}"), None, Justify::Auto), false),
        ] {
            let text = t.plain_text();
            t.para.style_name = (style != NORMAL_PARAGRAPH).then(|| style.to_string());
            let mut doc = one_text(t);
            for (attrs, reported) in [(serde_json::json!({"space_after": 0.0}), false), (attrs.clone(), reported)] {
                let what = format!("{text:?} in {style} with {attrs}");
                doc.para_styles = in_paragraph_styles((300.0, 200.0), &[(style, attrs)], &[]).para_styles;
                let want: &[&str] = if reported { &[writer::TYPE_ATTRIBUTES] } else { &[] };
                assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, want, "{what}");
                let direction = if reported { LTR } else { None };
                assert_eq!(first_type(&read_back(&doc)).para_at(0).direction, direction, "{what}");
            }
        }
    }
}

/// Type on a path takes the direction of its first paragraph when one is set. Where the first runs right
/// to left by its letters and a later one doesn't, the later one's new direction is reported.
#[test]
fn a_type_path_with_paragraphs_of_both_directions_is_reported() {
    for (text, reported) in [
        (format!("{HEBREW}\nLatin"), true),
        (format!("{HEBREW}\n123"), true),
        (format!("{HEBREW}\n{ARABIC}"), false),
        (format!("{HEBREW}\n"), false),
        (format!("Latin\n{HEBREW}"), false),
        (format!("{HEBREW}\n{HEBREW}\u{2029}Latin"), true),
        (format!("Latin\n{HEBREW}\u{2029}Latin"), false),
    ] {
        let warnings = export_ai_editing(&one_text(path_type(&text)), &opts()).unwrap().warnings;
        let want: &[&str] = if reported { &[writer::TYPE_ATTRIBUTES] } else { &[] };
        assert_eq!(warnings, want, "{text}");
    }
}

/// A paragraph split between two threaded frames has one direction in the story, that of its first
/// part. A second part that runs the other way by its letters is reported.
#[test]
fn a_split_paragraph_whose_parts_run_both_ways_is_reported() {
    for (second, reported) in [("Latin", true), (ARABIC, false)] {
        let (mut doc, ids) = threaded_slices(&[&format!("{HEBREW} "), second]);
        align_by_direction(&mut doc, &ids);
        let want: &[&str] = if reported { &[writer::TYPE_ATTRIBUTES] } else { &[] };
        assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, want, "{second}");
        assert_eq!(sides(&first_type(&read_back(&doc))), [(RTL, Justify::Right)], "{second}");
    }
}

/// A paragraph set left to right that is split between two threaded frames keeps its direction where any
/// part of it has Hebrew letters that run right to left, also in a frame with an appearance of its own.
/// Without such letters in the whole paragraph, save reports the direction.
#[test]
fn a_split_left_to_right_paragraph_is_judged_as_a_whole() {
    let hebrew = format!("{HEBREW} ");
    let after_latin = format!("Latin\n{HEBREW} ");
    for (slices, directions) in [
        ([hebrew.as_str(), "123"], vec![LTR]),
        (["123 ", HEBREW], vec![LTR]),
        (["Latin ", "123"], vec![None]),
        ([after_latin.as_str(), "123"], vec![None, LTR]),
        ([hebrew.as_str(), "123\nLatin"], vec![LTR, None]),
    ] {
        let (mut doc, ids) = threaded_slices(&slices);
        for id in &ids {
            let NodeKind::Text(t) = &mut doc.node_mut(*id).unwrap().kind else { panic!("type") };
            t.set_all_paras(ParaStyle { direction: LTR, ..ParaStyle::default() });
        }
        let want: &[&str] = if directions.contains(&None) { &[writer::TYPE_ATTRIBUTES] } else { &[] };
        assert_eq!(export_ai_editing(&doc, &opts()).unwrap().warnings, want, "{slices:?}");
        let read: Vec<_> = sides(&first_type(&read_back(&doc))).iter().map(|(direction, _)| *direction).collect();
        assert_eq!(read, directions, "{slices:?}");
        if want.is_empty() {
            doc.node_mut(ids[1]).unwrap().appearance = sky_over_type().into();
            assert_thread_kept(&doc, &ids, &[], &format!("{slices:?} with an appearance"));
        }
    }
}
