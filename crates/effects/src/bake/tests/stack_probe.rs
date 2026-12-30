use super::*;
use craft_geom::Affine;

fn wrapped(shape: &str, id: u64, n: Node) -> Node {
    if shape == "envelopes" && id.is_multiple_of(8) {
        let mut e = envelope(n, false);
        e.id = NodeId(id);
        return e;
    }
    if shape == "masks" && id.is_multiple_of(2) {
        let mut p = Node::path(NodeId(id), shapes::rectangle(Rect::new(0.0, 0.0, 10.0, 10.0)), Appearance::default());
        p.extras_mut().mask = Some(Box::new(vectorcraft_doc::OpacityMask::new(n, true)));
        return p;
    }
    let mut members = vec![Arc::new(n)];
    if shape == "clips" {
        let mut clip = Node::path(NodeId(id + 500), shapes::rectangle(Rect::new(0.0, 0.0, 10.0, 10.0)), Appearance::default());
        clip.set_clipping_path(true);
        members.insert(0, Arc::new(clip));
    }
    let mut g = Node::group(NodeId(id), members);
    match shape {
        "clips" => g.set_clips(true),
        "moved" => g.appearance.effects.push(fx("distort.transform", json!({"moveH": 1}))),
        "roughened" => g.appearance.effects.push(fx("distort.roughen", json!({"size": 1.0}))),
        "united" => g.appearance.effects.push(fx("pathfinder.add", json!({}))),
        "adjusted" => g.appearance.effects.push(fx("adjust.hueSaturation", json!({"hue": 20}))),
        _ => {}
    }
    g
}

fn chain(shape: &str, levels: usize) -> Document {
    let mut d = doc_with(instance(900, "S1", Affine::IDENTITY));
    // The instances of the "instances" shape nest at every fourth level.
    let each = if shape == "instances" { 4 } else { levels / 4 };
    let symbols = (levels / each) as u64;
    for i in 1..=symbols {
        let base = 1000 * i;
        let mut n = instance(base + 100, &format!("S{}", i + 1), Affine::IDENTITY);
        for g in 0..each as u64 - 2 {
            n = wrapped(shape, base + g, n);
        }
        add_symbol(&mut d, &format!("S{i}"), n);
    }
    add_symbol(&mut d, &format!("S{}", symbols + 1), gradient_copies(900_100));
    d
}

#[test]
fn probe() {
    if let Ok(kb) = std::env::var("PROBE_KB") {
        let levels: usize = std::env::var("PROBE_LEVELS").unwrap().parse().unwrap();
        let d = chain(&std::env::var("PROBE_SHAPE").unwrap(), levels);
        let kb: usize = kb.parse().unwrap();
        let out = std::thread::scope(|s| {
            let bake = || bake_document_placing_symbols(&d, true, ALL);
            let noted = std::env::var("PROBE_SHAPE").unwrap() == "noted";
            let run = move || if noted { vectorcraft_doc::stroke_geometry::with_baked_lobe_fallbacks(bake) } else { bake() };
            std::thread::Builder::new().stack_size(kb << 10).spawn_scoped(s, run).unwrap().join().unwrap()
        });
        println!("CHANGED {} OBJECTS {}", out.is_some(), out.as_ref().map_or(0, |o| o.layers.iter().map(|l| l.count_with_masks()).sum::<usize>()));
        std::mem::forget(out);
        std::mem::forget(d);
        return;
    }
    println!("node {} kind {} option {}", size_of::<Node>(), size_of::<NodeKind>(), size_of::<Option<Node>>());
    let exe = std::env::current_exe().unwrap();
    for shape in ["groups", "instances", "clips", "moved", "adjusted", "masks", "envelopes", "roughened", "united", "noted"] {
        for levels in [64usize, 124] {
            let (mut bad, mut good) = (16usize, 16384usize);
            let mut said = String::new();
            while good - bad > 16 {
                let mid = usize::midpoint(good, bad);
                let out = std::process::Command::new(&exe)
                    .args(["--exact", "bake::tests::stack_probe::probe", "--nocapture"])
                    .env("PROBE_KB", mid.to_string())
                    .env("PROBE_LEVELS", levels.to_string())
                    .env("PROBE_SHAPE", shape)
                    .output()
                    .unwrap();
                if out.status.success() {
                    good = mid;
                    said = String::from_utf8_lossy(&out.stdout).lines().find(|l| l.contains("CHANGED")).unwrap_or_default().to_string();
                } else {
                    bad = mid;
                }
            }
            println!("PROBE {shape} {levels}: {good} KB {said}");
        }
    }
}
