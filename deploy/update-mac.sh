#!/bin/bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin" GIT_TERMINAL_PROMPT=0
cache="$HOME/Library/Caches/Plywake"
app="$HOME/Applications/Plywake.app"
mkdir -p "$cache" "$HOME/Applications"
if [[ ${1:-} != --locked ]]; then
    exec /usr/bin/lockf "$cache/update.lock" "$0" --locked
fi
if [[ ! -d "$cache/source/.git" ]]; then
    git clone --quiet --single-branch --depth=1 --branch main https://github.com/theolundqvist/plywake.git "$cache/source"
fi
cd "$cache/source"
git fetch --quiet --depth=1 origin refs/heads/main
rev=$(git rev-parse FETCH_HEAD)
if [[ -x "$app/Contents/MacOS/ply-mcp" && -f "$app/Contents/Resources/revision" && $(<"$app/Contents/Resources/revision") == "$rev" ]]; then exit 0; fi
git checkout --quiet --detach "$rev"
cd ui
export CARGO_TARGET_DIR="$cache/target"
nice -n 12 cargo +1.100.1 build --locked -j 3
nice -n 12 cargo +1.100.1 build --locked --manifest-path ../Cargo.toml --bin ply-mcp -j 3
stage=$(mktemp -d "$HOME/Applications/.plywake.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/Plywake.app"
mkdir -p "$bundle/Contents/"{MacOS,Resources}
cp "$cache/target/debug/plywake-ui" "$bundle/Contents/MacOS/Plywake"
cp "$cache/target/debug/ply-mcp" "$bundle/Contents/MacOS/ply-mcp"
codesign -fs - "$bundle/Contents/MacOS/ply-mcp"
cp LICENSE-GPUI "$bundle/Contents/Resources/"
printf '%s\n' "$rev" > "$bundle/Contents/Resources/revision"
cat > "$bundle/Contents/Info.plist" <<PLIST
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Plywake</string>
<key>CFBundleIdentifier</key><string>com.theolundqvist.plywake</string>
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
mkdir -p "$HOME/.local/bin"
ln -sfn "$app/Contents/MacOS/ply-mcp" "$HOME/.local/bin/ply-mcp"
printf 'Installed %s\n' "$rev"
