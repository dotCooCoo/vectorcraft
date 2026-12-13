use crate::cmd::{bad, fileio};
pub use crate::font_design::Letters;
pub use crate::font_opentype::Features;
use craft_geom::{Affine, BezPath, FillRule, PathData, Rect, Shape};
use serde_json::{Value, json};
use vectorcraft_doc::Document;

pub const KEY: &str = "vectorcraftFontDesign";
pub const MAX_KERNING_PAIRS: usize = crate::font_design::MAX_PAIRS;

pub fn validate(letters: &Letters, family: &str, pairs: &str) -> Result<(), String> {
    crate::font_design::validate_settings(letters, family, pairs)
}

pub fn kerning_pairs(input: &str) -> Result<Vec<(char, char, i16)>, String> {
    crate::font_design::parse_pairs(input)
}

pub fn group_kerning(mapped: &[(char, usize)], input: &str, left: &str, right: &str, adjustment: i16) -> Result<String, String> {
    let is_mapped = |ch: char| mapped.binary_search_by_key(&ch, |(key, _)| *key).is_ok();
    let groups = |text: &str| -> Result<Vec<char>, String> {
        let mut members = std::collections::BTreeSet::new();
        for ch in text.chars() {
            if ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, '\u{fffe}' | '\u{ffff}')
                || !is_mapped(ch)
                || !members.insert(ch)
                || members.len() > 64
            {
                return Err("Enter up to 64 distinct mapped characters per kerning group.".into());
            }
        }
        if members.is_empty() {
            return Err("Enter characters in both kerning groups.".into());
        }
        Ok(members.into_iter().collect())
    };
    let (left, right) = (groups(left)?, groups(right)?);
    let mut pairs = std::collections::BTreeMap::new();
    for (a, b, delta) in kerning_pairs(input)? {
        if !is_mapped(a) || !is_mapped(b) {
            return Err("Correct unmapped kerning characters before editing groups.".into());
        }
        if pairs.insert((a, b), delta).is_some() {
            return Err("Correct duplicate kerning rules before editing groups.".into());
        }
    }
    let mut changed = false;
    for a in left {
        for &b in &right {
            changed |= pairs.insert((a, b), adjustment) != Some(adjustment);
            if pairs.len() > MAX_KERNING_PAIRS {
                return Err("Use at most 10,920 kerning pairs.".into());
            }
        }
    }
    if !changed {
        return Ok(input.to_owned());
    }
    Ok(pairs.into_iter().map(|((a, b), delta)| format!("{a}{b} {delta}")).collect::<Vec<_>>().join(", "))
}

pub fn glyph_artboards(doc: &Document, sequence: &str) -> Result<Vec<(char, usize)>, String> {
    if !sequence.is_empty() && sequence.chars().count() != doc.artboards.len() {
        return Err("Enter one character for each artboard, in artboard order.".into());
    }
    let mut chars = sequence.chars();
    let mut glyphs = std::collections::BTreeMap::new();
    for (index, board) in doc.artboards.iter().enumerate() {
        let name = board.name.trim();
        let character = if let Some(ch) = chars.next() {
            ch
        } else if let Some(code) = name.strip_prefix("U+") {
            u32::from_str_radix(code, 16).ok().and_then(char::from_u32).ok_or("Invalid Unicode artboard name.")?
        } else if name.chars().count() == 1 {
            name.chars().next().ok_or("Missing character.")?
        } else {
            continue;
        };
        if character.is_whitespace() || character.is_control() || matches!(character, '\u{fffe}' | '\u{ffff}') {
            return Err(format!("Use a supported character for each glyph artboard.\nU+{:04X}", u32::from(character)));
        }
        if glyphs.insert(character, index).is_some() {
            return Err(format!("Multiple artboards map to this character.\n{character}"));
        }
    }
    Ok(glyphs.into_iter().collect())
}

#[derive(Default, serde::Serialize)]
pub struct Coverage {
    pub missing: Vec<char>,
    pub unsupported: Vec<char>,
}

