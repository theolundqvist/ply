"""Linux-safe validation of iOS appearance assets; no Pillow or Xcode required.

Run: python3 -m unittest discover -s ios/Tests -p 'test_appearance_assets.py'
Original is the existing iOS icon. Puffin uses ui/Puffin.icns composited on the
app's #1c1c1c canvas. Blue/White recolor only the existing Original mark, retaining
its background and layer shading. Picker previews derive from those same images.
XCTest additionally verifies actool's compiled iPhone/iPad alternate-icon plist.
"""
import json
from pathlib import Path
import re
import struct
import unittest
import zlib

IOS = Path(__file__).resolve().parents[1]
ASSETS = IOS / "Ply/Assets.xcassets"
ICONS = {"Original": "AppIcon", "Puffin": "PlyPuffin", "Blue": "PlyBlue", "White": "PlyWhite"}


def png(path):
    """Check PNG chunk integrity and require opaque, full-resolution RGB pixels."""
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", path
    offset = 8
    chunks = []
    while offset < len(data):
        length = struct.unpack_from(">I", data, offset)[0]
        tag = data[offset + 4:offset + 8]
        body = data[offset + 8:offset + 8 + length]
        crc = struct.unpack_from(">I", data, offset + 8 + length)[0]
        assert zlib.crc32(tag + body) == crc, (path, tag)
        chunks.append((tag, body))
        offset += 12 + length
    assert offset == len(data), path
    assert chunks[0][0] == b"IHDR" and chunks[-1][0] == b"IEND", path
    width, height, depth, color, compression, filtering, interlace = struct.unpack(">IIBBBBB", chunks[0][1])
    assert (depth, color, compression, filtering, interlace) == (8, 2, 0, 0, 0), path
    assert not any(tag == b"tRNS" for tag, _ in chunks), path
    pixels = zlib.decompress(b"".join(body for tag, body in chunks if tag == b"IDAT"))
    assert len(pixels) == height * (1 + width * 3), path
    return width, height


class AppearanceAssetsTests(unittest.TestCase):
    def test_all_icons_are_opaque_1024_pixel_ios_assets(self):
        for name in ICONS.values():
            with self.subTest(icon=name):
                folder = ASSETS / (name + ".appiconset")
                catalog = json.loads((folder / "Contents.json").read_text())
                self.assertEqual(len(catalog["images"]), 1)
                image = catalog["images"][0]
                self.assertEqual(image["idiom"], "universal")
                self.assertEqual(image["platform"], "ios")
                self.assertEqual(image["size"], "1024x1024")
                self.assertEqual(png(folder / image["filename"]), (1024, 1024))

    def test_picker_previews_have_real_image_assets(self):
        for title in ICONS:
            with self.subTest(icon=title):
                folder = ASSETS / ("IconPreview" + title + ".imageset")
                catalog = json.loads((folder / "Contents.json").read_text())
                self.assertEqual(len(catalog["images"]), 1)
                image = catalog["images"][0]
                self.assertEqual(image["scale"], "3x")
                self.assertEqual(png(folder / image["filename"]), (132, 132))

    def test_build_configuration_and_swift_use_same_alternate_names(self):
        project = (IOS / "project.yml").read_text()
        settings = dict(re.findall(r"^\s+(ASSETCATALOG_COMPILER_\w+):\s*(.*?)\s*$", project, re.M))
        self.assertEqual(settings["ASSETCATALOG_COMPILER_APPICON_NAME"], "AppIcon")
        self.assertEqual(settings["ASSETCATALOG_COMPILER_INCLUDE_ALL_APPICON_ASSETS"], "YES")
        alternates = set(settings["ASSETCATALOG_COMPILER_ALTERNATE_APPICON_NAMES"].strip('"').split())
        self.assertEqual(alternates, set(ICONS.values()) - {"AppIcon"})
        source = (IOS / "Ply/Appearance.swift").read_text()
        self.assertEqual(set(re.findall(r'case \.\w+: "(Ply\w+)"', source)), alternates)


if __name__ == "__main__":
    unittest.main()
