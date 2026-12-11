# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow>=10", "fonttools>=4"]
# ///
"""Draws the cell grids `cargo run -p sikemux-tui --example capture` writes as PNGs.

    uv run scripts/tui-shots.py GRIDS_DIR OUT_DIR [--bg 15141b] [--backdrop [PICTURE]] [--only NAME]
    uv run scripts/tui-shots.py GRIDS_DIR OUT_DIR --only NAME --crop C0,R0,C1,R1 --suffix left

Cells are drawn the way a terminal does: text in JetBrains Mono (Menlo when it is not
installed) on a fixed grid, and box-drawing and block characters as shapes that fill their
cell, so lines join. `--backdrop` puts a picture behind every cell that has no fill of its
own, which is what a see-through terminal over a wallpaper shows: PICTURE when given (a
screenshot of the real terminal with its text blurred away is the truest), else a stand-in.

A grid captured with `--cell-px` carries the pictures a Kitty-graphics terminal is sent. They
are drawn over their placeholder cells as that terminal fits them; pass the same size as
`--cell` so they land pixel for pixel.
"""

from __future__ import annotations

import argparse
import base64
import io
import json
import math
import random
from pathlib import Path

from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFilter, ImageFont

SCALE = 2
CELL_W = 8 * SCALE
CELL_H = 17 * SCALE
FONT_PX = 13 * SCALE
PAD = 16 * SCALE
INK = (237, 236, 238)

HOME_FONTS = Path.home() / "Library/Fonts"
FACES = {
    (False, False): ["JetBrainsMonoNerdFont-Regular.ttf", "/System/Library/Fonts/Menlo.ttc"],
    (True, False): ["JetBrainsMonoNerdFont-Bold.ttf", "/System/Library/Fonts/Menlo.ttc"],
    (False, True): ["JetBrainsMonoNerdFont-Italic.ttf", "/System/Library/Fonts/Menlo.ttc"],
    (True, True): ["JetBrainsMonoNerdFont-BoldItalic.ttf", "/System/Library/Fonts/Menlo.ttc"],
}
FALLBACKS = [
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/SFNSMono.ttf",
    "/System/Library/Fonts/Apple Symbols.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
]


class Face:
    def __init__(self, path: Path, size: int):
        self.font = ImageFont.truetype(str(path), size)
        self.cmap = TTFont(str(path), fontNumber=0, lazy=True).getBestCmap()
        self.path = path
        self.size = size
        self._sized: dict[int, ImageFont.FreeTypeFont] = {}

    def has(self, ch: str) -> bool:
        return all(ord(c) in self.cmap for c in ch if ord(c) not in (0xFE0F, 0x200D))

    def at(self, size: int) -> ImageFont.FreeTypeFont:
        if size not in self._sized:
            self._sized[size] = ImageFont.truetype(str(self.path), size)
        return self._sized[size]


def first_existing(names: list[str]) -> Path:
    for name in names:
        path = Path(name) if name.startswith("/") else HOME_FONTS / name
        if path.exists():
            return path
    raise SystemExit(f"none of these fonts is installed: {names}")


def load_faces():
    main = {key: Face(first_existing(names), FONT_PX) for key, names in FACES.items()}
    fallbacks = [Face(Path(p), FONT_PX) for p in FALLBACKS if Path(p).exists()]
    return main, fallbacks


def blend(fg, bg, alpha):
    return tuple(round(f * alpha + b * (1 - alpha)) for f, b in zip(fg, bg))


LIGHT = max(1, round(SCALE * 1.0))
HEAVY = LIGHT * 2