pub fn glyph_coverage(mapped: &[(char, usize)], sample: &str) -> Coverage {
    let mut seen = std::collections::BTreeSet::new();
    let mut coverage = Coverage::default();
    for ch in sample.chars().filter(|ch| seen.insert(*ch)) {
        if matches!(ch, ' ' | '\r' | '\n') {
            continue;
        }
        if ch.is_whitespace() || ch.is_control() || matches!(ch, '\u{fffe}' | '\u{ffff}') {
            coverage.unsupported.push(ch);
        } else if mapped.binary_search_by_key(&ch, |(key, _)| *key).is_err() {
            coverage.missing.push(ch);
        }
    }
    coverage
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineIssue {
    pub character: char,
    pub index: usize,
    pub message: String,
    pub detail: String,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineAudit {
    pub issues: Vec<OutlineIssue>,
    pub weight_error: Option<String>,
}

pub fn outline_audit(
    doc: &Document,
    sequence: &str,
    baseline: u16,
    auto_space: bool,
    margin: u16,
    features: &Features,
) -> Result<OutlineAudit, String> {
    let mapped: std::collections::BTreeMap<_, _> = glyph_artboards(doc, sequence)?.into_iter().collect();
    let mut diagnostics = Vec::new();
    let mut letters = collect_with_diagnostics(doc, sequence, baseline, auto_space, margin, None, Some(&mut diagnostics))?;
    let weight_error = Features { weight_masters: features.weight_masters.clone(), ..Default::default() }.apply(&mut letters).err();
    let reported: std::collections::BTreeSet<_> = diagnostics
        .iter()
        .filter(|(_, error)| !matches!(error.as_str(), "Outline bounds may overlap this artboard." | "The outline extends outside its artboard."))
        .map(|(ch, _)| *ch)
        .collect();
    let mut incomplete: std::collections::BTreeSet<_> = diagnostics
        .iter()
        .filter(|(_, error)| {
            !matches!(
                error.as_str(),
                "The outline extends outside its artboard." | "Outline bounds may overlap this artboard." | "The outline has zero width or height."
            )
        })
        .map(|(ch, _)| *ch)
        .collect();
    for (&ch, (outline, _)) in letters.iter() {
        if outline.is_empty() {
            incomplete.insert(ch);
            if !reported.contains(&ch) {
                diagnostics.push((ch, "Draw a closed outline for this glyph.".into()));
            }
        }
    }
    let usable = |ch| {
        !incomplete.contains(&ch)
            && letters.get(&ch).is_some_and(|(path, _)| {
                path.subpaths().all(|contour| {
                    let bounds = contour.bounding_box();
                    bounds.width() > 0. && bounds.height() > 0.
                })
            })
    };
    for (&base, &master) in &letters.plan.masters {
        if !usable(base) || !usable(master) {
            continue;
        }
        if let Err(error) = crate::font_opentype::weight_deltas(&letters, base, master) {
            diagnostics.push((base, error));
        }
    }
    diagnostics.sort_unstable();
    diagnostics.dedup();
    let issues = diagnostics
        .into_iter()
        .map(|(character, error)| {
            let (message, detail) = error.split_once('\n').unwrap_or((&error, ""));
            OutlineIssue { character, index: mapped[&character], message: message.into(), detail: detail.into() }
        })
        .collect();
    Ok(OutlineAudit { issues, weight_error })
}

pub(crate) fn audit_command(session: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    const CMD: &str = "document.auditFontOutlines";
    let options = p.as_object().ok_or_else(|| bad(CMD, "Specify font audit options."))?;
    if options.keys().any(|key| !matches!(key.as_str(), "sequence" | "baseline" | "autoSpace" | "margin" | "features")) {
        return Err(bad(CMD, "Unknown font audit option."));
    }
    if p.get("features").is_some_and(|value| !value.is_object()) {
        return Err(bad(CMD, "Use an object for font features."));
    }
    if p.get("features").and_then(Value::as_object).is_some_and(|features| features.keys().any(|key| key != "weightMasters")) {
        return Err(bad(CMD, "The audit accepts only weightMasters as a feature override."));
    }
    let doc = &session.doc()?.doc;
    let saved = doc.unknown.get(KEY);
    let option = |key| {
        if let Some(explicit) = p.get(key) {
            return Some(explicit);
        }
        saved.and_then(|saved| saved.get(key)).filter(|value| key != "baseline" || !value.is_null())
    };
    let sequence = option("sequence")
        .map(|value| value.as_str().ok_or_else(|| bad(CMD, "The character sequence must be text.")))
        .transpose()?
        .unwrap_or_default();
    let bounded = |key, default, limit, error| {
        option(key)
            .map(|v| v.as_u64().filter(|&n| n <= limit).map(|n| n as u16).ok_or_else(|| bad(CMD, error)))
            .transpose()
            .map(|number| number.unwrap_or(default))
    };
    let baseline = bounded("baseline", 800, 1000, "Use an integer baseline from 0 to 1,000.")?;
    let margin = bounded("margin", default_margin(), 500, "Use an integer margin from 0 to 500.")?;
    let auto_space =
        option("autoSpace").map(|v| v.as_bool().ok_or_else(|| bad(CMD, "autoSpace must be a boolean."))).transpose()?.unwrap_or_default();
    let weight_override = p.get("features").and_then(|value| value.get("weightMasters"));
    let saved_features = saved.and_then(|value| value.get("features"));
    if weight_override.is_none() && saved_features.is_some_and(|value| !value.is_object()) {
        return Err(bad(CMD, "Use an object for the saved font features."));
    }
    let weight_masters = weight_override
        .or_else(|| saved_features.and_then(|value| value.get("weightMasters")))
        .map(|value| value.as_str().ok_or_else(|| bad(CMD, "weightMasters must be text.")))
        .transpose()?
        .unwrap_or_default();
    let features = Features { weight_masters: weight_masters.into(), ..Default::default() };
    let result = outline_audit(doc, sequence, baseline, auto_space, margin, &features).map_err(|error| bad(CMD, error))?;
    Ok(json!(result))
}

pub(crate) fn coverage(session: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    const CMD: &str = "document.fontCoverage";
    let options = p.as_object().ok_or_else(|| bad(CMD, "Specify font coverage options."))?;
    if options.keys().any(|key| !matches!(key.as_str(), "characters" | "sequence")) {
        return Err(bad(CMD, "Unknown font coverage option."));
    }
    let doc = &session.doc()?.doc;
    let sequence = p
        .get("sequence")
        .or_else(|| doc.unknown.get(KEY).and_then(|settings| settings.get("sequence")))
        .map(|value| value.as_str().ok_or_else(|| bad(CMD, "The character sequence must be text.")))
        .transpose()?
        .unwrap_or("");
    let characters = p.get("characters").and_then(Value::as_str).ok_or_else(|| bad(CMD, "Enter characters to check."))?;
    let mapped = glyph_artboards(doc, sequence).map_err(|error| bad(CMD, error))?;
    let summary = glyph_coverage(&mapped, characters);
    let glyphs: Vec<_> = mapped.iter().map(|(ch, index)| json!({"character": ch, "index": index})).collect();
    Ok(json!({"glyphs": glyphs, "missing": summary.missing, "unsupported": summary.unsupported}))
}

pub(crate) fn kerning_group(session: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    const CMD: &str = "document.groupKerning";
    let options = p.as_object().ok_or_else(|| bad(CMD, "Specify kerning group options."))?;
    if options.keys().any(|key| !matches!(key.as_str(), "left" | "right" | "adjustment" | "pairs" | "sequence")) {
        return Err(bad(CMD, "Unknown kerning group option."));
    }
    let doc = &session.doc()?.doc;
    let text = |key| -> crate::Result<Option<&str>> {
        p.get(key)
            .or_else(|| doc.unknown.get(KEY).and_then(|settings| settings.get(key)))
            .map(|value| value.as_str().ok_or_else(|| bad(CMD, format!("{key} must be text."))))
            .transpose()
    };
    let mapped = glyph_artboards(doc, text("sequence")?.unwrap_or("")).map_err(|error| bad(CMD, error))?;
    let delta = p
        .get("adjustment")
        .and_then(Value::as_i64)
        .and_then(|n| i16::try_from(n).ok())
        .ok_or_else(|| bad(CMD, "Enter an integer adjustment from -32,768 to 32,767."))?;
    let result = group_kerning(&mapped, text("pairs")?.unwrap_or(""), text("left")?.unwrap_or(""), text("right")?.unwrap_or(""), delta)
        .map_err(|error| bad(CMD, error))?;
    Ok(json!({"pairs": result}))
}

struct Pen(tiny_skia::PathBuilder);
impl ttf_parser::OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, b, x, y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.cubic_to(a, b, c, d, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

pub fn proof(bytes: &[u8], sample: &str, letters: &Letters, features: &Features) -> Result<tiny_skia::Pixmap, String> {
    let mut face = ttf_parser::Face::parse(bytes, 0).map_err(|e| e.to_string())?;
    if !letters.plan.masters.is_empty() {
        face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), f32::from(features.preview_weight)).ok_or("The weight axis is missing.")?;
    }
    let mut image = tiny_skia::Pixmap::new(840, 180).ok_or("Cannot allocate the preview.")?;
    image.fill(tiny_skia::Color::WHITE);
    let mut x = 0.;
    let mut left = 0.0_f32;
    let mut positions = Vec::new();
    let bounds = face.global_bounding_box();
    let mut top = f32::from(bounds.y_max.max(face.ascender()));
    let mut bottom = f32::from(bounds.y_min.min(face.descender()));
    let hb = harfrust::FontRef::from_index(bytes, 0).map_err(|e| e.to_string())?;
    let data = harfrust::ShaperData::new(&hb);
    let weight = harfrust::ShaperInstance::from_variations(&hb, [(harfrust::Tag::new(b"wght"), f32::from(features.preview_weight))]);
    let shaper = data.shaper(&hb).instance(Some(&weight)).build();
    let text: String = sample.chars().take(80).collect();
    let layers: std::collections::BTreeMap<_, _> =
        letters.plan.layers.iter().filter_map(|(ch, colors)| Some((face.glyph_index(*ch)?.0, colors))).collect();
    let bidi = unicode_bidi::BidiInfo::new(&text, None);
    for paragraph in &bidi.paragraphs {
        let mut previous = None;
        let (levels, ranges) = bidi.visual_runs(paragraph, paragraph.range.clone());
        let runs = ranges.into_iter().flat_map(|r| {
            let rtl = levels[r.start].is_rtl();
            crate::font_opentype::script_runs(&text, r, rtl).into_iter().enumerate()
        });
        for (index, range) in runs {
            if index == 0 {
                previous = None;
            }
            let run = &text[range.clone()];
            let mut buffer = harfrust::UnicodeBuffer::new();
            buffer.push_str(run);
            buffer.set_direction(if levels[range.start].is_rtl() { harfrust::Direction::RightToLeft } else { harfrust::Direction::LeftToRight });
            buffer.guess_segment_properties();
            let options = [harfrust::Feature::new(harfrust::Tag::new(b"salt"), u32::from(features.preview_alternate), ..)];
            let shaped = shaper.shape(buffer, harfrust::ShapeOptions::new().features(&options));
            if let (Some(left_id), Some(first)) = (previous, shaped.glyph_infos().first())
                && let Some(kern) = face.tables().kern.and_then(|k| k.subtables.into_iter().next())
                && let Some(amount) = kern.glyphs_kerning(left_id, ttf_parser::GlyphId(first.glyph_id as u16))
            {
                x += f32::from(amount);
            }
            previous = shaped.glyph_infos().last().map(|g| ttf_parser::GlyphId(g.glyph_id as u16));
            for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                let id = ttf_parser::GlyphId(info.glyph_id as u16);
                if id.0 == 0 {
                    let end = shaped.glyph_infos().iter().map(|g| g.cluster).filter(|&offset| offset > info.cluster).min();
                    let cluster = run.get(info.cluster as usize..end.map_or(run.len(), |n| n as usize)).unwrap_or(run);
                    return Err(format!("The font cannot display this part of the sample.\n{cluster}"));
                }
                let origin = x + pos.x_offset as f32;
                let offset = pos.y_offset as f32;
                let mut place = |glyph, color| {
                    if let Some(b) = face.glyph_bounding_box(glyph) {
                        left = left.min(origin + f32::from(b.x_min));
                        top = top.max(offset + f32::from(b.y_max));
                        bottom = bottom.min(offset + f32::from(b.y_min));
                    }
                    positions.push((glyph, origin, offset, color));
                };
                if let Some(colors) = layers.get(&id.0) {
                    for (layer, color) in colors.iter() {
                        place(face.glyph_index(*layer).ok_or("A color layer is missing.")?, *color);
                    }
                } else {
                    place(id, [0, 0, 0]);
                }
                x += pos.x_advance as f32;
            }
        }
    }
    let scale = 140. / (top - bottom);
    for (id, position, offset, [r, g, b]) in positions {
        let x = 12. + (position - left) * scale;
        let baseline = 20. + (top - offset) * scale;
        let mut pen = Pen(tiny_skia::PathBuilder::new());
        face.outline_glyph(id, &mut pen);
        if let Some(path) = pen.0.finish() {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(r, g, b, 255);
            image.fill_path(&path, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::from_row(scale, 0., 0., -scale, x, baseline), None);
        }
    }
    Ok(image)
}

