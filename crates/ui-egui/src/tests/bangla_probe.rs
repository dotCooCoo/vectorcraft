//! Temporary probe over Bengali fonts. Never committed.
#![allow(warnings)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use vectorcraft_engine::Session;
use vectorcraft_text::FontDb;

use super::panel_harness::Panel;
use crate::VectorcraftApp;

static SEEN: Mutex<BTreeMap<String, (usize, String)>> = Mutex::new(BTreeMap::new());

thread_local! {
    static CASE: RefCell<String> = RefCell::default();
}

fn watch() {
    std::panic::set_hook(Box::new(|info| {
        let case = CASE.with(|c| c.borrow().clone());
        let message = info
            .payload()
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| info.payload().downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default();
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let short: String = message.chars().take(110).map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
        let key = format!("{at} | {short}");
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let first = !seen.contains_key(&key);
        let entry = seen.entry(key).or_default();
        entry.0 += 1;
        if first {
            entry.1 = format!("{case}\n{message}\n{}", std::backtrace::Backtrace::force_capture());
        }
    }));
}

fn step(what: String, f: impl FnOnce()) -> bool {
    CASE.with(|c| *c.borrow_mut() = what);
    catch_unwind(AssertUnwindSafe(f)).is_ok()
}

fn tell(what: &str) -> usize {
    let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    for (key, (count, first)) in seen.iter() {
        println!("PROBE {what}: {count} x {key}");
        for line in first.lines().filter(|l| !l.contains("/rustc/") && !l.contains("std::")).take(70) {
            println!("    {}", line.chars().take(200).collect::<String>());
        }
    }
    println!("PROBE {what}: {} kinds of panic", seen.len());
    seen.len()
}

const FONTS: [&str; 14] = [
    "lohitbengali/Lohit-Bengali.ttf",
    "hindsiliguri/HindSiliguri-Regular.ttf",
    "hindsiliguri/HindSiliguri-Bold.ttf",
    "atma/Atma-Regular.ttf",
    "galada/Galada-Regular.ttf",
    "mina/Mina-Regular.ttf",
    "mina/Mina-Bold.ttf",
    "tirobangla/TiroBangla-Regular.ttf",
    "tirobangla/TiroBangla-Italic.ttf",
    "balooda2/BalooDa2%5Bwght%5D.ttf",
    "anekbangla/AnekBangla%5Bwdth%2Cwght%5D.ttf",
    "alkatra/Alkatra%5Bwght%5D.ttf",
    "notosansbengali/NotoSansBengali%5Bwdth%2Cwght%5D.ttf",
    "notoserifbengali/NotoSerifBengali%5Bwdth%2Cwght%5D.ttf",
];

fn fetch() -> Vec<(String, Vec<u8>)> {
    let dir = std::env::temp_dir().join("bengali-fonts");
    std::fs::create_dir_all(&dir).unwrap();
    FONTS
        .iter()
        .map(|name| {
            let path = dir.join(name.replace('/', "-"));
            if !path.exists() {
                let url = format!("https://raw.githubusercontent.com/google/fonts/d50d12f162efc7bde4ce60f64b03949c56c9f317/ofl/{name}");
                let part = path.with_extension(format!("part{}", std::process::id()));
                let ok = std::process::Command::new("curl")
                    .args(["-sSfL", "--retry", "3", "-o"])
                    .arg(&part)
                    .arg(&url)
                    .status()
                    .unwrap()
                    .success();
                assert!(ok, "could not fetch {name}");
                std::fs::rename(&part, &path).unwrap();
            }
            ((*name).to_owned(), std::fs::read(&path).unwrap())
        })
        .collect()
}

type Tables = Vec<([u8; 4], Vec<u8>)>;

fn tables(font: &[u8]) -> Tables {
    let be16 = |at: usize| usize::from(u16::from_be_bytes([font[at], font[at + 1]]));
    let be32 = |at: usize| u32::from_be_bytes([font[at], font[at + 1], font[at + 2], font[at + 3]]) as usize;
    (0..be16(4))
        .map(|i| {
            let r = 12 + 16 * i;
            let (from, len) = (be32(r + 8), be32(r + 12));
            ([font[r], font[r + 1], font[r + 2], font[r + 3]], font[from..from + len].to_vec())
        })
        .collect()
}

