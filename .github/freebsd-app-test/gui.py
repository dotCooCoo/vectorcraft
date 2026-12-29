"""Drives the VectorCraft window on an X server through its control port and with real X11 input.

Usage: gui.py GROUP APP CLI OUTPUT-FOLDER SOURCE-TREE

GROUP is start, window, desktop, dialog-none, dialog-zenity, dialog-portal or stability. DISPLAY names a running X server
with a window manager. xdotool, xclip, scrot and xwininfo have to be on PATH.
"""

import glob
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import time
import xml.dom.minidom

from checks import Checks, compare_png, read_png, write_png

group, app_path, cli = sys.argv[1:4]
out, source_tree = os.path.abspath(sys.argv[4]), os.path.abspath(sys.argv[5])
os.makedirs(out, exist_ok=True)
c = Checks(group, out)
config = os.path.expanduser("~/.config/vectorcraft")
TOKEN = "5a" * 32
PORT = 7979
# GitHub has no FreeBSD machine with an ARM processor, so that VM is always an emulated one.
EMULATED = os.uname().sysname == "FreeBSD" and os.uname().machine == "arm64"
# That VM draws about one picture a second, so every pause and every limit is longer there.
SLOWER = 8 if EMULATED else 1
short_sleep = time.sleep
time.sleep = lambda seconds: short_sleep(seconds * SLOWER)


def sh(*args, **more):
    return subprocess.run(args, capture_output=True, text=True, timeout=more.pop("timeout", 60), **more)


class App:
    def __init__(self, *files, env=None, name="app"):
        self.log = os.path.join(out, f"{name}.stdout.log")
        full = dict(os.environ, VECTORCRAFT_CONTROL_TOKEN=TOKEN, RUST_BACKTRACE="1", LIBGL_ALWAYS_SOFTWARE="1")
        full.update(env or {})
        started = time.time()
        with open(self.log, "ab") as log:
            self.process = subprocess.Popen([app_path, "--control", str(PORT), *files], stdout=log, stderr=log, stdin=subprocess.DEVNULL, env=full)
        self.socket = None
        while time.time() - started < 120:
            if self.process.poll() is not None:
                raise RuntimeError(f"the app ended with {self.process.returncode} at its start: {open(self.log, errors='replace').read()[-600:]}")
            try:
                self.connect()
                self.inspect()
                break
            except (OSError, RuntimeError):
                time.sleep(0.5)
        else:
            raise RuntimeError("the control port did not answer in 120 seconds")
        self.window = None
        while self.window is None and time.time() - started < 150:
            found = sh("xdotool", "search", "--onlyvisible", "--class", "vectorcraft").stdout.split()
            sizes = [(self.geometry(w), w) for w in found]
            self.window = next((w for g, w in sizes if g["WIDTH"] > 400), None)
            time.sleep(0.3)
        self.started = time.time() - started

    def connect(self):
        self.socket = socket.create_connection(("127.0.0.1", PORT), timeout=5)
        self.socket.settimeout(90)
        self.reader = self.socket.makefile("r", encoding="utf-8")
        self.call("auth", token=TOKEN)

    def call(self, method, **params):
        end = time.time() + 180
        while True:
            try:
                return self.ask(method, **params)
            except RuntimeError as error:
                # An emulated processor can need more than the two seconds in which a frame has to take a request.
                if not EMULATED or "safe to re-send" not in str(error) or time.time() > end:
                    raise
                c.note(f"{method} is sent again: no frame in 2 seconds")

    def ask(self, method, **params):
        line = json.dumps({"id": 1, "method": method, "params": params}) + "\n"
        for attempt in (0, 1):
            try:
                self.socket.sendall(line.encode())
                text = self.reader.readline()
                if text:
                    break
                raise OSError("the app closed the connection")
            except OSError:
                # The app closes a connection that was quiet for 30 seconds.
                if attempt or method == "auth" or self.process.poll() is not None:
                    raise
                self.connect()
        reply = json.loads(text)
        if not reply.get("ok"):
            raise RuntimeError(f"{method} {json.dumps(params, ensure_ascii=False)[:160]}: {reply.get('error')}")
        return reply.get("result")

    def run(self, command, **params):
        return self.call("engine.execute", command=command, params=params)

    def inspect(self):
        return self.call("ui.inspect")

    def geometry(self, window=None):
        # xwininfo, because some versions of xdotool add the window manager's frame to the position.
        text = sh("xwininfo", "-id", window or self.window).stdout
        names = (("X", "Absolute upper-left X"), ("Y", "Absolute upper-left Y"), ("WIDTH", "Width"), ("HEIGHT", "Height"))
        return {k: int(found.group(1)) if (found := re.search(rf"{name}:\s+(-?\d+)", text)) else 0 for k, name in names}

    def open_dialog(self, command):
        """Opens the dialog of a menu item. The two transform items run their command unless a menu asks for the dialog."""
        if command in ("object.move", "object.rotate"):
            self.call("ui.menu.invoke", command="ui.menuDialog", params={"command": command})
        else:
            self.call("ui.menu.invoke", command=command)

    def nodes(self):
        found = []

        def walk(items):
            for item in items:
                if item["kind"] != "Layer":
                    found.append(item)
                walk(item.get("children") or [])

        walk(self.call("document.inspect")["layers"])
        return found

    def tool(self, name):
        self.call("ui.tool.select", tool=name)

    def drag(self, *points, **mods):
        """Presses at the first document point, drags through the others and releases at the last one."""
        steps = []
        for (x0, y0), (x1, y1) in zip(points, points[1:]):
            steps += [(x0 + (x1 - x0) * i / 6, y0 + (y1 - y0) * i / 6) for i in range(1, 7)]
        x, y = points[0]
        events = [("move", x, y), ("down", x, y)] + [("drag", *p) for p in steps] + [("up", *points[-1])]
        return self.call("ui.pointer", events=[{"kind": k, "x": x, "y": y, "space": "doc", "mods": mods} for k, x, y in events])

    def click(self, x, y):
        return self.call("ui.pointer", events=[{"kind": k, "x": x, "y": y, "space": "doc"} for k in ("move", "down", "up")])

    def key(self, key, **mods):
        self.call("ui.key", key=key, **mods)
        time.sleep(0.15)

    def screen(self, x, y):
        """The X11 screen position of a document point."""
        state = self.inspect()
        view, rect, g = state["view"], state["canvasRect"], self.geometry()
        center = view["center"]
        cx, cy = (center["x"], center["y"]) if isinstance(center, dict) else center
        scale = g["WIDTH"] / state["window"][0]
        px = rect[0] + rect[2] / 2 + (x - cx) * view["zoom"]
        py = rect[1] + rect[3] / 2 + (y - cy) * view["zoom"]
        return round(g["X"] + px * scale), round(g["Y"] + py * scale)

    def shot(self, name):
        """A picture of the whole X screen and one the app takes of its window."""
        time.sleep(0.6)
        path = os.path.join(out, f"{name}.png")
        sh("scrot", "-o", path)
        try:
            self.call("ui.screenshot", path=os.path.join(out, f"{name}.app.png"), focus=False)
        except RuntimeError as error:
            c.note(f"no picture {name} from the app: {error}")
        return path

    def rss(self):
        return int(sh("ps", "-o", "rss=", "-p", str(self.process.pid)).stdout.strip() or 0)

    def cpu(self):
        """The processor time used so far, in seconds."""
        parts = re.split(r"[:]", sh("ps", "-o", "time=", "-p", str(self.process.pid)).stdout.strip())
        return sum(float(p.replace(",", ".")) * 60**i for i, p in enumerate(reversed(parts)))

    def alive(self):
        return self.process.poll() is None

    def dialogs(self):
        state = self.inspect()
        found = [d.get("key") for d in state.get("dialogs") or []]
        if state["ui"].get("dialog"):
            found.append(state["ui"]["dialog"].get("kind"))
        return found

    def wait(self, what, seconds=15):
        end = time.time() + seconds * SLOWER
        while time.time() < end:
            value = what()
            if value:
                return value
            short_sleep(0.25)
        return None

    def dont_save(self):
        self.call("ui.dialog.set", field="choice", value="dontSave")
        self.call("ui.dialog.confirm")
        time.sleep(0.4)

    def close_documents(self):
        while self.inspect()["documents"]:
            before = len(self.inspect()["documents"])
            self.run("file.close")
            time.sleep(0.4)
            if self.dialogs():
                self.dont_save()
            if len(self.inspect()["documents"]) >= before:
                raise RuntimeError(f"the document did not close, dialogs {self.inspect()['dialogs']}")

    def quit(self):
        """Quits with the app's own command. Returns the exit status."""
        try:
            self.call("app.quit")
        except (OSError, RuntimeError) as error:
            c.note(f"quit: {error}")
        try:
            return self.process.wait(30 * SLOWER)
        except subprocess.TimeoutExpired:
            self.process.send_signal(signal.SIGKILL)
            self.process.wait()
            return "still running after 30 seconds"


