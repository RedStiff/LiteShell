"""Cut the generated icons off their white background and pack them into one strip
(assets/page-icons.png): 256 px cells in ICON order, alpha from a flood fill of the white."""
import sys
from collections import deque

from PIL import Image, ImageFilter

ORDER = [
    "power", "network", "programs", "display", "personalize", "update", "controlpanel", "firewall", "printers", "fonts",
    "computer", "keyboard", "mouse", "headphones", "gamepad", "phone", "camera", "storage", "device", "clock", "users",
    "defaultapps", "security", "sound", "input", "recyclebin", "widgets", "services",
]
CELL = 256

src, dst = sys.argv[1], sys.argv[2]


def cut(path):
    im = Image.open(path).convert("RGB")
    w, h = im.size
    px = im.load()
    bg = [[False] * w for _ in range(h)]
    q = deque()
    for x in range(w):
        q.append((x, 0)); q.append((x, h - 1))
    for y in range(h):
        q.append((0, y)); q.append((w - 1, y))

    def light(p):
        return min(p) > 170 and max(p) - min(p) < 40

    while q:
        x, y = q.popleft()
        if bg[y][x] or not light(px[x, y]):
            continue
        bg[y][x] = True
        for nx, ny in ((x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)):
            if 0 <= nx < w and 0 <= ny < h and not bg[ny][nx]:
                q.append((nx, ny))
    mask = Image.new("L", (w, h), 0)
    m = mask.load()
    xs, ys = [], []
    for y in range(h):
        for x in range(w):
            if not bg[y][x]:
                m[x, y] = 255
                xs.append(x); ys.append(y)
    # A soft edge: the white halo the model draws around the tile fades out.
    mask = mask.filter(ImageFilter.MinFilter(3)).filter(ImageFilter.GaussianBlur(0.8))
    rgba = im.convert("RGBA")
    rgba.putalpha(mask)
    x0, x1, y0, y1 = min(xs), max(xs), min(ys), max(ys)
    side = max(x1 - x0, y1 - y0) + 1
    cx, cy = (x0 + x1) // 2, (y0 + y1) // 2
    box = (cx - side // 2, cy - side // 2, cx - side // 2 + side, cy - side // 2 + side)
    inner = CELL - CELL // 16
    cell = Image.new("RGBA", (CELL, CELL), (0, 0, 0, 0))
    cell.alpha_composite(rgba.crop(box).resize((inner, inner), Image.LANCZOS), ((CELL - inner) // 2, (CELL - inner) // 2))
    return cell


sheet = Image.new("RGBA", (CELL * len(ORDER), CELL), (0, 0, 0, 0))
for i, name in enumerate(ORDER):
    sheet.paste(cut(f"{src}/{name}.png"), (i * CELL, 0))
sheet.save(dst, optimize=True)
print("ok", sheet.size)
