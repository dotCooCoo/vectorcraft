//! CMYK contrast retains sampled ink pixels until display conversion.

use serde_json::{Value, json};
use vectorcraft_engine::Session;

/// Normal compositing over several ink colors must convert each pixel before averaging, including
/// backdrops inside translucent groups. An invisible color leaves exactly the same background.
#[test]
fn cmyk_nonuniform_backdrops_composite_each_pixel_before_averaging() {
    let id = |v: Value| vectorcraft_doc::NodeId(v["id"].as_u64().unwrap());
    for (grouped, isolate) in [(false, false), (true, false), (true, true)] {
        let mut s = Session::new();
        s.execute("file.new", &json!({"width": 200, "height": 200, "colorMode": "cmyk"})).unwrap();
        let mut backs = vec![];
        for (x, k) in [(20, 0), (100, 100)] {
            if isolate && k == 0 {
                continue;
            }
            let back = id(s.execute("shape.rectangle", &json!({"x": x, "y": 20, "width": 80, "height": 160})).unwrap());
            s.execute("paint.setFill", &json!({"color": {"c": 0, "m": 0, "y": 0, "k": k}})).unwrap();
            s.execute("paint.setStroke", &json!({"none": true})).unwrap();
            backs.push(back);
        }
        let front = id(s.execute("shape.rectangle", &json!({"x": 50, "y": 50, "width": 100, "height": 100})).unwrap());
        s.execute("paint.setFill", &json!({"color": {"c": 0, "m": 100, "y": 0, "k": 0}})).unwrap();
        s.execute("paint.setStroke", &json!({"none": true})).unwrap();
        s.fill_active = true;
        if grouped {
            let ids = backs.iter().chain([&front]).map(|id| id.0).collect::<Vec<_>>();
            s.execute("object.group", &json!({"ids": ids})).unwrap();
            s.execute("transparency.set", &json!({"opacity": 50, "isolate": isolate})).unwrap();
            s.execute("select.set", &json!({"ids": [front.0]})).unwrap();
        }
        for opacity in [0, 50, 100] {
            s.execute("transparency.set", &json!({"opacity": opacity})).unwrap();
            let r = s.execute("color.contrast", &json!({})).unwrap();
            let doc = &s.doc().unwrap().doc;
            let opts = vectorcraft_render::RenderOptions {
                background: Some([255; 4]),
                rich_black: s.prefs.black_on_screen == "rich",
                skip_templates: true,
                ..Default::default()
            };
            let region = craft_geom::Rect::new(99.5, 99.5, 100.5, 100.5);
            let mut renderer = vectorcraft_render::Renderer::new();
            let average = |pixels: &[u8]| {
                std::array::from_fn(|i| pixels.as_chunks::<4>().0.iter().map(|p| f32::from(p[i]) / 255.0).sum::<f32>() / (pixels.len() / 4) as f32)
            };
            let painted = renderer.render_region_with(doc, region, 4.0, &opts);
            let hidden = vectorcraft_render::RenderOptions { hidden: [front].into_iter().collect(), ..opts };
            let background = renderer.render_region_with(doc, region, 4.0, &hidden);
            let want = vectorcraft_color::wcag::contrast_ratio(average(&painted.pixels), average(&background.pixels));
            assert!(
                (r["ratio"].as_f64().unwrap() - want).abs() < 0.03,
                "grouped={grouped}, isolate={isolate}, opacity={opacity}: {r}, canvas={want}"
            );
            if opacity == 0 {
                assert!((r["ratio"].as_f64().unwrap() - 1.0).abs() < 1e-6, "invisible color: {r}");
                assert_eq!(r["normalText"], json!({"aa": false, "aaa": false}));
                assert_eq!(r["graphics"]["aa"], false);
            }
        }
        // An invisible row with no surviving lower paint also leaves the exact sampled background.
        s.execute("paint.setFill", &json!({"opacity": 0})).unwrap();
        let invisible_row = s.execute("color.contrast", &json!({})).unwrap();
        assert!((invisible_row["ratio"].as_f64().unwrap() - 1.0).abs() < 1e-6, "an empty row must leave its background unchanged: {invisible_row}");
        s.execute("paint.setFill", &json!({"opacity": 100})).unwrap();
        s.execute("transparency.set", &json!({"blend": "difference"})).unwrap();
        let error = s.execute("color.contrast", &json!({})).unwrap_err().to_string();
        assert!(error.contains("not one color"), "{error}");
        assert!(s.execute("color.contrast", &json!({"against": "#ffffff"})).is_ok());
    }
}