def box(node):
    return [round(node["bounds"][k], 1) for k in ("x", "y", "width", "height")]


def close_to(one, two, slack=1.5):
    return len(one) == len(two) and all(abs(a - b) <= slack for a, b in zip(one, two))


def xdo(*args):
    done = sh("xdotool", *[str(a) for a in args])
    if done.returncode:
        raise RuntimeError(f"xdotool {args}: {done.stderr}")
    time.sleep(0.2)


def x_drag(app, points):
    x, y = app.screen(*points[0])
    xdo("mousemove", x, y)
    xdo("mousedown", 1)
    for point in points[1:]:
        x1, y1 = app.screen(*point)
        for i in range(1, 9):
            sh("xdotool", "mousemove", str(round(x + (x1 - x) * i / 8)), str(round(y + (y1 - y) * i / 8)))
            time.sleep(0.03)
        x, y = x1, y1
    xdo("mouseup", 1)
    time.sleep(0.4)


# Lines that a check causes on purpose, by group. They are counted in the evidence.
CAUSED = {
    # No bus, no portal or no zenity: the app tries each of them and logs what is missing.
    "dialog-none": r"rfd::backend::xdg_desktop_portal.*(Failed to connect to session bus|with zenity: No such file or directory)",
    "dialog-zenity": r"rfd::backend::xdg_desktop_portal::portal.*(Failed to connect to session bus|org\.freedesktop\.portal\.Desktop was not provided)",
    # The clipboard is asked for text while xclip offers only a picture.
    "desktop": r"egui_winit::clipboard: arboard paste(-image)? error: .*incorrect type received",
}


def logs():
    """The error lines of the app's log and the crash logs."""
    errors, crashes = [], []
    # Every start's own output, because the app keeps only the logs of its last three starts.
    for path in glob.glob(os.path.join(out, "*.stdout.log")):
        errors += [line for line in open(path, encoding="utf-8", errors="replace").read().splitlines() if " ERROR " in line]
    for path in glob.glob(os.path.join(config, "logs", "*")):
        name = os.path.basename(path)
        shutil.copy(path, os.path.join(out, "applog-" + name))
        text = open(path, encoding="utf-8", errors="replace").read()
        # crash-reported.txt holds the day and the size of the crash log that was reported last. 0 is none.
        if name.startswith("crash") and not (name == "crash-reported.txt" and re.fullmatch(r"\d+ 0\s*", text)):
            crashes.append((name, text[:400]))
        errors += [line for line in text.splitlines() if " ERROR " in line]
    return list(dict.fromkeys(errors)), crashes


def last_checks():
    errors, crashes = logs()
    c.check("no crash log", not crashes, crashes or f"files in the logs folder: {sorted(os.listdir(os.path.join(config, 'logs')))}")
    caused = [line for line in errors if group in CAUSED and re.search(CAUSED[group], line)]
    others = [line for line in errors if line not in caused]
    c.check("no error line in the log", not others, others[:4] or f"0 ERROR lines, and {len(caused)} that the test causes on purpose {sorted({line[25:200] for line in caused})}")
    warnings = sorted({re.sub(r"^\S+\s+", "", line) for path in glob.glob(os.path.join(config, "logs", "vectorcraft*.log")) for line in open(path, errors="replace") if " WARN " in line})
    for line in warnings[:25]:
        c.note("log warning: " + line.strip()[:300])


def start(name="app", *files, env=None):
    app = App(*files, env=env, name=name)
    state = app.inspect()
    c.check(f"{name}: the window opens and the control port answers", app.window is not None, f"{app.started:.1f} s, window {app.geometry()}, adapter {json.dumps(state['graphicsAdapter'])[:200]}")
    sh("xdotool", "windowactivate", "--sync", app.window)
    time.sleep(1)
    # A version older than the newest release offers the update some seconds after the start.
    if app.wait(lambda: find(app, "Later"), 12):
        app.shot(f"00-update-offer-{name}")
        x_click_on(app, "Later")
        c.check(f"{name}: a click on Later closes the update offer", app.wait(lambda: not find(app, "Later"), 10), "the app offers the newest release at its start")
    return app


def find(app, name, **more):
    """The control of the app's window with this name, or None."""
    try:
        return app.call("ui.find", name=name, **more)
    except RuntimeError:
        return None


def x_click_on(app, name, **more):
    """Clicks the middle of a control with the X server's mouse."""
    rect, g = find(app, name, **more)["rect"], app.geometry()
    scale = g["WIDTH"] / app.inspect()["window"][0]
    xdo("mousemove", round(g["X"] + (rect[0] + rect[2] / 2) * scale), round(g["Y"] + (rect[1] + rect[3] / 2) * scale))
    xdo("click", 1)
    time.sleep(0.5)


def new_document(app):
    app.run("file.new", width=612, height=792)
    app.wait(lambda: app.inspect().get("canvasRect"))
    app.run("view.fitArtboard")
    time.sleep(0.6)


