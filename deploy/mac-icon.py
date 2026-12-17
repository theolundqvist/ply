"""Regenerate the checked-in Dock/Finder icon: uv run --with pillow deploy/mac-icon.py"""
from io import BytesIO
from pathlib import Path
from struct import pack

from PIL import Image, ImageChops, ImageDraw, ImageFilter

root = Path(__file__).resolve().parents[1]
source = Image.open(root / 'ios/Ply/Assets.xcassets/AppIcon.appiconset/AppIcon.png')
# iOS applies its own mask. macOS expects a transparent canvas with an inset
# 824px face, continuous corners, edge lighting and a small contact shadow.
size = 1024
mask = Image.new('L', (size * 4, size * 4))
draw = ImageDraw.Draw(mask)
for i in range(824 * 4):
    dy = abs(i + .5 - 412 * 4) / 4
    dx = 202 + 210 * (1 - (max(0, dy - 202) / 210) ** 2.5) ** (1 / 2.5)
    draw.line((int(2048 - dx * 4), 400 + i, int(2048 + dx * 4), 400 + i), fill=255)
mask = mask.resize((size, size), Image.Resampling.LANCZOS)
face = Image.new('RGBA', mask.size)
face.paste(source.resize((824, 824), Image.Resampling.LANCZOS), (100, 100))
face.putalpha(mask)
rim = ImageChops.subtract(mask, mask.filter(ImageFilter.MinFilter(21)))
highlight = Image.new('RGBA', mask.size, 'white')
highlight.putalpha(rim.point(lambda x: x * .16))
shadow = Image.new('RGBA', mask.size)
shadow.putalpha(ImageChops.offset(mask, 0, 14).filter(ImageFilter.GaussianBlur(12)).point(lambda x: x * .32))
icon = Image.alpha_composite(Image.alpha_composite(shadow, face), highlight)

# Standard and Retina PNG representations in the same ICNS container.
entries = []
for tag, pixels in zip('p4 p5 07 08 09 11 12 13 14 10'.split(), (16, 32, 128, 256, 512, 32, 64, 256, 512, 1024)):
    data = BytesIO()
    icon.resize((pixels, pixels), Image.Resampling.LANCZOS).save(data, 'PNG')
    entries.append(pack('>4sI', ('ic' + tag).encode(), 8 + data.tell()) + data.getvalue())
body = b''.join(entries)
(root / 'ui/Ply.icns').write_bytes(pack('>4sI', b'icns', len(body) + 8) + body)