# For each box character: the weight of its arm going left, right, up and down (0 none,
# 1 light, 2 heavy).
BOX = {
    "─": (1, 1, 0, 0), "━": (2, 2, 0, 0), "│": (0, 0, 1, 1), "┃": (0, 0, 2, 2),
    "┌": (0, 1, 0, 1), "┐": (1, 0, 0, 1), "└": (0, 1, 1, 0), "┘": (1, 0, 1, 0),
    "├": (0, 1, 1, 1), "┤": (1, 0, 1, 1), "┬": (1, 1, 0, 1), "┴": (1, 1, 1, 0),
    "┼": (1, 1, 1, 1), "╴": (1, 0, 0, 0), "╶": (0, 1, 0, 0), "╵": (0, 0, 1, 0),
    "╷": (0, 0, 0, 1), "╸": (2, 0, 0, 0), "╺": (0, 2, 0, 0), "╹": (0, 0, 2, 0),
    "╻": (0, 0, 0, 2), "┏": (0, 2, 0, 2), "┓": (2, 0, 0, 2), "┗": (0, 2, 2, 0),
    "┛": (2, 0, 2, 0), "┣": (0, 2, 2, 2), "┫": (2, 0, 2, 2),
}
# Rounded corners: which way the arc's centre lies from the cell's centre (x, y), and the
# quarter of the circle to draw, in Pillow's clockwise degrees.
ARCS = {"╭": (1, 1, 180, 270), "╮": (-1, 1, 270, 360), "╰": (1, -1, 90, 180), "╯": (-1, -1, 0, 90)}
DASHED = {"┄": 3, "┈": 4, "╌": 2}
# Block elements as (x0, y0, x1, y1) in eighths of the cell.
BLOCKS = {
    "█": (0, 0, 8, 8), "▀": (0, 0, 8, 4), "▄": (0, 4, 8, 8), "▌": (0, 0, 4, 8),
    "▐": (4, 0, 8, 8), "▁": (0, 7, 8, 8), "▂": (0, 6, 8, 8), "▃": (0, 5, 8, 8),
    "▅": (0, 3, 8, 8), "▆": (0, 2, 8, 8), "▇": (0, 1, 8, 8), "▉": (0, 0, 7, 8),
    "▊": (0, 0, 6, 8), "▋": (0, 0, 5, 8), "▍": (0, 0, 3, 8), "▎": (0, 0, 2, 8),
    "▏": (0, 0, 1, 8), "▔": (0, 0, 8, 1), "▕": (7, 0, 8, 8),
}


