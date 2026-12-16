#!/bin/bash
# Called from the root of the managed checkout by update-mac.sh under lockf.
set -euo pipefail
rev=${1:?expected checked-out revision}
cache="$HOME/Library/Caches/Ply"
app="$HOME/Applications/Ply.app"
resources="$app/Contents/Resources"
if [[ -x "$app/Contents/MacOS/Ply" && -x "$app/Contents/MacOS/ply-mcp" &&
      -s "$resources/Ply.icns" && -f "$resources/revision" && $(<"$resources/revision") == "$rev" ]] &&
   [[ $(plutil -extract CFBundleIconFile raw "$app/Contents/Info.plist" 2>/dev/null) == Ply.icns ]]; then
    exit 0
fi
cd ui
export CARGO_TARGET_DIR="$cache/target"
nice -n 12 cargo +1.100.1 build --locked --bin ply-ui -j 3
nice -n 12 cargo +1.100.1 build --locked --manifest-path ../Cargo.toml --bin ply-mcp -j 3
stage=$(mktemp -d "$HOME/Applications/.ply.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/Ply.app"
mkdir -p "$bundle/Contents/"{MacOS,Resources}
cp "$cache/target/debug/ply-ui" "$bundle/Contents/MacOS/Ply"
cp "$cache/target/debug/ply-mcp" "$bundle/Contents/MacOS/ply-mcp"
codesign -fs - "$bundle/Contents/MacOS/ply-mcp"
# Generate Finder and Dock artwork directly from the iOS app icon.
icons="$stage/Ply.iconset"
mkdir "$icons"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        px=$((size * scale))
        suffix=''
        if [[ $scale == 2 ]]; then suffix='@2x'; fi
        sips -z "$px" "$px" ../ios/Ply/Assets.xcassets/AppIcon.appiconset/AppIcon.png \
            --out "$icons/icon_${size}x${size}${suffix}.png" >/dev/null
    done
done
iconutil -c icns "$icons" -o "$bundle/Contents/Resources/Ply.icns"
test -s "$bundle/Contents/Resources/Ply.icns"
cp LICENSE-GPUI "$bundle/Contents/Resources/"
printf '%s\n' "$rev" > "$bundle/Contents/Resources/revision"
cat > "$bundle/Contents/Info.plist" <<PLIST
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Ply</string>
<key>CFBundleIdentifier</key><string>com.theolundqvist.ply</string>
<key>CFBundleIconFile</key><string>Ply.icns</string>
<key>CFBundleName</key><string>Ply</string>
<key>CFBundleDisplayName</key><string>Ply</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$(date +%s)</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMultipleInstancesProhibited</key><true/>
</dict></plist>
PLIST
plutil -lint "$bundle/Contents/Info.plist"
codesign -fs - "$bundle"
codesign --verify --strict "$bundle"
if [[ -e "$app" ]]; then mv "$app" "$stage/previous.app"; fi
if ! mv "$bundle" "$app"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$app"; fi
    exit 1
fi
# Refresh just this bundle's Launch Services registration after the atomic swap.
register=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
if [[ -x "$register" ]]; then "$register" -f "$app" || echo 'Could not refresh Ply registration' >&2; fi
mkdir -p "$HOME/.local/bin"
ln -sfn "$app/Contents/MacOS/ply-mcp" "$HOME/.local/bin/ply-mcp"
printf 'Installed %s\n' "$rev"
