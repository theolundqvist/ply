#!/bin/bash
# Called from the root of the managed checkout by update-mac.sh under lockf.
set -euo pipefail
rev=${1:?expected checked-out revision}
cache="$HOME/Library/Caches/Ply"
app="$HOME/Applications/Ply.app"
base="$HOME/Library/Application Support/Ply"
resources="$app/Contents/Resources"
helpers="$app/Contents/Helpers"
local_app="$helpers/Ply Local.app"
icon="$base/Personal.icns"
icon_file=Ply.icns
if [[ -f "$icon" && ! -L "$icon" && -s "$icon" ]]; then
    icon_file="Ply-$(shasum -a 256 "$icon" | cut -c1-16).icns"
else
    icon="$PWD/ui/Ply.icns"
fi
old_icon=$(plutil -extract CFBundleIconFile raw "$app/Contents/Info.plist" 2>/dev/null || true)
# A recent Cloud revision does not imply the old installer shipped Local.
# Only use the artwork-only fast path for a complete signed installation.
if [[ -x "$app/Contents/MacOS/Ply" && -x "$app/Contents/MacOS/ply-mcp" &&
      -x "$helpers/ply" && -x "$local_app/Contents/MacOS/Ply Local" &&
      -s "$local_app/Contents/Info.plist" && -s "$local_app/Contents/Resources/Ply.icns" &&
      -f "$local_app/Contents/Resources/revision" && $(<"$local_app/Contents/Resources/revision") == "$rev" &&
      -f "$resources/revision" && $(<"$resources/revision") == "$rev" ]]; then
    if [[ $old_icon == "$icon_file" ]] && cmp -s "$icon" "$resources/$icon_file"; then exit 0; fi
    codesign --verify --deep --strict "$app"
    ui_bin="$app/Contents/MacOS/Ply"
    mcp_bin="$app/Contents/MacOS/ply-mcp"
    local_bin="$local_app/Contents/MacOS/Ply Local"
    cli_bin="$helpers/ply"
else
    export CARGO_TARGET_DIR="$cache/target" PLY_REVISION="$rev"
    nice -n 12 cargo +1.100.1 build --locked --manifest-path ui/Cargo.toml --bin ply-ui --bin ply-local -j 3
    nice -n 12 cargo +1.100.1 build --locked --bin ply-mcp --bin ply -j 3
    ui_bin="$cache/target/debug/ply-ui"
    mcp_bin="$cache/target/debug/ply-mcp"
    local_bin="$cache/target/debug/ply-local"
    cli_bin="$cache/target/debug/ply"
fi
cd ui
stage=$(mktemp -d "$HOME/Applications/.ply.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/Ply.app"
helpers="$bundle/Contents/Helpers"
mac="$helpers/Ply Local.app"
mkdir -p "$bundle/Contents/MacOS" "$helpers"
# Do not put the CLI beside Ply: APFS is usually case insensitive.
install -m 755 "$cli_bin" "$helpers/ply"
install -m 755 "$mcp_bin" "$bundle/Contents/MacOS/ply-mcp"
codesign -fs - "$helpers/ply"
codesign -fs - "$bundle/Contents/MacOS/ply-mcp"

# Distinct application IDs let Launch Services focus the correct existing
# workspace, even during a reconnect. Sign nested code before the outer bundle.
package() {
    local dest=$1 name=$2 bin=$3 id=$4 scheme=$5 artwork=$6 resource=$7
    mkdir -p "$dest/Contents/"{MacOS,Resources}
    install -m 755 "$bin" "$dest/Contents/MacOS/$name"
    cp LICENSE-GPUI "$dest/Contents/Resources/"
    install -m 644 "$artwork" "$dest/Contents/Resources/$resource"
    test -s "$dest/Contents/Resources/$resource"
    if [[ $resource != Ply.icns ]]; then
        test "Ply-$(shasum -a 256 "$dest/Contents/Resources/$resource" | cut -c1-16).icns" = "$resource"
    fi
    printf '%s\n' "$rev" > "$dest/Contents/Resources/revision"
    cat > "$dest/Contents/Info.plist" <<PLIST
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$name</string>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleIconFile</key><string>$resource</string>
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
package "$mac" 'Ply Local' "$local_bin" com.theolundqvist.ply.local ply-local Ply.icns Ply.icns
package "$bundle" Ply "$ui_bin" com.theolundqvist.ply ply-cloud "$icon" "$icon_file"
codesign --verify --deep --strict "$bundle"
if [[ -e "$app" ]]; then mv "$app" "$stage/previous.app"; fi
if ! mv "$bundle" "$app"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$app"; fi
    exit 1
fi
register=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
if [[ -x "$register" ]]; then
    "$register" -f "$app" "$app/Contents/Helpers/Ply Local.app" || echo 'Could not refresh Ply registration' >&2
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
