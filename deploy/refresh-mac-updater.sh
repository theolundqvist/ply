#!/bin/bash
# Migrate only the unmodified, previously shipped Ply.app updaters. The existing
# LaunchAgent picks up the new bootstrap on its next normal tick.
set -euo pipefail
base="$HOME/Library/Application Support/Ply"
script="$base/update-mac.sh"
[[ ! -L "$script" ]] || exit 0
if [[ -e "$script" ]]; then
    [[ -f "$script" ]] || exit 0
    case $(/usr/bin/git hash-object --no-filters "$script") in
        620be472ee677125da6712e9c9fc90e59771a4bc|9a2cc6d22c49e47f4b7e468c5bc7b6d7584f7272|7d7ef6c3b9d918e2400f9bebe70e3f46e754b87d) ;;
        *) exit 0 ;;
    esac
else
    plist="$HOME/Library/LaunchAgents/com.theolundqvist.ply.update.plist"
    [[ -f "$plist" && $(plutil -extract ProgramArguments.0 raw "$plist") == "$script" ]] || exit 0
    mkdir -p "$base"
fi
tmp=$(mktemp "$base/.update-mac.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
printf '%s' "${1:?missing updater}" > "$tmp"
/bin/bash -n "$tmp"
chmod 755 "$tmp"
mv -f "$tmp" "$script"
