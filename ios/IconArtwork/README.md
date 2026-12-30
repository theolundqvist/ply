# iOS icon artwork

`manifest.json` maps the desktop choices to stable iOS app-icon and picker asset
names. The picker offers only **Original, Puffin and Blade**; the other bundled
identities are retained for compatibility with icons selected in older builds.
`masters/` contains the **opaque, full-bleed** 1024px RGB source artwork.
Do not export iOS icons by flattening the desktop ICNS: those images already have
an inset face, a macOS corner mask and a shadow. iOS supplies its own outer mask.

## Regenerate / validate

```sh
python3 -m pip install -r ios/IconArtwork/requirements.txt
python3 ios/IconArtwork/generate.py
python3 ios/IconArtwork/generate.py --check
python3 -m unittest discover -s ios/IconArtwork -p 'test_appearance_assets.py'
```

The unittest suite needs only the Python standard library (including its PNG
pixel decoder). It checks all eleven icon/preview pairs, opacity, dimensions,
master/preview hashes, Swift/build parity and the baked-in border regression.
`--check` independently verifies byte-for-byte regeneration without writing files.

## Provenance and intended backgrounds

- **Original, Blue, White:** preserve the existing full-bleed iOS artwork exactly,
  including its intentional dark background and layered mark. They are not
  accidental black borders.
- **Puffin:** use the original full-bleed `Puffin/AppIcon.png`, rather than the
  inset `Puffin.icns` flattened on the app's dark canvas. Its sky reaches the edges.
- **Terminal, Liquid Silver, Blade, Orbit, Drop:** use their original full-bleed
  `AppIcon.png` masters. Their cream or dark material backgrounds are intentional.
- **Webbing, Webbing Plain:** the original desktop exports had already discarded
  corner RGB pixels. `render_webbing.py` retains their procedural artwork,
  supersampling and seeded texture, but omits only the external macOS face mask,
  edge lighting, inset and shadow. Their silver material, orange webbing, seams
  and optional terminal mark remain intact. To rebuild these two masters:

  ```sh
  python3 -m pip install -r ios/IconArtwork/requirements-webbing.txt
  python3 ios/IconArtwork/render_webbing.py
  python3 ios/IconArtwork/generate.py --check
  ```

The seven additional desktop choices were matched byte-for-byte against their
shipped personal ICNS files, not selected from speculative design explorations.
The manifest records those ICNS hashes and the relative design source names;
generation does not depend on any private files or local desktop preferences.

App-icon outputs are exact copies of the master PNGs (Git deduplicates identical
blobs); previews are generated from those masters with a single Lanczos resize.
Artwork changes must update the reviewed source/preview hashes in the manifest.
Never add an outer mask, canvas padding or a drop shadow to an iOS master.
