"""Helpers of the FreeBSD app test: one PASS or FAIL line for each check, and PNG files read, written and
compared with the standard library alone."""

import json
import os
import struct
import sys
import time
import zlib


class Checks:
    """Prints one line for each check and keeps them all in `<out>/<area>.results.json`."""

    def __init__(self, area, out):
        self.area = area
        self.out = out
        self.rows = []
        self.started = time.time()

    def check(self, name, ok, evidence=""):
        evidence = str(evidence).replace("\n", " ")
        self.rows.append({"area": self.area, "name": name, "result": "pass" if ok else "fail", "evidence": evidence})
        print(f"{'PASS' if ok else 'FAIL'} {self.area} | {name} | {evidence[:900]}", flush=True)
        self.save()
        return bool(ok)

    def note(self, text):
        print(f"NOTE {self.area} | {time.time() - self.started:.0f} s | {text}", flush=True)

    def attempt(self, name, body):
        """Runs `body`, which returns (ok, evidence). An exception is a FAIL with its text."""
        try:
            ok, evidence = body()
        except Exception as error:  # noqa: BLE001 - every failure becomes one line
            return self.check(name, False, f"{type(error).__name__}: {error}")
        return self.check(name, ok, evidence)

    def save(self):
        with open(os.path.join(self.out, f"{self.area}.results.json"), "w", encoding="utf-8") as file:
            json.dump(self.rows, file, indent=1, ensure_ascii=False)

    def finish(self):
        failed = [row["name"] for row in self.rows if row["result"] == "fail"]
        print(f"SUMMARY {self.area} | {len(self.rows) - len(failed)} passed, {len(failed)} failed | {failed}", flush=True)
        sys.exit(1 if failed else 0)


def write_png(path, width, height, pixel):
    """Writes an RGB PNG whose pixel at (x, y) is `pixel(x, y)`."""
    rows = b"".join(b"\0" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    with open(path, "wb") as file:
        file.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)))
        file.write(chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def read_png(path):
    """Reads an 8-bit RGB or RGBA PNG that is not interlaced: (width, height, rows of RGB over white)."""
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path} is not a PNG file")
    at, packed = 8, b""
    while at < len(data):
        size, kind = struct.unpack(">I4s", data[at : at + 8])
        body = data[at + 8 : at + 8 + size]
        if kind == b"IHDR":
            width, height, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            packed += body
        at += size + 12
    channels = {2: 3, 6: 4}.get(color)
    if depth != 8 or channels is None or interlace:
        raise ValueError(f"{path}: depth {depth}, color type {color} and interlace {interlace} are not read here")
    raw, stride = zlib.decompress(packed), width * channels
    rows, before = [], bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        kind, line = raw[start], bytearray(raw[start + 1 : start + 1 + stride])
        if kind == 1:
            for i in range(channels, stride):
                line[i] = (line[i] + line[i - channels]) & 255
        elif kind == 2:
            for i in range(stride):
                line[i] = (line[i] + before[i]) & 255
        elif kind == 3:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + (left + before[i]) // 2) & 255
        elif kind == 4:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                corner = before[i - channels] if i >= channels else 0
                up = before[i]
                p = left + up - corner
                a, b, c = abs(p - left), abs(p - up), abs(p - corner)
                line[i] = (line[i] + (left if a <= b and a <= c else up if b <= c else corner)) & 255
        before = line
        if channels == 3:
            rows.append(bytes(line))
        else:
            flat = bytearray(width * 3)
            for x in range(width):
                alpha = line[x * 4 + 3]
                for c in range(3):
                    flat[x * 3 + c] = (line[x * 4 + c] * alpha + 255 * (255 - alpha) + 127) // 255
            rows.append(bytes(flat))
    return width, height, rows


def compare_png(one, two):
    """The difference of two PNG files of one size: mean and largest channel difference and changed pixels."""
    (w1, h1, a), (w2, h2, b) = read_png(one), read_png(two)
    if (w1, h1) != (w2, h2):
        return {"size": [[w1, h1], [w2, h2]], "mean": 255.0, "max": 255, "changed": w1 * h1, "over16": w1 * h1, "pixels": w1 * h1}
    total = largest = changed = over = 0
    for left, right in zip(a, b):
        if left == right:
            continue
        for x in range(0, len(left), 3):
            d = max(abs(left[x] - right[x]), abs(left[x + 1] - right[x + 1]), abs(left[x + 2] - right[x + 2]))
            if d:
                total += d
                changed += 1
                over += d > 16
                largest = max(largest, d)
    return {"size": [w1, h1], "mean": round(total / (w1 * h1), 4), "max": largest, "changed": changed, "over16": over, "pixels": w1 * h1}


def color_at(image, x, y):
    _, _, rows = image
    return tuple(rows[y][x * 3 : x * 3 + 3])


def near(one, two, slack):
    return all(abs(a - b) <= slack for a, b in zip(one, two))
