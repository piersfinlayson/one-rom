#!/usr/bin/env python3
"""Render every Fire PCB, top and bottom, for recolouring in a browser.

Each side of each PCB produces three files:

- <name>-<side>.webp - the board with a grey solder mask and HASL pads.
- <name>-<side>-mask.webp - the solder mask's coverage, in the alpha channel.
- <name>-<side>-pads.webp - the exposed pads' coverage, in the alpha channel.

A browser recolours the solder mask and pads using the coverage images as CSS
masks, so one render serves every colour.  Coverage is the difference between
renders that change only the mask colour or only the copper finish.

Each header has the same three files, <name>-header.webp, <name>-header-mask.webp
and <name>-header-pads.webp.  A header at the bottom of the board is
<name>-header-bottom.  headers.json contains every header's pins: their position
in the picture in mm, roles, GPIO and maximum voltage.

Images are scaled to PX_PER_MM so every board appears at the same scale.  The
board files are rendered from temporary copies and left unchanged.

The script fails on a Fire board in rust/config/json that is neither in PCBS
nor in EXCLUDED, and on a PCB whose header differs from its board's
jumper_header unless it is in HEADER_DIFFERS.

    python3 render.py --out <dir> [--headers-only]
"""

import argparse
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

import numpy as np
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parents[3]
VERIFIED = ROOT / "hardware/pcb/verified"
CONFIG = ROOT / "rust/config/json"

# (PCB directory, firmware board, image name)
PCBS = [
    ("rp2350-24-pin-rev-a", "fire-24-a", "fire-24-a"),
    ("fire-24-usb-b", "fire-24-usb-b", "fire-24-usb-b"),
    ("fire-24-c", "fire-24-c", "fire-24-c"),
    ("fire-24-d", "fire-24-d", "fire-24-d"),
    ("fire-24-e", "fire-24-e", "fire-24-e"),
    ("fire-24-f", "fire-24-f", "fire-24-f"),
    ("fire-24-g", "fire-24-g", "fire-24-g"),
    ("fire-28-a", "fire-28-a", "fire-28-a"),
    ("fire-28-a2", "fire-28-a", "fire-28-a2"),
    ("fire-28-a3", "fire-28-a", "fire-28-a3"),
    ("fire-28-a4", "fire-28-a", "fire-28-a4"),
    ("fire-28-b", "fire-28-b", "fire-28-b"),
    ("fire-28-c", "fire-28-c", "fire-28-c"),
    ("fire-28-d", "fire-28-d", "fire-28-d"),
    ("fire-32-a", "fire-32-a", "fire-32-a"),
    ("fire-32-b2", "fire-32-b", "fire-32-b2"),
    ("fire-32-c", "fire-32-c", "fire-32-c"),
    ("fire-40-a", "fire-40-a", "fire-40-a"),
    ("fire-40-b", "fire-40-b", "fire-40-b"),
    ("fire-40-c", "fire-40-c", "fire-40-c"),
]

# Fire boards in the firmware config without a page entry.
EXCLUDED = {"fire-24-eadb01"}

# PCBs whose header differs from their board's jumper_header.
HEADER_DIFFERS = {"fire-28-a"}

PX_PER_MM = 17
RENDER_PX = 2000
HEADER_PX_PER_MM = 50
HEADER_RENDER_PX = 3000
PIN_PITCH_MM = 2.54
# Space above a header's first row and below its last, for the page's labels.
HEADER_ABOVE_MM = 1.8
HEADER_BELOW_MM = 2.3
NET_ROLES = {"+5V": "5v", "+3V3": "3v3", "GND": "gnd", "RUN": "run", "BOOT": "bootsel"}
MASKS = {"grey": "#808080D4", "white": "#FFFFFFD4", "black": "#000000D4"}
MAC_KICAD_CLI = "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"


def check_coverage():
    boards = {p.stem for p in CONFIG.glob("fire-*.json")}
    mapped = {board for _, board, _ in PCBS}
    missing = sorted(boards - mapped - EXCLUDED)
    if missing:
        sys.exit(f"No PCB mapped for {', '.join(missing)}: add it to PCBS or EXCLUDED")


def board_edges_mm(text):
    """The board's left, top, width and height."""
    points = []
    for item in re.finditer(r"\(gr_(?:line|arc)\b(.*?)\(layer \"Edge\.Cuts\"\)", text, re.S):
        points += re.findall(r"\((?:start|mid|end) (-?[\d.]+) (-?[\d.]+)\)", item.group(1))
    xs, ys = ([float(v) for v in axis] for axis in zip(*points))
    return min(xs), min(ys), max(xs) - min(xs), max(ys) - min(ys)