def window_group():
    app = start()
    app.shot("01-start")

    def dialog_new():
        app.call("ui.menu.invoke", command="file.newDialog", params={})
        opened = app.wait(app.dialogs)
        app.shot("02-new-document-dialog")
        app.call("ui.dialog.confirm")
        made = app.wait(lambda: app.inspect()["documents"])
        return bool(opened and made), f"dialog {opened}, then documents {made}"

    c.attempt("File > New opens its dialog and makes a document", dialog_new)
    app.close_documents()
    new_document(app)
    app.run("prefs.set", key="snapToPoint", value=False) if "snapToPoint" in (app.run("prefs.get") or {}).get("prefs", {}) else None

    def shape(tool, points, want, kind):
        def body():
            before = len(app.nodes())
            app.tool(tool)
            app.drag(*points)
            time.sleep(0.2)
            items = app.nodes()
            new = max(items, key=lambda n: n["id"]) if len(items) > before else None
            return new is not None and new["kind"] in kind and (want is None or close_to(box(new), want)), f"{len(items) - before} new object, {new and new['kind']} {new and box(new)}"

        return body

    c.attempt("Rectangle tool", shape("rectangle", [(60, 60), (260, 160)], [60, 60, 200, 100], ("Rectangle", "Path")))
    c.attempt("fill the rectangle", lambda: (app.run("paint.setFill", color="#e03020") is not None and max(app.nodes(), key=lambda n: n["id"])["fill"] == "#e03020", "#e03020"))
    c.attempt("Ellipse tool", shape("ellipse", [(320, 60), (520, 160)], [320, 60, 200, 100], ("Ellipse", "Path")))
    c.attempt("fill the ellipse with a gradient", lambda: (app.run("paint.setFill", gradient={"kind": "linear", "stops": [{"offset": 0, "color": "#1040c0"}, {"offset": 1, "color": "#f0e020"}]}) is not None, "linear, two stops"))
    c.attempt("Star tool", shape("star", [(150, 260), (150, 200)], None, ("Star", "Path", "Polygon")))
    c.attempt("Polygon tool", shape("polygon", [(300, 260), (300, 200)], None, ("Polygon", "Path")))
    c.attempt("Line tool", shape("lineSegment", [(400, 200), (540, 300)], [400, 200, 140, 100], ("Path", "Line")))
    c.attempt("Pencil tool", shape("pencil", [(60, 360), (120, 320), (180, 390), (240, 330)], None, ("Path",)))
    c.attempt("Paintbrush tool", shape("paintbrush", [(300, 360), (360, 320), (420, 390), (500, 330)], None, ("Path",)))

    def pen():
        before = len(app.nodes())
        app.tool("pen")
        app.click(60, 460)
        app.drag((160, 420), (200, 420))
        app.drag((260, 480), (300, 500))
        app.key("Enter")
        items = app.nodes()
        new = max(items, key=lambda n: n["id"])
        return len(items) == before + 1 and new.get("anchors") == 3, f"{new['kind']} with {new.get('anchors')} anchors, {box(new)}"

    c.attempt("Pen tool: a click and two curved anchors", pen)
    app.shot("03-shapes")

    def typing():
        app.tool("type")
        app.click(320, 470)
        app.call("ui.text", text="Hello FreeBSD äöü")
        time.sleep(0.3)
        app.key("Escape")
        texts = [n for n in app.nodes() if "Type" in n["kind"]]
        data = json.dumps(app.run("document.node", id=texts[0]["id"]), ensure_ascii=False) if texts else ""
        return len(texts) == 1 and "Hello FreeBSD äöü" in data, f"{len(texts)} type object, name {texts and texts[0]['name']}"

    c.attempt("Type tool", typing)
    app.shot("04-text")

    def undo():
        app.tool("selection")
        app.key("A", cmd=True, shift=True)
        full = len(app.nodes())
        app.key("Z", cmd=True)
        app.key("Z", cmd=True)
        app.key("Z", cmd=True)
        less = len(app.nodes())
        for _ in range(3):
            app.key("Z", cmd=True, shift=True)
        back = len(app.nodes())
        return less < full and back == full, f"{full} objects, {less} after three Undo, {back} after three Redo"

    c.attempt("Undo and Redo keys", undo)

    def paste():
        app.tool("selection")
        app.click(160, 110)
        before = app.nodes()
        app.key("C", cmd=True)
        app.key("V", cmd=True)
        app.wait(lambda: len(app.nodes()) > len(before), 10)
        after = app.nodes()
        new = max(after, key=lambda n: n["id"])
        same = close_to(box(new)[2:], [200, 100], 0.2) and new["fill"] == "#e03020"
        app.shot("05-pasted")
        app.key("Delete")
        return len(after) == len(before) + 1 and same and len(app.nodes()) == len(before), f"{len(before)} objects, {len(after)} after Paste, the copy is {box(new)} {new['fill']}"

    c.attempt("Copy and Paste keys", paste)

    def move():
        app.tool("selection")
        app.click(20, 780)
        app.drag((160, 110), (190, 140))
        item = next(n for n in app.nodes() if n["fill"] == "#e03020")
        moved = box(item)
        app.key("Z", cmd=True)
        return close_to(moved, [90, 90, 200, 100], 4), f"{moved}, back to {box(next(n for n in app.nodes() if n['fill'] == '#e03020'))}"

    c.attempt("Selection tool moves an object", move)

    def panels():
        bad = []
        for name in ("layers", "swatches", "gradient", "stroke", "pathfinder", "align", "appearance", "symbols", "brushes", "character", "transparency"):
            app.run("window.panel", panel=name)
            time.sleep(0.4)
            docking = json.dumps(app.call("ui.docking")).lower()
            if name not in docking:
                bad.append(name)
            if name in ("layers", "appearance", "swatches"):
                app.shot(f"06-panel-{name}")
        return not bad, f"11 panels opened, missing: {bad}"

    c.attempt("panels open", panels)

    def dialogs():
        seen, bad = {}, []
        app.tool("selection")
        app.click(160, 110)
        for command in ("object.move", "object.rotate", "file.documentSetup", "file.print", "file.exportAs", "edit.preferences", "help.about", "file.exportForScreens", "type.findFont", "ui.recolorDialog"):
            try:
                app.open_dialog(command)
                found = app.wait(app.dialogs, 8)
                seen[command] = found
                app.shot(f"07-dialog-{command}")
                if not found:
                    bad.append(f"{command}: no dialog is listed")
                    continue
                app.call("ui.dialog.cancel")
                if app.wait(lambda: not app.dialogs(), 8) is None:
                    bad.append(f"{command}: did not close")
                    app.key("Escape")
            except RuntimeError as error:
                bad.append(f"{command}: {error}")
        return not bad, f"{seen}; problems {bad}"

    c.attempt("dialogs open and close", dialogs)

    def shortcuts():
        # ui.inspect does not list this dialog, so its controls are looked up by name.
        app.call("ui.menu.invoke", command="edit.keyboardShortcuts")
        opened = app.wait(lambda: find(app, "New Set…") or find(app, "New Set..."), 8)
        app.shot("07-dialog-edit.keyboardShortcuts")
        x_click_on(app, "Cancel")
        closed = app.wait(lambda: not find(app, "Cancel"), 8)
        return bool(opened and closed), f"opened {bool(opened)}, closed by a click on Cancel {bool(closed)}"

    c.attempt("the Keyboard Shortcuts dialog opens, and a click on Cancel closes it", shortcuts)

    def zoom():
        app.run("view.fitArtboard")
        time.sleep(0.6)
        one = app.inspect()["view"]
        app.run("view.setZoom", zoom=300, center=[160, 110])
        time.sleep(0.8)
        two = app.inspect()["view"]
        app.shot("08-zoom-300")
        r = app.inspect()["canvasRect"]
        app.call("ui.wheel", x=r[0] + r[2] / 2, y=r[1] + r[3] / 2, dy=2, alt=True)
        time.sleep(0.8)
        three = app.inspect()["view"]
        app.tool("hand")
        # With the X server's mouse: a point of the document moves with the Hand tool, a point of the screen does not.
        sh("xdotool", "windowactivate", "--sync", app.window)
        x_drag(app, [(150, 110), (120, 80)])
        time.sleep(0.8)
        four = app.inspect()["view"]
        app.shot("09-panned")
        app.run("view.fitArtboard")
        time.sleep(0.6)
        # The view's zoom is in pixels for a point: 300% of a point is 3 × 96 / 72.
        moved = [round(four["center"][k] - three["center"][k]) for k in ("x", "y")]
        return abs(two["zoom"] - 4) < 0.05 and three["zoom"] > two["zoom"] and moved == [30, 30], f"zoom {one['zoom']:.2f}, {two['zoom']:.2f}, wheel {three['zoom']:.2f}; center {three['center']} then {four['center']}"

    c.attempt("zoom, wheel zoom and Hand tool", zoom)

    def effect():
        app.tool("selection")
        app.click(160, 110)
        app.run("effect.apply", effect="stylize.dropShadow", params={})
        app.run("effect.apply", effect="warp.arc", params={"bend": 30})
        app.shot("10-effects")
        node = app.run("document.node", id=app.call("document.inspect")["selection"][0])
        return "dropShadow" in json.dumps(node) and "arc" in json.dumps(node), "drop shadow and arc warp on the rectangle"

    c.attempt("live effects in the window", effect)

    saved = os.path.join(out, "window.vectorcraft")
    state = {}

    def save():
        state["nodes"] = app.nodes()
        app.call("app.save", path=saved)
        app.wait(lambda: not app.inspect()["background"])
        docs = app.inspect()["documents"]
        return docs[0]["dirty"] is False and os.path.getsize(saved) > 1000, f"{docs}, {os.path.getsize(saved)} bytes"

    c.attempt("save", save)

    def reopen():
        app.close_documents()
        empty = app.inspect()["documents"]
        app.shot("11-closed")
        app.call("app.open", path=saved)
        app.wait(lambda: app.inspect()["documents"] and not app.inspect()["opening"])
        keys = ("kind", "name", "bounds", "fill", "stroke", "strokeWidth", "anchors")
        one, two = ([{k: n.get(k) for k in keys} for n in items] for items in (state["nodes"], app.nodes()))
        app.shot("12-reopened")
        return empty == [] and one == two, f"{len(two)} objects, all alike: {one == two}"

    c.attempt("close and open again: the objects are the same", reopen)

    def export():
        sizes, bad = {}, []
        for kind in ("png", "pdf", "svg", "jpg"):
            path = os.path.join(out, f"window-export.{kind}")
            app.call("app.export", path=path, format=kind, **({"scale": 1, "background": "white"} if kind in ("png", "jpg") else {}))
            app.wait(lambda: not app.inspect()["background"])
            sizes[kind] = os.path.getsize(path)
        done = sh(cli, "convert", saved, os.path.join(out, "window-by-cli.png"), "--scale", "1", "--background", "white", timeout=120)
        if done.returncode:
            bad.append(done.stderr)
        d = compare_png(os.path.join(out, "window-export.png"), os.path.join(out, "window-by-cli.png"))
        return not bad and d["changed"] == 0, f"bytes {sizes}; the PNG of the window and of vectorcraft-cli differ in {d['changed']} of {d['pixels']} pixels (largest {d['max']}) {bad}"

    c.attempt("export from the window, the same picture as vectorcraft-cli", export)

    # Real X11 input from here on: the X server delivers it as it delivers a mouse and a keyboard.
    app.close_documents()
    new_document(app)

    def x_shape():
        sh("xdotool", "windowactivate", "--sync", app.window)
        x, y = app.screen(300, 700)
        xdo("mousemove", x, y)
        app.tool("selection")
        xdo("key", "m")
        tool = app.wait(lambda: app.inspect()["tool"] == "rectangle", 5)
        name = app.inspect()["tool"]
        x_drag(app, [(100, 100), (300, 220)])
        items = app.nodes()
        app.shot("13-x11-rectangle")
        return bool(tool) and len(items) == 1 and close_to(box(items[0]), [100, 100, 200, 120], 3), f"the M key chose {name}, the drag drew {[(n['kind'], box(n)) for n in items]}"

    c.attempt("X11 input: the M key and a mouse drag draw a rectangle", x_shape)

    def x_type():
        xdo("key", "t")
        x, y = app.screen(100, 320)
        xdo("mousemove", x, y)
        xdo("click", 1)
        time.sleep(0.4)
        xdo("type", "--delay", "60", "Typed with keys 123 (A-Z)?")
        # The German layout has keys for these letters. For a letter that no key has, xdotool changes the layout while it
        # types, and then programs can read a key with the layout of the letter before or after it.
        xkb = sh("setxkbmap", "de")
        time.sleep(1)
        xdo("type", "--delay", "60", " äöüß")
        time.sleep(0.5)
        app.shot("14-x11-typing")
        xdo("key", "Escape")
        sh("setxkbmap", "us")
        time.sleep(1)
        texts = [n for n in app.nodes() if "Type" in n["kind"]]
        data = json.dumps(app.run("document.node", id=texts[0]["id"]), ensure_ascii=False) if texts else ""
        return "Typed with keys 123 (A-Z)? äöüß" in data, f"{texts and texts[0]['name']}, setxkbmap {xkb.returncode} {xkb.stderr[:200]}"

    c.attempt("X11 input: typed text", x_type)

    def x_undo():
        before = len(app.nodes())
        for _ in range(3):
            xdo("key", "ctrl+z")
        less = len(app.nodes())
        for _ in range(3):
            xdo("key", "ctrl+shift+z")
        return less < before == len(app.nodes()), f"{before} objects, {less} after Ctrl+Z, {len(app.nodes())} after Ctrl+Shift+Z"

    c.attempt("X11 input: Ctrl+Z and Ctrl+Shift+Z", x_undo)

    def x_menu():
        x_click_on(app, "Object")
        path = app.shot("15-x11-menu")
        xdo("key", "Escape")
        time.sleep(0.4)
        closed = os.path.join(out, "15-x11-menu-closed.png")
        sh("scrot", "-o", closed)
        d = compare_png(path, closed)
        return d["over16"] > 5000, f"the open menu changes {d['over16']} pixels"

    c.attempt("X11 input: a click opens the Object menu", x_menu)

    def x_wheel():
        x, y = app.screen(200, 160)
        xdo("mousemove", x, y)
        before = app.inspect()["view"]
        xdo("click", "--repeat", 3, 5)
        time.sleep(0.8)
        after = app.inspect()["view"]
        return before["center"] != after["center"], f"center {before['center']} then {after['center']}"

    c.attempt("X11 input: the mouse wheel scrolls", x_wheel)

    def x_resize():
        sh("xdotool", "windowsize", "--sync", app.window, "1100", "760", timeout=20)
        time.sleep(1.5)
        g, state = app.geometry(), app.inspect()
        app.shot("16-resized")
        return abs(g["WIDTH"] - 1100) <= 4 and abs(state["window"][0] / state["window"][1] - g["WIDTH"] / g["HEIGHT"]) < 0.02, f"X window {g['WIDTH']}x{g['HEIGHT']}, app {state['window']}"

    c.attempt("the window follows a new size", x_resize)
    def save_changes():
        app.run("file.close")
        asked = app.wait(app.dialogs, 8)
        app.shot("17-save-changes")
        # The question is the only dialog that takes the answer dontSave.
        app.dont_save()
        return bool(asked) and not app.inspect()["documents"], f"closing a changed document asked with {asked}, documents left {app.inspect()['documents']}"

    c.attempt("closing a changed document asks to save", save_changes)
    c.attempt("quit", lambda: ((s := app.quit()) == 0, f"exit status {s}"))
    last_checks()


