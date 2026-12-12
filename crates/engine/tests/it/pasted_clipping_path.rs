//! Copies of clipping paths alone are ordinary art (#9227). Conversions preserve a mask's role.

use std::sync::Arc;

use serde_json::{Value, json};
use vectorcraft_doc::{NodeId, NodeKind};
use vectorcraft_engine::Session;

fn run(s: &mut Session, command: &str, params: Value) -> Value {
    s.execute(command, &params).unwrap()
}

fn rect(s: &mut Session, x: f64, y: f64, w: f64, h: f64) -> NodeId {
    NodeId(run(s, "shape.rectangle", json!({"x": x, "y": y, "width": w, "height": h}))["id"].as_u64().unwrap())
}

fn clipping(s: &Session, id: NodeId) -> bool {
    matches!(s.doc().unwrap().doc.node(id).unwrap().kind, NodeKind::Path { clipping: true, .. })
}

/// A rectangle clipped by a smaller one, and the clipping path's id.
fn clip_group(s: &mut Session) -> NodeId {
    run(s, "file.new", json!({"width": 400, "height": 400}));
    let art = rect(s, 20.0, 20.0, 200.0, 200.0);
    let mask = rect(s, 60.0, 60.0, 100.0, 100.0);
    run(s, "select.set", json!({"ids": [art.0, mask.0]}));
    run(s, "object.clippingMask.make", json!({}));
    assert!(clipping(s, mask));
    mask
}

#[test]
fn offset_path_offsets_a_pasted_copy_of_a_clipping_path() {
    let mut s = Session::new();
    let mask = clip_group(&mut s);
    run(&mut s, "select.set", json!({"ids": [mask.0]}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "select.none", json!({}));
    let pasted = run(&mut s, "edit.pasteInPlace", json!({}));
    let copy = NodeId(pasted["ids"][0].as_u64().unwrap());
    assert!(!clipping(&s, copy), "the pasted copy clips nothing, so it is not a clipping path");
    assert!(clipping(&s, mask), "the original still clips its group");

    run(&mut s, "select.set", json!({"ids": [copy.0]}));
    let out = s.execute("object.path.offsetPath", &json!({"offset": 5}));
    assert!(out.is_ok(), "Offset Path refuses the pasted copy: {out:?}");
}

#[test]
fn release_makes_a_lone_clipping_path_an_ordinary_path() {
    let mut s = Session::new();
    run(&mut s, "file.new", json!({"width": 400, "height": 400}));
    let lone = rect(&mut s, 60.0, 60.0, 100.0, 100.0);
    // As a paste made one before #9227, in a document saved then: flagged, outside any clip group.
    let d = Arc::make_mut(&mut s.doc_mut().unwrap().doc);
    if let NodeKind::Path { clipping, .. } = &mut d.node_mut(lone).unwrap().kind {
        *clipping = true;
    }
    run(&mut s, "select.set", json!({"ids": [lone.0]}));
    assert!(s.execute("object.path.offsetPath", &json!({"offset": 5})).is_err(), "the flagged path is skipped");

    run(&mut s, "object.clippingMask.release", json!({}));
    assert!(!clipping(&s, lone));
    let out = s.execute("object.path.offsetPath", &json!({"offset": 5}));
    assert!(out.is_ok(), "Offset Path refuses the released path: {out:?}");
}

fn replace_with_bitmap(s: &mut Session, source: NodeId) {
    // Synthetic source pixels, used as ordinary artwork or as a mask.
    let raster = vectorcraft_trace::Raster::from_fn(16, 16, |x, y| {
        let (dx, dy) = (x as f64 + 0.5 - 8.0, y as f64 + 0.5 - 8.0);
        if dx * dx + dy * dy <= 36.0 { [0, 0, 0, 255] } else { [255, 255, 255, 255] }
    });
    s.edit("Bitmap clipping fixture", |d, _| {
        d.images.insert("clip-trace".into(), vectorcraft_doc::ImageBlob::new("image/png", raster.encode_png()));
        d.node_mut(source).unwrap().kind = NodeKind::Image(Box::new(vectorcraft_doc::ImageObject {
            key: "clip-trace".into(),
            width: 16,
            height: 16,
            xf: craft_geom::Affine::translate((60.0, 60.0)) * craft_geom::Affine::scale(100.0 / 16.0),
            link: None,
            placement: Default::default(),
            pixels: None,
        }));
        Ok(())
    })
    .unwrap();
}

#[test]
fn tracing_a_bitmap_keeps_its_clipping_role() {
    for command in ["imageTrace.make", "imageTrace.makeAndExpand"] {
        for convert_mask in [false, true] {
            let mut s = Session::new();
            let mask = clip_group(&mut s);
            let group = s.doc().unwrap().doc.parent_of(mask).unwrap();
            let art = s.doc().unwrap().doc.node(group).unwrap().children().unwrap().iter().find(|n| n.id != mask).unwrap().id;
            let source = if convert_mask { mask } else { art };
            replace_with_bitmap(&mut s, source);
            let reply = run(&mut s, command, json!({"id":source.0,"params":{"ignoreWhite":true}}));
            assert!(reply["paths"].as_u64().unwrap() > 0, "the fixture must produce vector art");
            let replacement = NodeId(reply["id"].as_u64().unwrap());
            let expected = if convert_mask { replacement } else { mask };
            let d = &s.doc().unwrap().doc;
            assert_eq!(d.node(group).unwrap().clipping_path().map(|n| n.id), Some(expected), "{command}");
            assert_eq!(d.node(replacement).unwrap().is_clipping_path(), convert_mask);
            if command == "imageTrace.make" {
                let retained = d.node(source).unwrap();
                assert!(!retained.visible && !retained.is_clipping_path(), "hidden source art has no mask role");
                assert!(d.node(replacement).unwrap().extras().trace.is_some(), "the result remains an actual tracing");
            } else {
                assert!(d.node(source).is_none(), "expansion removes the source image");
            }
            if convert_mask {
                let image = vectorcraft_render::Renderer::new().render(d, 400, 400, craft_geom::Affine::IDENTITY, &Default::default());
                assert_eq!(image.pixel(30, 30)[3], 0, "tracing must not expose exterior art");
                assert!(image.pixel(110, 110)[3] > 0, "the traced mask keeps visible interior art");
            }
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc().unwrap().doc.node(group).unwrap().clipping_path().map(|n| n.id), Some(mask));
            run(&mut s, "edit.redo", json!({}));
            assert_eq!(s.doc().unwrap().doc.node(group).unwrap().clipping_path().map(|n| n.id), Some(expected));
        }
    }
}

