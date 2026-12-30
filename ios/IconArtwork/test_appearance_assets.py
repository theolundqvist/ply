"""Linux-safe validation of iOS appearance assets; no Pillow or Xcode required.

Run: python3 -m unittest discover -s ios/IconArtwork -p 'test_appearance_assets.py'
Masters and desktop provenance are in ios/IconArtwork/manifest.json. All iOS
artwork is full-bleed: only the OS applies the outer corner mask. In particular,
Puffin must not inherit the desktop ICNS's 824px inset or #1c1c1c surround.
Original/Blue/White retain their intentional dark backgrounds and layer shading.
XCTest additionally verifies actool's compiled iPhone/iPad alternate-icon plist.
"""
import hashlib
import json
from pathlib import Path
import re
import struct
import unittest
import zlib

IOS = Path(__file__).resolve().parents[1]
ASSETS = IOS / "Ply/Assets.xcassets"
ARTWORK = IOS / "IconArtwork"
ICONS = {
    "Original": "AppIcon", "Puffin": "PlyPuffin", "Blue": "PlyBlue", "White": "PlyWhite",
    "Terminal": "PlyTerminal", "LiquidSilver": "PlyLiquidSilver", "Blade": "PlyBlade",
    "Orbit": "PlyOrbit", "Drop": "PlyDrop", "Webbing": "PlyWebbing", "WebbingPlain": "PlyWebbingPlain",
}


def png(path, decode=False):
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
    if not decode:
        return width, height
    # Undo PNG row filters so tests inspect the actual artwork, not just its header.
    rows = []
    previous = bytearray(width * 3)
    for y in range(height):
        start = y * (1 + width * 3)
        method = pixels[start]
        row = bytearray(pixels[start + 1:start + 1 + width * 3])
        assert method in range(5), (path, method)
        for x in range(len(row)):
            left = row[x - 3] if x >= 3 else 0
            above = previous[x]
            upper_left = previous[x - 3] if x >= 3 else 0
            if method == 1:
                prediction = left
            elif method == 2:
                prediction = above
            elif method == 3:
                prediction = (left + above) // 2
            elif method == 4:
                p = left + above - upper_left
                distances = (abs(p - left), abs(p - above), abs(p - upper_left))
                prediction = (left, above, upper_left)[distances.index(min(distances))]
            else:
                prediction = 0
            row[x] = (row[x] + prediction) & 255
        rows.append(row)
        previous = row
    return width, height, rows


class AppearanceAssetsTests(unittest.TestCase):
    def test_picker_uses_only_the_three_curated_choices(self):
        source = (IOS / "Ply/Appearance.swift").read_text()
        choices = re.search(r"static let choices: \[AppIcon\] = \[(.*?)\]", source).group(1)
        self.assertEqual(choices, ".original, .puffin, .blade")
        self.assertIn("ForEach(AppIcon.choices)", source)
        self.assertNotIn("ForEach(AppIcon.allCases)", source)

    def test_puffin_sky_reaches_edges_without_a_flattened_macos_border(self):
        # The old image was a rounded 824px macOS face on a #1c1c1c canvas.
        # Its top and right edges were uniformly (28, 28, 28), including previews.
        for folder, filename in (("PlyPuffin.appiconset", "AppIcon.png"),
                                 ("IconPreviewPuffin.imageset", "Preview.png")):
            with self.subTest(asset=folder):
                width, height, rows = png(ASSETS / folder / filename, decode=True)
                for x, y in ((width // 2, 0), (width - 1, 0), (width - 1, height // 2)):
                    _, g, b = rows[y][x * 3:x * 3 + 3]
                    self.assertGreater(b, 180, "Puffin sky must extend to the iOS mask, not a black surround")
                    self.assertGreater(g, 100)

    def test_full_bleed_masters_and_previews_match_reviewed_artwork(self):
        manifest = json.loads((ARTWORK / "manifest.json").read_text())
        self.assertEqual({icon["key"]: icon["asset"] for icon in manifest}, ICONS)
        self.assertEqual(len(manifest), len(ICONS))
        masters = set()
        for icon in manifest:
            with self.subTest(icon=icon["key"]):
                master = ARTWORK / "masters" / icon["source"]
                masters.add(master.name)
                self.assertEqual(hashlib.sha256(master.read_bytes()).hexdigest(), icon["source_sha256"])
                self.assertEqual((ASSETS / (icon["asset"] + ".appiconset") / "AppIcon.png").read_bytes(),
                                 master.read_bytes(), "App icons must preserve full-bleed masters without an inset/mask")
                self.assertEqual(icon["preview"], "IconPreview" + icon["key"])
                preview = ASSETS / (icon["preview"] + ".imageset") / "Preview.png"
                self.assertEqual(hashlib.sha256(preview.read_bytes()).hexdigest(), icon["preview_sha256"])
        # Built-ins remain tied to the checked-in canonical desktop resources.
        for key, filename in (("Original", "Ply.icns"), ("Puffin", "Puffin.icns")):
            icon = next(icon for icon in manifest if icon["key"] == key)
            self.assertEqual(hashlib.sha256((IOS.parent / "ui" / filename).read_bytes()).hexdigest(),
                             icon["desktop_icns_sha256"])
        self.assertEqual(masters, {path.name for path in (ARTWORK / "masters").glob("*.png")})

    def test_catalog_contains_exactly_the_supported_icons(self):
        self.assertEqual({path.stem for path in ASSETS.glob("*.appiconset")}, set(ICONS.values()))
        self.assertEqual({path.stem for path in ASSETS.glob("IconPreview*.imageset")},
                         {"IconPreview" + key for key in ICONS})
        # Every current built-in desktop choice must also be present on iOS.
        desktop = (IOS.parent / "ui/src/app_icon.rs").read_text()
        built_ins = re.search(r"const BUILT_INS:.*?=\s*\[(.*?)\];", desktop, re.S)
        self.assertIsNotNone(built_ins)
        desktop_names = set(re.findall(r'\("([^"]+)"', built_ins[1]))
        self.assertTrue(desktop_names)
        self.assertTrue(desktop_names.issubset(ICONS))

    def test_light_backgrounds_have_no_baked_in_corner_mask_or_black_surround(self):
        for name in ("PlyTerminal", "PlyWebbing", "PlyWebbingPlain"):
            with self.subTest(icon=name):
                width, height, rows = png(ASSETS / (name + ".appiconset") / "AppIcon.png", decode=True)
                # Checking corners, not just edge midpoints, catches a rounded
                # macOS mask even if the transparent margins were cropped off.
                for x, y in ((0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1)):
                    self.assertGreater(min(rows[y][x * 3:x * 3 + 3]), 100)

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
