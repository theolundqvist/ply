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
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
if command -v apt-get >/dev/null && { ! command -v sqlite3 >/dev/null || ! command -v cc >/dev/null ||
    ! command -v git >/dev/null || ! command -v curl >/dev/null || ! command -v python3 >/dev/null ||
    ! pkg-config --exists libcurl sqlite3 openssl; }; then
    elevate=()
    if (( EUID != 0 )); then elevate=(sudo -n); fi
    "${elevate[@]}" apt-get update
    "${elevate[@]}" apt-get install -y build-essential git curl python3 pkg-config sqlite3 libsqlite3-dev libcurl4-openssl-dev libssl-dev
fi
for tool in cargo pkg-config curl python3 sqlite3; do
    command -v "$tool" >/dev/null || { echo "Install $tool first." >&2; exit 1; }
done
pkg-config --exists libcurl sqlite3 || { echo 'Install the SQLite and libcurl development packages.' >&2; exit 1; }
sqlite3 :memory: "CREATE VIRTUAL TABLE probe USING fts5(body,tokenize='trigram');"
python3 deploy/update-daemon.py --sync-plugins
if "${manager[@]}" is-active --quiet ply.service; then
    "${manager[@]}" enable ply.service
    "$bin/ply" bridge <<<'{"op":"hello"}' | grep -q '"protocol":1'
    exit 0
fi
cargo build --locked --release -j 2
install -d "$bin" "$units"
for name in ply ply-mcp; do
    install -m755 "${CARGO_TARGET_DIR:-target}/release/$name" "$bin/.$name.new"
    mv -fT "$bin/.$name.new" "$bin/$name"
done
install -m644 deploy/ply{,-gateway}.service "$units/"
"${manager[@]}" daemon-reload
"${manager[@]}" enable --now ply.service
"$bin/ply" bridge <<<'{"op":"hello"}' | grep -q '"protocol":1'
echo 'Ply is ready. Add ~/.local/bin to your PATH and sign in with ply login claude, codex or agy.'
