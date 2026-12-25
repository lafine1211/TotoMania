"""アイコンを描いて、256 px と 100 px の PNG に書き出す。使い方: python3 scripts/make_icon.py packaging(Pillow が必要)"""
import math
import sys

from PIL import Image, ImageDraw

S = 1024
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle((20, 20, S - 20, S - 20), 200, fill=(18, 92, 60))
# 伸びていく棒グラフ
for i, h in enumerate((170, 280, 420, 620)):
    x = 150 + i * 190
    d.rounded_rectangle((x, 860 - h, x + 140, 860), 24, fill=(255, 210, 0) if i == 3 else (120, 190, 150))
# サッカーボール
cx, cy, r = 340, 330, 200
d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=(245, 245, 245), outline=(20, 30, 28), width=14)


def pentagon(x, y, size, turn):
    return [(x + size * math.sin(turn + k * math.tau / 5), y - size * math.cos(turn + k * math.tau / 5)) for k in range(5)]


ball = Image.new("L", (S, S), 0)
ImageDraw.Draw(ball).ellipse((cx - r + 10, cy - r + 10, cx + r - 10, cy + r - 10), fill=255)
marks = Image.new("RGBA", (S, S), (0, 0, 0, 0))
m = ImageDraw.Draw(marks)
m.polygon(pentagon(cx, cy, 72, 0), fill=(20, 30, 28))
for k in range(5):
    a = k * math.tau / 5
    s, c = math.sin(a), -math.cos(a)
    m.line((cx + 70 * s, cy + 70 * c, cx + 150 * s, cy + 150 * c), fill=(20, 30, 28), width=14)
    m.polygon(pentagon(cx + 190 * s, cy + 190 * c, 66, a + math.pi), fill=(20, 30, 28))
img.paste(marks, (0, 0), Image.composite(marks.getchannel("A"), Image.new("L", (S, S), 0), ball))
for size, name in ((256, "totomania_256.png"), (100, "totomania.png")):
    img.resize((size, size), Image.LANCZOS).save(f"{sys.argv[1]}/{name}")
