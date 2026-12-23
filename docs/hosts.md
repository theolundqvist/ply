# Choosing a host

On macOS, press **⌘,** and turn on **Cloud & Local tabs**. This option is stored only on this Mac, off by default for single-host installations. An existing two-host workspace keeps its tabs. Enabling the picker does not start a chat or connect a second host.

Click the host beside the model in a new chat, or use **/host**. Choose **Local** to run on your Mac, **Cloud** for your configured Linux server, or **Show Cloud and Local side by side**. Switch tabs with ⌘1, ⌘2, … or use the shared sidebar. Only local chats have a **Local** label. If the server is unreachable, you can still enable the picker and start a local chat.

Appearance settings are shared between the two workspaces. Local starts with the Cloud look; changes to fonts, colours, spacing, sidebar, status bar and chat display apply to both. Chats, drafts, accounts, projects, model choices and per-chat overrides stay on their original host. Disabling the picker keeps the focused host, hides the other host and does not cancel its work. Only the chosen host opens next time.

- **Cloud:** the Linux server runs Bash and keeps working while your Mac sleeps. Phone pairing, the optional Mac worker and **Update daemon** belong here.
- **Local:** Bash runs as your signed-in Mac user, **without a sandbox**. It can read, change or delete files your account can access, subject to macOS permissions. No incoming SSH, special privacy grants or cloud login are required. Provider requests still use the internet and may include local files and tool results. The Mac must be awake to work.
- **One rule for agents:** Bash, files, `localhost`, jobs, terminals and child agents all use the session host. `ply where` prints its OS, architecture and current working directory. Opening a local chat does not grant cloud agents access to a Mac shell.

In a **Local** tab, choose **⌘K → Add account** to sign in on this Mac if needed. Claude and Codex use local OMP (19.8.7 or later). If it’s missing or incompatible, Ply asks before downloading a verified private copy. Antigravity needs the `agy` CLI. Local Claude and Codex responses appear per model step rather than token by token. Accounts are not copied from the server.

Local chats, jobs and the daemon socket live under `~/.ply-local`. Desktop caches are separate under `~/Library/Application Support/Ply/Local`. Closing a window does not stop jobs or scheduled work; the local daemon can stay alive between chats. It starts on demand and adopts an updated bundle when idle on reconnect.

## Optional Mac Bash from Cloud

In the Mac app, press **⌘,** and choose **Allow Cloud to run Bash on this Mac**. Confirm the displayed SSH account and host. This setting is off by default, stored on this Mac, and independent of **Cloud & Local tabs** and the `ply-mac` build worker. No Mac Remote Login, new key or public listener is needed. The Linux client comes with **Update daemon** and the Linux installer; neither grants access.

**Every agent and process running under the approved Linux account can run arbitrary commands as your Mac user** without further prompts. They can read, modify and delete your files subject to macOS permissions. Enable this only for an account you trust. When you use Cloud, Ply reconnects over a dedicated outbound SSH channel pinned to the approved account, endpoint and Ed25519 host key. A second Mac cannot take over an active connection. The Mac must be awake with Ply running.

```sh
mac --status                   # Check which Mac is connected
mac 'uname -s; pwd'            # Fresh noninteractive Bash in the Mac home directory
mac 'open -a Messages'         # Bring an app forward
```

Bash in Cloud still runs on Linux unless you explicitly use `mac`. One command at a time; no stdin, queue or automatic retry. Output streams and exit status are separate. Use `mac --timeout 900 '…'` for longer commands (default 300 seconds, maximum 3600). A broken connection can leave the outcome unknown.

Turn the same setting off to revoke access, even if Cloud is offline. Disabling it or quitting Ply closes the connection and cancels the foreground command group. This cannot undo changes or stop apps or processes that detached. Quitting does not forget your approval.

## Run cloud work on your Mac

With Mac Bash enabled, run these from the **Linux** worktree:

```sh
mac --status
mac sync --watch . demo                # leave running; Ctrl+C stops the mirror
# In another Linux shell, after the first sync:
mac terminal 'cd ~/Previews/demo && npm run dev'
```

`mac sync SOURCE NAME` copies source once to a dedicated `~/Previews/NAME`. `--watch` also mirrors subsequent saves, additions and deletions. The Linux watcher uses inotify and periodically checks for missed changes. The Mac pulls each batch with rsync over SSH from the approved Linux account. No Mac listener, extra service, Git push or public URL. Use a different name for each simultaneous preview. If the connection changes, verify the Mac and restart the watcher.

Git selects tracked and non-ignored untracked files from the actual working directory. `.git`, `node_modules` and `.env*` (except `.env.example`) stay out. This is a **one-way source mirror**: changes to mirrored files on the Mac can be overwritten or deleted. Unrelated Mac files stay local. Use a new folder, not a checkout you edit. Only preview trusted code: a local dev server may execute changes as they arrive. Set up Mac dependencies in the preview once, and update them when the project requires it.

`mac terminal COMMAND` opens a real Mac Terminal via Launch Services. It returns when macOS accepts the launch, **not** when the app is ready. Use the project's own dev command and reloader. Stop the app there with Ctrl+C; stop sync separately on Linux. Disabling Mac Bash stops new syncs, not an already opened Terminal. Use `mac -- sync` for the literal macOS `sync` command.

For cloud chats that need the Mac, the optional [Mac worker](../ios/README.md#optional-mac-build-worker) can run approved iOS builds. You can also opt into [diagnostics and file pickup](../ios/README.md#mac-diagnostics-and-file-pickup) without opening an inbound port.
