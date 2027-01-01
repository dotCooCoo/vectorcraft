//! The effects that a test builds itself, for the `unlisted-param` rule ([`super::command_params`]).
//!
//! `Effect { id: "threeD.extrude".into(), params: json!({"position": "front"}), visible: true }` and
//! `new_effect("threeD.extrude", &json!({"position": "front"}))` make an effect without a command. No code
//! refuses `position`, which the effect does not take, so the test goes on without the setting it is about.

use super::bare_refusal::{Table, table};
use super::command_params::named;
use super::flow::{Callable, Span, arguments, binding, is_declared, unborrowed};
use super::loops::is_word;
use super::{File, contains, in_regions, is_assignment, matching, skip_ws, split_args, words};

/// The struct of an effect.
const EFFECT: &[u8] = b"Effect";

/// The function that makes an effect of an id and its parameters.
const NEW_EFFECT: &[u8] = b"new_effect";

/// The calls that make a `String` of a text.
const CONVERSIONS: [&[u8]; 3] = [b".into()", b".to_owned()", b".to_string()"];

/// Whether the code can build an effect.
pub(super) fn concerns(code: &[u8]) -> bool {
    contains(code, b"Effect {") || contains(code, NEW_EFFECT)
}

/// The effects that the test code of `file` builds: where each is, and its id and its parameters.
pub(super) fn built(file: &File) -> Vec<(usize, Vec<Span>)> {
    let m = &file.m;
    let literals = words(m, EFFECT, 0, m.len()).into_iter().filter_map(|at| Some((at, fields(m, at)?)));
    let calls = words(m, NEW_EFFECT, 0, m.len()).into_iter().filter(|&at| !is_declared(m, at)).map(|at| (at, arguments(m, at)));
    literals.chain(calls).filter(|(at, parts)| parts.len() == 2 && in_regions(&file.regions, *at)).collect()
}

/// The id and the parameters of the effect that is built at `at`, or the arguments of the call there.
pub(super) fn parts(m: &[u8], at: usize) -> Vec<Span> {
    fields(m, at).unwrap_or_else(|| arguments(m, at))
}

/// The values of `id` and `params` in the `Effect { … }` at `at`. `None` for a pattern (`Effect { id, .. } => …`), and for
/// an effect that takes other fields from another one.
fn fields(m: &[u8], at: usize) -> Option<Vec<Span>> {
    let open = skip_ws(m, at + EFFECT.len());
    let close = matching(m, open).filter(|_| is_word(m, at, EFFECT) && m[open] == b'{')?;
    let next = skip_ws(m, close + 1);
    if m[..close].trim_ascii_end().ends_with(b"..") || is_assignment(m, next) || m[next..].starts_with(b"=>") {
        return None;
    }
    let entries: Vec<Span> = split_args(m, open + 1, close).into_iter().map(|entry| unborrowed(m, entry)).collect();
    let value = |name: &[u8]| {
        entries.iter().find_map(|&(from, to)| {
            let rest = m[from..to].strip_prefix(name)?.trim_ascii_start();
            match rest.strip_prefix(b":") {
                Some(value) => Some((to - value.len(), to)),
                // `Effect { id, params, visible: true }`
                None => rest.is_empty().then_some((from, to)),
            }
        })
    };
    Some(vec![value(b"id")?, value(b"params")?])
}

/// The expression of a text without the call that makes a `String` of it: `"blur"` in `"blur".into()` and in
/// `String::from("blur")`.
pub(super) fn as_text(m: &[u8], span: Span) -> Span {
    let (from, to) = unborrowed(m, span);
    if let Some(text) = CONVERSIONS.iter().find_map(|call| m[from..to].strip_suffix(*call)) {
        return (from, from + text.trim_ascii_end().len());
    }
    let inside = m[from..to].strip_prefix(b"String::from(").and_then(|rest| rest.strip_suffix(b")"));
    inside.map_or((from, to), |text| (to - 1 - text.len(), to - 1))
}