#[test]
fn tracing_release_and_expand_keep_the_mask_role() {
    for command in ["imageTrace.release", "imageTrace.expand"] {
        for release_mask in [false, true] {
            let mut s = Session::new();
            run(&mut s, "file.new", json!({"width":400,"height":400}));
            let source = rect(&mut s, 60.0, 60.0, 100.0, 100.0);
            replace_with_bitmap(&mut s, source);
            let tracing = NodeId(run(&mut s, "imageTrace.make", json!({"id":source.0,"params":{"ignoreWhite":true}}))["id"].as_u64().unwrap());
            let art = rect(&mut s, 20.0, 20.0, 200.0, 200.0);
            let mask = if release_mask { tracing } else { rect(&mut s, 60.0, 60.0, 100.0, 100.0) };
            let members = if release_mask { vec![art, tracing] } else { vec![art, tracing, mask] };
            let group = s
                .edit("Tracing mask fixture", |d, _| {
                    d.node_mut(mask).unwrap().set_clipping_path(true);
                    let id = d.alloc_id();
                    d.wrap(&members, |children| vectorcraft_doc::Node::new(id, NodeKind::Group { children, clip: true }))?;
                    Ok(id)
                })
                .unwrap();
            let expected = if release_mask && command == "imageTrace.release" { source } else { mask };
            run(&mut s, command, json!({"id":tracing.0}));
            let d = &s.doc().unwrap().doc;
            assert_eq!(d.node(group).unwrap().clipping_path().map(|n| n.id), Some(expected), "{command}");
            if command == "imageTrace.release" {
                assert!(d.node(tracing).is_none());
                assert!(d.node(source).unwrap().visible);
                assert_eq!(d.node(source).unwrap().is_clipping_path(), release_mask);
            } else {
                assert!(d.node(source).is_none());
                assert!(d.node(tracing).unwrap().extras().trace.is_none());
            }
            let image = vectorcraft_render::Renderer::new().render(d, 400, 400, craft_geom::Affine::IDENTITY, &Default::default());
            assert_eq!(image.pixel(30, 30)[3], 0, "the parent must keep clipping after conversion");
            assert!(image.pixel(110, 110)[3] > 0);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc().unwrap().doc.node(group).unwrap().clipping_path().map(|n| n.id), Some(mask));
            run(&mut s, "edit.redo", json!({}));
            assert_eq!(s.doc().unwrap().doc.node(group).unwrap().clipping_path().map(|n| n.id), Some(expected));
        }
    }
}
