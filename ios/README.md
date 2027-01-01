# Ply for iPhone and iPad

This SwiftUI client uses the same `ply bridge` over SSH as the Mac. It connects directly to the Linux host, not through the laptop. The existing Rust daemon runs the tools and models and stores sessions. Closing the app leaves agents running. The phone keeps its own drafts and read positions, and doesn't claim desktop commands.

## Build and pair

On a Mac with Xcode, Python 3 and [XcodeGen](https://github.com/yonaskolb/XcodeGen):

```sh
cd ios
python3 configure.py my-linux-host
open Ply.xcodeproj
```

The optional argument is an already trusted SSH alias. The script reads the user, host, port and **public** Ed25519 host key and writes `Ply/Server.json` (ignored by Git). This file goes in the app bundle, so remove it and rerun `python3 configure.py` before sharing a generic build. Without a preset, enter these fields in the app. The phone must reach that host directly; SSH jump hosts and the Mac's SSH config are not used at runtime.

1. Select the Ply scheme, a signing team you control and your device (iOS 18+). Change the bundle identifier if needed. Run in Xcode.
2. On your Mac, open `/connect-phone`. Scan that QR code in Ply on your phone. Allow local network access on both devices. If your server uses Twingate, sign in on the phone first.
3. Compare the fingerprints on both screens. If they match, select **Codes match · Approve phone** on the Mac. The phone connects automatically.

While the QR is open, the Mac listens for a pairing request for up to two minutes on a private IPv4 address. The phone sends its public key and scan ID over local UDP. The Mac authorizes the key only after you approve. Acknowledgment starts SSH with the server key pinned by the QR code.

If the devices can’t reach each other, tap **Use pairing code instead** → **Copy pairing code** on the phone and **Paste pairing code** on the Mac. Compare the fingerprints, approve, then tap **Connect to server**. Use **Share pairing code** if Universal Clipboard is unavailable.

Each device keeps its own private key in Keychain. For manual setup, use **Advanced** and verify `/etc/ssh/ssh_host_ed25519_key.pub` over an already trusted connection. Append the **Copy device public key** line to `~/.ssh/authorized_keys` on the host.

The key line restricts SSH to `ply bridge`. **This still grants access to sessions, files and arbitrary commands through agents.** Only authorize devices you trust. Remove the corresponding line on the server to revoke future connections.

## Use

In **Tabs → Settings**, tap **Reconnect** to retry the saved server or **Scan QR code** to pair another one. **Disconnect** keeps the saved server and stays offline across launches until you connect again. It does not revoke the device key or turn off push notifications.

The home screen shows synced tabs newest-first by their latest human message, matching the desktop timeline. Date sections use Today, Yesterday, weekday names for the past week, and calendar dates for older tabs. A split tab uses its newest chat; ties keep workspace order. Tabs without a known chat date appear under Other tabs. This presentation does not reorder your Mac workspace. Older hosts fall back to last activity when message-date metadata is unavailable. A single-session tab opens directly; split tabs show their panes first. Select a project to filter tabs and set the default directory for **+**. The desktop publishes its project names, icons and paths in the workspace snapshot. Until the updated Mac app saves once, iOS can only show projects attached to open tabs, using folder names. Viewing the layout never moves desktop focus or overwrites drafts. Use **+** on Tabs for a new tab. Inside a tab, **+** starts a new session in an additional pane on your first send. You can also long-press a tab or use a chat’s **⋯ → New pane in this tab**. Long-press a tab, pane or session to rename it, or tap the title inside a split tab. Renaming a single-chat tab renames its session, as on the Mac; split tab names apply once the Mac picks them up. Tap an empty chat pane to use it instead of splitting. New sessions appear on the phone without waiting for the Mac to reconnect. If the Mac has closed the requested pane or it now contains a draft or session, Ply adds a separate tab instead.

Under **Tabs → Settings → Appearance**, choose **Green** (the original default) or **White** as the accent color. The choice is saved on this device and does not change semantic success, warning or merge colors. **App icon** offers only **Original**, **Puffin** and **Blade**, independently of the accent; iOS applies the icon change and may show a confirmation. Previously selected icons remain valid after updating, but are no longer offered in the picker. Icons use full-bleed iOS artwork; iOS supplies the rounded Home Screen mask, without a baked-in desktop border. A previously saved Blue accent returns to Green; an explicit White preference stays White. These preferences require an updated iOS build, not a daemon restart.

Use the magnifying glass to search all sessions. By default, you see the latest progress update while the agent works. Earlier updates collapse into one line with tool calls, agent messages and job wakes. Expand it to read the notes or tap a command to fetch its output. Change the default under **Tabs → Settings → Tool visibility**, or override one chat from its **⋯** menu. The model menu uses the server catalog. During a turn tap **Steer** to switch to **Queue**. You can keep typing while a message sends. If the connection drops, **Retry** resends only the original message with the same receipt key. **Edit** puts that message back above any new text in the composer instead. Choose **+ → Photo or Video** for your photo library or **+ → File** for Files. Attachments upload when selected (up to 128 MB each). You can type while they upload. Finished attachments insert numbered tags like `📷 #1` or `File #2` at the cursor. If you type during the upload, the tag goes after your new text. Tap × beside the progress bar to cancel or beside a finished attachment to remove it. In a new chat, tap the project name to switch projects or choose **Enter path…** for a server folder. Tap a plugin pane to open it full screen. Plugins run on the host; SwiftUI renders their views and sends taps back. Each visit starts with the saved desktop state and never writes it back. Actions can still change host data. Terminal and dashboard panes remain desktop-only.

Scroll up for earlier messages and tap the down arrow to return to the latest reply. Tap an inline image or table thumbnail to open the original. The copy button beside a queued or paused message copies the full text.

When an agent asks for a key, a long paste or a file, tap **Fill in** above the composer. Values go straight to a file on the host, not into the chat or a draft. Use the paste button for keys with line breaks.

LaTeX formulas in chats and pull requests are typeset as on the desktop, using the same delimiters. Wide formulas scroll sideways. Touch and hold a formula on its own row to copy its LaTeX.

Tap a plain or Markdown `prcockpit://pr/owner/repo/number` link to open the PR in Ply. When the connected host has the `pr-cockpit` plugin installed, GitHub pull request links in Ply open the same way. Otherwise GitHub links open normally. The reader uses the host’s PR Cockpit backend: description, conversation, reviewers and changed files. Tap a GitHub image or video preview to open it. **Review** comments, approves or requests changes on GitHub as the account signed in to Cockpit. On your own PR, **Approve for safe merge** grants or revokes Cockpit consent when enabled. It never submits a GitHub review. **Edit** changes the requested reviewers and **⋯** closes or reopens the PR. Merging uses Cockpit’s method for the base branch and never bypasses merge requirements. With **GitHub stacks** enabled in Cockpit, a stacked PR lists its layers and merges together with every unmerged layer below it, or not at all. Ply refuses a review or merge if the PR changed after you loaded it; pull to refresh first.

Run the Ply scheme's tests with ⌘U. The optional live read test requires a paired SSH test server on `127.0.0.1` in the simulator's preset, with at least one non-empty session. It reads the directory, latest transcript, incremental updates and tool output without sending a prompt.

## Waiting-for-you notifications

Open **Tabs → Settings → Notifications**, turn on **Agent pings** and allow notifications. Choose **Notify after** (1–60 minutes; default 1). The switch and delay apply only to this installation and server. Turn it off before switching servers to stop alerts from the old host.

If the switch is off, tapping it checks the host again before requesting iOS permission. The App ID below the switch must match the APNs certificate topic. After a bundle migration, both apps can be named Ply and point to the same server. Open the one with the new App ID.

By default, only a running top-level agent calling `ply ui notify` can trigger an alert. The host limits this to one ping per turn, one per chat and three total per five minutes. **Also notify for inferred waits** adds automatic alerts if a final reply appears to need your input. It uses Jev if enabled, otherwise local question/approval heuristics. Neither is perfect. A ping takes precedence over an inferred wait in the same turn. No history or subagent alerts. Turning alerts off clears pending notifications for this device.

The host checks every five seconds. The delay and one minute of Mac inactivity run concurrently. Typing or moving the pointer in another app counts. Keep an updated Ply running on the Mac: a sleeping, disconnected or closed desktop stops reporting and counts as away. No keyboard events leave the Mac, just a recent-activity flag while subscriptions exist. The iPhone app suppresses foreground banners for the chat you’re viewing.

Push works even when Ply isn't running on the phone. Tapping the alert opens the session on the paired server. The title is **Agent name [Tab name]** (agent only if no tab). Apple receives those names, the explicit `ply ui notify "Short reason"` preview, device token, app ID and opaque installation and session IDs. Use only lock-screen-safe text. Inferred alerts use a generic body, never a transcript excerpt. Host access (e.g. Twingate) is still required to open the chat.

### One-time Apple setup

**Already using the Mac worker?** With Xcode signed into your Apple Developer Program account and the owner's phone connected, run this in Terminal on that Mac after the worker has built the current app:

```sh
python3 "$HOME/Library/Application Support/Ply/iOS-worker/source/ios/enable-push.py"
```

To migrate the worker to a new app ID, append `--bundle com.scape.ply`. This installs a separate app on the owner’s phone. After a successful install the new ID applies to **all** enrolled phones on their next update. Pair each new app before removing its predecessor. Use the new ID for the provider certificate and APNs topic.

This interactive shortcut replaces step 1 below. Confirm the team and bundle ID before approving Xcode provisioning changes. It builds in a temporary directory, verifies the development push entitlement, team and bundle ID, installs on the owner’s phone only, then enables push signing on future worker builds. No Apple login or provisioning operation is available to the remote queue. If the team does not allow automatic provisioning, use step 1 manually. You still need the provider certificate in steps 2–3.

1. Use an Apple Developer Program team and enable **Push Notifications** for the app's explicit bundle ID. Refresh its provisioning profile in Xcode. Build with `python3 configure.py --push my-linux-host` and select that team and ID. Ordinary builds omit the entitlement so existing teams without push can still install. For the optional worker below, after preparing the profile on the Mac, create `~/Library/Application Support/Ply/Push.enabled` there and queue a new `ply-mac install`. This applies to subsequent builds on that Mac. Remove the file to go back.
2. On the trusted Linux host, install the matching **Apple Push Notification service SSL** certificate and private key together as a PEM file at `~/.ply/apns.pem` (readable only by the daemon user, mode `0600`). Use an app-specific certificate, not a team-wide key. Never send the PEM through chat or put it in the app or repository. Like any file owned by the daemon account, it is accessible to its agents. Renew the certificate before expiry. The host needs HTTP/2-enabled libcurl and outbound HTTPS to APNs.
3. Set `~/.ply/apns.json` to `{"topic":"com.ludvig.ply","production":false}`, substituting the **actual** signed bundle ID. Use `false` for development installs (including the worker) or `true` for distribution profiles using production APNs. Use `$PLY_HOME` instead of `~/.ply` if customized. No daemon restart is required. Reopen Settings to refresh setup status. A listed provider means the files exist and topic matches; it doesn't test delivery.
4. Ask a new top-level agent to send a single test ping using `ply ui notify`, background the phone app and stop using the Mac for just over a minute. Check the daemon log for APNs errors if no banner arrives. Repeat while using the Mac: there should be no banner until you step away.

## Optional Mac build worker

For a personal build Mac, `deploy/ply-mac.py` runs as a per-user LaunchAgent. It checks a single-user queue over outbound SSH every 30 seconds while logged in. Neither the desktop app nor Paseo needs to be running. Use one Mac per queue. No new listener or daemon restart is required.

On the Linux host, from the repository root:

```sh
install -Dm755 deploy/ply-mac.py ~/.local/bin/ply-mac
# Optional: make the worker discoverable to new agents.
install -Dm600 deploy/ply-mac-skill.md "${PLY_HOME:-$HOME/.ply}/skills/ply-mac/SKILL.md"
```

On the Mac, use a trusted checkout, Xcode, XcodeGen, Python 3.9+, and an SSH alias already configured for Ply. Set `TEAM`, `BUNDLE`, `PHONE` and `SIM` to your signing team ID, app bundle ID, paired device UDID and installed simulator UUID (`xcrun devicectl list devices` and `xcrun simctl list devices available`). Use the existing bundle ID to update in place. The Mac must already be able to fetch the upstream repository and sign for this phone.

```sh
python3 deploy/ply-mac.py setup --host my-linux-host --team "$TEAM" \
    --bundle "$BUNDLE" --device "$PHONE" --simulator "$SIM"
```

This authorizes **any process running as your Linux user**, including agents, to request the following operations for Ply. Only enable it if you trust that user and the repository's `main`: building and testing runs code from `main` on the Mac. The worker fetches from the fixed upstream on the Mac. It does not accept a branch, command, source URL, signing settings or device IDs from the queue. It does not request provisioning changes, launch the app, or change SSH access.

On Linux, `ply-mac build` builds unsigned for iOS, `ply-mac test` runs simulator tests, and `ply-mac install` builds and installs the latest main using existing signing. `ply-mac status` reports the last contact and latest task. `ply-mac cancel` cancels a queued task only. Tasks expire after one hour in the queue or 45 minutes after claim. A lost claim is never automatically retried; check the device before queuing another install. Only a short error summary returns to the host. Full build output is in `~/Library/Application Support/Ply/iOS-worker/build.log`; connection errors go to `worker.log` there.

Add `--wait` to `build`, `test`, `install` or `run` on Linux to print the job ID to stderr and wait for that exact result. `ply-mac wait JOB_ID` attaches later or reads a recent result even if a different task has started. Non-success exits nonzero. Interrupting a wait does not cancel a build or install. Only one task runs at once; a busy Mac can go quiet for the duration of a build. `ios_enabled` is the worker’s reported Ply configuration, not device reachability; `null` means unknown.

To stop and unregister the worker on the Mac:

```sh
python3 "$HOME/Library/Application Support/Ply/iOS-worker/worker.py" uninstall
```

This leaves local logs, settings and build caches in that directory. Remove the directory after uninstall if no longer needed. Re-run setup to update the worker itself.

### Additional development phones

With each owner's consent, pair the phone in Xcode and enable Developer Mode. The signing team must already cover the device. Update the server copy of `ply-mac` first. On the Mac, run the following from the checkout after the initial worker setup:

```sh
python3 deploy/ply-mac.py enroll owner teammate1 teammate2
```

The first name labels the existing phone. Pick each additional paired iPhone by number and confirm the list. This replaces the approved list and upgrades the worker. To drop all guests, run `enroll owner`. Device IDs stay in the local configuration. The server sees names, not availability; `ply-mac status` shows them after the next poll. Any process with access to that queue can request an install on those approved devices.

Use `ply-mac install teammate1` for one phone, `ply-mac install all` for everyone, or plain `ply-mac install` for the owner only. Guest builds use separate build products and no server preset. Each guest pairs with their own host. Keep devices connected over USB or reachable through Xcode wireless pairing. Check the per-phone results before retrying only failed devices.

### Watch main for iOS updates

After enrollment, install the current `ply-mac` on the Linux host and opt in specific aliases there (with each owner's permission):

```sh
mkdir -p ~/.config/systemd/user
install -m644 deploy/ply-ios-watch.{service,timer} ~/.config/systemd/user/
printf 'TARGETS=owner teammate1\n' > ~/.config/ply-ios-watch
systemctl --user daemon-reload
systemctl --user enable --now ply-ios-watch.timer
```

The timer checks `main` about once a minute when the Mac worker is online and idle. The first run queues the current version. Later runs compare app sources, assets, project settings, configuration script and package lockfile. Only listed, enrolled aliases qualify. Each phone gets a separate job; manual jobs take precedence over new watch requests. Explicit failures back off up to an hour. Cancelled or already claimed jobs with unknown results are not retried for that version. Check `ply-mac status` and `journalctl --user -u ply-ios-watch.service`. Remove a name from the file to stop future requests, or disable all with `systemctl --user disable --now ply-ios-watch.timer`. Cancel any already queued job separately.

### Other Mac projects (including Scape Dev)

The same worker can run named tasks for other projects. Existing `build`, `test`,
`install`, phone aliases and automatic watches still mean **Ply iOS**. Project tasks
use `ply-mac run PROJECT TASK` and are never added to automatic watches.

Upgrade the Linux command first, as above. On the Mac, from a trusted checkout:

```sh
python3 deploy/ply-mac.py upgrade
```

This upgrades the existing worker in place, keeping its host, phones and approved
projects. It refuses to interrupt a queued/running job or discard an undelivered
result. For the first upgrade from the older Ply-only worker, keep the host queue
idle and do not enqueue work during setup: that older worker does not yet share
the new local lifecycle lock. A Mac with no worker can use
`setup --host my-linux-host` for project tasks
without configuring Ply signing or installing XcodeGen.

Approve scripts **on the Mac**. For example, a project can provide a build script
and a test script:

```sh
python3 deploy/ply-mac.py approve-project example \
    --directory "$HOME/Developer/example" \
    --task build /absolute/path/to/reviewed-build.sh \
    --task test /absolute/path/to/reviewed-tests.sh
```

Review the scripts and the approval prompt. Approval copies the scripts into the
worker's private directory, records their content hashes and captures the current
`PATH`. It does not expose a remote shell. The host can select only an approved
project/task and optionally a full 40-character commit SHA, not commands, paths,
arguments, source URLs, signing settings or device IDs. Scripts receive the SHA
as data in `PLY_SOURCE_SHA` (empty if omitted), `PLY_TASK_NAME`, a project-specific
cache directory in `PLY_TASK_ROOT`, and the local configuration path in
`PLY_MAC_CONFIG`. They run with the approved working directory and `/bin/bash`.
The script is responsible for interpreting and verifying a requested SHA.

**This is code trust, not a sandbox:** any process running as the Linux account can
request these tasks. Build phases and dependencies run with your Mac user's
permissions. If a script accepts requested revisions, approval also trusts the
code in those revisions. Do not approve untrusted repositories or scripts. Keep
private signing credentials on the Mac; use task-specific tools and existing
provisioning rather than scripts which export credentials.

From Linux, after the next Mac heartbeat:

```sh
ply-mac status
ply-mac run example build
ply-mac run example test --sha FULL_40_CHARACTER_COMMIT_SHA
```

The queue remains single-flight across Ply and all projects. The status includes
approved project/task names, not project checkout paths. Execution rechecks the Mac's current
approval and script hashes. Re-approving a project replaces its tasks and approval
version; revoking or changing approval invalidates queued requests. Old workers
cannot claim project jobs. Upgrading or changing profiles never replays an
ambiguous install. A successful generic result means the approved script exited
successfully, not that every application's functionality was tested. Full project
logs remain on the Mac; only a bounded task outcome returns to Linux.

To revoke a project on the Mac:

```sh
python3 "$HOME/Library/Application Support/Ply/iOS-worker/worker.py" \
    revoke-project example
```

#### Scape Dev profile

`deploy/mac-scape.sh` is a reusable direct-device build/install task, **not** a
TestFlight or production release. Approve it against an already provisioned,
clean Scape checkout on your Mac. Xcode, Node 22, pnpm/bun dependencies, the
existing development signing identity/profile and the owner phone must already
work there. The adapter does not install dependencies, register devices or change
signing. The worker's configured owner phone is its only install destination.

```sh
python3 deploy/ply-mac.py approve-project scape \
    --directory "$HOME/Documents/scape-ios-assistant-send" \
    --task build "$PWD/deploy/mac-scape.sh" \
    --task install "$PWD/deploy/mac-scape.sh"
```

From Linux:

```sh
ply-mac run scape build --sha FULL_40_CHARACTER_COMMIT_SHA
ply-mac run scape install --sha FULL_40_CHARACTER_COMMIT_SHA
```

The adapter requires an exact SHA and the expected Scape upstream. HTTPS remotes
with embedded credentials are accepted only for the exact GitHub host/repository;
validation neither prints the URL nor changes Git credentials or configuration. It preserves
local edits: only a clean checkout that can fast-forward to the requested commit
is eligible. It does not reset, stash, clean or switch your branch. A different
branch or older commit requires a separately prepared checkout and local
re-approval, rather than silently replacing your working files. It verifies the
built `com.scape.app.dev` bundle and configured signing team before installing.
Install and launch are separate steps. A successful `scape install` task confirms
installation; launch warnings are recorded in the Mac log and do not turn an
accepted installation into a retryable failure. Inspect that log before retrying
any failed or ambiguous install. A successful launch does not prove a crash-free
session or a tested email-send flow. Scape's simulator tests are not implicitly enrolled; approve a
reviewed test script separately when needed.

### Mac diagnostics and file pickup

Optional and off by default. Update the Linux command first. On an **already enrolled Mac**, run this from a trusted checkout of Ply. Omit any scope you don’t want. The command replaces the installed worker script and optional permissions together after confirmation. It leaves project approvals, signing settings, phone enrollment and the LaunchAgent schedule alone. It does not build, launch or install an app.

```sh
python3 deploy/ply-mac.py enable diagnostics files scape-errors
```

This grants **every process running as the configured Linux user** repeat access to the selected data until revoked. Only enable this for a trusted host. The worker does not accept a shell command or an arbitrary file path. Existing build scripts still run as your Mac user; these controls are not a sandbox for code you approve.

On Linux, check `ply-mac status` after the next heartbeat, then use:

```sh
ply-mac diagnose electron
ply-mac diagnose ios
ply-mac files
ply-mac get 'Build Notes.txt' ./notes-from-mac.txt
ply-mac run scape build --sha FULL_40_CHARACTER_COMMIT_SHA --wait
```

- `diagnostics` reports up to 12 of your running Electron main processes, elapsed time, working directory and launcher names/PIDs, not arguments or environment. The iOS report checks Xcode, tools and availability of the configured owner phone and simulator without sending device identifiers. A null result means unknown. These are snapshots, not a process history.
- `files` creates `~/Ply Share` on the Mac. **Place copies there deliberately.** Only directly contained, visible, single-link regular files owned by you and at most 16 MiB qualify. No nested paths, symbolic links, colon, backslash, control characters or leading/trailing whitespace. `files` is a bounded list; `get` takes one exact filename and a new Linux output path. File data travels separately over SSH, not through the jobs database. It is staged privately until the client exits, with abandoned staging cleaned on polls after ten minutes. The original stays on the Mac. Remove it to stop sharing it.
- `scape-errors` requires the existing `scape` project approval. Failed builds or installs can include a recognized reason, up to six Xcode error categories and selected source basenames/positions. Full logs stay on the Mac. This grant stops applying when Scape is reapproved.

Read requests wait automatically. The normal worker poll interval is 30 seconds. Unclaimed reads expire after 90 seconds; claimed reads after 150 seconds. The Linux queue retains recent results, including file names, diagnostics and error summaries. Revoking doesn’t recall copies already transferred.

Re-run `enable` with a different set of scopes to replace optional access. To disable all three locally **without disabling builds**:

```sh
python3 "$HOME/Library/Application Support/Ply/iOS-worker/worker.py" disable
```

Enabling or replacing permissions requires an idle worker. Disabling also works during a build. Queued reads under the previous approval are invalidated at the next poll. The Mac rechecks permission before sending data or retrying pending reports. Transfers already in flight may finish. To stop the worker entirely, use `uninstall` as described above.