/// The loop over rows written in the test that gives the name `arg` its value, and which part of a row that is. `None`
/// for a pattern with a `mut`, because the value can change.
pub(super) fn looped(m: &[u8], all: &[Callable], arg: Span) -> Option<(Table, usize)> {
    let (name, at) = named(m, as_text(m, arg))?;
    let (from, source) = binding(m, all, name, at)?;
    if source.is_some() || !is_word(m, from, b"for") {
        return None;
    }
    let rows = table(m, all, from)?;
    let part = rows.names.iter().position(|own| own == name)?;
    let pattern = skip_ws(m, from + "for".len());
    words(m, b"mut", pattern, matching(m, pattern)?).is_empty().then_some((rows, part))
}

/// `args` once for each row of the innermost loop that gives a part of its rows to one of them, with the values of that
/// row. `args` alone when no such loop does.
pub(super) fn rows(m: &[u8], all: &[Callable], args: Vec<Span>) -> Vec<Vec<Span>> {
    let found: Vec<Option<(Table, usize)>> = args.iter().map(|&arg| looped(m, all, arg)).collect();
    let Some((inner, _)) = found.iter().flatten().max_by_key(|(rows, _)| rows.body.0) else { return vec![args] };
    let of_row = |row: &[Span]| {
        let value = |(&arg, found): (&Span, &Option<(Table, usize)>)| match found {
            Some((rows, part)) if rows.body == inner.body => row[*part],
            _ => arg,
        };
        args.iter().zip(&found).map(value).collect::<Vec<Span>>()
    };
    inner.rows.iter().map(|row| of_row(row)).collect()
}

#[cfg(test)]
mod tests {
    use super::super::command_params::tests::{hits, hits_beside, hits_in, notes};
    use super::super::touches;

    const POSITION: &str = "the effect `threeD.extrude` does not take `position`";

    #[test]
    fn a_key_that_an_effect_of_a_test_does_not_take_is_reported() {
        let fx = "let fx = |id: &str, params: Value| Effect { id: id.into(), params, visible: true };\n";
        for body in [
            "draw(Effect { id: \"threeD.extrude\".into(), params: json!({\"position\": \"front\"}), visible: true });",
            "let e = vectorcraft_doc::Effect {\n    visible: true,\n    params: serde_json::json!({\"depth\": 1, \"position\": {\"cap\": 1}}),\n    \
             id: \"threeD.extrude\"\n        .to_owned(),\n};",
            "let e = Effect { id: String::from(\"threeD.extrude\"), params: json!({\"position\": 1}), ..other() };",
            "let e = new_effect(\"threeD.extrude\", &json!({\"position\": 1})).unwrap();",
            "let e = params::new_effect(\n    \"threeD.extrude\",\n    &json!({\"position\": 1}),\n);",
            "let params = json!({\"position\": 1});\nlet id = \"threeD.extrude\".to_string();\nlet e = Effect { id, params, visible: true };",
            "let id = \"threeD.extrude\";\nlet p = json!({\"position\": 1});\nlet e = Effect { id: id.into(), params: p.clone(), visible: true };",
            "let fx = |id: &str| Effect { id: id.to_owned(), params: json!({\"position\": 1}), visible: true };\nlet e = fx(\"threeD.extrude\");",
            "let solid = |params: Value| new_effect(\"threeD.extrude\", &params);\nlet e = solid(json!({\"position\": 1}));",
            &format!("{fx}let e = fx(\"threeD.extrude\", json!({{\"position\": 1}}));"),
            &format!("{fx}let solid = |params: Value| fx(\"threeD.extrude\", params);\nlet e = solid(json!({{\"position\": 1}}));"),
        ] {
            assert_eq!(notes(body), [POSITION], "{body}");
        }
    }