def parse(text):
    """A KiCad file as nested lists."""
    stack = [[]]
    for token in re.findall(r'"(?:\\.|[^"\\])*"|[()]|[^\s()]+', text):
        if token == "(":
            stack.append([])
        elif token == ")":
            item = stack.pop()
            stack[-1].append(item)
        else:
            stack[-1].append(token.strip('"'))
    return stack[0][0]


def children(item, key):
    return [child for child in item if isinstance(child, list) and child[:1] == [key]]


def header_pins(text, config):
    """Every header pin, with its roles and GPIO read from the copper."""
    pins = config["mcu"]["pins"]
    signals = [(f"sel_{chr(97 + bit)}", gpio) for bit, gpio in enumerate(pins["sel"])]
    signals += [(x, pins[x]) for x in ("x1", "x2") if x in pins]
    signals += [(f"a{line}", gpio) for line, gpio in enumerate(pins["addr"])]

    left, top, _, _ = board_edges_mm(text)
    mcu = {}
    found = []
    for footprint in children(parse(text), "footprint"):
        x, y, angle = ([float(v) for v in children(footprint, "at")[0][1:]] + [0.0])[:3]
        cos, sin = np.cos(np.radians(angle)), np.sin(np.radians(angle))
        refs = [p[2] for p in children(footprint, "property") if p[1] == "Reference"]
        header = "PinHeader" in footprint[1] and refs[0].startswith("J")
        for pad in children(footprint, "pad"):
            net = (children(pad, "net") or [["unconnected"]])[0][-1]
            for function in children(pad, "pinfunction"):
                mcu.setdefault(net, []).append(function[1])
            if header:
                px, py = (float(v) for v in children(pad, "at")[0][1:3])
                found.append((round(y - px * sin + py * cos - top, 2),
                              round(x + px * cos + py * sin - left, 2), net))

    result = []
    for y, x, net in sorted(found):
        roles, gpio, max_voltage = [], None, None
        if net in NET_ROLES:
            roles = [NET_ROLES[net]]
        elif net.startswith("unconnected"):
            roles = ["nc"]
        else:
            gpios = {int(m[1]): bool(m[2]) for m in
                     (re.match(r"GPIO(\d+)(_ADC)?", f) for f in mcu.get(net, [])) if m}
            role, gpio = next(((r, g) for r, g in signals if g in gpios), (None, None))
            if role:
                roles.append(role)
                max_voltage = 3.3 if any(gpios.values()) else 5
            roles += [r for f, r in (("SWD", "swdio"), ("SWCLK", "swclk")) if f in mcu.get(net, [])]
        if not roles:
            sys.exit(f"Header pin with unknown net {net}")
        result.append({"x": x, "y": y, "roles": roles, "gpio": gpio, "max_voltage": max_voltage})
    return result


def check_header(name, pins, config):
    expected = {(int(row), int(column)): roles
                for column, rows in config["jumper_header"]["columns"].items()
                for row, roles in rows.items() if roles != ["np"]}
    actual = {(int(p["y"] / PIN_PITCH_MM) + 1, int(p["x"] / PIN_PITCH_MM)): p["roles"] for p in pins}
    if actual != expected and name not in HEADER_DIFFERS:
        differ = sorted(k for k in actual.keys() | expected.keys() if actual.get(k) != expected.get(k))
        sys.exit(f"{name}'s header differs from its jumper_header: " + ", ".join(
            f"row {r} column {c} is {actual.get((r, c))} not {expected.get((r, c))}" for r, c in differ))


def find_headers(text, name, config):
    """Each header's picture name, area of the board in mm and pins."""
    _, _, width, height = board_edges_mm(text)
    pins = header_pins(text, config)
    upper = [p for p in pins if p["y"] < height / 2]
    check_header(name, upper, config)
    headers = []
    for image, group in ((f"{name}-header", upper),
                         (f"{name}-header-bottom", [p for p in pins if p not in upper])):
        if group:
            top = max(0, group[0]["y"] - HEADER_ABOVE_MM)
            bottom = min(height, group[-1]["y"] + HEADER_BELOW_MM)
            headers.append({"image": image, "top": round(top, 2), "width": round(width, 2),
                            "height": round(bottom - top, 2),
                            "pins": [{**p, "y": round(p["y"] - top, 2)} for p in group]})
    return headers


def variant(text, project, mask, finish):
    text = text.replace("${KIPRJMOD}", str(project))
    text = re.sub(r'(\(type "(?:Top|Bottom) Solder Mask"\)\s*\(color )"[^"]*"',
                  rf'\1"{mask}"', text)
    # A pin header's model hides its pins and the silkscreen around them.
    text = re.sub(r'(\(model "[^"]*PinHeader[^"]*")', r"\1 (hide yes)", text)
    return re.sub(r'\(copper_finish "[^"]*"\)', f'(copper_finish "{finish}")', text)


