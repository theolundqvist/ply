#!/bin/bash
set -euo pipefail

fail() { printf 'Scape Dev: %s\n' "$*" >&2; exit 1; }
[[ $(uname -s) == Darwin ]] || fail 'Run this adapter on the enrolled Mac.'
sha=${PLY_SOURCE_SHA:-}
task=${PLY_TASK_NAME:-}
[[ $sha =~ ^[0-9a-f]{40}$ ]] || fail 'Request a full, lowercase 40-character commit SHA.'
case "$task" in
  build|install) ;;
  test) fail 'No Scape test command is approved. Run the focused native checks locally before handoff.' ;;
  *) fail 'Only build and install are approved.' ;;
esac
[[ ${PLY_TASK_ROOT:-} == /* && -d $PLY_TASK_ROOT ]] || fail 'Missing absolute task cache directory.'
[[ -f ${PLY_MAC_CONFIG:-} ]] || fail 'Missing Mac worker configuration.'
[[ -z ${SCAPE_PREVIEW_PR:-} ]] || fail 'PR preview configuration is simulator-only; unset SCAPE_PREVIEW_PR locally.'

export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
node_bin="$HOME/.local/share/fnm/node-versions/v22.23.4/installation/bin"
if [[ -d $node_bin ]]; then export PATH="$node_bin:$PATH"; fi
if [[ -d $HOME/.bun/bin ]]; then export PATH="$HOME/.bun/bin:$PATH"; fi
for tool in git python3 node bun xcodebuild xcrun codesign; do
  command -v "$tool" >/dev/null || fail "Missing $tool; prepare dependencies locally on the Mac."
done
[[ $(node -p 'process.versions.node.split(".")[0]') == 22 ]] || fail 'Configure Node.js 22 locally before retrying.'
repo=$(pwd -P)
[[ $(git rev-parse --show-toplevel) == "$repo" ]] || fail 'Enroll the Scape checkout root, not a subdirectory.'
python3 - <<'PY_ORIGIN' || fail 'Origin must be the fixed scape-app/scape GitHub repository; review it locally.'
import subprocess
import sys
from urllib.parse import urlsplit

try:
    origin = subprocess.check_output(['git', 'remote', 'get-url', 'origin'], stderr=subprocess.DEVNULL).decode().strip()
    if origin.startswith('git@github.com:'):
        valid = origin[len('git@github.com:'):] in ('scape-app/scape', 'scape-app/scape.git')
    else:
        parsed = urlsplit(origin)
        valid = (not any(c.isspace() or ord(c) < 32 for c in origin)
                 and parsed.hostname == 'github.com'
                 and parsed.path in ('/scape-app/scape', '/scape-app/scape.git')
                 and not parsed.query and not parsed.fragment
                 and ((parsed.scheme == 'https' and parsed.port in (None, 443))
                      or (parsed.scheme == 'ssh' and parsed.username == 'git'
                          and parsed.password is None and parsed.port in (None, 22))))
except (OSError, ValueError, UnicodeError, subprocess.SubprocessError):
    valid = False
sys.exit(0 if valid else 1)
PY_ORIGIN
branch=$(git branch --show-current)
initial_head=$(git rev-parse HEAD)
[[ -n $branch ]] || fail 'Checkout is detached; select the approved development branch locally.'
mkdir -p .scratch
lock="$repo/.scratch/scape-dev-worker.lock"
mkdir "$lock" 2>/dev/null || fail 'Another Scape task is active. Inspect the Mac before removing a stale lock.'
run="$PLY_TASK_ROOT"
finish() {
  code=$?
  rmdir "$lock" || true
  if [[ $code != 0 ]]; then printf 'Scape Dev stopped; inspect Mac logs: %s\n' "$run" >&2; fi
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
run=$(mktemp -d "$PLY_TASK_ROOT/scape-$sha.XXXXXX")
clean() {
  [[ -z $(git status --porcelain --untracked-files=no) ]] || fail 'Tracked local edits found; preserve them and prepare a clean checkout locally. Nothing was stashed or reset.'
}
exact() {
  [[ $(git branch --show-current) == "$branch" && $(git rev-parse HEAD) == "$sha" ]] || fail 'Checkout changed during this task; no further installation or launch will run.'
  clean
}
clean
phone=$(python3 - "$PLY_MAC_CONFIG" <<'PY'
import json, re, sys
with open(sys.argv[1]) as f:
    device = json.load(f).get('device', '')
if not isinstance(device, str) or not re.fullmatch(r'[a-fA-F0-9-]{20,48}', device):
    sys.exit('Scape Dev: enroll an owner phone locally in the Mac worker configuration.')
print(device)
PY
)
project=ios/ScapeMobile.xcodeproj
[[ -d $project ]] || fail 'This checkout has no ScapeMobile Xcode project.'
xcodebuild -project "$project" -scheme ScapeMobile -configuration Debug \
  -destination 'generic/platform=iOS' -showBuildSettings -json \
  >"$run/local-settings.json" 2>"$run/local-settings.log"
team=$(python3 - "$run/local-settings.json" <<'PY'
import json, re, sys
with open(sys.argv[1]) as f:
    targets = json.load(f)
teams = {t['buildSettings'].get('DEVELOPMENT_TEAM', '') for t in targets if t.get('target') == 'ScapeMobile'}
if len(teams) != 1 or not re.fullmatch(r'[A-Z0-9]{10}', next(iter(teams), '')):
    sys.exit('Scape Dev: configure the existing Scape signing team locally in Xcode.')
print(teams.pop())
PY
)
export GIT_TERMINAL_PROMPT=0
git fetch origin "$sha" >"$run/fetch.log" 2>&1 || fail 'Could not fetch requested SHA from Scape origin; inspect fetch.log on the Mac.'
git cat-file -e "$sha^{commit}" || fail 'Requested SHA is not a commit.'
git merge-base --is-ancestor HEAD "$sha" || fail "Requested SHA is not a forward update of $branch. Select the intended branch/revision locally; this worker never switches branches or resets edits."
[[ $(git branch --show-current) == "$branch" && $(git rev-parse HEAD) == "$initial_head" ]] || fail 'Checkout changed while preparing the build; resolve it locally before retrying.'
clean
git merge --ff-only --no-overwrite-ignore "$sha" >"$run/update.log" 2>&1 || fail 'Fast-forward refused; inspect update.log and resolve the checkout locally.'
exact
sqlite="$repo/packages/application-runtime/node_modules/better-sqlite3/deps"
[[ -d $sqlite/sqlite3 ]] || fail 'Provisioned SQLite dependencies are missing; prepare Scape dependencies locally.'
# Avoid the repository build phase downloading a missing Hermes toolchain.
hermes_version=$(sed -n 's/^VERSION=\([0-9.]*\)$/\1/p' ios/scripts/fetch-hermes.sh)
[[ -n $hermes_version && -x "ios/.hermes/$hermes_version/destroot/bin/hermesc" ]] || fail 'Provisioned Hermes is missing; prepare the pinned Scape toolchain locally.'
if [[ $task == install ]]; then
  xcrun devicectl device info details --device "$phone" --timeout 15 >"$run/device.log" 2>&1 || fail 'Owner phone unavailable; connect, trust and unlock it on the Mac.'
fi
derived="$PLY_TASK_ROOT/phone"
if ! xcodebuild -project "$project" -scheme ScapeMobile -configuration Debug \
  -destination 'generic/platform=iOS' -derivedDataPath "$derived" -jobs 5 \
  SCAPE_SQLITE_DEPS="$sqlite" build >"$run/build.log" 2>&1; then
  fail 'Build failed; inspect build.log on the Mac. Signing and dependencies were not changed.'
fi
exact
app="$derived/Build/Products/Debug-iphoneos/ScapeMobile.app"
[[ $(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$app/Info.plist") == com.scape.app.dev ]] || fail 'Built app is not com.scape.app.dev; refusing installation.'
codesign --verify --deep --strict "$app" >"$run/signature-verify.log" 2>&1 || fail 'App signature verification failed.'
codesign -d --verbose=4 "$app" >"$run/signature.log" 2>&1
signed_team=$(sed -n 's/^TeamIdentifier=//p' "$run/signature.log")
[[ $signed_team == "$team" ]] || fail 'Built app signing team differs from the original local Scape team; refusing installation.'
printf 'Scape Dev build verified: sha=%s bundle=com.scape.app.dev\n' "$sha"
[[ $task == install ]] || exit 0
exact
xcrun devicectl device install app --device "$phone" "$app" --timeout 120 >"$run/install.log" 2>&1 || fail 'Installation did not confirm success; inspect install.log and the phone before retrying.'
printf 'Scape Dev installation succeeded: sha=%s owner phone\n' "$sha"
exact
if ! xcrun devicectl device process launch --device "$phone" com.scape.app.dev --timeout 30 >"$run/launch.log" 2>&1; then
  printf 'Scape Dev launch warning: app is installed, but launch did not confirm success. Open Scape Dev manually; do not reinstall just to retry launch. Mac logs: %s\n' "$run"
  exit 0
fi
exact
printf 'Scape Dev launch command succeeded: sha=%s; crash-free startup and real-mail flow are not verified.\n' "$sha"
printf 'No production Scape or TestFlight update was performed. Mac logs: %s\n' "$run"
