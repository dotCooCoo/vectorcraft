"""Tests the vectorcraft-cli program on any system.

Usage: cli.py CLI OUTPUT-FOLDER SOURCE-TREE [EXPECTED-VERSION]

SOURCE-TREE holds the repository's examples folder and the plug-in fixture.

It draws one document with commands, checks numbers of it, exports it to each format that the program
says it writes, opens each file again and compares the content with the original document. The files stay
in the output folder, so that the runs of two systems can be compared with compare.py.
"""

import json
import os
import re
import subprocess
import sys
import time

from checks import Checks, color_at, compare_png, near, read_png, write_png

cli, out, source_tree = sys.argv[1], os.path.abspath(sys.argv[2]), os.path.abspath(sys.argv[3])
expected = sys.argv[4] if len(sys.argv) > 4 else None
os.makedirs(out, exist_ok=True)
c = Checks("cli", out)
TEXT = "FreeBSD package äöü 15.1"
VECTOR = {"vectorcraft", "svg", "svgz", "pdf", "ai", "template", "eps", "emf", "wmf", "cmx", "pict", "dxf", "dwg", "hpgl"}
RASTER = {"png", "jpg", "gif", "webp", "tiff", "bmp", "tga", "jxl", "psd", "png8"}


def run(*args, check=True, timeout=600):
    done = subprocess.run([cli, *args], capture_output=True, text=True, timeout=timeout, stdin=subprocess.DEVNULL)
    if check and done.returncode:
        raise RuntimeError(f"{' '.join(args)[:200]} ended with {done.returncode}: {done.stderr.strip()[:500]}")
    return done