    #[test]
    fn a_row_of_a_loop_gives_an_effect_its_id_and_its_parameters() {
        let fx = "let fx = |id: &str, params: Value| Effect { id: id.into(), params, visible: true };\n";
        let rows = "[\n(\"warp.arc\", json!({\"bend\": 1})),\n(\"threeD.extrude\", json!({\"position\": 1})),\n]";
        let build = "draw(Effect { id: id.into(), params, visible: true });";
        let position = |line: usize| (line, POSITION.to_owned());
        for (body, expected) in [
            (format!("for (id, params) in {rows} {{\n{build}\n}}"), vec![position(5)]),
            (format!("for (id, params) in &{rows} {{\nfor n in 0..2 {{\ndraw(n, new_effect(id, params));\n}}\n}}"), vec![position(5)]),
            (format!("let rows = vec!{rows};\nfor (id, params) in rows {{\n{build}\n}}"), vec![position(5)]),
            (format!("{fx}for (id, params) in {rows}.into_iter() {{\ndraw(fx(id, params));\n}}"), vec![position(6)]),
            (
                format!("let id = \"threeD.extrude\";\nfor (name, params) in {rows} {{\ncheck(name);\n{build}\n}}"),
                vec![(5, "the effect `threeD.extrude` does not take `bend`".to_owned()), position(6)],
            ),
            (
                format!("for (id, params) in {rows} {{\nlet id = \"warp.arc\";\n{build}\n}}"),
                vec![(5, "the effect `warp.arc` does not take `position`".to_owned())],
            ),
            (format!("for (id, mut params) in {rows} {{\nparams = json!({{}});\n{build}\n}}"), vec![]),
        ] {
            let found: Vec<(usize, String)> = hits(&format!("#[test]\nfn t() {{\n{body}\n}}\n")).into_iter().map(|h| (h.line, h.note)).collect();
            assert_eq!(found, expected, "{body}");
        }
    }

    #[test]
    fn a_taken_key_and_an_effect_that_is_not_read_are_not_reported() {
        let known = "let id = \"threeD.extrude\";\nlet params = json!({\"position\": 1});\n";
        for body in [
            "let e = new_effect(\"threeD.extrude\", &json!({\"depth\": {\"position\": 1}, \"perspective\": 1, \"cap\": false}));",
            "let e = new_effect(\"plugin.any\", &json!({\"position\": 1}));",
            "let e = new_effect(\"made.up\", &json!({\"position\": 1}));",
            "let e = new_effect(\"threeD.extrude\", &json!({KEY: 1}));",
            "let e = other::new_effect(\"threeD.extrude\");",
            "let e = Effect { params: json!({\"position\": 1}), ..solid(\"threeD.extrude\") };",
            "let mut params = json!({\"position\": 1});\nparams = json!({});\nlet e = Effect { id: \"threeD.extrude\".into(), params, visible: true };",
            // A pattern takes the values of an effect, and does not give it the ones of earlier locals.
            &format!("{known}let Effect {{ id, params, .. }} = other();"),
            &format!("{known}let Effect {{ id, params, visible }} = other();"),
            &format!("{known}match other() {{\n    Effect {{ id, params, visible }} => draw(id, params, visible),\n}}"),
        ] {
            assert_eq!(notes(body), [""; 0], "{body}");
        }
        let solid = "pub fn solid() -> Effect {\n    Effect { id: \"threeD.extrude\".into(), params: json!({\"position\": 1}), visible: true }\n}\n";
        let found = |path: &str| hits_in(path, solid, &[]).len();
        assert_eq!((found("crates/x/src/solid.rs"), found("crates/x/src/tests/solid.rs")), (0, 1), "code that ships, and the same code in a test");
    }