fn build(tables: &Tables) -> Vec<u8> {
    let version: [u8; 4] = if tables.iter().any(|t| &t.0 == b"CFF ") { *b"OTTO" } else { [0, 1, 0, 0] };
    let mut out = version.to_vec();
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0; 6]);
    let mut at = 12 + 16 * tables.len();
    for (tag, data) in tables {
        out.extend(tag);
        out.extend([0; 4]);
        out.extend((at as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        out.extend(data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn put(tables: &Tables, tag: &[u8; 4], data: Option<Vec<u8>>) -> Tables {
    let mut out: Tables = tables.iter().filter(|t| &t.0 != tag).cloned().collect();
    out.extend(data.map(|d| (*tag, d)));
    out.sort();
    out
}

fn of<'a>(tables: &'a Tables, tag: &[u8; 4]) -> &'a [u8] {
    tables.iter().find(|t| &t.0 == tag).map_or(&[], |t| &t.1)
}

/// Records: platform, encoding, language, name id, text.
fn name_table(records: &[(u16, u16, u16, u16, &str)]) -> Vec<u8> {
    let mut sorted = records.to_vec();
    sorted.sort();
    let (mut heads, mut data): (Vec<u8>, Vec<u8>) = Default::default();
    for (platform, encoding, language, id, text) in &sorted {
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for v in [*platform, *encoding, *language, *id, bytes.len() as u16, data.len() as u16] {
            heads.extend(v.to_be_bytes());
        }
        data.extend(bytes);
    }
    let mut out = Vec::new();
    for v in [0u16, sorted.len() as u16, (6 + heads.len()) as u16] {
        out.extend(v.to_be_bytes());
    }
    out.extend(heads);
    out.extend(data);
    out
}

fn named(tables: &Tables, family: &str) -> Tables {
    put(tables, b"name", Some(name_table(&[(3, 1, 0x409, 1, family), (3, 1, 0x409, 2, "Regular"), (3, 1, 0x409, 4, family)])))
}

/// A `cmap` with one format 4 subtable, a segment for each character.
fn cmap(encoding: u16, map: &[(u16, u16)]) -> Vec<u8> {
    let mut segments = map.to_vec();
    segments.sort();
    segments.push((0xFFFF, 0));
    let n = segments.len() as u16;
    let mut t: Vec<u16> = vec![4, 16 + 8 * n, 0, 2 * n, 0, 0, 0];
    t.extend(segments.iter().map(|s| s.0));
    t.push(0);
    t.extend(segments.iter().map(|s| s.0));
    t.extend(segments.iter().map(|s| s.1.wrapping_sub(s.0)));
    t.extend(segments.iter().map(|_| 0));
    [0u16, 1, 3, encoding, 0, 12].into_iter().chain(t).flat_map(u16::to_be_bytes).collect()
}

fn with_bytes(tables: &Tables, tag: &[u8; 4], at: usize, bytes: &[u8]) -> Tables {
    let mut data = of(tables, tag).to_vec();
    data[at..at + bytes.len()].copy_from_slice(bytes);
    put(tables, tag, Some(data))
}

/// `font` with the glyph `at` replaced by `record`, in the long `loca` format.
fn with_glyph(font: &Tables, at: usize, record: &[u8]) -> Tables {
    let (glyf, loca, head) = (of(font, b"glyf"), of(font, b"loca"), of(font, b"head"));
    let long = head[51] == 1;
    let offset = |i: usize| {
        if long {
            u32::from_be_bytes(loca[4 * i..4 * i + 4].try_into().unwrap()) as usize
        } else {
            2 * usize::from(u16::from_be_bytes([loca[2 * i], loca[2 * i + 1]]))
        }
    };
    let glyphs = loca.len() / if long { 4 } else { 2 } - 1;
    let (mut data, mut places): (Vec<u8>, Vec<u8>) = Default::default();
    for i in 0..glyphs {
        places.extend((data.len() as u32).to_be_bytes());
        data.extend_from_slice(if i == at { record } else { &glyf[offset(i)..offset(i + 1)] });
        data.resize(data.len().next_multiple_of(4), 0);
    }
    places.extend((data.len() as u32).to_be_bytes());
    put(&put(&with_bytes(font, b"head", 50, &[0, 1]), b"glyf", Some(data)), b"loca", Some(places))
}

/// A font for legacy Bengali text: its letters stand at the places of Latin ones, and its space is glyph 3, whose
/// record is `space`.
fn with_space(font: &Tables, family: &str, space: &[u8]) -> Tables {
    let mut map: Vec<(u16, u16)> = (0x21..0x7F).map(|c| (c, c - 0x21 + 60)).collect();
    map.push((0x20, 3));
    with_glyph(&put(&named(font, family), b"cmap", Some(cmap(1, &map))), 3, space)
}

/// The fonts an old computer for Bengali type could have, made from one real font.
fn variants(font: &Tables) -> Vec<(String, Vec<u8>)> {
    let long = "বর্ণমালা ".repeat(23);
    let ascii: Vec<(u16, u16)> = (0x21..0x7F).map(|c| (c, c - 0x21 + 60)).collect();
    let symbol: Vec<(u16, u16)> = (0xF021..0xF0FF).map(|c| (c, c - 0xF021 + 60)).collect();
    let marks: Vec<(u16, u16)> = [0x9BE, 0x9BF, 0x9C0, 0x9C1, 0x9C7, 0x9CD, 0x9D7].iter().enumerate().map(|(i, c)| (*c, 60 + i as u16)).collect();
    let old = put(&put(&put(font, b"GSUB", None), b"GPOS", None), b"GDEF", None);
    let mut out: Vec<(String, Tables)> = vec![
        ("script name".into(), named(font, "বর্ণমালা")),
        (
            "names in two languages".into(),
            put(
                font,
                b"name",
                Some(name_table(&[
                    (3, 1, 0x409, 1, "Bornomala Probe"),
                    (3, 1, 0x409, 2, "Regular"),
                    (3, 1, 0x845, 1, "বর্ণমালা প্রোব"),
                    (3, 1, 0x845, 2, "নিয়মিত"),
                    (3, 1, 0x445, 1, "বর্ণমালা"),
                    (3, 1, 0x409, 16, "Bornomala Typographic"),
                    (3, 1, 0x409, 17, "Regular"),
                ])),
            ),
        ),
        ("marks only".into(), named(font, "\u{9BF}\u{9CD}\u{9BE}\u{9C1}")),
        ("one mark".into(), named(font, "\u{9CD}")),
        ("joiners".into(), named(font, "\u{200D}\u{200C}")),
        ("right to left mark".into(), named(font, "\u{202E}Abc")),
        ("empty".into(), named(font, "")),
        ("space".into(), named(font, " ")),
        ("line break".into(), named(font, "Two\nLines\r\n\tTab")),
        ("nul".into(), named(font, "Nul\0Name")),
        ("200".into(), named(font, &long)),
        ("case a".into(), named(font, "Bornomala CASE")),
        ("case b".into(), named(font, "Bornomala Case")),
        ("private use".into(), named(font, "\u{F041}\u{F042}")),
        ("at sign".into(), named(font, "@Bornomala Vertical")),
        ("ansi".into(), put(&named(&old, "SutonnyProbe ANSI"), b"cmap", Some(cmap(1, &ascii)))),
        ("ansi with tables".into(), put(&named(font, "SutonnyProbe ANSI Tables"), b"cmap", Some(cmap(1, &ascii)))),
        ("symbol".into(), put(&named(&old, "SutonnyProbe Symbol"), b"cmap", Some(cmap(0, &symbol)))),
        ("symbol with tables".into(), put(&named(font, "SutonnyProbe Symbol Tables"), b"cmap", Some(cmap(0, &symbol)))),
        ("only marks mapped".into(), put(&named(font, "Marks Mapped Probe"), b"cmap", Some(cmap(1, &marks)))),
        ("nothing mapped".into(), put(&named(font, "Nothing Mapped Probe"), b"cmap", Some(cmap(1, &[])))),
        ("no cmap".into(), put(&named(font, "No Cmap Probe"), b"cmap", None)),
        ("no os2".into(), put(&named(font, "No OS2 Probe"), b"OS/2", None)),
        ("no post".into(), put(&named(font, "No Post Probe"), b"post", None)),
        ("no hhea heights".into(), with_bytes(&named(font, "No Heights Probe"), b"hhea", 4, &[0; 6])),
        ("no heights".into(), put(&with_bytes(&named(font, "No Heights At All Probe"), b"hhea", 4, &[0; 6]), b"OS/2", None)),
        ("upside down".into(), with_bytes(&named(font, "Upside Down Probe"), b"hhea", 4, &[0xFC, 0, 0x08, 0, 0, 0])),
        ("huge heights".into(), with_bytes(&named(font, "Huge Heights Probe"), b"hhea", 4, &[0x7F, 0xFF, 0x80, 0, 0x7F, 0xFF])),
        ("no em".into(), with_bytes(&named(font, "No Em Probe"), b"head", 18, &[0, 0])),
        ("small em".into(), with_bytes(&named(font, "Small Em Probe"), b"head", 18, &[0, 1])),
        ("large em".into(), with_bytes(&named(font, "Large Em Probe"), b"head", 18, &[0xFF, 0xFF])),
        ("no glyphs".into(), with_bytes(&named(font, "No Glyphs Probe"), b"maxp", 4, &[0, 0])),
        ("one glyph".into(), with_bytes(&named(font, "One Glyph Probe"), b"maxp", 4, &[0, 1])),
        ("no hmtx".into(), put(&named(font, "No Hmtx Probe"), b"hmtx", None)),
        ("no metrics count".into(), with_bytes(&named(font, "No Metrics Probe"), b"hhea", 34, &[0, 0])),
        ("no loca".into(), put(&named(font, "No Loca Probe"), b"loca", None)),
        ("no glyf".into(), put(&named(font, "No Glyf Probe"), b"glyf", None)),
        ("space without a record".into(), with_space(font, "Space Probe Without", &[])),
        ("space of 12 bytes".into(), with_space(font, "Space Probe Exact", &[0; 12])),
        ("space of 13 bytes".into(), with_space(font, "Space Probe Padded", &[0; 13])),
        ("space with instructions".into(), with_space(font, "Space Probe Hinted", &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0x2C, 0x2D, 1, 0])),
        ("space of no contours and flags".into(), with_space(font, "Space Probe Flags", &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1])),
    ];
    for tag in [b"GSUB", b"GPOS", b"GDEF", b"hmtx", b"loca", b"glyf", b"cmap"] {
        let data = of(font, tag);
        for (what, keep) in [("half", data.len() / 2), ("start", data.len().min(12)), ("nothing", 0)] {
            let family = format!("Cut {} {what}", String::from_utf8_lossy(tag));
            out.push((family.clone(), put(&named(font, &family), tag, Some(data[..keep].to_vec()))));
        }
    }
    out.into_iter().map(|(what, tables)| (what, build(&tables))).collect()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn change(seed: &Tables, rng: &mut Rng) -> (Tables, String) {
    let mut tables = seed.clone();
    let mut told = String::new();
    for _ in 0..1 + rng.below(3) {
        let t = rng.below(tables.len());
        let (tag, data) = &mut tables[t];
        let tag = String::from_utf8_lossy(&tag[..]).into_owned();
        if data.is_empty() || ["DSIG", "name", "post", "meta", "gasp", "STAT"].contains(&tag.as_str()) {
            continue;
        }
        if rng.below(12) == 0 {
            let keep = rng.below(data.len());
            data.truncate(keep);
            told += &format!(" {tag} cut at {keep}");
            continue;
        }
        for _ in 0..1 + rng.below(6) {
            let start = if rng.below(2) == 0 { data.len().min(64) } else { data.len() };
            let at = rng.below(start);
            data[at] = match rng.below(4) {
                0 => 0,
                1 => 0xFF,
                2 => data[at] ^ (1 << rng.below(8)),
                _ => rng.next() as u8,
            };
            told += &format!(" {tag}[{at}]={}", data[at]);
        }
    }
    (tables, told)
}

const TEXTS: [&str; 5] = ["41’-6”", "Bornomala", "অআকখ ক্ষ র্ক কি কো ন্ত্র", "AaBbC (123)", "\u{F041}\u{F042}\u{9BF}\u{9CD}"];

/// Lays out and rasterizes `TEXTS` in the font `bytes` as a list row and a preview do.
fn draw(bytes: Vec<u8>) {
    let mut defs = egui::FontDefinitions::empty();
    defs.font_data.insert("f".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
    let family = egui::FontFamily::Name("f".into());
    for f in [family.clone(), egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        defs.families.insert(f, vec!["f".to_owned()]);
    }
    let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), defs);
    for (size, scale) in [(13.0, 1.0), (18.0, 1.5), (44.0, 1.0)] {
        let mut view = fonts.with_pixels_per_point(scale);
        for text in TEXTS {
            let font = egui::FontId::new(size, family.clone());
            let _ = view.layout_job(egui::text::LayoutJob::simple(text.to_owned(), font, egui::Color32::WHITE, f32::INFINITY));
        }
    }
}

