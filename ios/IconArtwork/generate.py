#!/usr/bin/env python3
"""Build iOS icons from unmasked masters, never from an inset desktop ICNS.

Install requirements.txt, then run:
    python3 ios/IconArtwork/generate.py [--check]
The checked-in master PNGs are the artwork source of truth. Their provenance and
hashes live in manifest.json; render_webbing.py also rebuilds the two procedural
Webbing masters. No private directory, macOS utility or network is required.
"""
import argparse
import hashlib
from io import BytesIO
import json
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent
ASSETS = ROOT.parent / "Ply/Assets.xcassets"


def catalog(image):
    return (json.dumps({"images": [image], "info": {"author": "xcode", "version": 1}}, indent=2) + "\n").encode()


def generated_files():
    for icon in json.loads((ROOT / "manifest.json").read_text()):
        source = (ROOT / "masters" / icon["source"]).read_bytes()
        if hashlib.sha256(source).hexdigest() != icon["source_sha256"]:
            raise ValueError(f"Master changed without provenance update: {icon['source']}")
        image = Image.open(BytesIO(source))
        if image.mode != "RGB" or image.size != (1024, 1024):
            raise ValueError(f"Expected opaque RGB 1024px master: {icon['source']}")
        folder = ASSETS / (icon["asset"] + ".appiconset")
        # Preserve every master pixel and avoid an extra resampling/re-encoding.
        yield folder / "AppIcon.png", source
        yield folder / "Contents.json", catalog({
            "filename": "AppIcon.png", "idiom": "universal", "platform": "ios", "size": "1024x1024",
        })
        preview = BytesIO()
        image.resize((132, 132), Image.Resampling.LANCZOS).save(preview, format="PNG")
        folder = ASSETS / (icon["preview"] + ".imageset")
        yield folder / "Preview.png", preview.getvalue()
        yield folder / "Contents.json", catalog({
            "filename": "Preview.png", "idiom": "universal", "scale": "3x",
        })


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if any checked-in output differs; do not write")
    args = parser.parse_args()
    stale = []
    for path, data in generated_files():
        if args.check:
            if not path.exists() or path.read_bytes() != data:
                stale.append(str(path.relative_to(ROOT.parent)))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
    if stale:
        parser.exit(1, "Stale appearance assets:\n" + "\n".join(stale) + "\n")
    print("Appearance assets are current." if args.check else "Generated appearance icons and picker previews.")


if __name__ == "__main__":
    main()