pub fn proof_sample(bytes: &[u8], sample: &str, letters: &Letters, features: &Features) -> Result<tiny_skia::Pixmap, String> {
    let lines: Vec<_> = sample.split('\n').take(21).map(|line| line.trim_end_matches('\r')).collect();
    if lines.len() == 1 {
        return proof(bytes, lines[0], letters, features);
    }
    if lines.len() > 20 || lines.iter().any(|line| line.chars().take(81).count() > 80) {
        return Err("Use 1 to 20 proof lines of up to 80 characters each.".into());
    }
    let mut sheet = tiny_skia::Pixmap::new(840, 180 * lines.len() as u32).ok_or("Cannot allocate the proof sheet.")?;
    for (index, line) in lines.iter().enumerate() {
        let row = proof(bytes, line, letters, features)?;
        let start = index * row.data().len();
        sheet.data_mut()[start..start + row.data().len()].copy_from_slice(row.data());
    }
    Ok(sheet)
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Settings {
    family: String,
    #[serde(default)]
    features: Features,
    #[serde(default, rename = "autoSpace")]
    auto_space: bool,
    #[serde(default = "default_margin")]
    margin: u16,
    #[serde(default)]
    sequence: String,
    #[serde(default = "default_baseline")]
    baseline: u16,
    #[serde(default)]
    pairs: String,
    #[serde(default)]
    sample: String,
}

fn default_margin() -> u16 {
    50
}

fn default_baseline() -> u16 {
    800
}

pub(crate) fn save_settings(session: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    const CMD: &str = "document.setFontSettings";
    if !p.is_object() || p.get("features").is_some_and(|v| !v.is_object()) {
        return Err(bad(CMD, "Use objects for font settings and features."));
    }
    let settings: Settings = serde_json::from_value(p.clone()).map_err(|e| bad(CMD, e.to_string()))?;
    if settings.baseline > 1000 {
        return Err(bad(CMD, "Use an integer baseline from 0 to 1,000."));
    }
    if settings.margin > 500 {
        return Err(bad(CMD, "Use an integer margin from 0 to 500."));
    }
    let st = session.doc()?;
    let (mut letters, _) = map_artboards(&st.doc.without_edit_modes(), &settings.sequence, settings.baseline, settings.auto_space, None, false)
        .map_err(|e| bad(CMD, e))?;
    settings.features.apply(&mut letters).map_err(|e| bad(CMD, e))?;
    crate::font_design::validate_settings(&letters, &settings.family, &settings.pairs).map_err(|e| bad(CMD, e))?;
    if st.doc.unknown.get(KEY).and_then(|saved| serde_json::from_value::<Settings>(saved.clone()).ok()).as_ref() == Some(&settings) {
        return Ok(json!({"changed":false}));
    }
    let value = serde_json::to_value(&settings).map_err(|e| bad(CMD, e.to_string()))?;
    session.edit("Save Font Settings", move |doc, _| {
        doc.unknown.insert(KEY.into(), value);
        Ok(())
    })?;
    Ok(json!({"changed":true}))
}

pub fn export(letters: &Letters, family: &str, pairs: &str, format: &str) -> Result<Vec<u8>, String> {
    crate::font_formats::export(letters, family, pairs, format)
}

pub(crate) fn command(session: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    output(session, p, "document.exportFont", false)
}

pub(crate) fn suggest(session: &mut crate::Session, p: &Value) -> crate::Result<Value> {
    if session.tool_editing() {
        return Err(bad("document.suggestKerning", "Wait for the current edit to finish before suggesting kerning."));
    }
    output(session, p, "document.suggestKerning", true)
}

fn output(session: &crate::Session, p: &Value, cmd: &'static str, suggest: bool) -> crate::Result<Value> {
    let params = p.as_object().ok_or_else(|| bad(cmd, "Specify font export options."))?;
    for key in params.keys() {
        let allowed = match key.as_str() {
            "sequence" | "baseline" | "pairs" | "sample" | "autoSpace" | "margin" => true,
            "gap" => suggest,
            "family" | "format" | "path" | "acknowledgeLoss" | "features" => !suggest,
            _ => false,
        };
        if !allowed {
            return Err(bad(cmd, format!("Unknown font export option {key}.")));
        }
    }
    let st = session.doc()?;
    let saved = st.doc.unknown.get(KEY);
    if p.get("acknowledgeLoss").is_some_and(|v| !v.is_boolean()) {
        return Err(bad(cmd, "acknowledgeLoss must be a boolean."));
    }
    let text = |key: &str| -> crate::Result<Option<&str>> {
        p.get(key).or_else(|| saved.and_then(|s| s.get(key))).map(|v| v.as_str().ok_or_else(|| bad(cmd, format!("{key} must be text.")))).transpose()
    };
    let format = if suggest {
        ""
    } else {
        p.get("format").and_then(Value::as_str).filter(|v| !v.is_empty()).ok_or_else(|| bad(cmd, "Specify a font format."))?
    };
    let path = p.get("path").map(|v| v.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| bad(cmd, "Specify a nonempty path."))).transpose()?;
    if let Some(dest) = path {
        crate::file_access::check_write_unrecorded(dest).map_err(crate::EngineError::Other)?;
        if session.documents().iter().filter_map(|doc| doc.path.as_deref().or(doc.links_from.as_deref())).any(|path| fileio::same_file(path, dest)) {
            return Err(bad(cmd, "Choose a font destination other than an open drawing."));
        }
        for doc in session.documents() {
            fileio::check_not_lossy_overwrite(doc, dest, p, cmd)?;
        }
    }
    let baseline = p
        .get("baseline")
        .or_else(|| saved.and_then(|s| s.get("baseline")).filter(|v| !v.is_null()))
        .map(|v| v.as_u64().filter(|n| *n <= 1000).ok_or_else(|| bad(cmd, "Use an integer baseline from 0 to 1,000.")))
        .transpose()?
        .unwrap_or(800);
    let option = |key: &str| p.get(key).or_else(|| saved.and_then(|s| s.get(key)));
    let auto_space = option("autoSpace").map(|v| v.as_bool().ok_or_else(|| bad(cmd, "autoSpace must be a boolean."))).transpose()?.unwrap_or(false);
    let margin = option("margin")
        .map(|v| v.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or_else(|| bad(cmd, "Use an integer margin from 0 to 500.")))
        .transpose()?
        .unwrap_or_else(default_margin);
    let requested = if suggest { Some(text("sample")?.unwrap_or("")) } else { None };
    let letters =
        collect_outlines(&st.doc, text("sequence")?.unwrap_or(""), baseline as u16, auto_space, margin, requested).map_err(|e| bad(cmd, e))?;
    let pairs = text("pairs")?.unwrap_or("");
    if suggest {
        let gap = p
            .get("gap")
            .map(|v| v.as_u64().filter(|n| *n <= 500).ok_or_else(|| bad(cmd, "Use an integer gap from 0 to 500.")))
            .transpose()?
            .unwrap_or(50);
        let default: String = letters.keys().take(80).collect();
        let sample: String = text("sample")?.filter(|s| !s.is_empty()).unwrap_or(&default).chars().take(80).collect();
        if sample.char_indices().any(|(i, _)| vectorcraft_text::char_is_rtl(&sample, None, i)) {
            return Err(bad(cmd, "Kerning suggestions require a left-to-right sample."));
        }
        validate(&letters, "Proof", pairs).map_err(|e| bad(cmd, e))?;
        let pairs = crate::font_spacing::suggest_pairs(&letters, &sample, pairs, gap as u16).map_err(|e| bad(cmd, e))?;
        validate(&letters, "Proof", &pairs).map_err(|e| bad(cmd, e))?;
        let unmapped: String = sample.chars().take(80).filter(|ch| !matches!(ch, ' ' | '\n' | '\r') && !letters.contains_key(ch)).collect();
        let count = crate::font_design::parse_pairs(&pairs).map_err(|e| bad(cmd, e))?.len();
        return Ok(json!({"pairs":pairs, "unmapped":unmapped, "atCapacity":count == crate::font_design::MAX_PAIRS}));
    }
    let family = text("family")?.ok_or_else(|| bad(cmd, "Specify a font family."))?;
    if option("features").is_some_and(|v| !v.is_object()) {
        return Err(bad(cmd, "Use an object for font features."));
    }
    let features: Features =
        option("features").map(|v| serde_json::from_value(v.clone()).map_err(|e| bad(cmd, e.to_string()))).transpose()?.unwrap_or_default();
    let mut letters = letters;
    features.apply(&mut letters).map_err(|e| bad(cmd, e))?;
    let bytes = if format == "png" {
        let ttf = export(&letters, family, pairs, "ttf").map_err(|e| bad(cmd, e))?;
        let default: String = letters.keys().take(80).collect();
        let sample = text("sample")?.filter(|s| !s.is_empty()).unwrap_or(&default);
        proof_sample(&ttf, sample, &letters, &features).map_err(|e| bad(cmd, e))?.encode_png().map_err(|e| bad(cmd, e.to_string()))?
    } else {
        if p.get("sample").is_some() {
            return Err(bad(cmd, "Only PNG proofs accept sample text."));
        }
        export(&letters, family, pairs, format).map_err(|e| bad(cmd, e))?
    };
    fileio::write_or_return(path, &bytes, json!({"format":format,"glyphs":letters.len()}))
}

