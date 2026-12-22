#!/bin/bash
# Called from the root of the managed checkout by update-mac.sh under lockf.
set -euo pipefail
rev=${1:?expected checked-out revision}
cache="$HOME/Library/Caches/Ply"
app="$HOME/Applications/Ply.app"
base="$HOME/Library/Application Support/Ply"
resources="$app/Contents/Resources"
helpers="$app/Contents/Helpers"
legacy_app="$helpers/Ply Local.app"
icon="$base/Personal.icns"
icon_file=Ply.icns
if [[ -f "$icon" && ! -L "$icon" && -s "$icon" ]]; then
    icon_file="Ply-$(shasum -a 256 "$icon" | cut -c1-16).icns"
else
    icon="$PWD/ui/Ply.icns"
fi
old_icon=$(plutil -extract CFBundleIconFile raw "$app/Contents/Info.plist" 2>/dev/null || true)
# The old artwork updater could install this revision without the daemon.
# Replace two-app bundles too, even if the nested app was only partly installed.
executable() {
    [[ -f $1 && -s $1 && -x $1 && ! -L $1 ]]
}
ui_bin="$app/Contents/MacOS/Ply"
mcp_bin="$app/Contents/MacOS/ply-mcp"
cli_bin="$helpers/ply"
reuse=false
if [[ -f "$resources/revision" && $(<"$resources/revision") == "$rev" &&
      ! -e "$legacy_app" && ! -L "$legacy_app" && -n $old_icon ]] &&
   executable "$ui_bin" && executable "$mcp_bin" && executable "$cli_bin" &&
   ! grep -q CFBundleURLTypes "$app/Contents/Info.plist"; then
    # Avoid hashing the binaries every minute. Verify before reusing them for artwork changes.
    if [[ $old_icon == "$icon_file" ]] && cmp -s "$icon" "$resources/$icon_file"; then exit 0; fi
    if codesign --verify --deep --strict "$app"; then reuse=true; fi
fi
if [[ $reuse == false ]]; then
    export CARGO_TARGET_DIR="$cache/target" PLY_REVISION="$rev"
    nice -n 12 cargo +1.100.1 build --locked --manifest-path ui/Cargo.toml --bin ply-ui -j 3
    nice -n 12 cargo +1.100.1 build --locked --bin ply-mcp --bin ply -j 3
    ui_bin="$cache/target/debug/ply-ui"
    mcp_bin="$cache/target/debug/ply-mcp"
    cli_bin="$cache/target/debug/ply"
fi
stage=$(mktemp -d "$HOME/Applications/.ply.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/Ply.app"
helpers="$bundle/Contents/Helpers"
resources="$bundle/Contents/Resources"
mkdir -p "$bundle/Contents/MacOS" "$helpers" "$resources"
# Do not put the CLI beside Ply: APFS is usually case insensitive.
install -m 755 "$cli_bin" "$helpers/ply"
install -m 755 "$mcp_bin" "$bundle/Contents/MacOS/ply-mcp"
install -m 755 "$ui_bin" "$bundle/Contents/MacOS/Ply"
codesign -fs - "$helpers/ply"
codesign -fs - "$bundle/Contents/MacOS/ply-mcp"
cp ui/LICENSE-GPUI "$resources/"
install -m 644 "$icon" "$resources/$icon_file"
test -s "$resources/$icon_file"
if [[ $icon_file != Ply.icns ]]; then
    test "Ply-$(shasum -a 256 "$resources/$icon_file" | cut -c1-16).icns" = "$icon_file"
fi
printf '%s\n' "$rev" > "$resources/revision"
cat > "$bundle/Contents/Info.plist" <<PLIST
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Ply</string>
<key>CFBundleIdentifier</key><string>com.theolundqvist.ply</string>
<key>CFBundleIconFile</key><string>$icon_file</string>
<key>CFBundleName</key><string>Ply</string>
<key>CFBundleDisplayName</key><string>Ply</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$(date +%s)</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>NSLocalNetworkUsageDescription</key><string>Pair your phone with Ply on this Mac.</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMultipleInstancesProhibited</key><true/>
</dict></plist>
PLIST
plutil -lint "$bundle/Contents/Info.plist"
codesign -fs - "$bundle"
codesign --verify --deep --strict "$bundle"
if [[ -e "$app" ]]; then mv "$app" "$stage/previous.app"; fi
if ! mv "$bundle" "$app"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$app"; fi
    exit 1
fi
register=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
if [[ -x "$register" ]]; then
    "$register" -f "$app" || echo 'Could not refresh Ply registration' >&2
fi
# Retain the pre-existing Notification Center refresh only on systems that
# had this exact icon integration. Never enable it on a stock installation.
previous="$base/update-mac.sh.before-local"
refresh="$base/refresh-ply-icon"
if [[ $old_icon != "$icon_file" && -f "$previous" && ! -L "$previous" &&
      -f "$refresh" && ! -L "$refresh" && -O "$refresh" && -x "$refresh" ]] &&
   [[ $(/usr/bin/git hash-object --no-filters "$previous") == e469a30cbe07cf069d35f131dc3cdd2d74e3b2db ]]; then
    "$refresh" || echo 'Ply notification icon refresh unavailable' >&2
fi
mkdir -p "$HOME/.local/bin"
ln -sfn "$app/Contents/MacOS/ply-mcp" "$HOME/.local/bin/ply-mcp"
printf 'Installed %s\n' "$rev"