#[test]
fn probe_changed_fonts_in_the_text_layout() {
    watch();
    let seeds: Vec<(String, Tables)> = fetch().into_iter().map(|(name, bytes)| (name, tables(&bytes))).collect();
    let (done, slowest) = (AtomicU64::new(0), Mutex::new((Duration::ZERO, String::new())));
    for (name, seed) in &seeds {
        let start = Instant::now();
        let ok = step(format!("unchanged {name}"), || draw(build(seed)));
        println!("PROBE unchanged {name}: ok {ok}, {:?}, tables {}", start.elapsed(), seed.iter().map(|t| String::from_utf8_lossy(&t.0).into_owned()).collect::<Vec<_>>().join(" "));
    }
    for (what, bytes) in variants(&seeds[0].1) {
        step(format!("variant {what}"), || draw(bytes));
    }
    let end = Instant::now() + Duration::from_secs(480);
    std::thread::scope(|s| {
        for worker in 0..std::thread::available_parallelism().map_or(8, |n| n.get()) {
            let (seeds, done, slowest) = (&seeds, &done, &slowest);
            s.spawn(move || {
                let mut round = 0u64;
                while Instant::now() < end {
                    round += 1;
                    let number = worker as u64 * 1_000_000 + round;
                    let mut rng = Rng(number.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
                    let (name, seed) = &seeds[rng.below(seeds.len())];
                    let (changed, told) = change(seed, &mut rng);
                    let start = Instant::now();
                    step(format!("{number} {name}{told}"), || draw(build(&changed)));
                    done.fetch_add(1, Ordering::Relaxed);
                    let took = start.elapsed();
                    let mut slow = slowest.lock().unwrap_or_else(|e| e.into_inner());
                    if took > slow.0 {
                        *slow = (took, format!("{number} {name}{told}"));
                    }
                }
            });
        }
    });
    println!("PROBE fonts drawn: {}; slowest {:?}", done.load(Ordering::Relaxed), slowest.lock().unwrap());
    assert_eq!(tell("layout"), 0);
}

fn app_with_type(family: &str, text: &str) -> VectorcraftApp {
    let _ = FontDb::global().catalog().families();
    let mut app = VectorcraftApp::new(Session::new(), Default::default());
    app.run("file.new", json!({"width": 600, "height": 400})).unwrap();
    let id = app.run("text.create", json!({"x": 20, "y": 60, "text": text, "font": family, "size": 65})).unwrap()["id"].clone();
    app.run("select.set", json!({"ids": [id]})).unwrap();
    app
}

/// Opens the Control bar's list over type in `family` and steps `rows` rows down it. `false` after a panic.
fn walk(what: &str, family: &str, text: &str, rows: usize) -> bool {
    let mut panel = None;
    let opened = step(format!("{what}: open over {family:?} with {text:?}"), || {
        let mut shown = Panel::new(app_with_type(family, text), crate::font_menu::font_fields);
        shown.room(egui::vec2(1920.0, 1080.0));
        shown.frame();
        shown.click("Font Family");
        for _ in 0..4 {
            shown.frame();
        }
        panel = Some(shown);
    });
    let Some(mut shown) = panel else { return false };
    let mut ok = opened;
    for row in 0..rows {
        if !step(format!("{what}: row {row} over {family:?} with {text:?}"), || shown.key(egui::Key::ArrowDown, egui::Modifiers::NONE)) {
            ok = false;
            break;
        }
    }
    step(format!("{what}: close over {family:?}"), || {
        shown.key(egui::Key::Escape, egui::Modifiers::NONE);
        shown.frame();
    }) && ok
}

#[test]
fn probe_the_font_list_over_bengali_fonts() {
    watch();
    let fonts = fetch();
    let db = FontDb::global();
    for (name, bytes) in &fonts {
        println!("PROBE {name}: {} faces", db.add_font(bytes.clone()));
    }
    let lohit = tables(&fonts[0].1);
    for (what, bytes) in variants(&lohit) {
        let mut faces = 0;
        step(format!("add {what}"), || faces = db.add_font(bytes));
        println!("PROBE variant {what}: {faces} faces");
    }
    for text in TEXTS {
        let ok = walk("real and made fonts", "Lohit Bengali", text, 140);
        println!("PROBE walk with {text:?}: ok {ok}");
    }
    let families = [
        "Hind Siliguri", "Atma", "Galada", "Mina", "Tiro Bangla", "Baloo Da 2", "Anek Bangla", "Alkatra", "Noto Sans Bengali", "Noto Serif Bengali",
        "বর্ণমালা", "Bornomala Probe", "Bornomala Typographic", "\u{9BF}\u{9CD}\u{9BE}\u{9C1}", "", " ", "Bornomala CASE", "Bornomala Case", "SutonnyProbe ANSI",
        "SutonnyProbe ANSI Tables", "SutonnyProbe Symbol", "SutonnyProbe Symbol Tables", "Marks Mapped Probe", "Nothing Mapped Probe", "No Heights At All Probe",
        "No Em Probe", "Huge Heights Probe", "Missing Bangla Family", "অনুপস্থিত",
    ];
    for family in families {
        for text in ["41’-6”", "বাংলা"] {
            let ok = walk("each family selected", family, text, 3);
            if !ok {
                println!("PROBE selected {family:?} {text:?}: panic");
            }
        }
    }
    assert_eq!(tell("list"), 0);
}

#[test]
fn probe_the_font_list_over_a_thousand_families_and_changed_fonts() {
    watch();
    let fonts = fetch();
    let db = FontDb::global();
    let mina = tables(&fonts[5].1);
    let small = put(&put(&put(&mina, b"GSUB", None), b"GPOS", None), b"GDEF", None);
    let start = Instant::now();
    for i in 0..1100 {
        db.add_font(build(&named(&small, &format!("Bangla {i:04}"))));
    }
    println!("PROBE 1100 families in {:?}", start.elapsed());
    println!("PROBE many: ok {}", walk("many", "Bangla 0500", "41’-6”", 60));
    for i in 0..400u64 {
        let mut rng = Rng((i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (changed, told) = change(&tables(&fonts[rng.below(fonts.len())].1), &mut rng);
        let family = format!("Aa Changed {i:03}");
        step(format!("add {family}{told}"), || {
            db.add_font(build(&named(&changed, &family)));
        });
    }
    println!("PROBE changed: ok {}", walk("changed", "Bangla 0500", "41’-6”", 420));
    println!("PROBE changed: ok {}", walk("changed", "Bangla 0500", "বাংলা", 420));
    assert_eq!(tell("many"), 0);
}