pub fn collect(doc: &Document, sequence: &str, baseline: u16) -> Result<Letters, String> {
    collect_spaced(doc, sequence, baseline, false, default_margin())
}

pub fn collect_spaced(doc: &Document, sequence: &str, baseline: u16, auto_space: bool, margin: u16) -> Result<Letters, String> {
    collect_outlines(doc, sequence, baseline, auto_space, margin, None)
}

type GlyphBoard = (char, craft_geom::Rect, Affine);

fn map_artboards(
    doc: &Document,
    sequence: &str,
    baseline: u16,
    auto_space: bool,
    sample: Option<&str>,
    auditing: bool,
) -> Result<(Letters, Vec<GlyphBoard>), String> {
    if baseline > 1000 {
        return Err("Use an integer baseline from 0 to 1,000.".into());
    }
    let mut letters = Letters { baseline: baseline as i16, glyphs: Default::default(), plan: Default::default() };
    let mut boards = Vec::new();
    let mut mapped = glyph_artboards(doc, sequence)?;
    mapped.sort_unstable_by_key(|(_, index)| *index);
    for (ch, index) in mapped {
        let r = doc.artboards[index].rect;
        let scale = 1000. / r.height();
        let width = (r.width() * scale).round();
        if !r.is_finite() || r.height() <= 0. || r.width() <= 0. || !scale.is_finite() {
            if auditing {
                letters.glyphs.insert(ch, (BezPath::new(), 0));
                continue;
            }
            return Err(format!("The glyph artboard has an invalid size.\n{ch}"));
        }
        letters.glyphs.insert(ch, (BezPath::new(), if auto_space { 1 } else { width as u16 }));
        boards.push((ch, r, Affine::new([scale, 0., 0., -scale, -r.x0 * scale, r.y0 * scale + f64::from(baseline)])));
    }
    if letters.is_empty() {
        return Err("Name each glyph artboard with a character or a code such as U+0041.".into());
    }
    if let Some(text) = sample {
        let used: String = if text.is_empty() { letters.keys().take(80).collect() } else { text.chars().take(80).collect() };
        boards.retain(|(ch, _, _)| used.contains(*ch));
        for (ch, (_, advance)) in &mut letters.glyphs {
            if !used.contains(*ch) {
                *advance = 1;
            }
        }
    }
    if !auto_space && !auditing {
        for (ch, r, _) in &boards {
            if !(1.0..=16000.).contains(&(r.width() * (1000. / r.height())).round()) {
                return Err(format!("The glyph artboard has an invalid size.\n{ch}"));
            }
        }
    }
    Ok((letters, boards))
}

fn collect_outlines(doc: &Document, sequence: &str, baseline: u16, auto_space: bool, margin: u16, sample: Option<&str>) -> Result<Letters, String> {
    collect_with_diagnostics(doc, sequence, baseline, auto_space, margin, sample, None)
}

enum PendingArtboards {
    Empty,
    Glyph(char, Rect),
    Group(Rect, Box<[PendingArtboards; 2]>),
}

impl PendingArtboards {
    fn new(boards: &mut [(char, Rect)]) -> Self {
        match boards {
            [] => Self::Empty,
            [(ch, rect)] => Self::Glyph(*ch, *rect),
            _ => {
                let bounds = boards.iter().map(|&(_, rect)| rect).reduce(|left, right| left.union(right)).unwrap_or(Rect::ZERO);
                let center = |rect: Rect| if bounds.width() >= bounds.height() { rect.center().x } else { rect.center().y };
                let split = boards.len() / 2;
                boards.select_nth_unstable_by(split, |(_, a), (_, b)| center(*a).total_cmp(&center(*b)));
                let (left, right) = boards.split_at_mut(split);
                Self::Group(bounds, Box::new([Self::new(left), Self::new(right)]))
            }
        }
    }