def commands(steps, *more):
    """Runs command steps in one session and returns the result of each."""
    path = os.path.join(out, "steps.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump([{"command": name, "params": params} for name, params in steps], file)
    lines = [json.loads(line) for line in run("run", *more, "--commands", path).stdout.splitlines()]
    return [line.get("result") for line in lines if line["step"] == "cmd"]


def nodes(document):
    found = []

    def walk(items):
        for item in items:
            found.append(item)
            walk(item.get("children") or [])

    walk(document["layers"])
    return found


def box(node):
    b = node["bounds"]
    return [round(b[k], 2) for k in ("x", "y", "width", "height")]


def version():
    text = run("--version").stdout.strip()
    return (text == f"vectorcraft-cli {expected}" if expected else bool(re.fullmatch(r"vectorcraft-cli \d+\.\d+\.\d+\S*", text))), text


c.attempt("--version", version)
c.attempt("--help names the subcommands", lambda: (all(w in run("--help").stdout for w in ("convert", "run", "info", "thumbnail", "mcp")), "convert, run, info, thumbnail and mcp"))
c.attempt("commands prints the catalog", lambda: ((n := len(json.loads(run("commands").stdout))) > 1000, f"{n} commands"))
c.attempt("an unknown subcommand is an error", lambda: ((r := run("nonsense", check=False)).returncode != 0, f"status {r.returncode}: {r.stderr.splitlines()[0]}"))
c.attempt("a missing file is an error", lambda: ((r := run("info", "/nonexistent.svg", check=False)).returncode != 0, f"status {r.returncode}: {r.stderr.strip()[:160]}"))

# The picture placed in the document: four quarters, so that a flipped or channel-swapped picture shows.
picture = os.path.join(out, "quarters.png")
write_png(picture, 64, 64, lambda x, y: ((220, 40, 40) if x < 32 else (40, 180, 60)) if y < 32 else ((40, 60, 220) if x < 32 else (240, 220, 40)))
steps = [
    ("shape.rectangle", {"x": 50, "y": 50, "width": 200, "height": 100}),
    ("paint.setFill", {"color": "#e03020"}),
    ("paint.setStroke", {"none": True}),
    ("shape.ellipse", {"x": 320, "y": 50, "width": 220, "height": 100}),
    ("paint.setFill", {"gradient": {"kind": "linear", "stops": [{"offset": 0, "color": "#1040c0"}, {"offset": 1, "color": "#f0e020"}]}}),
    ("shape.rectangle", {"x": 50, "y": 190, "width": 140, "height": 120}),
    ("paint.setFill", {"gradient": {"kind": "radial", "stops": [{"offset": 0, "color": "#ffffff"}, {"offset": 1, "color": "#208040"}]}}),
    ("shape.star", {"cx": 300, "cy": 250, "radius1": 60, "radius2": 30, "points": 5}),
    ("paint.setFill", {"color": "#f0a000"}),
    ("effect.apply", {"effect": "stylize.dropShadow", "params": {"x": 8, "y": 8, "blur": 4, "opacity": 60}}),
    # Unite: two rectangles that overlap make one shape of 8 anchors.
    ("shape.rectangle", {"x": 400, "y": 190, "width": 80, "height": 80}),
    ("shape.rectangle", {"x": 440, "y": 230, "width": 80, "height": 80}),
    ("object.pathfinder.unite", {"ids": ["$10.id", "$11.id"]}),
    ("paint.setFill", {"color": "#7030a0"}),
    # Minus Front: a ring is left of a square.
    ("shape.rectangle", {"x": 50, "y": 350, "width": 100, "height": 100}),
    ("shape.ellipse", {"x": 70, "y": 370, "width": 60, "height": 60}),
    ("object.pathfinder.minusFront", {"ids": ["$14.id", "$15.id"]}),
    ("paint.setFill", {"color": "#0090b0"}),
    ("path.create", {"anchors": [{"x": 200, "y": 440, "out": [230, 340]}, {"x": 300, "y": 400, "in": [270, 460], "out": [330, 340]}, {"x": 380, "y": 440, "in": [360, 350]}]}),
    ("paint.setFill", {"none": True}),
    ("paint.setStroke", {"color": "#202020"}),
    ("stroke.set", {"weight": 6}),
    ("text.create", {"x": 50, "y": 520, "text": TEXT, "size": 36, "font": "Liberation Sans", "color": "#102060"}),
    ("file.place", {"path": picture, "link": False, "rect": [420, 350, 96, 96]}),
    ("shape.ellipse", {"x": 50, "y": 570, "width": 120, "height": 120}),
    ("paint.setFill", {"color": "#c02080"}),
    ("effect.apply", {"effect": "distort.roughen", "params": {"size": 4, "detail": 8, "seed": 3}}),
    ("shape.rectangle", {"x": 230, "y": 570, "width": 120, "height": 120}),
    ("paint.setFill", {"color": "#2060ff"}),
    ("effect.apply", {"effect": "blur.gaussian", "params": {"radius": 8}}),
    ("shape.rectangle", {"x": 400, "y": 570, "width": 120, "height": 120}),
    ("paint.setFill", {"color": "#00a040"}),
    ("shape.ellipse", {"x": 430, "y": 600, "width": 120, "height": 120}),
    ("paint.setFill", {"color": "#ff2020"}),
    ("object.setProps", {"opacity": 50}),
    ("document.inspect", {}),
]


master = os.path.join(out, "master.vectorcraft")
rendered = os.path.join(out, "master.png")
state = {}


def draw():
    # The ids that the two Pathfinder steps need come from a first run of the steps before them.
    plain, results = [], []
    for name, params in steps:
        if name.startswith("object.pathfinder"):
            results = commands(plain)
            index = [int(i[1:].split(".")[0]) for i in params["ids"]]
            params = {"ids": [results[i]["id"] for i in index]}
        plain.append((name, params))
    path = os.path.join(out, "master-steps.json")
    with open(path, "w", encoding="utf-8") as file:
        json.dump([{"command": n, "params": p} for n, p in plain], file, ensure_ascii=False, indent=1)
    lines = [json.loads(x) for x in run("run", "--commands", path, "--export", master, "--export", rendered, "--scale", "1", "--background", "white").stdout.splitlines()]
    state["document"] = [x for x in lines if x["step"] == "cmd"][-1]["result"]
    state["warnings"] = [x["result"].get("warnings") for x in lines if x["step"] == "export"]
    return os.path.getsize(master) > 1000, f"{len(plain)} steps, {state['document']['objects']} objects, {os.path.getsize(master)} bytes, warnings {state['warnings']}"


if not c.attempt("draw a document: shapes, gradients, effects, Pathfinder, text and a picture", draw):
    c.note("every other check needs this document")
    c.finish()
original = nodes(state["document"]) if "document" in state else []


def node_with(fill, items=None):
    found = [n for n in (original if items is None else items) if str(n.get("fill", "")).lower() == fill]
    if not found:
        raise LookupError(f"no object with the fill {fill}")
    return found[0]


c.attempt("the rectangle has its size", lambda: (box(n := node_with("#e03020")) == [50, 50, 200, 100], box(n)))
c.attempt("Pathfinder Unite", lambda: (box(n := node_with("#7030a0")) == [400, 190, 120, 120] and n.get("anchors") == 8, f"{box(n)}, {n.get('anchors')} anchors"))
c.attempt("Pathfinder Minus Front", lambda: (box(n := node_with("#0090b0")) == [50, 350, 100, 100], f"{n['kind']} {box(n)}"))


def pixels():
    image = read_png(rendered)
    wanted = {"rectangle": (150, 100, (224, 48, 32)), "ring": (55, 400, (0, 144, 176)), "hole of the ring": (100, 400, (255, 255, 255)), "united shape": (460, 250, (112, 48, 160)),
              "picture, top left": (440, 370, (220, 40, 40)), "picture, top right": (500, 370, (40, 180, 60)), "picture, bottom left": (440, 430, (40, 60, 220)),
              "ellipse at 50% over green": (470, 640, (128, 96, 48)), "paper": (600, 780, (255, 255, 255))}
    got = {name: color_at(image, x, y) for name, (x, y, _) in wanted.items()}
    wrong = {name: got[name] for name, (_, _, color) in wanted.items() if not near(got[name], color, 3)}
    left, right = color_at(image, 330, 100), color_at(image, 530, 100)
    if not (left[2] > 150 and left[0] < 60 and right[0] > 200 and right[2] < 80):
        wrong["linear gradient"] = (left, right)
    blurred = color_at(image, 229, 630)
    if not 60 < blurred[0] < 220:
        wrong["edge of the blurred square"] = blurred
    shadow = color_at(image, 317, 291)
    dark = sum(1 for y in range(490, 530) for x in range(50, 480) if color_at(image, x, y)[0] < 100)
    if dark < 1500:
        wrong["text"] = dark
    return not wrong, f"wrong: {wrong}" if wrong else f"{len(got) + 2} places have their colors, {dark} dark pixels in the text line, near the shadow {shadow}, {image[0]}x{image[1]}"


c.attempt("the rendered picture has the drawn colors", pixels)

formats = []


def list_formats():
    formats.extend(commands([("document.formats", {})])[0]["formats"])
    with open(os.path.join(out, "formats.json"), "w", encoding="utf-8") as file:
        json.dump(formats, file, indent=1)
    return len(formats) > 20, "writes " + ", ".join(f["id"] for f in formats if f["write"]) + "; reads " + ", ".join(f["id"] for f in formats if f["read"])


c.attempt("document.formats lists the formats", list_formats)


def export(kind, extension):
    """Exports the document as `kind`, opens it again and compares what came back."""
    path = os.path.join(out, f"export-{kind}.{extension}")
    done = run("run", "--in", master, "--cmd", "document.export", "--params", json.dumps({"path": path, "format": kind, "background": "white", "scale": 1} if kind in RASTER else {"path": path, "format": kind}))
    warnings = json.loads(done.stdout.splitlines()[-1])["result"].get("warnings")
    size = os.path.getsize(path)
    if kind == "txt":
        text = open(path, encoding="utf-8").read()
        return TEXT in text, f"{size} bytes: {text.strip()!r}"
    again = os.path.join(out, f"again-{kind}.png")
    lines = [json.loads(x) for x in run("run", "--in", path, "--cmd", "document.inspect", "--export", again, "--scale", "1", "--background", "white").stdout.splitlines()]
    document = lines[1]["result"]
    board = document["artboards"][0]
    items = nodes(document)
    summary = f"{size} bytes, artboard {board['width']:.2f}x{board['height']:.2f}, {len(items)} nodes"
    problems = []
    if kind in RASTER:
        if [round(board["width"]), round(board["height"])] != [612, 792]:
            problems.append("the page is not 612x792")
    elif kind in {"vectorcraft", "template", "svg", "svgz", "pdf", "ai"}:
        if [round(board["width"]), round(board["height"])] != [612, 792]:
            problems.append("the page is not 612x792")
        for fill in ("#e03020", "#7030a0", "#0090b0"):
            want, got = box(node_with(fill)), box(node_with(fill, items))
            if any(abs(a - b) > 0.1 for a, b in zip(want, got)):
                problems.append(f"{fill} came back as {got}, not {want}")
        summary += ", 3 shapes at their places"
        text = " ".join(str(n.get("text") or n.get("name") or "") for n in items)
        if TEXT not in text:
            # The tree shortens names, so ask the program for the text itself.
            back = os.path.join(out, f"again-{kind}.txt")
            run("convert", path, back)
            text = open(back, encoding="utf-8").read()
        if TEXT not in text:
            problems.append(f"the text came back as {text.strip()[:80]!r}")
        else:
            summary += ", text kept"
    else:
        reds = [n for n in items if str(n.get("fill", "")).lower() == "#e03020" or str(n.get("stroke", "")).lower() == "#e03020"]
        if not reds and kind != "hpgl":
            problems.append("no red shape came back")
        for n in reds[:1]:
            ratio = n["bounds"]["width"] / n["bounds"]["height"]
            summary += f", red shape {box(n)}"
            if kind != "hpgl" and abs(ratio - 2) > 0.02:
                problems.append(f"the red shape's sides are {ratio:.3f} to 1, not 2 to 1")
        if len(items) < 8:
            problems.append(f"only {len(items)} nodes came back")
    if [round(board["width"]), round(board["height"])] == [612, 792]:
        try:
            difference = compare_png(rendered, again)
            state.setdefault("differences", {})[kind] = difference
            summary += f", mean difference {difference['mean']} of 255, {100 * difference['over16'] / difference['pixels']:.2f}% of the pixels by more than 16"
            # A picture is drawn again with smoothing, so it differs a little on every system. EMF, WMF, CMX and PICT
            # have no blur, transparency or gradient of this kind: compare.py compares them with another system.
            limit = {"vectorcraft": 0.0, "template": 0.0, "svg": 0.0, "svgz": 0.0, "pdf": 0.5, "ai": 0.5, "eps": 0.5, "emf": None, "wmf": None, "cmx": None, "pict": None}.get(kind, 3.0)
            if limit is not None and difference["mean"] > limit:
                problems.append(f"the mean difference is above {limit}")
            if kind == "png":
                written = compare_png(rendered, path)
                summary += f", the file itself differs in {written['changed']} pixels from the first render"
                if written["changed"]:
                    problems.append("the PNG file is not the picture rendered before")
        except ValueError as error:
            problems.append(str(error))
    state.setdefault("exports", {})[kind] = {"size": size, "nodes": len(items), "artboard": board, "warnings": warnings, "objects": [{k: n.get(k) for k in ("kind", "name", "bounds", "fill", "stroke", "strokeWidth", "anchors")} for n in items]}
    return not problems, summary + (f"; {len(warnings)} notes on export" if warnings else "") + (f"; PROBLEM: {'; '.join(problems)}" if problems else "")


for f in formats:
    if f["write"] and not f.get("plugin"):
        c.attempt(f"export to {f['id']} and open it again", lambda f=f: export(f["id"], f["extensions"][0]))


def ait():
    path = os.path.join(out, "export-template.ait")
    run("convert", master, path)
    lines = [json.loads(x) for x in run("run", "--in", path, "--cmd", "document.inspect").stdout.splitlines()]
    n = node_with("#e03020", nodes(lines[1]["result"]))
    return box(n) == [50, 50, 200, 100], f"{os.path.getsize(path)} bytes, red rectangle {box(n)}"


c.attempt("convert to an .ait template and open it again", ait)


def dwg_worker():
    entry = next((f for f in formats if f["id"] == "dwg"), None)
    if entry is None:
        return True, "this build lists no DWG format"
    return bool(entry["read"]) == bool(entry["write"]), f"read {entry['read']}, write {entry['write']}"


c.attempt("DWG is offered for reading and writing alike", dwg_worker)


def info():
    data = json.loads(run("info", master).stdout)
    fonts = [(f["family"], f["status"]) for f in data["fonts"]]
    return data["artboards"][0]["rect"] == [0, 0, 612, 792] and ("Liberation Sans", "exact") in fonts, f"artboards {data['artboards']}, kinds {data['kinds']}, fonts {fonts}"


c.attempt("info gives the page, objects and fonts", info)


def thumbnail():
    path = os.path.join(out, "thumbnail.png")
    run("thumbnail", "--size", "256", master, path)
    width, height, _ = read_png(path)
    return max(width, height) == 256, f"{width}x{height}"


c.attempt("thumbnail", thumbnail)


def printing():
    pdf, ps = os.path.join(out, "print.pdf"), os.path.join(out, "print.ps")
    commands([("file.print", {"path": pdf}), ("file.print", {"path": ps})], "--in", master)
    first, second = open(pdf, "rb").read(), open(ps, "rb").read()
    again = [json.loads(x) for x in run("run", "--in", pdf, "--cmd", "document.inspect").stdout.splitlines()][1]["result"]
    red = [box(n) for n in nodes(again) if str(n.get("fill", "")).lower() == "#e03020"]
    pages = re.search(rb"%%Pages: (\d+)", second)
    return first.startswith(b"%PDF-") and second.startswith(b"%!PS-Adobe") and bool(red) and pages and pages.group(1) == b"1", f"PDF {len(first)} bytes with the red shape {red[:1]}, PostScript {len(second)} bytes with {pages and pages.group(1).decode()} page"


c.attempt("print to a PDF and a PostScript file", printing)


def script():
    result = commands([("script.run", {"source": "var d = app.activeDocument; $.writeln('objects ' + d.pageItems.length);"}), ("script.console", {})], "--in", master)
    text = json.dumps(result[1], ensure_ascii=False)
    found = re.search(r"objects (\d+)", text)
    return bool(found) and int(found.group(1)) > 8, found.group(0) if found else text[:300]


c.attempt("run a script", script)


def wasm_plugin():
    name = "org.vectorcraft.example.desaturate"
    red = node_with("#e03020")["id"]
    steps = [("plugin.install", {"path": plugin, "grant": ["doc.read", "doc.write", "state"]}), ("select.set", {"ids": [red]}), ("plugin.run", {"id": name}), ("document.node", {"id": red, "summary": True}), ("plugin.list", {})]
    result = commands(steps, "--in", master, "--allow-plugin-grants")
    fill = result[3].get("fill", "")
    channels = [int(fill[i : i + 2], 16) for i in (1, 3, 5)]
    listed = [p["id"] for p in result[4]["plugins"]]
    return max(channels) - min(channels) <= 1 and name in listed, f"the red fill #e03020 became {fill}, installed {listed}"


def remove_plugin():
    name = "org.vectorcraft.example.desaturate"
    steps = [("plugin.install", {"path": plugin, "grant": ["doc.read", "doc.write", "state"]}), ("plugin.remove", {"id": name}), ("plugin.list", {})]
    left = [p["id"] for p in commands(steps, "--allow-plugin-grants")[2]["plugins"]]
    return name not in left, f"after removal {left}"


plugin = os.path.join(source_tree, "crates/plugins/tests/fixtures/desaturate.wasm")
c.attempt("install and run a WebAssembly plug-in", wasm_plugin)
c.attempt("remove the plug-in", remove_plugin)


def mcp():
    lines = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "app-test", "version": "1"}}},
             {"jsonrpc": "2.0", "method": "notifications/initialized"},
             {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
             {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "draw_shape", "arguments": {"shape": "rectangle", "x": 10, "y": 20, "width": 30, "height": 40}}}]
    done = subprocess.run([cli, "mcp", "--headless"], input="".join(json.dumps(x) + "\n" for x in lines), capture_output=True, text=True, timeout=120)
    replies = {r.get("id"): r for r in map(json.loads, done.stdout.splitlines()) if "id" in r}
    tools = len(replies[2]["result"]["tools"])
    return tools > 10 and not replies[3]["result"].get("isError"), f"{tools} tools, draw_shape: {json.dumps(replies[3]['result'])[:160]}"


c.attempt("the MCP server answers on standard input", mcp)


def bench():
    text = run("bench", master, "--iters", "3").stdout
    return bool(re.search(r"\d", text)), " ".join(text.split())[:300]


c.attempt("bench renders", bench)

for name in ("dusk-poster.vectorcraft", "dusk-poster.svg", "feature-sheet.vectorcraft", "still-life.vectorcraft", "ribbons.vectorcraft"):
    source = os.path.join(source_tree, "examples", name)

    def example(source=source, name=name):
        started = time.time()
        path = os.path.join(out, f"example-{name}.png")
        result = json.loads(run("convert", source, path, "--width", "600", "--background", "white").stdout)
        width, height, rows = read_png(path)
        colors = len({row[x : x + 3] for row in rows[::7] for x in range(0, len(row), 21)})
        return width == 600 and colors > 20, f"{width}x{height}, {colors} sampled colors, {time.time() - started:.1f} s, warnings {result.get('warnings')}"

    c.attempt(f"render the example {name}", example)

with open(os.path.join(out, "state.json"), "w", encoding="utf-8") as file:
    json.dump(state, file, indent=1, ensure_ascii=False)
c.finish()