/// Hiding the measured fill still leaves the object's lower fills visible, including inside groups.
#[test]
fn cmyk_invisible_row_preserves_lower_appearance_rows() {
    for grouped in [false, true] {
        for lower_opacity in [50, 100] {
            let mut s = Session::new();
            s.execute("file.new", &json!({"width": 200, "height": 200, "colorMode": "cmyk"})).unwrap();
            let front = s.execute("shape.rectangle", &json!({"x": 50, "y": 50, "width": 100, "height": 100})).unwrap()["id"].as_u64().unwrap();
            s.execute("paint.setFill", &json!({"color": {"c": 0, "m": 0, "y": 0, "k": 100}, "opacity": lower_opacity})).unwrap();
            s.execute("paint.setStroke", &json!({"none": true})).unwrap();
            s.fill_active = true;
            // Capture the visible lower fill before adding the invisible row.
            let lower = s.execute("color.contrast", &json!({})).unwrap();
            assert!(lower["ratio"].as_f64().unwrap() > 1.5, "lower fill must contrast with the page: {lower}");
            s.execute("appearance.addFill", &json!({})).unwrap();
            let st = s.active().unwrap();
            let items = &st.doc.node(st.selection.objects[0]).unwrap().appearance.items;
            let top = items.iter().rposition(|i| matches!(i, vectorcraft_doc::AppearanceItem::Fill(_))).unwrap();
            s.execute("appearance.setItem", &json!({"index": top, "color": "#ffffff", "opacity": 0})).unwrap();
            s.execute("appearance.setActiveItem", &json!({"index": null})).unwrap();
            if grouped {
                s.execute("object.group", &json!({"ids": [front]})).unwrap();
                s.execute("transparency.set", &json!({"opacity": 50, "isolate": true})).unwrap();
                s.execute("select.set", &json!({"ids": [front]})).unwrap();
            }
            let invisible = s.execute("color.contrast", &json!({})).unwrap();
            assert!(invisible["ratio"].as_f64().unwrap() > 1.5, "lower fill survives the invisible row: {invisible}");
            // Removing that row changes neither the composite nor its ratings.
            s.execute("appearance.removeItem", &json!({"index": top})).unwrap();
            s.execute("appearance.setActiveItem", &json!({"index": null})).unwrap();
            let removed = s.execute("color.contrast", &json!({})).unwrap();
            assert!(
                (invisible["ratio"].as_f64().unwrap() - removed["ratio"].as_f64().unwrap()).abs() < 0.03,
                "grouped={grouped}, lower opacity={lower_opacity}: invisible={invisible}, removed={removed}"
            );
            assert_eq!(invisible["normalText"], removed["normalText"]);
            assert_eq!(invisible["graphics"], removed["graphics"]);
        }
    }
}

/// Empty fill and stroke rows disappear, also for picked symbol art; explicit backgrounds omit
/// lower paint, and an explicit opacity replaces the row's opacity.
#[test]
fn cmyk_invisible_rows_respect_scope_and_explicit_parameters() {
    for stroke in [false, true] {
        for picked in [false, true] {
            for lower in [false, true] {
                let mut s = Session::new();
                s.execute("file.new", &json!({"width": 200, "height": 200, "colorMode": "cmyk"})).unwrap();
                let part = s.execute("shape.rectangle", &json!({"x": 50, "y": 50, "width": 100, "height": 100})).unwrap()["id"].clone();
                s.execute("paint.setStroke", &json!({"none": true})).unwrap();
                s.execute("paint.setFill", &json!({"none": !lower, "color": {"c": 0, "m": 0, "y": 0, "k": 100}})).unwrap();
                if !stroke && lower {
                    s.execute("appearance.addFill", &json!({})).unwrap();
                }
                let paint = if stroke { "paint.setStroke" } else { "paint.setFill" };
                s.execute(paint, &json!({"color": {"c": 0, "m": 0, "y": 0, "k": 100}, "opacity": 0})).unwrap();
                s.fill_active = !stroke;
                s.execute("appearance.setActiveItem", &json!({"index": null})).unwrap();
                let object = if picked {
                    // Pick a child of the symbol's art, as Direct Selection does inside an instance.
                    let group = s.execute("object.group", &json!({"ids": [part]})).unwrap()["id"].clone();
                    s.execute("symbol.new", &json!({"name": "Contrast", "ids": [group], "type": "dynamic"})).unwrap()["id"].clone()
                } else {
                    part
                };
                s.execute("object.group", &json!({"ids": [object]})).unwrap();
                s.execute("transparency.set", &json!({"opacity": 50, "isolate": true})).unwrap();
                s.execute("select.set", &json!({"ids": [object]})).unwrap();
                if picked {
                    let art = &s.doc().unwrap().doc.symbols.iter().find(|x| x.name == "Contrast").unwrap().art;
                    let path = if art.children().is_some() { vec![0] } else { vec![] };
                    s.active_mut().unwrap().selection.symbol_part =
                        Some(vectorcraft_doc::SymbolPart { instance: vectorcraft_doc::NodeId(object.as_u64().unwrap()), path });
                }
                let sampled = s.execute("color.contrast", &json!({})).unwrap();
                let ratio = sampled["ratio"].as_f64().unwrap();
                if lower {
                    assert!(ratio > 1.5, "lower paint survives: stroke={stroke}, picked={picked}: {sampled}");
                } else {
                    assert!((ratio - 1.0).abs() < 1e-6, "empty row: stroke={stroke}, picked={picked}: {sampled}");
                }
                for params in [json!({"against": "#ffffff"}), json!({"opacity": 0}), json!({"against": "#ffffff", "opacity": 0})] {
                    let r = s.execute("color.contrast", &params).unwrap();
                    assert!((r["ratio"].as_f64().unwrap() - 1.0).abs() < 1e-6, "stroke={stroke}, picked={picked}, params={params}: {r}");
                }
                let opaque = s.execute("color.contrast", &json!({"against": "#ffffff", "opacity": 100})).unwrap();
                assert!(opaque["ratio"].as_f64().unwrap() > 1.5, "explicit opacity restores the measured paint: {opaque}");
            }
        }
    }
}