    fn bounds(&self) -> Option<Rect> {
        match self {
            Self::Empty => None,
            Self::Glyph(_, rect) | Self::Group(rect, _) => Some(*rect),
        }
    }

    fn take_at(&mut self, center: craft_geom::Point, found: &mut Vec<char>) {
        if self.bounds().is_none_or(|rect| !rect.contains(center)) {
            return;
        }
        match self {
            Self::Empty => (),
            Self::Glyph(ch, _) => {
                found.push(*ch);
                *self = Self::Empty;
            }
            Self::Group(bounds, children) => {
                for child in children.iter_mut() {
                    child.take_at(center, found);
                }
                if let Some(remaining) = children.iter().filter_map(Self::bounds).reduce(|left, right| left.union(right)) {
                    *bounds = remaining;
                } else {
                    *self = Self::Empty;
                }
            }
        }
    }
}

fn collect_with_diagnostics(
    doc: &Document,
    sequence: &str,
    baseline: u16,
    auto_space: bool,
    margin: u16,
    sample: Option<&str>,
    mut issues: Option<&mut Vec<(char, String)>>,
) -> Result<Letters, String> {
    let auditing = issues.is_some();
    let mut report = |ch, message: String| -> Result<(), String> {
        if let Some(issues) = issues.as_mut() {
            issues.push((ch, message));
            Ok(())
        } else {
            Err(message)
        }
    };
    if margin > 500 {
        return Err("Use an integer margin from 0 to 500.".into());
    }
    let doc = &*doc.without_edit_modes();
    let (mut letters, boards) = map_artboards(doc, sequence, baseline, auto_space, sample, auditing)?;
    if auditing {
        for (&ch, (_, advance)) in letters.iter() {
            if !(1..=16000).contains(advance) {
                report(ch, "The glyph artboard has an invalid size.".into())?;
            }
        }
    }
    let mut shapes = std::collections::BTreeMap::<char, Vec<(PathData, FillRule)>>::new();
    let mut pending_ambiguity = None;
    let mut affected_glyphs = Vec::new();
    let mut boundary_overlaps = std::collections::BTreeSet::new();
    let mut stack: Vec<_> = doc.layers.iter().map(|node| (node, false)).collect();
    let symbols = doc.symbol_boxes();
    while let Some((node, clipped)) = stack.pop() {
        if !node.visible || node.opacity <= 0. || node.is_guide() || node.is_template() {
            continue;
        }
        let path = node.stroke_path();
        let clipped = clipped
            || node.clips()
            || node.is_compound_shape()
            || node.extras().trace.is_some()
            || node.extras().mask.as_ref().is_some_and(|m| !m.disabled)
            || node.appearance.effects.iter().any(|effect| effect.visible)
            || node.appearance.items.iter().any(|item| item.visible() && item.effects().iter().any(|effect| effect.visible));
        let filled = node.appearance.items.iter().any(|item| {
            let vectorcraft_doc::AppearanceItem::Fill(f) = item else { return false };
            if !f.visible || f.opacity <= 0. || f.paint.is_none() {
                return false;
            }
            let vectorcraft_color::Paint::Gradient(g) = &f.paint else { return true };
            if g.gradient.kind == vectorcraft_color::GradientKind::Freeform
                && let Some(mesh) = &g.freeform
                && !mesh.points.is_empty()
            {
                return mesh.points.iter().any(|point| point.opacity > 0.);
            }
            g.gradient.stops.is_empty() || g.gradient.stops.iter().any(|stop| stop.opacity > 0.)
        });
        if matches!(&node.kind, vectorcraft_doc::NodeKind::Group { .. } | vectorcraft_doc::NodeKind::Layer { .. }) {
            let unsupported = clipped || filled || node.appearance.has_drawn_stroke();
            stack.extend(node.drawn_children().map(|child| (child, unsupported)));
            continue;
        }
        let Some(b) = node.geometric_bounds_with(&symbols) else { continue };
        if !clipped && path.is_some() && !filled && !node.appearance.has_drawn_stroke() {
            continue;
        }
        let Some(&(ch, board, matrix)) = boards.iter().find(|(_, r, _)| r.contains(b.center())) else {
            if auditing {
                for &(ch, board, _) in &boards {
                    if board.intersect(b).area() > 0. && boundary_overlaps.insert(ch) {
                        report(ch, "Outline bounds may overlap this artboard.".into())?;
                    }
                }
            }
            continue;
        };
        if doc.artboards.iter().filter(|board| board.rect.contains(b.center())).nth(1).is_some() {
            if !auditing {
                return Err(format!("Overlapping artboards make the mapping ambiguous.\n{ch}"));
            }
            let pending = pending_ambiguity
                .get_or_insert_with(|| PendingArtboards::new(&mut boards.iter().map(|&(ch, rect, _)| (ch, rect)).collect::<Vec<_>>()));
            pending.take_at(b.center(), &mut affected_glyphs);
            for affected in affected_glyphs.drain(..) {
                report(affected, format!("Overlapping artboards make the mapping ambiguous.\n{affected}"))?;
            }
            continue;
        }
        if auditing && (b.x0 < board.x0 || b.y0 < board.y0 || b.x1 > board.x1 || b.y1 > board.y1) {
            report(ch, "The outline extends outside its artboard.".into())?;
        }
        if clipped {
            report(ch, format!("Expand group and layer appearances, traces, compound shapes and effects and flatten masks before exporting.\n{ch}"))?;
            continue;
        }
        let Some(p) = path else {
            report(ch, format!("Convert the artwork to paths.\n{ch}"))?;
            continue;
        };
        if !filled {
            if node.appearance.has_drawn_stroke() {
                report(ch, format!("Apply a fill or expand strokes before exporting.\n{ch}"))?;
            }
            continue;
        }
        let rule = match &node.kind {
            vectorcraft_doc::NodeKind::Path { rule, .. } | vectorcraft_doc::NodeKind::Compound { rule, .. } => *rule,
            _ => {
                report(ch, format!("Convert the artwork to paths.\n{ch}"))?;
                continue;
            }
        };
        let transformed = matrix * p;
        if !transformed.is_finite() {
            report(ch, format!("The glyph outline is invalid.\n{ch}"))?;
            continue;
        }
        let pd = PathData::from_bezpath(&transformed);
        if pd.subpaths.iter().any(|s| !s.closed) {
            report(ch, format!("Close all paths on this artboard.\n{ch}"))?;
            continue;
        }
        if auditing
            && pd.subpaths.iter().any(|contour| {
                let mut path = BezPath::new();
                contour.to_bezpath_into(&mut path);
                let bounds = path.bounding_box();
                bounds.width() <= 0. || bounds.height() <= 0.
            })
        {
            report(ch, "The outline has zero width or height.".into())?;
        }
        shapes.entry(ch).or_default().push((pd, rule));
    }
    for (ch, paths) in shapes {
        let outline = match combine_outlines(&paths, !auto_space && sample.is_none()) {
            Ok(outline) => outline,
            Err(error) => {
                report(ch, format!("The glyph paths could not be combined.\n{ch} {error}"))?;
                continue;
            }
        };
        if let Some(entry) = letters.glyphs.get_mut(&ch) {
            entry.0 = outline;
        }
    }
    if auto_space {
        for (ch, _, _) in boards {
            if let Some(glyph) = letters.glyphs.get_mut(&ch).filter(|glyph| !glyph.0.is_empty()) {
                match crate::font_spacing::spacing(&glyph.0, margin) {
                    Ok(spaced) => *glyph = spaced,
                    Err(error) => report(ch, format!("{error}\n{ch}"))?,
                }
            }
        }
    }
    if auditing {
        report_unencodable_outlines(&letters, &mut report)?;
    }
    Ok(letters)
}

