#!/bin/bash
set -euo pipefail
umask 022
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin" GIT_TERMINAL_PROMPT=0
cache="$HOME/Library/Caches/Ply"
mkdir -p "$cache" "$HOME/Applications"
if [[ ${1:-} != --locked ]]; then
    exec /usr/bin/lockf "$cache/update.lock" "$0" --locked
fi
if [[ ! -d "$cache/source/.git" ]]; then
    git clone --quiet --single-branch --depth=1 --branch main https://github.com/theolundqvist/ply.git "$cache/source"
fi
cd "$cache/source"
git fetch --quiet --depth=1 origin refs/heads/main
rev=$(git rev-parse FETCH_HEAD)
if [[ -n ${EXPECTED_PLY_REV:-} && $rev != "$EXPECTED_PLY_REV" ]]; then
    echo "Main advanced during installation. Check revision before retrying." >&2
    exit 1
fi
# LaunchAgents keep this bootstrap locally. Use the fetched revision's packaging
# rules under the same lock, so new resources never require another reinstall.
git checkout --quiet --detach "$rev"
exec /bin/bash deploy/package-mac.sh "$rev"
