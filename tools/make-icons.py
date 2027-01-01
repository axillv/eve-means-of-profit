#!/usr/bin/env python3
"""Generate the app icons and README logo from assets/logo.svg.

Run from anywhere:

    python3 tools/make-icons.py

Rewrites all five generated files in place:
    packaging/linux/eve-means-of-profit.svg
    crates/app/assets/icon-256.png
    crates/app/assets/icon.ico
    packaging/macos/icon.icns
    docs/logo.svg

Raster sizes are rendered with headless Chrome or Chromium. Find it on macOS at
/Applications/Google Chrome.app/Contents/MacOS/Google Chrome, on Linux as
google-chrome, chromium or chromium-browser, or set CHROME=/path/to/chrome.

Every output carries the FNV-1a 64 checksum of assets/logo.svg as the ASCII
marker mop-master:<hex>. Check all five without Chrome:

    python3 tools/make-icons.py --check
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MASTER = ROOT / "assets/logo.svg"
LINUX_SVG = ROOT / "packaging/linux/eve-means-of-profit.svg"
ICON_256 = ROOT / "crates/app/assets/icon-256.png"
ICON_ICO = ROOT / "crates/app/assets/icon.ico"
ICON_ICNS = ROOT / "packaging/macos/icon.icns"
README_LOGO = ROOT / "docs/logo.svg"
OUTPUTS = [LINUX_SVG, ICON_256, ICON_ICO, ICON_ICNS, README_LOGO]

MARKER_KEY = "mop-master"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"

# Chunk types of the macOS icon in the order Apple's iconutil writes them.
# Finder draws the 16 and 32 pixel icons from ARGB chunks (ic04, ic05); the
# PNG form (icp4, icp5) renders as corrupt pixels at 1x in Finder, so those
# two sizes stay ARGB PackBits like the previous icon. The other sizes are PNG.
ICNS_PNG_SIZES = {
    b"ic12": 64,
    b"ic07": 128,
    b"ic13": 256,
    b"ic08": 256,
    b"ic14": 512,
    b"ic09": 512,
    b"ic10": 1024,
    b"ic11": 32,
}
ICNS_ARGB_SIZES = {b"ic04": 16, b"ic05": 32}
ICNS_ORDER = [
    b"ic12",
    b"ic07",
    b"ic13",
    b"ic08",
    b"ic04",
    b"ic14",
    b"ic09",
    b"ic05",
    b"ic10",
    b"ic11",
]


def fnv1a64(data: bytes) -> str:
    """The 16-digit lowercase hex FNV-1a 64 checksum, with CRLF read as LF."""
    data = data.replace(b"\r\n", b"\n")
    value = 0xCBF29CE484222325
    for byte in data:
        value ^= byte
        value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def master_parts(master: str) -> tuple[str, str, str]:
    """Return the mark-icon group, mark-small group and lockup body."""
    icon = re.search(r'<g id="mark-icon"[^>]*>.*?</g>', master, re.S)
    small = re.search(r'<g id="mark-small"[^>]*>.*?</g>', master, re.S)
    body = re.search(r"</defs>\s*(.*?)\s*</svg>", master, re.S)
    if icon is None or small is None or body is None:
        raise SystemExit(
            "assets/logo.svg must hold <g id=\"mark-icon\">, <g id=\"mark-small\"> "
            "and the lockup after </defs>"
        )
    return icon.group(0), small.group(0), body.group(1)


def without_id(group: str, group_id: str) -> str:
    return re.sub(rf' id="{re.escape(group_id)}"', "", group, count=1)


def badge_svg(viewbox: int, radius: float, mark: str) -> str:
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {viewbox} {viewbox}">'
        f'<rect width="{viewbox}" height="{viewbox}" rx="{radius}" fill="#131416"/>'
        f"{mark}</svg>"
    )


def linux_svg_text(mark_icon: str, digest: str) -> str:
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        f"<!-- {MARKER_KEY}:{digest} -->\n"
        f"{badge_svg(64, 10, mark_icon)}\n"
    )


def readme_svg_text(body: str, digest: str) -> str:
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        f"<!-- {MARKER_KEY}:{digest} -->\n"
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 388">\n'
        f"{body}\n</svg>\n"
    )


def find_chrome() -> str:
    from_env = os.environ.get("CHROME")
    if from_env:
        path = Path(from_env)
        if path.is_file():
            return str(path)
        found = shutil.which(from_env)
        if found:
            return found
        raise SystemExit(f"CHROME is set to {from_env!r}, but no executable is there.")

    candidates = []
    if sys.platform == "darwin":
        candidates.append("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        candidates.append("/Applications/Chromium.app/Contents/MacOS/Chromium")
    for name in (
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ):
        found = shutil.which(name)
        if found:
            candidates.append(found)
    for candidate in candidates:
        if Path(candidate).is_file():
            return candidate
    raise SystemExit(
        "Chrome or Chromium was not found. Install Google Chrome or Chromium, "
        "or set CHROME=/path/to/chrome."
    )


def png_chunks(data: bytes) -> list[tuple[bytes, bytes]]:
    if not data.startswith(PNG_SIGNATURE):
        raise ValueError("not a PNG file")
    chunks = []
    offset = len(PNG_SIGNATURE)
    while offset + 12 <= len(data):
        length = struct.unpack(">I", data[offset : offset + 4])[0]
        kind = data[offset + 4 : offset + 8]
        payload = data[offset + 8 : offset + 8 + length]
        if offset + 12 + length > len(data):
            raise ValueError("truncated PNG chunk")
        stored_crc = struct.unpack(
            ">I", data[offset + 8 + length : offset + 12 + length]
        )[0]
        if zlib.crc32(kind + payload) & 0xFFFFFFFF != stored_crc:
            raise ValueError(f"bad CRC in PNG chunk {kind!r}")
        chunks.append((kind, payload))
        offset += 12 + length
        if kind == b"IEND":
            break
    if not chunks or chunks[0][0] != b"IHDR":
        raise ValueError("PNG has no IHDR chunk")
    return chunks


def png_chunk(kind: bytes, payload: bytes) -> bytes:
    return (
        struct.pack(">I", len(payload))
        + kind
        + payload
        + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)
    )


def stamp_png(data: bytes, digest: str) -> bytes:
    """Check the Chrome PNG is 8-bit RGBA, then add the master tEXt chunk."""
    chunks = png_chunks(data)
    width, height, bit_depth, colour_type, _, _, interlace = struct.unpack(
        ">IIBBBBB", chunks[0][1]
    )
    if bit_depth != 8 or colour_type != 6 or interlace != 0:
        raise SystemExit(
            f"expected an 8-bit RGBA non-interlaced PNG, got bit depth {bit_depth}, "
            f"colour type {colour_type}, interlace {interlace}"
        )
    text = MARKER_KEY.encode("ascii") + b"\0" + digest.encode("ascii")
    out = bytearray(PNG_SIGNATURE)
    for kind, payload in chunks:
        if kind == b"tEXt" and payload.split(b"\0", 1)[0] == MARKER_KEY.encode():
            continue
        out += png_chunk(kind, payload)
        if kind == b"IHDR":
            out += png_chunk(b"tEXt", text)
    return bytes(out)


def png_size(data: bytes) -> tuple[int, int]:
    chunks = png_chunks(data)
    width, height = struct.unpack(">II", chunks[0][1][:8])
    return width, height


def decode_png_rgba(data: bytes) -> tuple[int, int, bytearray]:
    """Decode an 8-bit RGBA non-interlaced PNG to raw pixels."""
    chunks = png_chunks(data)
    width, height, bit_depth, colour_type, _, _, interlace = struct.unpack(
        ">IIBBBBB", chunks[0][1]
    )
    if bit_depth != 8 or colour_type != 6 or interlace != 0:
        raise SystemExit(
            f"expected an 8-bit RGBA non-interlaced PNG, got bit depth {bit_depth}, "
            f"colour type {colour_type}, interlace {interlace}"
        )
    compressed = b"".join(payload for kind, payload in chunks if kind == b"IDAT")
    raw = zlib.decompress(compressed)
    stride = width * 4
    if len(raw) != height * (stride + 1):
        raise SystemExit("Chrome's screenshot has an unexpected pixel data size")
    pixels = bytearray(width * height * 4)
    previous = bytearray(stride)
    offset = 0
    for y in range(height):
        filter_type = raw[offset]
        offset += 1
        line = bytearray(raw[offset : offset + stride])
        offset += stride
        if filter_type == 1:
            for x in range(4, stride):
                line[x] = (line[x] + line[x - 4]) & 0xFF
        elif filter_type == 2:
            for x in range(stride):
                line[x] = (line[x] + previous[x]) & 0xFF
        elif filter_type == 3:
            for x in range(stride):
                left = line[x - 4] if x >= 4 else 0
                line[x] = (line[x] + ((left + previous[x]) >> 1)) & 0xFF
        elif filter_type == 4:
            for x in range(stride):
                left = line[x - 4] if x >= 4 else 0
                above = previous[x]
                corner = previous[x - 4] if x >= 4 else 0
                estimate = left + above - corner
                da = abs(estimate - left)
                db = abs(estimate - above)
                dc = abs(estimate - corner)
                if da <= db and da <= dc:
                    predictor = left
                elif db <= dc:
                    predictor = above
                else:
                    predictor = corner
                line[x] = (line[x] + predictor) & 0xFF
        elif filter_type != 0:
            raise SystemExit(f"unsupported PNG filter type {filter_type}")
        pixels[y * stride : (y + 1) * stride] = line
        previous = line
    return width, height, pixels


def encode_png_rgba(width: int, height: int, pixels: bytes | bytearray) -> bytes:
    """Encode 8-bit RGBA pixels as a PNG with filter type 0 on every row."""
    stride = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        raw += pixels[y * stride : (y + 1) * stride]
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        PNG_SIGNATURE
        + png_chunk(b"IHDR", header)
        + png_chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + png_chunk(b"IEND", b"")
    )


def render_sheet(
    chrome: str,
    workdir: Path,
    specs: list[tuple[str, str, int, bool]],
) -> dict[str, bytes]:
    """Render every icon side by side in one Chrome screenshot and crop them.

    Each spec is (name, svg_text, pixel_size, margin). Icons with a margin sit
    on Apple's grid: 824 of 1024, centred, with a transparent border.
    """
    positions: dict[str, int] = {}
    cells = []
    x = 0
    for name, svg_text, size, margin in specs:
        (workdir / f"{name}.svg").write_text(svg_text, encoding="utf-8")
        positions[name] = x
        if margin:
            image = (
                f'<img src="{name}.svg" style="display:block;width:80.46875%;height:80.46875%;'
                'margin:9.765625%;box-sizing:border-box">'
            )
        else:
            image = (
                f'<img src="{name}.svg" style="display:block;'
                f'width:{size}px;height:{size}px">'
            )
        cells.append(
            f'<div style="position:absolute;left:{x}px;top:0;'
            f'width:{size}px;height:{size}px">{image}</div>'
        )
        x += size
    sheet_width = x
    sheet_height = max(size for _, _, size, _ in specs)
    html_file = workdir / "sheet.html"
    png_file = workdir / "sheet.png"
    html_file.write_text(
        "<!doctype html><meta charset=utf-8><style>"
        "html,body{margin:0;padding:0;background:transparent;overflow:hidden}"
        "</style>"
        + "".join(cells),
        encoding="utf-8",
    )
    profile = workdir / "profile"
    profile.mkdir()
    command = [
        chrome,
        "--headless=new",
        "--disable-gpu",
        "--hide-scrollbars",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-extensions",
        "--force-device-scale-factor=1",
        "--default-background-color=00000000",
        # Keep a fresh profile from stalling on network or keychain lookups.
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-sync",
        "--disable-features=Translate,MediaRouter,OptimizationHints,AcceptCHFrame",
        "--use-mock-keychain",
        "--password-store=basic",
        "--disable-breakpad",
        "--disable-crash-reporter",
        "--no-service-autorun",
        "--disable-client-side-phishing-detection",
        "--disable-domain-reliability",
        f"--user-data-dir={profile}",
        f"--window-size={sheet_width},{sheet_height}",
        f"--screenshot={png_file}",
        html_file.as_uri(),
    ]
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=180)
    except subprocess.TimeoutExpired as error:
        raise SystemExit("Chrome did not finish rendering the icons within 180 s") from error
    if result.returncode != 0 or not png_file.is_file():
        detail = (result.stderr or result.stdout).strip()
        raise SystemExit(f"Chrome failed to render the icons:\n{detail}")
    data = png_file.read_bytes()
    actual = png_size(data)
    if actual != (sheet_width, sheet_height):
        raise SystemExit(
            f"Chrome rendered {actual[0]}x{actual[1]} instead of "
            f"{sheet_width}x{sheet_height}"
        )
    width, height, pixels = decode_png_rgba(data)
    if (width, height) != (sheet_width, sheet_height):
        raise SystemExit("Chrome's screenshot size does not match its header")
    cropped: dict[str, bytes] = {}
    for name, _, size, _ in specs:
        left = positions[name]
        cell = bytearray(size * size * 4)
        for row in range(size):
            start = (row * width + left) * 4
            cell[row * size * 4 : (row + 1) * size * 4] = pixels[
                start : start + size * 4
            ]
        cropped[name] = encode_png_rgba(size, size, cell)
    return cropped


def build_ico(images: list[tuple[int, bytes]]) -> bytes:
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = []
    body = bytearray()
    for size, png in images:
        byte = 0 if size >= 256 else size
        entries.append(
            struct.pack("<BBBBHHII", byte, byte, 0, 0, 1, 32, len(png), offset)
        )
        body += png
        offset += len(png)
    return header + b"".join(entries) + bytes(body)


def packbits_channel(channel: bytes) -> bytes:
    """Encode one channel in the RLE form used by ARGB icon chunks."""
    out = bytearray()
    index = 0
    total = len(channel)
    while index < total:
        run = 1
        while (
            index + run < total
            and channel[index + run] == channel[index]
            and run < 130
        ):
            run += 1
        if run >= 3:
            out.append(run + 125)
            out.append(channel[index])
            index += run
            continue
        start = index
        index += 1
        while index < total and index - start < 128:
            ahead = 1
            while (
                index + ahead < total
                and channel[index + ahead] == channel[index]
                and ahead < 130
            ):
                ahead += 1
            if ahead >= 3:
                break
            index += 1
        out.append(index - start - 1)
        out.extend(channel[start:index])
    return bytes(out)


def argb_icon_payload(png: bytes) -> bytes:
    """An ic04 or ic05 chunk: 4-byte marker, then RLE alpha, red, green, blue."""
    _, _, pixels = decode_png_rgba(png)
    channels = [bytes(pixels[offset::4]) for offset in (3, 0, 1, 2)]
    return b"ARGB" + b"".join(packbits_channel(channel) for channel in channels)


def build_icns(rendered_pngs: dict[int, bytes]) -> bytes:
    body = bytearray()
    for kind in ICNS_ORDER:
        if kind in ICNS_ARGB_SIZES:
            payload = argb_icon_payload(rendered_pngs[ICNS_ARGB_SIZES[kind]])
        else:
            payload = rendered_pngs[ICNS_PNG_SIZES[kind]]
        body += kind + struct.pack(">I", len(payload) + 8) + payload
    return b"icns" + struct.pack(">I", 8 + len(body)) + bytes(body)


def ico_entries(data: bytes) -> list[tuple[int, bytes]] | None:
    if len(data) < 6:
        return None
    reserved, kind, count = struct.unpack("<HHH", data[:6])
    if reserved != 0 or kind != 1 or count == 0:
        return None
    if len(data) < 6 + 16 * count:
        return None
    entries = []
    for index in range(count):
        entry = data[6 + 16 * index : 6 + 16 * (index + 1)]
        width, height, _, _, _, _, size, offset = struct.unpack("<BBBBHHII", entry)
        width = width or 256
        height = height or 256
        if width != height or offset + size > len(data):
            return None
        entries.append((width, data[offset : offset + size]))
    return entries


def icns_chunks(data: bytes) -> list[tuple[bytes, bytes]] | None:
    if len(data) < 8 or data[:4] != b"icns":
        return None
    declared = struct.unpack(">I", data[4:8])[0]
    if declared != len(data):
        return None
    chunks = []
    offset = 8
    while offset < len(data):
        if offset + 8 > len(data):
            return None
        kind = data[offset : offset + 4]
        size = struct.unpack(">I", data[offset + 4 : offset + 8])[0]
        if size < 8 or offset + size > len(data):
            return None
        chunks.append((kind, data[offset + 8 : offset + size]))
        offset += size
    return chunks


def png_marker(png: bytes) -> str | None:
    try:
        chunks = png_chunks(png)
    except ValueError:
        return None
    for kind, payload in chunks:
        if kind == b"tEXt":
            keyword, _, text = payload.partition(b"\0")
            if keyword == MARKER_KEY.encode("ascii"):
                try:
                    return text.decode("ascii")
                except UnicodeDecodeError:
                    return None
    return None


def svg_marker(text: str) -> str | None:
    match = re.search(rf"<!--\s*{re.escape(MARKER_KEY)}:([0-9a-f]{{16}})\s*-->", text)
    return match.group(1) if match else None


def file_is_current(path: Path, digest: str) -> bool:
    if not path.is_file():
        return False
    data = path.read_bytes()
    if path.suffix == ".svg":
        try:
            return svg_marker(data.decode("utf-8")) == digest
        except UnicodeDecodeError:
            return False
    if path == ICON_256:
        return png_marker(data) == digest
    if path == ICON_ICO:
        entries = ico_entries(data)
        return bool(entries) and all(png_marker(png) == digest for _, png in entries)
    if path == ICON_ICNS:
        chunks = icns_chunks(data)
        if not chunks or [kind for kind, _ in chunks] != ICNS_ORDER:
            return False
        for kind, payload in chunks:
            if kind in ICNS_ARGB_SIZES:
                if not payload.startswith(b"ARGB"):
                    return False
            elif png_marker(payload) != digest:
                return False
        return True
    return False


def check_outputs() -> int:
    digest = fnv1a64(MASTER.read_bytes())
    stale = [path for path in OUTPUTS if not file_is_current(path, digest)]
    if stale:
        for path in stale:
            print(path.relative_to(ROOT).as_posix())
        print(
            f"{len(stale)} of {len(OUTPUTS)} icon files do not match {MASTER.relative_to(ROOT).as_posix()}; "
            "run: python3 tools/make-icons.py",
            file=sys.stderr,
        )
        return 1
    print(f"all {len(OUTPUTS)} icon files match {MASTER.relative_to(ROOT).as_posix()} ({digest})")
    return 0


def generate() -> None:
    master_bytes = MASTER.read_bytes()
    digest = fnv1a64(master_bytes)
    master = master_bytes.decode("utf-8")
    mark_icon_raw, mark_small_raw, body = master_parts(master)
    mark_icon = without_id(mark_icon_raw, "mark-icon")
    mark_small = without_id(mark_small_raw, "mark-small")

    icon64_svg = badge_svg(64, 10, mark_icon)
    small32_svg = badge_svg(32, 6, mark_small)
    # macOS rounds its corners more: 185.4 of the badge's 824 pixels.
    mac_svg = badge_svg(64, 14.4, mark_icon)

    chrome = find_chrome()
    workdir = Path(tempfile.mkdtemp(prefix="make-icons-"))
    try:
        specs = [
            ("icon-256", icon64_svg, 256, False),
            ("ico-48", icon64_svg, 48, False),
            ("ico-32", icon64_svg, 32, False),
            ("ico-24", small32_svg, 24, False),
            ("ico-16", small32_svg, 16, False),
        ]
        for size in (16, 32, 64, 128, 256, 512, 1024):
            specs.append((f"mac-{size}", mac_svg, size, True))
        rendered = render_sheet(chrome, workdir, specs)
        pngs = {name: stamp_png(data, digest) for name, data in rendered.items()}
        icon_256_png = pngs["icon-256"]
        ico_pngs = {
            256: icon_256_png,
            48: pngs["ico-48"],
            32: pngs["ico-32"],
            24: pngs["ico-24"],
            16: pngs["ico-16"],
        }
        mac_pngs = {
            size: pngs[f"mac-{size}"] for size in (16, 32, 64, 128, 256, 512, 1024)
        }

        outputs = {
            LINUX_SVG: linux_svg_text(mark_icon, digest).encode("utf-8"),
            ICON_256: icon_256_png,
            ICON_ICO: build_ico([(size, ico_pngs[size]) for size in (256, 48, 32, 24, 16)]),
            ICON_ICNS: build_icns(mac_pngs),
            README_LOGO: readme_svg_text(body, digest).encode("utf-8"),
        }
        for path in OUTPUTS:
            path.write_bytes(outputs[path])
            print(f"wrote {path.relative_to(ROOT).as_posix()}")
    finally:
        shutil.rmtree(workdir, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Generate the app icons and README logo from assets/logo.svg."
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="check the five generated files against the master without Chrome",
    )
    args = parser.parse_args()
    if args.check:
        return check_outputs()
    generate()
    return 0


if __name__ == "__main__":
    sys.exit(main())