def desktop_group():
    plugin = "org.vectorcraft.example.desaturate"
    wasm = os.path.join(source_tree, "crates/plugins/tests/fixtures/desaturate.wasm")
    done = sh(cli, "run", "--allow-plugin-grants", "--cmd", "plugin.install", "--params", json.dumps({"path": wasm, "grant": ["doc.read", "doc.write", "state"]}))
    c.check("vectorcraft-cli installs a plug-in for the app", done.returncode == 0, done.stderr.strip()[:300] or "installed")
    app = start("first")
    new_document(app)

    def plug():
        node = app.run("shape.rectangle", x=100, y=100, width=200, height=100)["id"]
        app.run("paint.setFill", color="#e03020")
        listed = [p["id"] for p in app.run("plugin.list")["plugins"]]
        app.run("plugin.run", id=plugin)
        app.wait(lambda: next(n for n in app.nodes() if n["id"] == node)["fill"] != "#e03020")
        fill = next(n for n in app.nodes() if n["id"] == node)["fill"]
        gray = [int(fill[i : i + 2], 16) for i in (1, 3, 5)]
        return plugin in listed and max(gray) - min(gray) <= 1, f"plug-ins {listed}, the fill became {fill}"

    c.attempt("the plug-in runs in the window", plug)

    def script():
        before = len(app.nodes())
        path = os.path.join(out, "draw.js")
        with open(path, "w") as file:
            file.write("var d = app.activeDocument; var r = d.pathItems.rectangle(-300, 100, 50, 50); $.writeln('drawn ' + d.pageItems.length);")
        app.run("script.run", path=path)
        app.wait(lambda: not app.inspect()["scriptRunning"])
        text = json.dumps(app.run("script.console"))
        return len(app.nodes()) == before + 1 and "drawn" in text, f"{before} objects, then {len(app.nodes())}; console {re.findall('drawn [0-9]+', text)}"

    c.attempt("a script draws in the window", script)

    def copy_out():
        app.run("select.none")
        app.run("shape.ellipse", x=100, y=400, width=120, height=80)
        app.run("paint.setFill", color="#00a040")
        time.sleep(0.4)
        sh("xdotool", "windowactivate", "--sync", app.window)
        x, y = app.screen(500, 700)
        xdo("mousemove", x, y)
        xdo("key", "ctrl+c")
        time.sleep(1.5)
        targets = sh("xclip", "-o", "-selection", "clipboard", "-t", "TARGETS", timeout=20).stdout.split()
        svg = subprocess.run(["xclip", "-o", "-selection", "clipboard", "-t", "image/svg+xml"], capture_output=True, timeout=20).stdout
        png = subprocess.run(["xclip", "-o", "-selection", "clipboard", "-t", "image/png"], capture_output=True, timeout=20).stdout
        with open(os.path.join(out, "clipboard.svg"), "wb") as file:
            file.write(svg)
        with open(os.path.join(out, "clipboard.png"), "wb") as file:
            file.write(png)
        return b"#00a040" in svg.lower() and png[:4] == b"\x89PNG", f"targets {targets}, SVG {len(svg)} bytes, PNG {len(png)} bytes"

    c.attempt("Ctrl+C gives SVG and PNG to another X11 program", copy_out)

    def give(target, data):
        # xclip stays in the background and answers for the clipboard until another program takes it.
        subprocess.run(["xclip", "-i", "-selection", "clipboard", *(["-t", target] if target else [])], input=data, timeout=20, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(0.5)

    def paste_in(target, data, test):
        def body():
            app.tool("selection")
            app.run("select.none")
            before = {n["id"] for n in app.nodes()}
            give(target, data)
            sh("xdotool", "windowactivate", "--sync", app.window)
            xdo("key", "ctrl+v")
            app.wait(lambda: {n["id"] for n in app.nodes()} - before, 12)
            new = [n for n in app.nodes() if n["id"] not in before]
            detail = [json.dumps(app.run("document.node", id=n["id"]), ensure_ascii=False) for n in new[:3]]
            return bool(new) and test(new, " ".join(detail)), f"{[(n['kind'], box(n), n.get('fill')) for n in new]}"

        return body

    c.attempt("Ctrl+V takes text of another X11 program", paste_in(None, "Pasted from xclip äö".encode(), lambda new, text: "Pasted from xclip äö" in text))
    svg = b'<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60"><rect width="90" height="50" fill="#8020c0"/></svg>'
    c.attempt("Ctrl+V takes SVG of another X11 program", paste_in("image/svg+xml", svg, lambda new, text: any(n.get("fill") == "#8020c0" for n in new)))
    picture = os.path.join(out, "clip.png")
    write_png(picture, 40, 30, lambda x, y: (200, x * 6, y * 8))
    c.attempt("Ctrl+V takes a PNG of another X11 program", paste_in("image/png", open(picture, "rb").read(), lambda new, text: any(n["kind"] == "Image" for n in new)))
    app.shot("20-clipboard")

    def printing():
        printers = app.run("print.printers")
        app.call("ui.menu.invoke", command="file.print")
        found = app.wait(app.dialogs)
        app.shot("21-print-dialog")
        app.call("ui.dialog.cancel")
        pdf, ps = os.path.join(out, "window-print.pdf"), os.path.join(out, "window-print.ps")
        app.run("file.print", path=pdf)
        app.run("file.print", path=ps)
        app.wait(lambda: not app.inspect()["background"])
        return bool(found) and open(pdf, "rb").read(5) == b"%PDF-" and open(ps, "rb").read(4) == b"%!PS", f"printers {printers}, dialog {found}, PDF {os.path.getsize(pdf)} bytes, PostScript {os.path.getsize(ps)} bytes"

    c.attempt("print dialog, and print to a PDF and a PostScript file", printing)

    def second_start():
        """Two starts without a control port, as a file manager makes them: the second hands its file over and ends."""
        paths = [os.path.join(out, name) for name in ("first-file.svg", "second-file.svg")]
        for path in paths:
            with open(path, "wb") as file:
                file.write(svg)

        def title():
            return {w: n for w, n in visible().items() if "VectorCraft" in n}

        def holds(name):
            return any(name in t for t in title().values())

        first = subprocess.Popen([app_path, paths[0]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        window = app.wait(lambda: next(iter(title()), None), 40)
        # The app holds files back while a dialog is open. Escape closes the offer of a newer release, which has no
        # sign outside the window and comes some seconds after the start.
        time.sleep(8)
        sh("scrot", "-o", os.path.join(out, "25-first-start.png"))
        sh("xdotool", "windowactivate", "--sync", window)
        xdo("key", "Escape")
        ready = app.wait(lambda: holds("first-file"), 40)
        one, began = title(), time.time()
        done = subprocess.Popen([app_path, paths[1]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            status = done.wait(30)
        except subprocess.TimeoutExpired:
            done.kill()
            status = "still running after 30 seconds"
        took = time.time() - began
        app.wait(lambda: holds("second-file"), 15)
        two = title()
        sh("scrot", "-o", os.path.join(out, "25-second-start.png"))
        first.terminate()
        first.wait(30)
        same = [w for w, n in one.items() if "first-file" in n] == [w for w, n in two.items() if "second-file" in n]
        return bool(ready) and status == 0 and list(one) == list(two) and same, f"window titles {one}, then {two}; the second start ended with {status} after {took:.1f} s"

    def preferences():
        app.run("prefs.set", key="ctrlWheelScrollsSideways", value=False)
        app.call("ui.set", brightness="light")
        app.run("window.panel", panel="symbols")
        time.sleep(0.8)
        app.shot("22-light")
        one = (app.run("prefs.get", key="ctrlWheelScrollsSideways"), app.inspect()["ui"].get("brightness"))
        app.close_documents()
        status = app.quit()
        again = start("second")
        two = (again.run("prefs.get", key="ctrlWheelScrollsSideways"), again.inspect()["ui"].get("brightness"))
        again.shot("23-after-restart")
        plugins = [p["id"] for p in again.run("plugin.list")["plugins"]]
        state["app"] = again
        return one == two and status == 0 and plugin in plugins, f"before {one}, after the restart {two}, plug-ins {plugins}, exit status {status}"

    state = {"app": app}
    c.attempt("preferences and the plug-in are kept across a restart", preferences)
    app = state["app"]

    def recovery():
        new_document(app)
        app.run("shape.rectangle", x=100, y=100, width=200, height=100)
        app.run("file.recovery.save")
        time.sleep(2)
        app.process.send_signal(signal.SIGKILL)
        app.process.wait()
        again = start("third")
        state["app"] = again
        time.sleep(1.5)
        again.shot("24-recovery")
        found = again.run("file.recovery.list")
        copies = [copy["title"] for copy in found["copies"]]
        x_click_on(again, "Recover")
        again.wait(lambda: again.inspect()["documents"], 15)
        time.sleep(1)
        docs = again.inspect()["documents"]
        items = [(n["kind"], box(n)) for n in again.nodes()] if docs else []
        again.shot("24-recovered")
        return copies == ["Untitled-1"] and items == [("Rectangle", [100.0, 100.0, 200.0, 100.0])], f"copies {copies}; after a click on Recover: documents {docs}, objects {items}"

    c.attempt("the document comes back after the app was killed", recovery)
    app = state["app"]
    app.close_documents()
    c.attempt("quit", lambda: ((s := app.quit()) == 0, f"exit status {s}"))
    c.attempt("a file given to a second start opens in the first window", second_start)
    last_checks()


def start_group():
    """The shortest useful run: the window opens, draws, saves, exports and quits."""
    app = start()
    new_document(app)

    def draw():
        app.tool("rectangle")
        app.drag((100, 100), (300, 220))
        app.run("paint.setFill", color="#e03020")
        app.run("text.create", x=100, y=320, text="Started", size=48)
        app.shot("01-start")
        path = os.path.join(out, "start.png")
        app.call("app.export", path=path, format="png", scale=1, background="white")
        app.wait(lambda: not app.inspect()["background"])
        _, _, rows = read_png(path)
        middle = tuple(rows[160][200 * 3 : 200 * 3 + 3])
        return middle == (224, 48, 32), f"{[(n['kind'], box(n)) for n in app.nodes()]}, middle of the rectangle {middle}"

    c.attempt("draw and export", draw)
    app.close_documents()
    c.attempt("quit", lambda: ((s := app.quit()) == 0, f"exit status {s}"))
    last_checks()


def visible():
    """The programs' windows by id, with their titles. A title can be empty."""
    names = {}
    for window in sh("xdotool", "search", "--onlyvisible", "--class", ".").stdout.split():
        names[window] = sh("xdotool", "getwindowname", window).stdout.strip()
    return names


def dialog_group(kind):
    """File > Open and File > Save As by Ctrl+O and Ctrl+Shift+S, with the dialogs that this system offers."""
    source = os.path.join(out, "to-open.svg")
    with open(source, "w") as file:
        file.write('<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect x="20" y="30" width="90" height="50" fill="#8020c0"/></svg>')
    env = {}
    if kind == "none":
        # zenity is looked up on PATH, so a PATH without /usr/local/bin hides it.
        env = {"PATH": "/sbin:/bin:/usr/sbin", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/nonexistent"}
    app = start("app", env=env)
    time.sleep(3)
    before = visible()

    def new_windows(known):
        """Waits up to 40 seconds for a dialog: a window of another program, or one of the app's own."""
        app.wait(lambda: [w for w in visible() if w not in known] or app.inspect()["dialogs"], 40)
        time.sleep(2)
        return {w: n for w, n in visible().items() if w not in known}

    def opened():
        x, y = (lambda g: (g["X"] + g["WIDTH"] // 2, g["Y"] + g["HEIGHT"] // 2))(app.geometry())
        xdo("mousemove", x, y)
        xdo("key", "ctrl+o")
        new = new_windows(before)
        state = app.inspect()
        shot = app.shot("30-open")
        c.note(f"windows {new}, fileDialog {state['fileDialog']}, dialogs {json.dumps(state['dialogs'])[:500]}, status {state['ui'].get('status')}")
        if kind == "none":
            # The app's own chooser, which says what to install and takes a folder and a name.
            app.call("ui.dialog.set", fields=[{"field": "folder", "value": out}, {"field": "name", "value": "to-open.svg"}])
            app.shot("31-open-path")
            app.call("ui.dialog.confirm")
            docs = app.wait(lambda: app.inspect()["documents"], 15) or []
            app.shot("32-opened")
            fills = [n.get("fill") for n in app.nodes()] if docs else []
            return "#8020c0" in fills, f"the app's own chooser, fields {json.dumps(state['dialogs'][0]['fields'])[:200]}; documents {docs}, fills {fills}, other windows {new}, picture {os.path.basename(shot)}"
        if not new:
            return False, f"no dialog window opened; fileDialog {state['fileDialog']}, status {state['ui'].get('status')!r}"
        window = list(new)[-1]
        sh("xdotool", "windowactivate", "--sync", window)
        # A GTK file chooser takes a typed path after Ctrl+L.
        xdo("key", "ctrl+l")
        time.sleep(0.6)
        xdo("key", "ctrl+a")
        xdo("type", "--delay", "60", source)
        time.sleep(0.8)
        # Delete removes what the chooser completes behind the typed path.
        xdo("key", "Delete")
        app_shot = os.path.join(out, "31-open-path.png")
        sh("scrot", "-o", app_shot)
        xdo("key", "Return")
        docs = app.wait(lambda: app.inspect()["documents"], 15) or []
        if not docs:
            xdo("key", "Return")
            docs = app.wait(lambda: app.inspect()["documents"], 10) or []
        app.shot("32-opened")
        fills = [n.get("fill") for n in app.nodes()] if docs else []
        return "#8020c0" in fills, f"windows {list(new.values())}, documents {docs}, fills {fills}"

    c.attempt("Ctrl+O: the open dialog", opened)

    def saved():
        while app.dialogs():
            app.call("ui.dialog.cancel")
            time.sleep(0.5)
        if not app.inspect()["documents"]:
            new_document(app)
            app.run("shape.rectangle", x=100, y=100, width=200, height=100)
        now = visible()
        sh("xdotool", "windowactivate", "--sync", app.window)
        xdo("key", "ctrl+shift+s")
        new = new_windows(now)
        state = app.inspect()
        app.shot("33-save-as")
        c.note(f"windows {new}, fileDialog {state['fileDialog']}, dialogs {json.dumps(state['dialogs'])[:700]}, status {state['ui'].get('status')}")
        target = os.path.join(out, f"saved-{kind}.vectorcraft")
        if kind == "none":
            app.call("ui.dialog.set", fields=[{"field": "folder", "value": out}, {"field": "name", "value": os.path.basename(target)}])
            app.shot("34-save-path")
            app.call("ui.dialog.confirm")
        elif not new:
            return False, f"no dialog window opened; fileDialog {state['fileDialog']}, status {state['ui'].get('status')!r}"
        else:
            sh("xdotool", "windowactivate", "--sync", list(new)[-1])
            xdo("key", "ctrl+a")
            xdo("type", "--delay", "60", target)
            time.sleep(0.8)
            sh("scrot", "-o", os.path.join(out, "34-save-path.png"))
            xdo("key", "Return")
        # The app asks for the options of the VectorCraft format next.
        options = app.wait(lambda: [d for d in app.inspect()["dialogs"] if d["key"] == "saveOptions"], 20)
        app.shot("35-options")
        if not options:
            return False, f"no options dialog, dialogs {json.dumps(app.inspect()['dialogs'])[:500]}"
        fields = options[0]["fields"]
        if fields["path"] != target or not {"compress", "embedProfiles", "includeLinked", "pdfCompatible", "preview"} <= set(fields):
            return False, f"the options dialog has the fields {json.dumps(fields)[:500]}"
        x_click_on(app, "OK")
        app.wait(lambda: os.path.exists(target) and not app.inspect()["background"], 15)
        app.shot("36-saved")
        docs = app.inspect()["documents"]
        size = os.path.exists(target) and os.path.getsize(target)
        done = sh(cli, "info", target)
        return bool(size) and done.returncode == 0 and docs[0]["dirty"] is False, f"windows {list(new.values())}, options dialog {bool(options)}, file {size} bytes, vectorcraft-cli info ends with {done.returncode}, documents {docs}"

    c.attempt("Ctrl+Shift+S: the save dialog", saved)
    for _ in range(4):
        if app.dialogs():
            app.call("ui.dialog.cancel")
            time.sleep(0.4)
    app.close_documents()
    c.attempt("quit", lambda: ((s := app.quit()) == 0, f"exit status {s}"))
    last_checks()


def stability_group():
    app = start()
    minutes = float(os.environ.get("APPTEST_MINUTES", "6"))
    samples, rounds, slowest, began = [], 0, 0.0, time.time()
    idle = (time.time(), app.cpu())
    time.sleep(20)
    c.check("idle processor use", (use := (app.cpu() - idle[1]) / (time.time() - idle[0])) < 0.25, f"{100 * use:.1f}% of one core in 20 seconds without a document")
    problem = None
    try:
        while time.time() - began < minutes * 60:
            turn = time.time()
            new_document(app)
            for i in range(12):
                app.tool(("rectangle", "ellipse", "star", "pencil")[i % 4])
                x, y = 60 + (i % 4) * 130, 80 + (i // 4) * 180
                # With nothing selected, a drag that begins beside an object's corner draws and does not rotate it.
                app.run("select.none")
                app.drag((x, y), (x + 60, y + 20), (x + 70, y + 90))
                app.run("paint.setFill", color=f"#{40 + i * 17:02x}{(rounds * 13 + i * 31) % 256:02x}{220 - i * 15:02x}")
            app.tool("type")
            app.click(80, 700)
            app.call("ui.text", text=f"Round {rounds}")
            app.key("Escape")
            app.tool("selection")
            items = app.nodes()
            if len(items) != 13:
                raise RuntimeError(f"round {rounds}: {len(items)} objects, not 13")
            app.run("select.set", ids=[items[0]["id"]])
            app.run("effect.apply", effect="stylize.dropShadow", params={})
            app.run("select.set", ids=[items[1]["id"]])
            app.run("effect.apply", effect="blur.gaussian", params={"radius": 6})
            for zoom in (400, 100, 30):
                app.run("view.setZoom", zoom=zoom, center=[300, 300])
                time.sleep(0.3)
            app.run("view.fitArtboard")
            for _ in range(10):
                app.key("Z", cmd=True)
            for _ in range(10):
                app.key("Z", cmd=True, shift=True)
            if len(app.nodes()) != 13:
                raise RuntimeError(f"round {rounds}: {len(app.nodes())} objects after Undo and Redo, not 13")
            app.run("window.panel", panel=("layers", "swatches", "appearance", "symbols")[rounds % 4])
            for command in ("object.move", "file.documentSetup"):
                app.open_dialog(command)
                app.wait(app.dialogs, 8)
                app.call("ui.dialog.cancel")
            path = os.path.join(out, "round.vectorcraft")
            app.call("app.save", path=path)
            app.call("app.export", path=os.path.join(out, "round.png"), format="png", scale=1)
            app.wait(lambda: not app.inspect()["background"])
            if rounds in (0, 5):
                app.shot(f"40-round-{rounds}")
            app.close_documents()
            rounds += 1
            slowest = max(slowest, time.time() - turn)
            samples.append((round(time.time() - began), app.rss()))
            c.note(f"round {rounds}: {samples[-1][1] / 1024:.0f} MiB, {time.time() - turn:.1f} s")
    except (OSError, RuntimeError) as error:
        problem = f"{type(error).__name__}: {error}"
    app.shot("41-end") if app.alive() else None
    c.check("repeated work without a crash", problem is None and app.alive(), f"{rounds} rounds in {time.time() - began:.0f} s, slowest {slowest:.1f} s, {problem or 'the app is running'}")
    with open(os.path.join(out, "memory.csv"), "w") as file:
        file.write("seconds,rss_kib\n" + "".join(f"{t},{m}\n" for t, m in samples))
    if len(samples) >= 8:
        # The first quarter fills caches. After it, the average of the second and of the last quarter are compared.
        n = len(samples) // 4
        middle, end = (sum(m for _, m in part) / len(part) / 1024 for part in (samples[n : 2 * n], samples[-n:]))
        each = (end - middle) / (len(samples) - n - n / 2 - n / 2)
        c.check("memory does not grow steadily", end - middle < 60, f"first round {samples[0][1] / 1024:.0f} MiB, second quarter {middle:.0f} MiB, last quarter {end:.0f} MiB, {each:.2f} MiB a round, highest {max(m for _, m in samples) / 1024:.0f} MiB")
    else:
        c.check("memory does not grow steadily", False, f"only {len(samples)} rounds")
    if app.alive():
        while app.dialogs():
            app.call("ui.dialog.cancel")
            time.sleep(0.5)
        app.close_documents()
    c.attempt("quit", lambda: ((s := app.quit()) == 0, f"exit status {s}"))
    last_checks()


def memory_group():
    """Repeats each kind of work alone, to find the one that makes the program's memory grow."""
    app = start()
    counter = [0]

    def shapes(n=12):
        for i in range(n):
            app.tool(("rectangle", "ellipse", "star", "pencil")[i % 4])
            app.run("select.none")
            x, y = 60 + (i % 4) * 130, 80 + (i // 4) * 180
            app.drag((x, y), (x + 60, y + 20), (x + 70, y + 90))

    def empty():
        new_document(app)
        app.close_documents()

    def drawn():
        new_document(app)
        shapes()
        app.close_documents()

    def dragged():
        shapes(1)
        app.run("edit.undo")

    def typed():
        counter[0] += 1
        app.tool("type")
        app.click(80, 700)
        app.call("ui.text", text=f"Round {counter[0]}")
        app.key("Escape")
        app.tool("selection")
        # The text object and its letters can be separate undo steps.
        for _ in range(3):
            if len(app.nodes()) > 12:
                app.run("edit.undo")
        if len(app.nodes()) != 12:
            raise RuntimeError(f"{len(app.nodes())} objects after the text was undone, not 12")

    def written():
        if not app.wait(lambda: not app.inspect()["background"]):
            raise RuntimeError("the file was not written in time")

    def effect():
        app.run("select.set", ids=[app.nodes()[0]["id"]])
        app.run("effect.apply", effect="blur.gaussian", params={"radius": 6})
        app.run("edit.undo")

    def zoomed():
        for zoom in (400, 100, 30):
            app.run("view.setZoom", zoom=zoom, center=[300, 300])
            time.sleep(0.1)

    def undone():
        for _ in range(5):
            app.run("edit.undo")
        for _ in range(5):
            app.run("edit.redo")

    def panels():
        counter[0] += 1
        app.run("window.panel", panel=("layers", "swatches", "appearance", "symbols")[counter[0] % 4])

    def dialogs():
        for command in ("object.move", "file.documentSetup"):
            app.open_dialog(command)
            app.wait(app.dialogs, 8)
            app.call("ui.dialog.cancel")

    def saved():
        app.call("app.save", path=os.path.join(out, "memory.vectorcraft"))
        written()

    def exported():
        app.call("app.export", path=os.path.join(out, "memory.png"), format="png", scale=1)
        written()

    without = [("only looking (ui.inspect)", app.inspect), ("new document and close", empty), ("new document, 12 shapes and close", drawn)]
    within = [
        ("one shape and undo", dragged),
        ("type text and undo", typed),
        ("apply an effect and undo", effect),
        ("zoom", zoomed),
        ("undo and redo", undone),
        ("switch panels", panels),
        ("two dialogs", dialogs),
        ("save", saved),
        ("export a PNG", exported),
    ]

    def repeat(name, work, seconds=75):
        """The first third of the time fills caches; the growth is measured over the rest."""
        began, times, start_rss, start_times = time.time(), 0, None, 0
        first = app.rss()
        while time.time() - began < seconds:
            work()
            times += 1
            if start_rss is None and time.time() - began > seconds / 3:
                start_rss, start_times = app.rss(), times
        end = app.rss()
        rest = times - start_times
        if rest < 1:
            raise RuntimeError(f"{name}: only {times} times in {seconds} s, too few to measure")
        c.note(f"{name}: {times} times, {first / 1024:.0f} MiB before, {start_rss / 1024:.0f} after a third, {end / 1024:.0f} at the end, {(end - start_rss) / rest:.1f} KiB each time")

    for name, work in without:
        repeat(name, work)
    new_document(app)
    shapes()
    for name, work in within:
        repeat(name, work)
    app.close_documents()
    repeat("new document, 12 shapes and close, again", drawn)
    c.attempt("quit", lambda: ((s := app.quit()) == 0, f"exit status {s}"))
    last_checks()


try:
    if group == "memory":
        memory_group()
    elif group == "window":
        window_group()
    elif group == "desktop":
        desktop_group()
    elif group.startswith("dialog-"):
        dialog_group(group.split("-", 1)[1])
    elif group == "start":
        start_group()
    elif group == "stability":
        stability_group()
    else:
        raise SystemExit(f"unknown group {group}")
except Exception as error:  # noqa: BLE001 - a group that stops early is a failure with its cause
    import traceback

    traceback.print_exc()
    sh("scrot", "-o", os.path.join(out, "99-stopped.png"))
    logs()
    c.check("the group ran to its end", False, f"{type(error).__name__}: {error}")
sh("pkill", "-x", "vectorcraft")
c.finish()
