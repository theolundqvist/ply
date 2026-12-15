#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux ]] || { echo 'Run this on your Linux session host.' >&2; exit 1; }
bin="$HOME/.local/bin"
units="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
manager=(systemctl --user)
if (( EUID == 0 )); then
    units=/etc/systemd/system
    manager=(systemctl)
fi
for tool in cargo pkg-config curl sqlite3; do
    command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
pkg-config --exists libcurl sqlite3 || { echo 'Install the SQLite and libcurl development packages.' >&2; exit 1; }
sqlite3 :memory: "CREATE VIRTUAL TABLE probe USING fts5(body,tokenize='trigram');"
if "${manager[@]}" is-active --quiet plywake.service; then
    echo 'Ply is already running. Choose Update daemon in the desktop.' >&2
    exit 1
fi
cargo build --locked --release -j 2
install -d "$bin" "$units"
for name in plywake ply-mcp; do
    install -m755 "${CARGO_TARGET_DIR:-target}/release/$name" "$bin/.$name.new"
    mv -fT "$bin/.$name.new" "$bin/$name"
done
ln -sfn plywake "$bin/ply"
install -m644 deploy/plywake{,-gateway}.service "$units/"
"${manager[@]}" daemon-reload
"${manager[@]}" enable --now plywake.service
"$bin/plywake" bridge <<<'{"op":"hello"}' | grep -q '"protocol":1'
echo 'Ply is ready. Add ~/.local/bin to your PATH and sign in with ply login claude, codex or agy.'
