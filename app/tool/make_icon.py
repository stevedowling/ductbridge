# Regenerates the launcher icons: python3 tool/make_icon.py . (needs Pillow).
# Draws the app icon: a teal rounded square with three airflow lines.
# Generated, no third-party artwork.
import sys, glob
from PIL import Image, ImageDraw
root = sys.argv[1]
S = 1024 * 4

def draw(full_bleed):
    im = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    top, bot = (0x0E, 0x7C, 0x86), (0x08, 0x4B, 0x5E)
    grad = Image.new('RGBA', (S, S))
    gd = ImageDraw.Draw(grad)
    for y in range(S):
        t = y / S
        gd.line([(0, y), (S, y)], fill=tuple(int(a + (b - a) * t) for a, b in zip(top, bot)) + (255,))
    mask = Image.new('L', (S, S), 0)
    md = ImageDraw.Draw(mask)
    if full_bleed:
        md.rectangle([0, 0, S, S], fill=255)
    else:
        m = int(S * 0.06)
        md.rounded_rectangle([m, m, S - m, S - m], radius=int(S * 0.2), fill=255)
    im.paste(grad, (0, 0), mask)
    w = int(S * 0.055)
    white = (255, 255, 255, 255)
    # Airflow: three waves.
    import math
    for i, y0 in enumerate([0.36, 0.5, 0.64]):
        pts = []
        x0, x1 = 0.24, 0.76
        for k in range(2000):
            t = k / 1999
            x = x0 + (x1 - x0) * t
            y = y0 + 0.035 * math.sin(t * 2 * math.pi)
            pts.append((x * S, y * S))
        for p in pts:
            d.ellipse([p[0] - w / 2, p[1] - w / 2, p[0] + w / 2, p[1] + w / 2], fill=white)
    return im

def save(im, path, size):
    im.resize((size, size), Image.LANCZOS).save(path)

rounded = draw(False)
square = draw(True).convert('RGB')
for p in glob.glob(f'{root}/android/app/src/main/res/mipmap-*/ic_launcher.png'):
    save(rounded, p, Image.open(p).size[0])
for p in glob.glob(f'{root}/ios/Runner/Assets.xcassets/AppIcon.appiconset/*.png'):
    save(square, p, Image.open(p).size[0])