    #[test]
    fn a_key_that_another_effect_with_the_same_object_takes_is_not_reported() {
        let object = "json!({\"KEY\": 1})";
        for (code, what) in [
            (
                format!(
                    "let fx = |id: &str, p: &Value| Effect {{ id: id.into(), params: p.clone(), visible: true }};\nlet p = {object};\n\
                     draw(fx(\"threeD.extrude\", &p), fx(OTHER, &p));"
                ),
                "a local that two calls get",
            ),
            (
                format!("let fx = |id: &str| Effect {{ id: id.into(), params: {object}, visible: true }};\ndraw(fx(\"threeD.extrude\"), fx(OTHER));"),
                "the object of a function",
            ),
            (
                format!(
                    "for (id, n) in [(\"threeD.extrude\", 1), (OTHER, 2)] {{\n    draw(n, Effect {{ id: id.into(), params: {object}, visible: true }});\n}}"
                ),
                "the object in a loop",
            ),
            (
                format!("let p = {object};\nfor (id, n) in [(\"threeD.extrude\", 1), (OTHER, 2)] {{\n    draw(n, new_effect(id, &p));\n}}"),
                "a local that a loop uses",
            ),
        ] {
            for (key, other, count) in
                [("bend", "\"warp.arc\"", 0), ("position", "\"warp.arc\"", 1), ("position", "\"made.up\"", 0), ("position", "&name()", 0)]
            {
                let body = code.replace("KEY", key).replace("OTHER", other);
                assert_eq!(notes(&body).len(), count, "{what}: {body}");
            }
        }
    }

    #[test]
    fn a_function_of_another_file_can_build_the_effect() {
        let call = |call: &str| format!("use vectorcraft_testkit::fixtures::fx;\n#[test]\nfn t() {{\n{call}\n}}\n");
        let any = "pub fn fx(id: &str, params: Value) -> Effect {\n    Effect { id: id.into(), params, visible: true }\n}\n";
        let solid = "pub fn fx(params: &Value) -> Option<Effect> {\n    new_effect(\"threeD.extrude\", params)\n}\n";
        for (src, helper, line) in [
            (call("let e = fx(\"threeD.extrude\", json!({\"position\": 1}));"), any, 4),
            (
                call(
                    "for (id, params) in [\n(\"warp.arc\", json!({\"bend\": 1})),\n(\"threeD.extrude\", json!({\"position\": 1})),\n] {\ndraw(fx(id, params));\n}",
                ),
                any,
                6,
            ),
            (call("let params = json!({\n\"position\": 1,\n});\nlet e = fx(&params);"), solid, 5),
        ] {
            let others = [("crates/testkit/src/fixtures.rs", helper)];
            let found = hits_beside(&src, &others);
            assert_eq!(found.iter().map(|h| (h.line, h.note.as_str())).collect::<Vec<_>>(), [(line, POSITION)], "{src}");
            let listed = hits_beside(&src.replace("position", "cap"), &others);
            assert!(listed.is_empty(), "a key that the effect takes: {listed:?}");
        }
    }

    #[test]
    fn a_change_of_the_effect_or_of_its_row_counts_and_a_reason_allows_the_key() {
        let alone = "#[test]\nfn t() {\n    let e = Effect {\n        id: \"threeD.extrude\".into(),\n        params: json!({\n            \"position\": 1,\n        }),\n        \
                     visible: true,\n    };\n}\n";
        let row = "#[test]\nfn t() {\n    let rows = [\n        (\"warp.arc\", json!({\"bend\": 1})),\n        (\n            \"threeD.extrude\",\n            \
                   json!({\"position\": 1}),\n        ),\n    ];\n    for (id, params) in rows {\n        draw(Effect { id: id.into(), params, visible: true });\n    }\n}\n";
        for (src, line, changed) in [(alone, 6, vec![3, 4, 5, 6, 7]), (row, 7, vec![3, 4, 5, 6, 7, 8, 9, 11])] {
            let found = hits(src);
            assert_eq!(found.iter().map(|h| (h.line, h.test.as_str())).collect::<Vec<_>>(), [(line, "t")], "{src}");
            let lines: Vec<usize> = (1..=13).filter(|&line| touches(&found[0], Some(&[line].into()))).collect();
            assert_eq!(lines, changed, "{src}");
            let key = src.lines().nth(line - 1).unwrap();
            let allowed = src.replace(key, &format!("    // test-lint: allow unlisted-param the key changes nothing\n{key}"));
            assert_eq!(hits(&allowed).len(), 0, "{allowed}");
        }
    }
}
