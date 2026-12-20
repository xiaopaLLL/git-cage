"""Render 130x29 tmux capture-pane -e frames using a fixed ANSI terminal palette."""
from functools import lru_cache
import re

from PIL import Image, ImageDraw, ImageFont

COLORS = (
    "#151822", "#ff8193", "#a6e3a1", "#f9d793", "#89b4fa", "#cba6f7", "#86e1e5", "#aeb9d4",
    "#566889", "#ffa5b4", "#beefad", "#ffe2ae", "#a1ceff", "#d6b3ff", "#a1f3fa", "#eff3ff",
    "#dae3fa", "#161a26",
)
FONTS = [ImageFont.truetype(f"DejaVuSansMono{style}.ttf", 18) for style in ("", "-Bold")]
SGR = re.compile(r"\x1b\[([0-9;]*)m")
WIDTH, HEIGHT, PAD = 11, 22, 20


@lru_cache(maxsize=4096)
def cell(char, fg, bg, bold):
    tile = Image.new("RGB", (WIDTH, HEIGHT), COLORS[bg])
    ImageDraw.Draw(tile).text((0, 0), char, font=FONTS[bold], fill=COLORS[fg])
    return tile


def render(raw, window=False):
    bar = 44 if window else 0
    image = Image.new("RGB", (130 * WIDTH + 2 * PAD, 29 * HEIGHT + 2 * PAD + bar), COLORS[17])
    if window:
        draw = ImageDraw.Draw(image)
        draw.rectangle((0, 0, image.width, bar), fill="#202535")
        draw.line((0, bar, image.width, bar), fill="#354057")
        for x, color in zip((27, 52, 77), ("#ff6860", "#ffbf44", "#34c858")):
            draw.ellipse((x - 7, 15, x + 7, 29), fill=color)
        draw.text((image.width // 2, bar // 2), "git-cage 0.3.2  ·  ~/cache",
                  anchor="mm", font=FONTS[0], fill=COLORS[7])
    fg, bg, bold = 16, 17, False
    for row, line in enumerate(raw.split("\n")):
        x = PAD
        for i, value in enumerate(SGR.split(line)):
            if i % 2 == 0:
                for char in value:
                    if char != " " or bg != 17:
                        image.paste(cell(char, fg, bg, bold), (x, bar + PAD + row * HEIGHT))
                    x += WIDTH
                continue
            codes = iter(map(int, (value or "0").split(";")))
            for code in codes:
                if code == 0:
                    fg, bg, bold = 16, 17, False
                elif code in (1, 22):
                    bold = code == 1
                elif code == 39:
                    fg = 16
                elif code == 49:
                    bg = 17
                elif 30 <= code <= 37:
                    fg = code - 30
                elif 90 <= code <= 97:
                    fg = code - 90 + 8
                elif 40 <= code <= 47:
                    bg = code - 40
                elif code in (38, 48) and next(codes) == 5:
                    if code == 38:
                        fg = next(codes)
                    else:
                        bg = next(codes)
                else:
                    raise ValueError(f"Unexpected SGR {value!r}")
    return image


def export(frames, shots, out):
    images, delays = [], []
    previous = None
    for raw, ms in frames:
        if raw == previous:
            delays[-1] += ms
            continue
        previous = raw
        if not raw.strip():
            continue
        for name, capture in shots.items():
            if raw == capture:
                render(raw).save(out / f"{name}.png")
        image = render(raw, window=True)
        images.append(image.quantize(colors=256, method=Image.Quantize.FASTOCTREE))
        delays.append(ms)
    images[0].save(out / "demo.gif", save_all=True, append_images=images[1:],
                   duration=delays, loop=0, optimize=True)
    print(f"Recorded {len(images)} distinct terminal frames in {sum(delays) / 1000:.1f}s")
