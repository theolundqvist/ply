#!/bin/bash
# Only migrate exact known copies. The icon-sync variant bundled the Cloud
# executable but never the local workspace. Preserve that version for rollback.
set -euo pipefail
base="$HOME/Library/Application Support/Ply"
script="$base/update-mac.sh"
[[ ! -L "$script" ]] || exit 0
if [[ -e "$script" ]]; then
    [[ -f "$script" ]] || exit 0
    digest=$(/usr/bin/git hash-object --no-filters "$script")
    case $digest in
        e469a30cbe07cf069d35f131dc3cdd2d74e3b2db)
            backup="$script.before-local"
            if [[ ! -e "$backup" && ! -L "$backup" ]]; then
                ln "$script" "$backup"
            fi
            [[ -f "$backup" && ! -L "$backup" ]] && cmp -s "$script" "$backup" || exit 1
            ;;
        b7b836ae61d4a0c465328eb5bb98b8730e8439e1|620be472ee677125da6712e9c9fc90e59771a4bc|9a2cc6d22c49e47f4b7e468c5bc7b6d7584f7272|7d7ef6c3b9d918e2400f9bebe70e3f46e754b87d) ;;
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
# Do not overwrite an edit made while preparing the replacement.
[[ ! -L "$script" ]] || exit 1
if [[ -n ${digest:-} ]]; then
    [[ -f "$script" && $(/usr/bin/git hash-object --no-filters "$script") == "$digest" ]] || exit 0
else
    [[ ! -e "$script" ]] || exit 0
fi
mv -f "$tmp" "$script"