def render(cli, pcb, side, out, quality, size):
    subprocess.run([cli, "pcb", "render", "--side", side, "--quality", quality,
                    "--background", "transparent", "--width", str(size),
                    "--height", str(size), "-o", str(out), str(pcb)],
                   check=True, capture_output=True)
    img = np.asarray(Image.open(out).convert("RGBA")).astype(float) / 255
    # KiCad shades the background around the board with a partly transparent
    # shadow. Only the board itself is opaque.
    img[img[..., 3] < 0.98] = 0
    img[..., 3] = np.ceil(img[..., 3])
    return img


def coverage(a, b, full):
    return np.clip(np.abs(a[..., :3] - b[..., :3]).sum(-1) / full, 0, 1)


def save_coverage(cov, size, path):
    half = Image.fromarray((cov * 255).astype(np.uint8)).resize(
        (size[0] // 2, size[1] // 2), Image.LANCZOS)
    alpha = (np.round(np.asarray(half) / 255 * 3) / 3 * 255).astype(np.uint8)
    rgba = np.zeros(alpha.shape + (4,), np.uint8)
    rgba[..., 3] = alpha
    Image.fromarray(rgba, "RGBA").save(path, "WEBP", lossless=True)


def render_finishes(cli, src, side, tmp, quality, size):
    """One side of the board in each mask colour and copper finish, cropped to the board."""
    imgs = {}
    for key, mask, finish in (("grey", MASKS["grey"], "HAL SnPb"),
                              ("white", MASKS["white"], "HAL SnPb"),
                              ("black", MASKS["black"], "HAL SnPb"),
                              ("enig", MASKS["grey"], "ENIG")):
        pcb = tmp / f"{key}.kicad_pcb"
        pcb.write_text(variant(src.read_text(), src.parent, mask, finish))
        imgs[key] = render(cli, pcb, side, tmp / f"{key}.png", quality, size)
    box = Image.fromarray((imgs["grey"][..., 3] * 255).astype(np.uint8)).getbbox()
    return {k: v[box[1]:box[3], box[0]:box[2]] for k, v in imgs.items()}


def save_picture(crop, scale, out, name):
    size = (round(crop["grey"].shape[1] * scale), round(crop["grey"].shape[0] * scale))

    diff = np.abs(crop["white"][..., :3] - crop["black"][..., :3]).sum(-1)
    mask = coverage(crop["white"], crop["black"], np.median(diff[diff > 0.6]))
    pads = coverage(crop["enig"], crop["grey"], 0.15)

    Image.fromarray((crop["grey"] * 255).astype(np.uint8), "RGBA").resize(size, Image.LANCZOS) \
        .save(out / f"{name}.webp", "WEBP", quality=70)
    save_coverage(mask, size, out / f"{name}-mask.webp")
    save_coverage(pads, size, out / f"{name}-pads.webp")


def render_pcb(cli, src, name, out, tmp):
    _, _, width, _ = board_edges_mm(src.read_text())
    for side in ("top", "bottom"):
        crop = render_finishes(cli, src, side, tmp, "high", RENDER_PX)
        save_picture(crop, PX_PER_MM * width / crop["grey"].shape[1], out, f"{name}-{side}")


def render_headers(cli, src, headers, out, tmp):
    crop = render_finishes(cli, src, "top", tmp, "basic", HEADER_RENDER_PX)
    for header in headers:
        px_per_mm = crop["grey"].shape[1] / header["width"]
        top, bottom = (round(mm * px_per_mm) for mm in (header["top"], header["top"] + header["height"]))
        save_picture({k: v[top:bottom] for k, v in crop.items()},
                     HEADER_PX_PER_MM / px_per_mm, out, header["image"])


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", required=True, type=pathlib.Path, help="directory to write images to")
    parser.add_argument("--headers-only", action="store_true",
                        help="write only the header pictures and headers.json")
    parser.add_argument("--kicad-cli", help="kicad-cli to use, found on PATH or in KiCad.app by default")
    args = parser.parse_args()

    check_coverage()
    cli = args.kicad_cli or shutil.which("kicad-cli") or MAC_KICAD_CLI
    args.out.mkdir(parents=True, exist_ok=True)
    sources, headers = {}, {}
    for directory, board, name in PCBS:
        [src] = (VERIFIED / directory).rglob("*.kicad_pcb")
        config = json.loads((CONFIG / f"{board}.json").read_text())
        sources[name] = src
        headers[name] = find_headers(src.read_text(), name, config)
    (args.out / "headers.json").write_text(json.dumps(headers) + "\n")
    with tempfile.TemporaryDirectory() as tmp:
        for name, src in sources.items():
            print(name, flush=True)
            if not args.headers_only:
                render_pcb(cli, src, name, args.out, pathlib.Path(tmp))
            render_headers(cli, src, headers[name], args.out, pathlib.Path(tmp))


if __name__ == "__main__":
    main()