fn report_unencodable_outlines(letters: &Letters, report: &mut impl FnMut(char, String) -> Result<(), String>) -> Result<(), String> {
    for (&ch, (outline, _)) in letters.iter().filter(|(_, (outline, _))| !outline.is_empty()) {
        if let Err(error) = crate::font_design::outline(outline) {
            report(ch, format!("TrueType could not encode this outline.\n{error}"))?;
        }
    }
    Ok(())
}

fn combine_outlines(paths: &[(PathData, FillRule)], preserve_single: bool) -> Result<BezPath, String> {
    if preserve_single && let [(outline, FillRule::NonZero)] = paths {
        let outline = outline.to_bezpath();
        if outline.area() != 0. {
            return Ok(outline);
        }
    }
    let refs: Vec<_> = paths.iter().map(|(path, rule)| (path, *rule)).collect();
    craft_pathops::try_boolean_n(&refs, |inside| !inside.is_empty()).map(|path| path.to_bezpath()).map_err(|error| format!("{error:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_audit_reports_multiple_artboards_in_one_run() -> crate::Result<()> {
        let mut session = crate::Session::new();
        session.execute("file.new", &json!({"width": 600, "height": 1000}))?;
        session.execute("artboard.rename", &json!({"index": 0, "name": "A"}))?;
        session.execute("artboard.new", &json!({"x": 640, "y": 0, "width": 600, "height": 1000, "name": "B"}))?;
        session.execute("artboard.new", &json!({"x": 1280, "y": 0, "width": 600, "height": 1000, "name": "C"}))?;
        session.edit("Draw audit example", |doc, _| {
            let layer = doc.layers[0].id;
            let mut open = BezPath::new();
            open.move_to((100., 100.));
            open.line_to((300., 100.));
            open.line_to((300., 300.));
            let first = Node::path(doc.alloc_id(), PathData::from_bezpath(&open), Appearance::default_art());
            let second = Node::path(doc.alloc_id(), shapes::rectangle(Rect::new(600., 100., 900., 300.)), Appearance::default_art());
            doc.insert(Some(layer), 0, first).map_err(|error| bad("audit", error.to_string()))?;
            doc.insert(Some(layer), 1, second).map_err(|error| bad("audit", error.to_string()))?;
            Ok(())
        })?;
        let results = session.execute("document.auditFontOutlines", &json!({}))?;
        assert_eq!(results["issues"][0]["character"], "A");
        assert_eq!(results["issues"][0]["message"], "Close all paths on this artboard.");
        assert_eq!(results["issues"][1]["index"], 1);
        assert_eq!(results["issues"][1]["message"], "The outline extends outside its artboard.");
        assert_eq!(results["issues"][2]["message"], "Draw a closed outline for this glyph.");
        let results = session.execute("document.auditFontOutlines", &json!({"features": {"weightMasters":"A=Z"}}))?;
        assert_eq!(results["issues"].as_array().map(Vec::len), Some(3));
        assert!(results["weightError"].is_string());
        session.edit("Save audit settings", |doc, _| {
            doc.unknown.insert(KEY.into(), json!({"features": {"weightMasters": "A=Z"}}));
            Ok(())
        })?;
        assert!(session.execute("document.auditFontOutlines", &json!({"features": {}}))?["weightError"].is_string());
        assert!(session.execute("document.auditFontOutlines", &json!({"features": {"weightMasters": ""}}))?["weightError"].is_null());
        assert!(session.execute("document.auditFontOutlines", &json!({"baseline": 1001})).is_err());
        assert!(session.execute("document.auditFontOutlines", &json!({"baseline": null})).is_err());
        let mut drawing = (*session.doc()?.doc).clone();
        drawing.artboards[2].rect.y1 = drawing.artboards[2].rect.y0;
        let audit = outline_audit(&drawing, "", 800, true, 50, &Features::default()).map_err(|error| bad("audit", error))?;
        assert!(audit.issues.iter().any(|issue| issue.character == 'A' && issue.message == "Close all paths on this artboard."));
        assert!(audit.issues.iter().any(|issue| issue.character == 'C' && issue.message == "The glyph artboard has an invalid size."));
        drawing.artboards[0].rect.x1 = 1000.;
        let audit = outline_audit(&drawing, "", 800, true, 50, &Features::default()).map_err(|error| bad("audit", error))?;
        for character in ['A', 'B'] {
            assert!(
                audit.issues.iter().any(|issue| issue.character == character && issue.message == "Overlapping artboards make the mapping ambiguous.")
            );
        }
        Ok(())
    }

    #[test]
    fn audit_compares_usable_masters_after_reporting_a_collapsed_contour() -> crate::Result<()> {
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "A".into();
        let mut board = doc.artboards[0].clone();
        board.id = 2;
        board.name = "B".into();
        board.rect = Rect::new(640., 0., 1240., 1000.);
        doc.artboards.push(board);
        let mut first = BezPath::new();
        first.move_to((80., 100.));
        first.line_to((220., 100.));
        first.line_to((220., 320.));
        first.close_path();
        first.move_to((290., 100.));
        first.line_to((290., 250.));
        first.close_path();
        let paths = [PathData::from_bezpath(&first), shapes::rectangle(Rect::new(730., 100., 900., 320.))];
        let layer = doc.layers[0].id;
        for (index, path) in paths.into_iter().enumerate() {
            let node = Node::path(doc.alloc_id(), path, Appearance::default_art());
            doc.insert(Some(layer), index, node).map_err(|error| bad("audit", error.to_string()))?;
        }
        let features = Features { weight_masters: "A=B".into(), ..Default::default() };
        let audit = outline_audit(&doc, "", 800, true, 50, &features).map_err(|error| bad("audit", error))?;
        assert!(audit.issues.iter().any(|issue| issue.character == 'A' && issue.message == "The outline has zero width or height."));
        assert!(audit.issues.iter().any(|issue| issue.character == 'A' && issue.message.contains("weight masters")));
        Ok(())
    }

    #[test]
    fn proof_sheet_keeps_each_sample_on_its_own_row() -> Result<(), String> {
        let block = Rect::new(20., 0., 280., 600.).to_path(0.1);
        let letters = Letters::from([('A', (block, 500))]);
        let bytes = export(&letters, "Proof", "", "ttf")?;
        let settings = Features::default();
        let row = proof(&bytes, "A", &letters, &settings)?;
        let sheet = proof_sample(&bytes, "A\nA", &letters, &settings)?;
        assert_eq!((sheet.width(), sheet.height()), (840, 360));
        assert_eq!(&sheet.data()[row.data().len()..], row.data());
        assert!(proof_sample(&bytes, &"A\n".repeat(21), &letters, &settings).is_err());
        Ok(())
    }

    #[test]
    fn glyph_coverage_uses_character_mappings_and_preserves_missing_order() -> Result<(), String> {
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "U+00C1".into();
        let mut board = doc.artboards[0].clone();
        board.name = "A".into();
        doc.artboards.push(board);
        let mapped = glyph_artboards(&doc, "")?;
        assert_eq!(mapped, vec![('A', 1), ('Á', 0)]);
        let coverage = glyph_coverage(&mapped, " AΩÁΩβ\u{2003}");
        assert_eq!(coverage.missing, vec!['Ω', 'β']);
        assert_eq!(coverage.unsupported, vec!['\u{2003}']);
        assert_eq!(group_kerning(&mapped, "AA -12", "AÁ", "Á", -22)?, "AA -12, AÁ -22, ÁÁ -22");
        assert!(group_kerning(&mapped, "", "AA", "Á", -22).is_err());
        assert!(group_kerning(&mapped, "", "A", "Z", -22).is_err());
        assert_eq!(glyph_artboards(&doc, "XY")?, vec![('X', 0), ('Y', 1)]);
        assert!(glyph_artboards(&doc, "XX").is_err());
        Ok(())
    }
    use craft_geom::{Rect, Shape, shapes};
    use vectorcraft_doc::{Appearance, Node};
    #[test]
    fn sample_ignores_unused_advances_and_invisible_gradients() -> Result<(), String> {
        use vectorcraft_color::{Gradient, GradientPaint, Paint};
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "A".into();
        let layer = doc.layers[0].id;
        let mut gradient = Gradient::default();
        for stop in &mut gradient.stops {
            stop.opacity = 0.;
        }
        let invisible = Appearance::basic(Paint::Gradient(Box::new(GradientPaint::new(gradient))), Paint::None, 0.);
        for (i, art) in [Appearance::default_art(), invisible].into_iter().enumerate() {
            let x = 20. + i as f64 * 300.;
            let node = Node::path(doc.alloc_id(), shapes::rectangle(Rect::new(x, 100., x + 150., 500.)), art);
            doc.insert(Some(layer), i, node).map_err(|e| e.to_string())?;
        }
        let mut b = doc.artboards[0].clone();
        b.id += 1;
        b.name = "B".into();
        b.rect = Rect::new(650., 0., 20650., 1000.);
        doc.artboards.push(b);
        let mut session = crate::Session::new();
        session.add_document(doc, None);
        for fit in [false, true] {
            let params = json!({"sample":"AA","autoSpace":fit,"gap":50});
            let result = session.execute("document.suggestKerning", &params).map_err(|e| e.to_string())?;
            assert_eq!(result["pairs"], if fit { "AA -50" } else { "AA -400" });
        }
        Ok(())
    }

    #[test]
    fn fitted_width_can_replace_an_oversized_advance() -> Result<(), String> {
        let mut doc = Document::new(1000., 50.);
        doc.artboards[0].name = "A".into();
        let layer = doc.layers[0].id;
        let node = Node::path(doc.alloc_id(), shapes::rectangle(Rect::new(900., 5., 920., 40.)), Appearance::default_art());
        doc.insert(Some(layer), 0, node).map_err(|e| e.to_string())?;
        let mut session = crate::Session::new();
        session.add_document(doc, None);
        let mut params = json!({"family":"Proof", "format":"ttf"});
        assert!(session.execute("document.exportFont", &params).is_err());
        params["autoSpace"] = json!(true);
        session.execute("document.exportFont", &params).map_err(|e| e.to_string())?;
        Ok(())
    }
    #[test]
    fn draft_settings_accept_an_open_path() -> Result<(), String> {
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "A".into();
        let layer = doc.layers[0].id;
        let mut path = BezPath::new();
        path.move_to((10., 10.));
        path.line_to((240., 60.));
        path.line_to((150., 420.));
        let node = Node::path(doc.alloc_id(), PathData::from_bezpath(&path), Appearance::default_art());
        doc.insert(Some(layer), 0, node).map_err(|e| e.to_string())?;
        let mut session = crate::Session::new();
        session.add_document(doc, None);
        let settings = json!({"family":"Draft"});
        session.execute("document.setFontSettings", &settings).map_err(|e| e.to_string())?;
        let before = session.journal.len();
        let result = session.execute("document.setFontSettings", &settings).map_err(|e| e.to_string())?;
        assert_eq!(result["changed"], false);
        assert_eq!(session.journal.len(), before);
        assert!(session.execute("document.exportFont", &json!({"format":"ttf"})).is_err());
        Ok(())
    }

    #[test]
    fn unchanged_settings_recheck_the_current_character_map() {
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "A".into();
        let settings = json!({"family":"Proof","features":{"alternates":"A=B"}});
        doc.unknown.insert(KEY.into(), settings.clone());
        let mut session = crate::Session::new();
        session.add_document(doc, None);
        let before = session.journal.len();
        assert!(session.execute("document.setFontSettings", &settings).is_err());
        assert_eq!(session.journal.len(), before);
    }

    #[test]
    fn proof_applies_indic_ligatures_and_isolates_direction_runs() -> Result<(), String> {
        let block = |w| (Rect::new(20., 0., w, 600.).to_path(0.1), 500);
        let mut letters = Letters::from([('A', block(100.)), ('א', block(170.)), ('ב', block(230.)), ('क', block(280.)), ('Z', block(400.))]);
        let features = Features { ligatures: "कक=Z".into(), ..Default::default() };
        features.apply(&mut letters)?;
        let draw = |s: &str, pairs: &str| proof(&export(&letters, "Proof", pairs, "ttf")?, s, &letters, &features);
        assert!(draw("Aאב", "")? == draw("Aאב", "Aב -60")?);
        assert!(draw("कक", "")? == draw("Z", "")?);
        Ok(())
    }

    #[test]
    fn proof_kerns_across_script_boundaries() -> Result<(), String> {
        let block = (Rect::new(20., 0., 320., 600.).to_path(0.1), 500);
        let letters = Letters::from([('A', block.clone()), ('Ω', block)]);
        let draw = |pairs: &str| proof(&export(&letters, "Proof", pairs, "ttf")?, "AΩ", &letters, &Features::default());
        assert!(draw("")? != draw("AΩ -60")?);
        Ok(())
    }

    #[test]
    fn proof_shapes_each_script_and_fits_positioned_marks() -> Result<(), String> {
        let block = |w| (Rect::new(20., 0., w, 800.).to_path(0.1), 500);
        let mut letters = Letters::from([('A', block(120.)), ('가', block(280.)), ('क', block(350.)), ('ि', block(190.)), ('\u{301}', block(95.))]);
        let features = Features { ligatures: "AA=A".into(), ..Default::default() };
        features.apply(&mut letters)?;
        let bytes = export(&letters, "Proof", "", "ttf")?;
        let draw = |text| proof(&bytes, text, &letters, &features);
        assert!(draw("A가")? == draw("A가")?);
        let marked = draw("A\u{301}")?;
        assert_eq!(marked.data().len(), 840 * 180 * 4);
        assert!(marked.data()[..840 * 15 * 4].iter().all(|b| *b == 255));
        let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| e.to_string())?;
        let table = face.tables().gsub.ok_or("Missing GSUB")?;
        assert!(table.scripts.find(ttf_parser::Tag::from_bytes(b"dev2")).is_some());
        Ok(())
    }

    #[test]
    fn proof_preserves_latin_order_in_a_right_to_left_sample() -> Result<(), String> {
        let block = |w| (Rect::new(20., 0., w, 600.).to_path(0.1), 500);
        let letters = Letters::from([('א', block(270.)), ('A', block(120.)), ('B', block(420.))]);
        let bytes = export(&letters, "Proof", "", "ttf")?;
        let draw = |text| proof(&bytes, text, &letters, &Features::default());
        assert!(draw("אAB")? == draw("ABא")?);
        assert!(draw("A\u{301}").is_err_and(|e| e.contains("A\u{301}")));
        Ok(())
    }

    #[test]
    fn weight_drafts_and_composed_proofs() -> Result<(), String> {
        let mut doc = Document::new(600., 1000.);
        let layer = doc.layers[0].id;
        for i in 1..4 {
            let mut b = doc.artboards[0].clone();
            b.id += i;
            let x = f64::from(i) * 650.;
            b.rect = Rect::new(x, 0., x + 600., 1000.);
            doc.artboards.push(b);
        }
        let mut draft = crate::Session::new();
        draft.add_document(doc.clone(), None);
        let settings = json!({"family":"Draft","sequence":"ABCD","features":{"weightMasters":"A=B"}});
        draft.execute("document.setFontSettings", &settings).map_err(|e| e.to_string())?;
        assert!(draft.execute("document.exportFont", &json!({"format":"ttf"})).is_err());
        for i in 0..4 {
            let x = i as f64 * 650.;
            let path = shapes::rectangle(Rect::new(x + 20., 100., x + 100. + 80. * i as f64, 600.));
            let node = Node::path(doc.alloc_id(), path, Appearance::default_art());
            doc.insert(Some(layer), i, node).map_err(|e| e.to_string())?;
        }
        let mut session = crate::Session::new();
        session.add_document(doc, None);
        let mut request = json!({"format":"png","family":"Demo","sequence":"e\u{301}éZ","features":{"ligatures":"ee=Z"}});
        request["sample"] = json!("e\u{301}");
        let composed = session.execute("document.exportFont", &request).map_err(|e| e.to_string())?;
        request["sample"] = json!("é");
        let expected = session.execute("document.exportFont", &request).map_err(|e| e.to_string())?;
        assert!(composed["dataBase64"] == expected["dataBase64"]);
        Ok(())
    }

    #[test]
    fn draft_spacing_does_not_require_finished_glyphs() -> Result<(), String> {
        let mut session = crate::Session::new();
        session.add_document(Document::new(300., 500.), None);
        let draft = json!({"family":"Proof", "sequence":"A", "autoSpace":true});
        session.execute("document.setFontSettings", &draft).map_err(|e| e.to_string())?;
        assert!(session.execute("document.exportFont", &json!({"format":"ttf"})).is_err());
        Ok(())
    }
    #[test]
    fn suggestions_report_missing_artwork() {
        let mut session = crate::Session::new();
        session.add_document(Document::new(300., 500.), None);
        assert!(session.execute("document.suggestKerning", &json!({"sequence":"A","sample":"AA"})).is_err());
    }
    #[test]
    fn font_command_unites_opposite_windings_and_rejects_clips() -> Result<(), String> {
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "A".into();
        let layer = doc.layers[0].id;
        for (i, x) in [20., 120.].into_iter().enumerate() {
            let mut path = shapes::rectangle(Rect::new(x, 100., x + 200., 400.));
            if i == 1 {
                path = PathData::from_bezpath(&path.to_bezpath().reverse_subpaths());
            }
            let node = Node::path(doc.alloc_id(), path, Appearance::default_art());
            doc.insert(Some(layer), i, node).map_err(|e| e.to_string())?;
        }
        let mut session = crate::Session::new();
        session.add_document(doc.clone(), None);
        let settings = json!({"family":"Example"});
        session.execute("document.setFontSettings", &settings).map_err(|e| e.to_string())?;
        let steps = session.journal.len();
        session.execute("document.setFontSettings", &settings).map_err(|e| e.to_string())?;
        assert_eq!(session.journal.len(), steps);
        assert!(session.execute("document.setFontSettings", &json!({"family":"Example","features":[]})).is_err());
        assert!(session.execute("document.exportFont", &json!({"format":"ttf","features":[]})).is_err());
        let color = json!({"family":"Example","features":{"layers":"A=A#ff0000"}});
        session.execute("document.setFontSettings", &color).map_err(|e| e.to_string())?;
        session.execute("document.setFontSettings", &color).map_err(|e| e.to_string())?;
        assert_eq!(session.journal.len(), steps + 1);
        for (extra, red) in [(json!({}), true), (json!({"features":{}}), false)] {
            let mut request = extra;
            request["format"] = json!("png");
            request["sample"] = json!("A");
            let data = session.execute("document.exportFont", &request).map_err(|e| e.to_string())?;
            let bytes = vectorcraft_format::base64_decode(data["dataBase64"].as_str().ok_or("Missing proof")?).ok_or("Invalid proof data")?;
            let proof = tiny_skia::Pixmap::decode_png(&bytes).map_err(|e| e.to_string())?;
            assert_eq!(proof.data().as_chunks::<4>().0.contains(&[255, 0, 0, 255]), red);
        }
        let result = session.execute("document.exportFont", &json!({"format":"otf","family":"Example"})).map_err(|e| e.to_string())?;
        assert!(result["dataBase64"].as_str().is_some_and(|s| s.starts_with("T1RU")));
        let opts = json!({"family":"Example","autoSpace":true,"margin":45});
        session.execute("document.setFontSettings", &opts).map_err(|e| e.to_string())?;
        let before = session.journal.len();
        let suggested = session.execute("document.suggestKerning", &json!({"sample":"AA","gap":60})).map_err(|e| e.to_string())?;
        assert_eq!(suggested["pairs"], "AA -30");
        assert_eq!(session.journal.len(), before);
        for invalid in [json!({"gap":501}), json!({"gap":null}), json!({"gap":-1}), json!({"path":"file.ttf"})] {
            assert!(session.execute("document.suggestKerning", &invalid).is_err());
        }
        for invalid in [json!({"margin":501}), json!({"margin":-1}), json!({"autoSpace":null}), json!({"autoSpace":"true"})] {
            let mut params = invalid;
            params["format"] = json!("otf");
            assert!(session.execute("document.exportFont", &params).is_err());
        }
        for (params, expected) in [(json!({"format":"otf"}), 390), (json!({"format":"ttf","autoSpace":false}), 600)] {
            let data = session.execute("document.exportFont", &params).map_err(|e| e.to_string())?;
            let bytes = vectorcraft_format::base64_decode(data["dataBase64"].as_str().ok_or("Missing bytes")?).ok_or("Invalid font data")?;
            let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| e.to_string())?;
            assert_eq!(face.glyph_index('A').and_then(|id| face.glyph_hor_advance(id)), Some(expected));
        }
        assert!(session.execute("document.exportFont", &json!({"format":"ttf","family":"Example","baseline":1001})).is_err());
        let letters = collect(&doc, "", 800)?;
        assert!(letters[&'A'].0.contains(craft_geom::Point::new(150., 550.)));
        let mut overlap = doc.clone();
        let mut reference = overlap.artboards[0].clone();
        reference.name = "Reference artwork".into();
        overlap.artboards.push(reference);
        assert!(collect(&overlap, "", 800).is_err());
        let mut painted = doc.clone();
        std::sync::Arc::make_mut(&mut painted.layers[0]).appearance = Appearance::default_art().into();
        assert!(collect(&painted, "", 800).is_err());
        std::sync::Arc::make_mut(&mut doc.layers[0]).set_clips(true);
        assert!(collect(&doc, "", 800).is_err());
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn font_export_preserves_the_open_drawing() -> Result<(), String> {
        let mut doc = Document::new(600., 1000.);
        doc.artboards[0].name = "A".into();
        let layer = doc.layers[0].id;
        let node = Node::path(doc.alloc_id(), shapes::rectangle(Rect::new(10., 20., 100., 200.)), Appearance::default_art());
        doc.insert(Some(layer), 0, node).map_err(|e| e.to_string())?;
        let path = std::env::temp_dir().join(format!("vc-font-source-{}.vectorcraft", std::process::id()));
        std::fs::File::create_new(&path).map_err(|e| e.to_string())?;
        let mut session = crate::Session::new();
        session.add_document(doc, Some(path.to_string_lossy().into_owned()));
        let result = session.execute("document.exportFont", &json!({"format":"otf","family":"Example","path":path,"acknowledgeLoss":true}));
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
        assert!(result.is_err());
        assert_eq!(size, 0);
        Ok(())
    }
}