def draw_shape(draw: ImageDraw.ImageDraw, ch: str, x: int, y: int, fg) -> bool:
    cx, cy = x + CELL_W // 2, y + CELL_H // 2
    if ch in BOX:
        left, right, up, down = BOX[ch]
        widest_v = max(up, down)
        widest_h = max(left, right)
        half_v = (HEAVY if widest_v == 2 else LIGHT) / 2
        half_h = (HEAVY if widest_h == 2 else LIGHT) / 2

        def thick(weight):
            return HEAVY if weight == 2 else LIGHT

        if left:
            t = thick(left)
            draw.rectangle([x, cy - t // 2, cx + math.ceil(half_v) - 1, cy - t // 2 + t - 1], fill=fg)
        if right:
            t = thick(right)
            draw.rectangle([cx - math.floor(half_v), cy - t // 2, x + CELL_W - 1, cy - t // 2 + t - 1], fill=fg)
        if up:
            t = thick(up)
            draw.rectangle([cx - t // 2, y, cx - t // 2 + t - 1, cy + math.ceil(half_h) - 1], fill=fg)
        if down:
            t = thick(down)
            draw.rectangle([cx - t // 2, cy - math.floor(half_h), cx - t // 2 + t - 1, y + CELL_H - 1], fill=fg)
        return True
    if ch in ARCS:
        side_x, side_y, start, end = ARCS[ch]
        radius = CELL_W // 2
        half = LIGHT // 2
        ax = cx - half + (0 if side_x > 0 else -2 * radius + LIGHT - 1)
        ay = cy - half + (0 if side_y > 0 else -2 * radius + LIGHT - 1)
        draw.arc([ax, ay, ax + 2 * radius, ay + 2 * radius], start, end, fill=fg, width=LIGHT)
        if side_y > 0:
            draw.rectangle([cx - half, cy + radius - half, cx - half + LIGHT - 1, y + CELL_H - 1], fill=fg)
        else:
            draw.rectangle([cx - half, y, cx - half + LIGHT - 1, cy - radius + half], fill=fg)
        return True
    if ch in DASHED:
        parts = DASHED[ch]
        seg = CELL_W / parts
        for i in range(parts):
            x0 = round(x + i * seg)
            x1 = round(x + (i + 0.6) * seg)
            draw.rectangle([x0, cy - LIGHT // 2, x1, cy - LIGHT // 2 + LIGHT - 1], fill=fg)
        return True
    if ch in BLOCKS:
        x0, y0, x1, y1 = BLOCKS[ch]
        draw.rectangle(
            [
                x + round(CELL_W * x0 / 8),
                y + round(CELL_H * y0 / 8),
                x + round(CELL_W * x1 / 8) - 1,
                y + round(CELL_H * y1 / 8) - 1,
            ],
            fill=fg,
        )
        return True
    return False


# What a painted lavender wallpaper measured through a see-through Ghostty, darkest to lightest.
WALLPAPER_TONES = [(17, 14, 26), (28, 26, 54), (52, 39, 71), (83, 56, 74), (84, 73, 104), (92, 86, 105), (99, 96, 105)]


def backdrop(width: int, height: int, picture: Path | None) -> Image.Image:
    """The wallpaper seen through the terminal: `picture` cropped to fit, else a busy stand-in."""
    if picture:
        img = Image.open(picture).convert("RGB")
        scale = max(width / img.width, height / img.height)
        img = img.resize((round(img.width * scale), round(img.height * scale)), Image.LANCZOS)
        left, top = (img.width - width) // 2, (img.height - height) // 2
        return img.crop((left, top, left + width, top + height))
    rng = random.Random(7)
    img = Image.new("RGB", (width, height), WALLPAPER_TONES[2])
    draw = ImageDraw.Draw(img)
    for _ in range(420):
        r = rng.randint(width // 90, width // 14)
        cx, cy = rng.randint(0, width), rng.randint(0, height)
        draw.ellipse([cx - r, cy - r, cx + r, cy + r], fill=rng.choice(WALLPAPER_TONES))
    return img.filter(ImageFilter.GaussianBlur(width // 160))


PLACEHOLDER = "\U0010eeee"
# The marks after a placeholder say which row and column of its picture the cell shows.
ROW_COLUMN_MARKS = "\u0305\u030d\u030e\u0310"


def placed_pictures(images: dict) -> dict[int, Image.Image]:
    """Each picture as a Kitty terminal lays it over its cells: fitted whole, centred."""
    placed = {}
    for image_id, image in images.items():
        picture = Image.open(io.BytesIO(base64.b64decode(image["png"]))).convert("RGBA")
        box = (image["cols"] * CELL_W, image["rows"] * CELL_H)
        scale = min(box[0] / picture.width, box[1] / picture.height)
        size = (round(picture.width * scale), round(picture.height * scale))
        if size != picture.size:
            picture = picture.resize(size, Image.BILINEAR)
        fitted = Image.new("RGBA", box, (0, 0, 0, 0))
        fitted.paste(picture, ((box[0] - size[0]) // 2, (box[1] - size[1]) // 2))
        placed[int(image_id)] = fitted
    return placed


def render(data: dict, faces, bg, wallpaper: Path | bool | None) -> Image.Image:
    main, fallbacks = faces
    cols, rows = data["cols"], data["rows"]
    width, height = cols * CELL_W + PAD * 2, rows * CELL_H + PAD * 2
    if wallpaper:
        img = backdrop(width, height, wallpaper if isinstance(wallpaper, Path) else None)
    else:
        img = Image.new("RGB", (width, height), bg)
    draw = ImageDraw.Draw(img)
    regular = main[(False, False)]
    ascent, descent = regular.font.getmetrics()
    baseline = round((CELL_H - (ascent + descent)) / 2 + ascent)
    pictures = placed_pictures(data.get("images") or {})

    for r, row in enumerate(data["grid"]):
        y = PAD + r * CELL_H
        for c, cell in enumerate(row):
            ground = row[c - 1].get("bg") if cell.get("wc") and c else cell.get("bg")
            if ground:
                x = PAD + c * CELL_W
                draw.rectangle([x, y, x + CELL_W - 1, y + CELL_H - 1], fill=tuple(ground))

    for r, row in enumerate(data["grid"]):
        y = PAD + r * CELL_H
        for c, cell in enumerate(row):
            raw = cell.get("s") or ""
            if raw.startswith(PLACEHOLDER):
                red, green, blue = cell["fg"]
                picture = pictures[red << 16 | green << 8 | blue]
                left = ROW_COLUMN_MARKS.index(raw[2]) * CELL_W
                top = ROW_COLUMN_MARKS.index(raw[1]) * CELL_H
                part = picture.crop((left, top, left + CELL_W, top + CELL_H))
                img.paste(part, (PAD + c * CELL_W, y), part)
                continue
            ch = "".join(c for c in raw if ord(c) not in (0xFE0F, 0x200D))
            if cell.get("wc") or not ch.strip():
                if cell.get("u") and not cell.get("wc"):
                    x = PAD + c * CELL_W
                    fg = tuple(cell["fg"]) if cell.get("fg") else INK
                    draw.rectangle([x, y + baseline + 3, x + CELL_W - 1, y + baseline + 3 + LIGHT - 1], fill=fg)
                continue
            x = PAD + c * CELL_W
            span = 2 if cell.get("w") or "\ufe0f" in raw else 1
            fg = tuple(cell["fg"]) if cell.get("fg") else INK
            if cell.get("d"):
                under = tuple(cell["bg"]) if cell.get("bg") else img.getpixel((x, y))
                fg = blend(fg, under, 0.55)
            if span == 1 and draw_shape(draw, ch, x, y, fg):
                continue
            face = main[(bool(cell.get("b")), bool(cell.get("i")))]
            if face.has(ch):
                draw.text((x, y + baseline), ch, font=face.font, fill=fg, anchor="ls")
            else:
                chosen = next((f for f in fallbacks if f.has(ch)), regular)
                size = FONT_PX
                font = chosen.at(size)
                room = CELL_W * span
                advance = font.getlength(ch)
                while advance > room + 1 and size > 8:
                    size -= 1
                    font = chosen.at(size)
                    advance = font.getlength(ch)
                draw.text((x + (room - advance) / 2, y + baseline), ch, font=font, fill=fg, anchor="ls")
            if cell.get("u"):
                draw.rectangle(
                    [x, y + baseline + 3, x + CELL_W * span - 1, y + baseline + 3 + LIGHT - 1], fill=fg
                )
    return img


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("grids", type=Path)
    ap.add_argument("out", type=Path)
    ap.add_argument("--bg", default="15141b", help="the terminal's own background, as hex")
    ap.add_argument("--backdrop", nargs="?", const=True, type=Path)
    ap.add_argument("--cell", help="one cell's size in pixels, as WxH; 16x34 unless given")
    ap.add_argument("--only", action="append")
    ap.add_argument("--crop", help="C0,R0,C1,R1 in cells")
    ap.add_argument("--suffix", default="")
    args = ap.parse_args()

    if args.cell:
        global CELL_W, CELL_H, FONT_PX
        CELL_W, CELL_H = (int(v) for v in args.cell.split("x"))
        FONT_PX = round(CELL_W * 13 / 8)
    bg = tuple(int(args.bg[i : i + 2], 16) for i in (0, 2, 4))
    faces = load_faces()
    args.out.mkdir(parents=True, exist_ok=True)
    for path in sorted(args.grids.glob("*.json")):
        if path.name.startswith("view_"):
            continue
        if args.only and path.stem not in args.only:
            continue
        data = json.loads(path.read_text())
        img = render(data, faces, bg, args.backdrop)
        if args.crop:
            c0, r0, c1, r1 = (int(v) for v in args.crop.split(","))
            img = img.crop(
                (
                    max(0, PAD + c0 * CELL_W - PAD // 2),
                    max(0, PAD + r0 * CELL_H - PAD // 2),
                    min(img.width, PAD + c1 * CELL_W + PAD // 2),
                    min(img.height, PAD + r1 * CELL_H + PAD // 2),
                )
            )
        name = path.stem + (f"_{args.suffix}" if args.suffix else "") + ".png"
        img.save(args.out / name, optimize=True)
        print(args.out / name)


if __name__ == "__main__":
    main()
