#!/bin/bash
# Called from the root of the managed checkout by update-mac.sh under lockf.
set -euo pipefail
rev=${1:?expected checked-out revision}
cache="$HOME/Library/Caches/Ply"
app="$HOME/Applications/Ply.app"
resources="$app/Contents/Resources"
helpers="$app/Contents/Helpers"
if [[ -x "$app/Contents/MacOS/Ply" && -x "$app/Contents/MacOS/ply-mcp" &&
      -x "$helpers/ply" && -x "$helpers/Ply Local.app/Contents/MacOS/Ply Local" &&
      -s "$resources/Ply.icns" && -f "$resources/revision" && $(<"$resources/revision") == "$rev" ]] &&
   [[ $(plutil -extract CFBundleIconFile raw "$app/Contents/Info.plist" 2>/dev/null) == Ply.icns ]]; then
    exit 0
fi
cd ui
export CARGO_TARGET_DIR="$cache/target" PLY_REVISION="$rev"
nice -n 12 cargo +1.100.1 build --locked --bin ply-ui --bin ply-local -j 3
nice -n 12 cargo +1.100.1 build --locked --manifest-path ../Cargo.toml --bin ply-mcp --bin ply -j 3
stage=$(mktemp -d "$HOME/Applications/.ply.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/Ply.app"
helpers="$bundle/Contents/Helpers"
mac="$helpers/Ply Local.app"
mkdir -p "$bundle/Contents/MacOS" "$helpers"
# Do not put the CLI beside Ply: APFS is usually case insensitive.
cp "$cache/target/debug/ply" "$helpers/ply"
cp "$cache/target/debug/ply-mcp" "$bundle/Contents/MacOS/ply-mcp"
codesign -fs - "$helpers/ply"
codesign -fs - "$bundle/Contents/MacOS/ply-mcp"

# Distinct application IDs let Launch Services focus the correct existing
# workspace, even during a reconnect. Sign nested code before the outer bundle.
package() {
    local dest=$1 name=$2 bin=$3 id=$4 scheme=$5
    mkdir -p "$dest/Contents/"{MacOS,Resources}
    cp "$cache/target/debug/$bin" "$dest/Contents/MacOS/$name"
    cp Ply.icns LICENSE-GPUI "$dest/Contents/Resources/"
    test -s "$dest/Contents/Resources/Ply.icns"
    printf '%s\n' "$rev" > "$dest/Contents/Resources/revision"
    cat > "$dest/Contents/Info.plist" <<PLIST
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$name</string>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleIconFile</key><string>Ply.icns</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleDisplayName</key><string>$name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$(date +%s)</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLName</key><string>$id.new-chat</string>
<key>CFBundleURLSchemes</key><array><string>$scheme</string></array>
</dict></array>
<key>NSHighResolutionCapable</key><true/>
<key>LSMultipleInstancesProhibited</key><true/>
</dict></plist>
PLIST
    plutil -lint "$dest/Contents/Info.plist"
    codesign -fs - "$dest"
    codesign --verify --strict "$dest"
}
package "$mac" 'Ply Local' ply-local com.theolundqvist.ply.local ply-local
package "$bundle" Ply ply-ui com.theolundqvist.ply ply-cloud
if [[ -e "$app" ]]; then mv "$app" "$stage/previous.app"; fi
if ! mv "$bundle" "$app"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$app"; fi
    exit 1
fi
register=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
if [[ -x "$register" ]]; then
    "$register" -f "$app" "$app/Contents/Helpers/Ply Local.app" || echo 'Could not refresh Ply registration' >&2
fi
mkdir -p "$HOME/.local/bin"
ln -sfn "$app/Contents/MacOS/ply-mcp" "$HOME/.local/bin/ply-mcp"
printf 'Installed %s\n' "$rev"
