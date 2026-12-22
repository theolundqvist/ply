# Ply

I got tired of bloated coding harnesses with a hundred features neither my agents nor I ever used. So I built [Ply](https://theolundqvist.github.io/ply/).

I borrowed the core idea from [Microsoft’s FreeHand](https://microsoft.github.io/FreeHand/): give the agent **one tool, Bash**, and let it decide how to work. Even managing its own context is just a shell command.

I wrote the [harness](src/runtime.rs) and [desktop](ui/) in Rust. [GPUI](https://www.gpui.rs/) renders the UI directly on the GPU. No Electron, browser engine or JavaScript runtime.

![Two agents working side by side on an offline map](docs/images/workspace.png)

I run the server on Linux and connect from my Mac over SSH. I can close my laptop, leave the agents working and come back to the same tabs, panes and drafts.

On macOS, **Settings → Cloud & Local tabs** lets you choose where a new chat runs. Local chats run directly on your Mac without the Linux box. See [choosing a host](#choosing-a-host).

For cloud chats that need the Mac, the optional [Mac worker](ios/README.md#optional-mac-build-worker) can run approved iOS builds. You can also opt into [diagnostics and file pickup](ios/README.md#mac-diagnostics-and-file-pickup) without opening an inbound port.

## One shell

Use `ply --help` to explore eight groups: `agent`, `job`, `schedule`, `reply`, `context`, `ui`, `file` and `mcp`. `ply help host` lists host administration commands.

Agents use `rg` to search, `git diff` to review changes and `ply agent spawn` to start other agents:

```bash
ply agent spawn -m astra -e high 'Review the offline map changes.'
ply agent tree
```

Use `-m neon`, `-m astra`, `-m fable`, `-m opus`, `-m sonnet` or `-m sol` for both agents and subagents. Ply stores the alias and resolves it through the [model catalog](src/catalog.rs) at request time, so a model upgrade does not require changing spawn commands.

Unless you supply `--title`, Ply names a session in the background. It sends up to 1,600 characters of the first text request to `anthropic/claude-haiku-4-5` through the host gateway, without attachments, tools or history. Set `PLY_TITLE_MODEL` on the daemon to choose another gateway chat model, or set it to an empty string to disable naming. A manual rename always wins. If naming fails, the directory name stays in place.

`ply agent spawn` runs in the background. Add `--pane`, `--right` or `--down` to show the session. From an agent it starts a subagent that stops with its parent. Every time the subagent finishes, including after a follow-up, its name, outcome and final reply go to its parent. The notice wakes an idle parent or arrives between tool batches. A terminal launch or `--root` creates an independent session. Use `--root --notify` from an agent for a one-time completion notice. See `ply agent spawn --help`.

`ply agent send` wakes an idle background parent with the full report. Peers can also reach an idle background session while it owns a live job or owns or receives an enabled schedule. To take over a worker, send it instructions or use `ply agent watch ID` so it can report back while you’re idle.

`ply agent status` reads your saved status and attention flag. Add text to set it, or use `--agent ID` to select an agent. A subagent's final reply travels with its completion, so it only needs `ply agent send` for interim messages. An identical report already sent during that run isn't repeated. `ply agent watch ID` asks for the next completion notice. Watching your own subagent does not duplicate its automatic notice. `ply agent wait ID` blocks until the agent finishes.

`ply job run COMMAND` starts a persistent process and wakes its owner with the last eight lines of output (up to 1 KiB). `--no-wake` suppresses that notice without changing ownership. Relaunching the same active agent job in the same directory with the same owner and notification mode returns its ID. Use `--new` for a separate copy. Use `ply schedule add`, `list`, `pause`, `resume` or `remove` for timed prompts.

You can also steer an agent mid-command. With Antigravity, steering cancels the current generation and resumes the same conversation with your message. A queued user message waits for the current batch of tools to finish. Scheduled checks, job completions and subagent completions can reach a working agent while a long command continues in the background. Its result arrives separately. An idle agent wakes for the check. Compaction requests get their own turn.

`ply job run` prints the job ID first so it stays visible even for long commands. `ply job logs ID --tail 20` reads the last 20 lines; add `--follow` for new output. `ply agent logs ID --tail 20` returns the last 20 events in chronological order.

Ply supports a subset of tmux pane commands. Use `ply` instead of `tmux` and agent IDs instead of pane numbers. `self` means the calling agent. Find sessions with `ply agent tree`, `ply agent list --all` or `ply agent search`.

`ply ui tabs` lists the last saved desktop layout plus pending iPhone chats, in display order. `ply ui tabs APPS` returns all matching tabs by exact name (ignoring ASCII case), or `[]`. For `--from` or `-t`, use a pane’s `agent` ID, not its numeric `pane_id`. Blank and non-chat panes have `agent: null`. Negative pane IDs are temporary until the desktop saves. Unlike `ply ui tab`, this never opens a new tab.

Agent addresses are eight hex characters, or longer when needed to distinguish older sessions. Full IDs still work. `/clear` replaces the current chat with an empty pane in the same position. **⌘Z** reopens the closed chat.

Linking a GitHub pull request or a PR Cockpit URL in a message, or running `pr-cockpit listen owner/repo#42`, subscribes that session to close and merge notices when PR Cockpit is running on the host.

```bash
ply break-pane -s ID -n Tests   # Move one session into a new tab
ply new-window -n Notes         # Open a blank tab
ply split-window -h -t ID       # Open a blank pane to the right of ID
ply join-pane -v -s A -t B      # Move A below B
```

`-s` is the source and `-t` the target. `-h` splits side by side, `-v` stacks panes (the default), and `-b` places the source before the target, on the left or above. Each split affects just the target pane. For example, to stack two DB agents and put each one's workers on its left, substitute the actual IDs and run in order:

```bash
ply break-pane -s M1 -n DB
ply join-pane -v  -s M2 -t M1
ply join-pane -bh -s A  -t M1
ply join-pane -v  -s B  -t A
ply join-pane -bh -s C  -t M2
ply join-pane -v  -s D  -t C
```

`ply ui tab ID1 ID2` tiles selected agents in a new tab. `ply agent spawn` requests no pane by default. Use `--pane` to show the worker, or `--right` or `--down` to split beside a pane. `--from ID` chooses the split target, not the parent.

The desktop keeps your focused pane and moves open panes with their drafts intact. Requests wait for the desktop if it’s offline. Moving a session doesn't restart it or change its parent.

Chats prefetch about ten screens of history beyond the current view. Desktop keeps a bounded local window, so large outputs or heavily collapsed tool runs can shorten the buffer. This doesn't change what the model receives.

Parallel Bash commands return individual results as they finish, with each command’s original index and the number still outstanding. Sequential batches stop on failure and report which command failed and why. Each command runs in a fresh shell. Use `ply agent cwd DIR` to change the starting directory for subsequent commands.

In the native shell tool, start a command with a separate `# yield 2s` line to keep working if the batch still runs after two seconds. The result arrives automatically. The timeout still applies. This is not a persistent job. A possible broken pipe is explained alongside the original failure. Workspace hints show available command alternatives when common tools are missing.

`limit` counts characters separately for stdout and stderr. The default (`null`) keeps the first and last 5,000 characters; `0` is unlimited. A truncated preview includes the omitted count and the path to the full output on the host.

`ply file inspect 01.png 02.png` lets the model read images without putting them in chat. It recognizes PNG, JPEG, GIF and WebP by their contents, even if the filename is wrong. Antigravity uses its native image reader. `ply file display result.png` shows you the file without adding its pixels to model context.

`ply file display --table old.png new.png` puts each image in its own clickable cell. For labeled rows, use `ply file display --table '[["Case","Before","After"],["Map",{"file":"old.png"},{"file":"new.png"}]]'`. Only the row and file counts go back to the model.

Choose **Auto (Jev)** under `/effort` or Default effort, or pass `-e auto` to `ply agent spawn` or `ply agent model`. Auto keeps your model and asks `typesafe/jev-latest` through the OMP gateway to choose low, medium, high or extra high once per turn. Only the first 16,000 characters of the incoming prompt go to Jev, not attachments, tools or earlier messages. Tool calls and steering keep that turn’s choice. If Jev is unavailable or takes more than two seconds, Ply requests high, adjusted to the model’s supported levels. The session header changes from `auto` to the chosen level, for example `medium (auto)`, before generation starts. `ply agent logs ID` shows the requested level and its source in usage events. The default remains high.

`ply context meter` shows how much room is left and how much input came from cache. `ply context list --largest 10` ranks active messages by estimated tokens (text and shell command bytes divided by four, excluding images). Use `--origin human` to revisit instructions or `--origin tool --largest 10` to find bulky results. Plain `list` includes hidden entries in conversation order. `ply context read ID` shows the full entry. Agents can `ply context drop` and `ply context restore` messages without deleting the original conversation.

`/compact` asks the agent to trim redundant context itself. `/compact soft` summarizes older turns with the current model and keeps the latest turn verbatim. Both leave the original transcript searchable.

If the gateway rejects a request with `context_length_exceeded` before any output, Ply retries once without older tool exchanges, if available. It keeps user messages, assistant replies and the latest turn. Only a successful retry saves the change. Use `ply context list` and `ply context read` to inspect omitted exchanges, or `ply context restore` to bring them back.

**Settings → Preferred max context** gives an advisory reminder at 90% of the preference (300k tokens by default). **Hard context limit** tells the agent to compact now at 600k tokens by default, or 90% of the model’s input window if lower. The agent chooses what to trim. **Ctrl+C** stops the focused agent’s current turn.

When a session goes idle, Ply checks for older context to trim before estimated cache expiry, independently of the active-work reminder. This includes background agents and subagents. For Astra and Sol that's 25 minutes after the last request started. Cache reuse isn't guaranteed. Cleanup aims for about 50K tokens while preserving decisions, outstanding work and useful evidence. A successful edit batch ends cleanup without sending the shortened history back to the model. New work takes priority; stopping or closing the session cancels cleanup.

Antigravity can’t share its live cache with a separate cleanup session. For idle review, Ply sends the user’s instructions, recent answers and an index of older exchanges with IDs for reading the full text. This does not shorten the working chat unless the model chooses an edit.

If the gateway refuses a connection or Codex is temporarily at capacity, Ply shows a countdown and retries the unanswered request up to ten times. Connection retries wait 1, 2, 4, then 8 seconds. Codex uses `retry-after-ms` or exponential backoff. Stop cancels the wait. Ply won’t replay a partial reply or a request that disconnected after reaching the gateway.

## Reading the pane

**Choose tool visibility** sets the default for all chats. Select **Override for this chat** to pin a different level. Click **Collapse 5** (or the chosen level) in the status bar to change it or select **Use default**.

**Choose tool visibility → 6** (the default for new desktop setups) keeps replies, images, files and tables visible while the agent continues working. The latest work note appears while the agent works and clears on a reply or stop. Choose **5** to keep earlier notes in an expandable row, **4** to keep notes inline with grouped tools or **1** for full inputs and outputs. The pane header shows context used by this agent and estimated API cost including subagents. Narrow panes omit the context limit. Click the numbers for session usage. With **Context** visible, enable **Settings → Status bar → Context ring** to replace the token counts with a ring. Hover for exact counts or click to open the same usage view.

Agents wrap every answer in `<reply>` and `</reply>` on separate lines, including the final answer after tool calls. Sending `<stop/>` later does not publish earlier text. When a main chat handles notifications, even alongside a user question, only marked replies are published. For direct requests and subagent reports, Ply still accepts a single plain answer and `<stop/>` on separate lines **in the same message**. To show a tag literally, use inline code or a fenced code block. Existing and imported messages keep their original visibility rules.

After tool use, Ply privately asks the agent to compare the result with your goal before it stops, even if it already posted an update. When the last job, child, watch or timer wakes a main chat, Ply also checks before stopping without tools. The idle label accounts for these wake-ups, not just timers. The agent can continue, arrange a follow-up or ask for a decision. This check doesn’t grant permission or automatically retry an action.

During a model switch, messages wait for the next working turn. Private preparation stays out of the conversation.

Ply shows the model Stockholm time on new messages, notices and tool results. The date and UTC offset appear initially and at midnight or daylight-saving changes. Messages use delivery time and show whole seconds spent queued. Context reminders include elapsed time.

When context is rebuilt, the model gets a snapshot of saved status, active children, jobs and scheduled checks, plus a way to look up original decisions. Automated notices leave open attention flags alone. At startup and directory changes, agents see who else is active in the same working tree. This is a snapshot, not an edit lock.

**Settings → Mark chats read immediately** clears the unread dot as soon as the focused chat shows the latest reply, instead of waiting three seconds. It is off by default. Forks open at the bottom without treating copied history as new replies.

**Settings → Show Latest ↓ button** controls both the shortcut shown when you scroll up in a chat and its temporary **Loading…** label. It defaults to on. Hiding it leaves **⌘K → Jump to latest message** and app update notices available.

**Settings → Show idle status** and **Show unread divider** default to off in sidebar mode and on in tabs. They control the idle footer and the red **New** line independently. Scheduled check times, unread tracking, badges and notifications are unaffected.

**Settings → Show live activity** is on by default. Turn it off to hide the panel and both headings in all panes without stopping any work. The clickable subagent count in the status bar and `/subagents` still open the current chat’s agents. Turn it back on to restore your previous expand/collapse choices.

With live activity on, subagents appear above the composer immediately. Background tools appear after five seconds, with elapsed time counted from launch. Each group fits up to three tasks per row and three rows per page. Tasks launched together share a timer in the heading. Click **+N more** to page through the rest. In **Settings**, expand or collapse either group across all current and future panes. Click a heading or arrow to change only that pane. Click a subagent to open its chat. **Waiting for** names a subagent only during an explicit wait. Finished tasks disappear.

On desktop, **Settings → Emphasize final answers** dims progress updates and adds space before a completed answer after tool use. Direct replies look the same. The setting is off by default.

Ply commands do one job and write to standard output. Use shell pipelines for filtering and formatting. From the agent’s Bash session, `ply ui view` prints the region (`before`, `visible`, `after`), sequence number, role, text and links separated by tabs. It includes half a screen above and below. For example, `ply ui view | grep -F 'sample/routes'` finds links without scrolling. Hidden panes and busy windows report unavailable.

`ply reply read SEQ...` returns your published replies without a desktop. Use `ply reply read 42..56` for an inclusive range or `ply reply read --history 42` for earlier versions. Publish corrections as new replies.

On desktop, click a Markdown file link like `[Plan](docs/plan.md)` to open a read-only pane on the right. Paths resolve on the agent host, relative to the session working directory or the linking document. Absolute paths, `~/` and `file:///` also work. Markdown renders in the pane; other UTF-8 text opens as plain text. The viewer reads regular files up to 512 KiB, not symlinks.

Agents post corrections as new replies. Older chats retain their edits and folded updates. Expand **Earlier update** or choose **Show edits** to inspect them. Private context edits do not change the conversation you see.

## Plugin panes

Open `/plugins` or **⌘K → Browse plugins** to search the host's local catalog by name and preview each plugin. Select one to start an installer agent. Ply reuses an empty pane or opens a new one without touching an existing chat or draft. The agent can customize the code and open the installed plugin alongside its chat.

On iPhone, choose **Tabs → Plugins → Browse plugins**. Installation affects the connected host, not just that phone. Devices using that host share its installed plugins. Pull to refresh after installation.

Link to a resource from a chat with `[Open report](ply://plugin/reports/weekly-7)`. Clicking opens the installed `reports` plugin with `state.resource` set to `weekly-7` and no action. Use one resource identifier (letters, digits, `.`, `_`, `~`, `-`, up to 1,024 bytes). Treat identifiers as untrusted data and keep initial renders read-only. Links never install plugins.

With `scape-staging` configured in MCP, `[Review draft](ply://plugin/scape-draft/DRAFT_ID)` reads the existing Scape draft and its delivery status on demand. **Refresh** checks again. The viewer cannot create, edit or send mail.

On desktop, open `/prs` or click **PRs** in the status bar. The picker starts on **This session**. Pick **All sessions** to see other chats too, with the current chat first. Press **⌘S** (**Ctrl+S** on Linux) to switch without losing your search or status filter. Ply remembers the last scope you chose. Search by session title, PR title or `owner/repo#number`. Alongside links from open chats, the picker includes up to 500 PRs tracked by the daemon from recent sessions, even after you close their tabs. Update the daemon as well as the desktop for closed tabs.

[Install PR Cockpit](plugins/README.md) on your Ply host to enable **Tabs → PR Cockpit** on iPhone and `ply ui plugin pr-cockpit` on desktop. Plain and Markdown `prcockpit://pr/owner/repo/42` links open in the native PR reader on iPhone and the PR Cockpit app on desktop. With the plugin installed, GitHub pull request links go there too. Otherwise they open normally. Opening a PR is read-only; only a separate confirmation changes safe-merge approval.

`ply ui plugin pr-triage --right` opens an installed plugin beside the calling agent. `ply split-window -v -t ID --plugin pr-triage` puts it below another agent. Both the daemon and the desktop must support plugin panes. Older desktops leave these requests queued without blocking ordinary tabs or splits.

The `plugins` Cargo feature is on by default. To build without plugin execution, the desktop renderer or the SDK dependency, pass `--no-default-features` to Cargo for both the root package and `ui/Cargo.toml`. A desktop without plugins preserves saved plugin panes as inactive placeholders. Invalid plugin state also stays local to that pane.

A plugin is a **trusted executable on the host**. Its Rust code reads files, calls the same CLI as an agent, handles clicks and builds the view. GPUI draws that view on the desktop. No host code is loaded or executed on the Mac. Unlike a [dashboard](#live-dashboards), there is no prescribed data source, table layout or set of controls. Unlike an in-process extension, it cannot access the desktop's GPUI window or register new native widgets.

Standalone host plugin sources live in [plugins/](plugins/). They are not built or installed with Ply.

Build and install the [example](examples/sessions-plugin.rs) on the host from this checkout:

```bash
cargo build --locked --release --example sessions-plugin
dir="${PLY_HOME:-$HOME/.ply}/plugins"
install -d -m700 "$dir"
install -m700 target/release/examples/sessions-plugin "$dir/.sessions.new"
mv "$dir/.sessions.new" "$dir/sessions"
ply ui plugin sessions
```

Only install code you trust to run as the daemon user, including on workspace restore. Plugins have shell access and are **not sandboxed**. The host resolves a name, never a path supplied by the desktop. Both the directory and executable must belong to the daemon user, mode `0700`, no symlinks. Use lowercase letters, digits, underscores and hyphens, beginning with a letter or digit, up to 64 bytes. Replace a binary atomically as above to update it without restarting Ply. See the [Rust SDK](plugin-sdk/README.md).

## Live dashboards

Run `ply ui dashboard /absolute/path.json` once from an agent to open a read-only table to its right. Update both the daemon and the desktop first. The path is on the host, even when the desktop runs on another machine. The workspace remembers the path, not a copy of the data.

```json
{
  "version": 1,
  "title": "PR triage",
  "updated_at": "12:30 UTC",
  "summary": "One change ready to review",
  "groups": [{
    "title": "Review now",
    "collapsed": false,
    "summary": "Reply in chat with your decision.",
    "rows": [{
      "label": "#42",
      "title": "Restore offline maps on launch",
      "url": "https://github.com/example/project/pull/42",
      "status": "Ready",
      "tone": "success",
      "summary": "All checks passed."
    }]
  }]
}
```

Only `version`, `title` and `groups` are required at the top level. Each group needs `title` and `rows`; each row needs `title`. Text is plain and order is preserved. `tone` colours the status: `neutral`, `success`, `warning`, `danger` or `info`. Click a group to collapse it or a linked row to open its HTTP(S) URL. GitHub PR links follow the same plugin setting as chat.

Replace the file atomically as the data changes. Use a regular `.json` file (no symlink), up to 512 KiB, 64 groups and 500 rows total. While visible, the pane checks roughly once a second. If a read fails, it marks the last good table stale and retries automatically. Closing the pane leaves the file and its producer alone.

## Tab filters

Open **⌘K → Filter tabs** or `/filter`. Type `pro` and press **Tab** to complete `project:`, then use ↑/↓ and **Tab** to insert a project. You can also click suggestions. Completion works for statuses, tab names, and working directories too. Type a space after a term for **AND** or **OR**. Preview the match count, then choose **Apply filter** or **Save filter as…**. Saved filters live in desktop settings. Pick one by name in Filter tabs. Click the active filter to edit it or **×** to show all tabs.

```text
project:work project:personal
-project:games
(status:waiting_user status:errored) AND project:"My App"
name:"release notes" AND -cwd:/archive
```

Spaces mean **OR**. **AND** binds more tightly. Use parentheses to group terms and `-` to negate a term or group. Matching ignores case. Bare text and `name:` match part of the tab title. `cwd:` matches part of the tab directory or any pane’s working directory. `project:` matches a selected project's full name or absolute path.

Tab number colors and `status:` use the highest-priority pane, including panes hidden by zoom: `waiting_user` → `errored` → `working` → `unread` → `waiting_other` → `idle`. `status:done` matches unread or idle. Numbers turn orange for waiting on you, red for errors, and green for unread completions. With Jev enabled, toggle **Tab number colors** and **Pane dots** separately in **Settings → Status bar**. Turning these off doesn’t change filtering or the inline status.

Green means finished and unread, gray means idle, blue means working, purple means waiting on something else, orange means waiting on you, and red means an error.

**Settings → Status bar → Pane status bar scale** changes the height and font of pane headers together, independently of tab and chat text size.

The strip, numbered shortcuts, next/previous tab and tab pickers follow live matches. Filtering never closes a tab. If there are no matches or your current tab stops matching while you're reading, it stays open outside the results.

From the host, with a desktop connected:

```sh
ply ui filter save 'needs me' 'status:waiting_user status:errored'
ply ui filter use 'needs me'
ply ui filter list
ply ui filter rename 'needs me' urgent
ply ui filter apply 'project:work AND -status:idle'
ply ui filter clear
ply ui filter delete urgent
```

`save` replaces a query with the same name. `use` activates a saved filter; `apply` runs a one-off query. `ply ui filter` works too.

## Session state

[Customize the status bar and Sessions list](docs/desktop-extensions.md) independently. This changes presentation only, not state inference or read tracking.

**Sessions** groups top-level Ply agents by status: Waiting on you, Errored, Done, Working, Idle, and Waiting on someone else. Completed agents stay in Done until you read their reply, then move to Idle. The most recently active agent comes first within each group. Click a heading to collapse it, or drag it onto another heading to change the order. The desktop remembers both settings. Click **All**, **Unread**, or **Read**, or cycle with Tab and Shift+Tab. Use ↑/↓ and Enter to open a session.

An idle agent with an enabled wake targeting it shows **Waiting on something else** until the schedule finishes or is disabled. A question for you or an error takes precedence.

In **⌘S → Sessions**, choose **All**, **Titles**, or **Messages** next to the search field. Switching keeps your search text. Exact chat titles come first in All and Titles. Messages requires three characters; All searches just titles until then. You can also type `title:` or `messages:` before a term.

To share a chat on the same host, hover over a Sessions result and click **Copy link**, or use **⌘K → Copy chat link** (`/copy-chat-link`) in the active chat. Paste `ply://chat/abcd1234` or `[Chat title](ply://chat/abcd1234)` in a Ply chat. Clicking the link in Ply desktop focuses the existing pane or opens the chat in a new tab. These are local references, not public sharing links.

Searching starts on the **All** read filter with the groups expanded. Clear the query to restore your previous filter and collapsed groups. History-only imports are searchable but stay out of the default list. Use `title:` to browse all top-level history. The Subagents picker and count exclude killed children by default. Search to include them, or enter `title:` to browse all direct children.

By default, the Sessions picker and each pane’s status bar use the same dot: blue for working, gray for done or stopped, amber for waiting for you, purple for other waits, and red for errors. A green dot means done with an unread reply. A matching glow marks unread replies in other states. Hover for the label. The picker loads local and cached labels for each page. A background observer refreshes open panes, visible results and running agents in the picker, filling the same cache as the CLI. The desktop never waits for Jev. Older daemons show only runtime state.

The desktop marks replies and errors read at the end of the focused chat. Scrolling another chat vertically marks it read through the loaded page without moving keyboard focus. Merely showing a background pane or opening the Sessions picker does not mark it read. Read positions are saved with the workspace, including for closed sessions. Existing history starts read when you first use this feature.

Run `ply agent states` on the host for a JSON snapshot of the 50 most recently updated Ply sessions, or `ply agent states ID` for one. `--limit N` changes the count. History-only imports are excluded from the list. The [observer](src/states.rs) reads the session database on demand, outside the daemon. It never schedules, stops or wakes an agent.

Each row has `state` (`working`, `done`, `waiting_user`, `waiting_other` or `erroring`), `reason` and the original `runtime` state. `done` means inactive, not necessarily successful: `reason: stopped` distinguishes interruptions and kills. Turn errors and active provider backoff count as `erroring`. A failed shell command alone doesn't. Recognizable waits like `ply job wait`, `sleep` and `pr-cockpit listen` count as `waiting_other` after 30 seconds if all foreground commands are waits. Long builds still count as work.

A running top-level agent can use `ply ui notify` after explaining something in chat that warrants a ping. Reserve this for an alert the user requested or an urgent action, not routine questions or completion. Use `ply ui notify "Build failed — check signing"` for a concise, lock-screen-safe preview (one line, up to 100 characters), or omit the message for a generic body. The banner opens the calling chat. On iOS Apple receives the agent and tab names and the supplied message. Subagent completion notices go to the parent, not the phone. The host accepts one ping per turn, at most once per chat and three total per five minutes. Acceptance is not a delivery receipt.

On desktop, Inbox appears only while it contains at least one ping, read or unread. Click **Inbox** in the top right or search for **Inbox** in ⌘K. The count shows unread pings, even when banners are off. The host keeps up to 100 accepted `ply ui notify` messages, newest first. Click a row or press Enter to mark it read and open the chat. With the search field empty, Backspace deletes the selected ping without deleting the chat.

On macOS, select **Settings → Mac notifications** to turn immediate banners on or off. Enabling asks macOS for permission. If macOS blocks alerts or banners are off, choose **Open macOS Notification Settings** and enable notifications and banners for Ply. Return to Ply to refresh the status. **Send test notification** checks this Mac only, without invoking an agent, consuming its cooldown, or pinging your phone. Focus modes can still silence banners. With Ply running, immediate means the next desktop update. No banner if you’re in that chat, even if you switch away later. Click a banner to open the chat. No Apple push certificate needed.

**Inferred waits** is a separate opt-in. With Mac notifications on, it alerts once when an open top-level chat has a new unread reply waiting for you. It uses Jev if enabled or local question/approval heuristics otherwise. An explicit ping takes precedence. Enabling Jev alone never enables notifications.

**Settings → Waiting for you (Jev)** is off by default. When enabled, the observer sends Jev the final reply (first and last 2,048 characters for long replies) through the OMP gateway. Only reply hashes and labels are cached. `ply agent states --local` skips network requests. This setting is separate from Auto effort.

## Desktop

Press **⌘K** to find any command, setting or project, or type `/` in an empty composer. With the command field empty, press **↑** to recall previous inputs and **↓** to move forward. Recall does not execute a command. History stays in memory until you quit.

**Settings → Sidebar mode** replaces the tab strip with a resizable chat history. Tabs remain the default. Switch back at any time without closing panes or losing drafts. The sidebar groups chats by the day of your last message. Double-click a single chat to rename the session; split tabs keep their own names. Pane details move into the composer. Open **⌘K** for projects, sessions, Inbox and other commands.

**Settings → Title case for all-caps chats** displays `PLY UPDATE` as `Ply Update` in chat lists, rename fields and unread banners. It is off by default. Mixed-case names are left alone, and switching the setting never rewrites saved titles.

In sidebar mode, **⌘N** or **⌘T** opens a tab, **⌘D** splits right and **⇧⌘D** splits down. Number shortcuts follow sidebar order. Custom bindings take priority. On Mac the Dock badge counts unread chats; **Notify on unread chats** is a separate opt-in for reply banners.

**Settings → Chat max width** centers the transcript and composer in either layout. Leave it at **Full width** to use all available space.

Use **⌘K → Font** or `/font` to choose an installed chat and composer font. Code and terminal panes keep their fixed-width font. **Font size** and **Line spacing** are separate settings.

On macOS, open **Settings → App icon** to choose **Puffin** or reset to **Original**. To add your own Dock icons, put `.icns` files in `~/Library/Application Support/Ply/Icons/`. Your choice stays on this Mac.

The daemon saves your keyboard shortcuts, projects and icons, saved filters, model and effort defaults, favorites, appearance, status bar and session groups. Connect another desktop to the same daemon to load them, even if you’ve turned off reopening tabs.

When upgrading, run **Update daemon** and restart Ply on your usual laptop first. If the daemon has no preferences yet, Ply imports that laptop’s `settings.json` and custom `extensions.json` once. The original files stay untouched. Changes made offline wait in memory until you reconnect.

Drag images, videos or other files from Finder anywhere onto a chat pane to attach them to its draft. Files upload only when you send.

If a message can’t be delivered, Ply keeps retrying and saves it with your drafts. Click **Edit message** to move it, with its attachments, back into the composer.

New chats start in the home folder of the machine that runs the daemon. In a project tab, they start in the project folder.

The SSH host, updater and unsent attachment files stay on the laptop. Draft text follows the workspace. On another laptop, remove or reattach missing files before sending.

`ply --help "search terms"` finds local commands and desktop actions. `ply job --help output` searches one group. `ply help --all` prints one entry per line for grep. `ply agent usage [ID]` returns session token counts and API-equivalent costs as JSON without touching the desktop. In ⌘K, type a full host command such as `ply agent logs ID --limit 5` to run it in a terminal tab using the originating pane’s directory and agent identity.

`ply ui --help [QUERY]` lists desktop actions without running them. `ply ui run session-usage` opens the usage panel; `ply ui run balance` rearranges panes. Actions target the caller’s open pane, or the focused pane outside an agent. Use `ply ui run --agent ID NAME` to target another pane. Sensitive actions such as sending a draft, using the clipboard or quitting require desktop confirmation. These actions require a connected desktop and never replay after reconnecting.

To look up a shortcut, press **⌘K** and type `cmd+u` or `cmd+shift+t`. Ply shows the assigned command, including any custom binding.

Search **⌘K** for **system prompt** or **AGENTS.md**. One tab shows Ply’s generated instructions in a read-only pane and each instruction file in its own editable pane. File edits autosave on the host. Existing chats receive changes to instruction files and built-in guidance as a diff at the end of the conversation. New chats start with the latest instructions.

To change a shortcut, press **⌘K**, search for the command and press **⌘B** on the highlighted result. The prompt shows the current shortcut and the default. Press the new combination to save it, **Backspace** to restore the default or **Esc** to cancel. On Linux, use **Ctrl+Shift+P** then **Ctrl+B**.

For a chord like `ctrl+b b`, press **Ctrl+B**, release it, then press **B**. Bind waits for a second key after any existing prefix. To start a new prefix, press **Tab** in Bind before recording both keys. You can also search Commands for `ctrl+b b` to see what it runs.

Projects are optional desktop shortcuts for host directories. **Projects → Create project** starts with the focused pane’s directory. Choose a name and paste a logo, type a symbol or press Enter for the initial. Custom directories and imported worktrees never create projects.

With the desktop connected, `ply ui project` manages those same shortcuts and returns JSON. Use a unique name or an absolute host path. Creating a shortcut doesn't switch tabs.

```sh
ply ui project create . "My app"
ply ui project list
ply ui project icon "My app" 🚀
# Or use a PNG up to 64×64 and 24 KiB:
ply ui project icon "My app" "data:image/png;base64,$(base64 < icon.png | tr -d '\n')"
ply ui project select "My app"
ply ui project current
ply ui project rename "My app" App
ply ui project clear
ply ui project forget App
```

`select`, `current` and `clear` use the calling agent’s tab or, from a terminal outside an agent, the focused tab. Pass `--agent ID` to target another open tab. Clearing keeps the tab’s directory. Forgetting removes only the shortcut, never files or sessions.

**⌘T** inherits the active tab’s project and default directory. Use **⌘K → Change project** or search by name to set a different one. **Rename project** changes its display name. **⌘N** opens another agent. Before its first message, **Working directory** can give that pane a different path. Panes from different checkouts can share a tab.

Changing a tab’s project doesn’t move files, create worktrees, change existing sessions or add project details to prompts. An agent can run `ply agent cwd` to print its directory or `ply agent cwd DIR` to change it for future shell commands. Already running commands and jobs stay where they started.

![Finding terminal commands with ⌘K](docs/images/commands.png)

| Mac (default tab layout) | Action |
| --- | --- |
| ⌘T | New tab |
| ⌘N / ⇧⌘N | Split right / down |
| ⌃H / J / K / L | Focus left / down / up / right |
| ⌃U / ⌃D | Previous / next prompt |
| ⇧⌘T | Open a remote terminal |
| ⌘W | Close pane |
| ⌘Z | Reopen the last closed pane |

Closing a top-level agent’s last pane starts a **30-second** countdown on the server. Reopen it with **⌘Z** or from Sessions to cancel the countdown. Closing a subagent pane only hides it. Quitting with panes open leaves their agents running.

When a tree is killed, Ply tells the active agent that created it which session ended, how many helpers stopped and why. `ply agent logs ID` keeps the cause as a `killed` event.

Ply closes hidden subagents after **3 hours of inactivity**. Open panes in any tab, schedules, running jobs and queued work keep them open. This doesn’t close their children or erase history. Send a message to reopen a closed session.

To keep a subagent running after its parent closes, focus the subagent’s pane and choose **⌘K → Promote subagent to root** (`/promote` or `ply agent promote ID`). It keeps its conversation, work and subagents. Closing its own last pane now starts the 30-second countdown. Opening a pane alone doesn’t promote it.

**⌘K → Kill agent and subagents** skips the countdown. Both paths stop the whole tree, including terminals and background jobs (even detached ones). History stays available. Sending a message resumes just that session. It doesn’t restart canceled work, subagents or jobs. **Ctrl+C** only stops the current turn.

Once the desktop manages agent lifetimes, a new top-level turn requested outside the desktop waits for its pane to open. Subagents can work without a pane.

Use `/import` to bring over conversations from Paseo, T3 Code, OMP, Claude Code, Codex and Antigravity. Selecting Paseo or T3 Code alone imports their local transcripts with their titles and workspaces. Overlapping sources count once. T3 Code threads backed by a local Claude Code or Codex session import that session; other threads import their saved messages without tool calls or attachments. `ply import t3 [PATH]` also accepts a T3 Code home, its `userdata` folder or a database file. Use **Live & recent** to move a running session instead.

**History** copies transcripts without sending messages. **Live & recent** moves main agents and their nested subagents. **⌘P** switches between a new tab and the current pane. Progress appears in the destination.

Ply archives the original Paseo agents after saving their history. Only main agents get panes. Running subagents continue; inactive ones stay closed with their history intact. Scheduled messages and other fixed routes are not redirected automatically.

`/collapse` sets the default for current and future chats. Choose level 1 for full tool calls, 2 for inputs only, 3 for one line per call or 4 for expandable groups. Levels 5 and 6 show the latest progress update while the agent works. When a new update or reply arrives, or work stops, level 5 folds earlier updates into a row you can expand to see the notes and related tools. Level 6 hides past updates. The timer beside **Working** measures the entire turn. Use `/collapse-chat` to override the default for one chat.

Use `/model` or click the model label to switch while a chat is running. Ply finishes the in-flight request and its tools. Below 80,000 measured input tokens, Ply switches without trimming. Otherwise the outgoing model reviews eligible older context and trims it or confirms that nothing is safe to remove. Errored chats switch immediately; if preparation fails on another chat, Ply switches without trimming. **Switch now** skips trimming; **Cancel** keeps the current model. `/effort` changes reasoning effort for the next request. Antigravity switches between turns.

On the host, `ply import paseo --agent ID` copies one unarchived session by its full Paseo ID, including closed child agents. It waits for any current import and prints the destination `id` and whether it was newly `imported`. It does not stop or start either agent, send a handoff, or import other sessions. Parent links resolve when both sessions are present. Repeating the command returns the same ID without refreshing an existing conversation.

`/usage` shows how much you have left across accounts and when each limit resets.

The pane price includes all nested subagents, even closed ones. `/session-usage` shows their combined cost separately. The context meter counts only the current agent’s input.

In sustained work on models with a long-context price increase, Ply can suggest a cleanup from 200,000 tokens after ten consecutive turns. This is advice, not a limit. It replaces the regular early reminder rather than adding another one.

The desktop prepares Analytics for the focused chat in the background. Recent reports open from memory and refresh every 30 seconds while visible. **Refresh** requests fresh data without clearing the charts.

`/analytics` plots the working conversation’s context size. Compaction compares measured sizes before and after the edit. Session resets are marked separately. Role shares are estimates based on text sizes; **Total only** means no usable role history. The spending chart includes maintenance, such as idle cleanup and model handoffs, without treating those temporary sessions as changes to the working conversation. Antigravity reports whole turns, which can include several model requests.

Drag either graph to zoom both, press **3** for the last three hours or **0** to reset. Use ←/→ to step through compactions and Tab to cycle between tokens, USD and cumulative USD. The running total starts at the beginning of the session even when zoomed. Cache writes count toward uncached input; charges without a breakdown appear as Unsplit. `ply agent analytics [ID]` returns the data without opening the desktop.

**`/analytics` → All sessions** ranks the top 50 session trees on this host by API-equivalent cost. It starts with Codex in the last 24 hours; choose 5h, 24h, 7d or All models. Each row includes the root and all nested subagents, even closed ones. Expand it to see the root and the 20 most expensive subagents by direct cost. Click any contributor for its full timeline across models. Totals include sessions and subagents outside the displayed lists.

`ply agent analytics --top [5h|24h|7d] [codex|all]` returns the same ranking and model totals as JSON. It uses the time and model of each recorded request, not the current model or the session’s creation time. Live meter readings and imported per-request usage count; history-only lump sums do not. `≥` marks partial costs. These estimates explain relative spend, not subscription charges or exact quota deductions.

`/import` shows daily or cumulative API-equivalent spend across local histories before you import anything. It counts overlapping records once and flags missing prices and unreadable files.

**Auxiliary costs** in `/usage` separates Jev API spend from subscriptions. `ply costs` reports the last 24 hours, seven days and all recorded calls by purpose and model. Status checks and Auto effort use Jev ($0.042 per million reported input tokens, free output). Cache hits and local checks make no request. Missing usage, including timeouts, is flagged as unpriced rather than assumed free. Titles are generated within the main turn, with no separate inference. Compaction is shown at API-equivalent prices; successful summaries already count toward session costs.

Tracking starts with the updated host. `~/.ply/costs.db` stores timestamps, purpose, model, token counts, estimated USD and failure flags, never prompts or replies.

**Paid Codex credits** are separate from saved resets and API-equivalent costs. On a Linux host with Bun and OMP, run `deploy/codex-credits/install.sh` to install the private Codex router for the current user. This uses the default `~/.ply` home and `~/.bun/bin/bun`. The desktop’s `/usage` → **Weekly** shows balances by account and a total. A dash means no reading. `ply quota` exposes `accounts[].creditBalance` and `codexCredits`.

**Use credits for Astra** is off by default. Confirming it lets all GPT-6.3 Astra sessions on this host use paid balances once every connected Codex plan reports exhaustion. It stays on until disabled. Sol and other models get no paid fallback. The router checks provider usage before routing, not an OpenAI billing limit: concurrent or in-flight calls can cross a plan boundary. Turning it off applies to new requests. It does not change other clients or provider billing settings.

The companion service (`systemctl --user status ply-codex-credits`) uses OMP’s account scopes, including on retries. Missing plan readings block paid fallback. A stopped service blocks Codex calls rather than falling back to unrestricted routing. Rerun the installer after changes to `deploy/codex-credits/`.

![Claude, Codex and Antigravity usage history](docs/images/usage.png)

## Choosing a host

On macOS, press **⌘,** and turn on **Cloud & Local tabs**. This option is stored only on this Mac, off by default for single-host installations. An existing two-host workspace keeps its tabs. Enabling the picker does not start a chat or connect a second host.

Click the host beside the model in a new chat, or use **/host**. Choose **Local** to run on your Mac, **Cloud** for your configured Linux server, or **Show Cloud and Local side by side**. Switch tabs with ⌘1, ⌘2, … or use the shared sidebar. Only local chats have a **Local** label. If the server is unreachable, you can still enable the picker and start a local chat.

Appearance settings are shared between the two workspaces. Local starts with the Cloud look; changes to fonts, colours, spacing, sidebar, status bar and chat display apply to both. Chats, drafts, accounts, projects, model choices and per-chat overrides stay on their original host. Disabling the picker keeps the focused host, hides the other host and does not cancel its work. Only the chosen host opens next time.

- **Cloud:** the Linux server runs Bash and keeps working while your Mac sleeps. Phone pairing, the optional Mac worker and **Update daemon** belong here.
- **Local:** Bash runs as your signed-in Mac user, **without a sandbox**. It can read, change or delete files your account can access, subject to macOS permissions. No incoming SSH, special privacy grants or cloud login are required. Provider requests still use the internet and may include local files and tool results. The Mac must be awake to work.
- **One rule for agents:** Bash, files, `localhost`, jobs, terminals and child agents all use the session host. `ply where` prints its OS, architecture and current working directory. Opening a local chat does not grant cloud agents access to a Mac shell.

In a **Local** tab, choose **⌘K → Add account** to sign in on this Mac if needed. Claude and Codex use local OMP (19.8.7 or later). If it’s missing or incompatible, Ply asks before downloading a verified private copy. Antigravity needs the `agy` CLI. Local Claude and Codex responses appear per model step rather than token by token. Accounts are not copied from the server.

Local chats, jobs and the daemon socket live under `~/.ply-local`. Desktop caches are separate under `~/Library/Application Support/Ply/Local`. Closing a window does not stop jobs or scheduled work; the local daemon can stay alive between chats. It starts on demand and adopts an updated bundle when idle on reconnect.

### Optional Mac Bash from Cloud

In the Mac app, press **⌘,** and choose **Allow Cloud to run Bash on this Mac**. Confirm the displayed SSH account and host. This setting is off by default, stored on this Mac, and independent of **Cloud & Local tabs** and the `ply-mac` build worker. No Mac Remote Login, new key or public listener is needed. The Linux client comes with **Update daemon** and the Linux installer; neither grants access.

**Every agent and process running under the approved Linux account can run arbitrary commands as your Mac user** without further prompts. They can read, modify and delete your files subject to macOS permissions. Enable this only for an account you trust. When you use Cloud, Ply reconnects over a dedicated outbound SSH channel pinned to the approved account, endpoint and Ed25519 host key. A second Mac cannot take over an active connection. The Mac must be awake with Ply running.

```sh
mac --status                   # Check which Mac is connected
mac 'uname -s; pwd'            # Fresh noninteractive Bash in the Mac home directory
mac 'open -a Messages'         # Bring an app forward
```

Bash in Cloud still runs on Linux unless you explicitly use `mac`. One command at a time; no stdin, queue or automatic retry. Output streams and exit status are separate. Use `mac --timeout 900 '…'` for longer commands (default 300 seconds, maximum 3600). A broken connection can leave the outcome unknown.

Turn the same setting off to revoke access, even if Cloud is offline. Disabling it or quitting Ply closes the connection and cancels the foreground command group. This cannot undo changes or stop apps or processes that detached. Quitting does not forget your approval.

### Run cloud work on your Mac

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

## Running it

For a Linux session host, install current stable Rust, Git, Bash, curl, pkg-config, SQLite with FTS5 and the SQLite and libcurl development packages. On Debian or Ubuntu:

```sh
sudo apt install build-essential git curl pkg-config sqlite3 libsqlite3-dev libcurl4-openssl-dev libssl-dev
git clone https://github.com/theolundqvist/ply.git
cd ply
./deploy/install-linux.sh
```

Use **⌘K → Add account** or `ply login claude`, `ply login codex`, `ply login agy` on the host. Claude and Codex use the [OMP auth gateway](deploy/ply-gateway.service) (`omp`); Antigravity uses the official `agy` CLI. Install the CLI for the providers you want. New Neon sessions pick an account with at least 20% quota left when possible, then stick to it until exhausted.

`ply mcp list` and the desktop MCP picker show one connection per service name. `ply mcp search QUERY` searches those defaults. `ply mcp tools SERVICE` lists tools, `ply mcp describe SERVICE TOOL` shows arguments, and only `ply mcp call SERVICE TOOL [JSON|-]` executes. Use `-` for stdin; omitted arguments mean `{}`.

Ply uses the first enabled registration it recognizes, starting with its own registry before importing other clients. To choose a default, define the service under `mcpServers` in `~/.config/ply/mcp.json`. Identical registrations share a connection. Different registrations keep their own settings and credentials. Use `ply mcp list --all` to see sources and call an alternate by its listed name, e.g. `ply mcp tools docs-1`. Ply never retries a tool on a different connection.

Ply supports stdio and Streamable HTTP. Other MCP clients can register just `ply-mcp` over stdio to access the hub through a single tool. Ply ignores registrations of its own adapter. Individual tools can have their own dependencies. Agents and configured commands run as your host user without a sandbox.
`${env:NAME}` in an MCP header, argument or environment entry uses the host environment or the systemd credential `mcp-NAME`. Keep private values out of the registry.

With the default `~/.ply` home, reconnecting from the desktop asks systemd to start `ply.service` if its socket is missing or refuses connections. It uses the user service (system service for root), never restarts a running daemon, and leaves custom `PLY_HOME` instances alone. Close the desktop before stopping the service for maintenance.

Bulk imports yield between journals so messages and jobs can be saved while history loads. If a journal still holds the writer, Ply waits to save the original request rather than rerunning it. A staged session that takes over two minutes to publish rolls back. Retry that import when the host is less busy.

For a local Linux desktop, run `cargo run --locked --manifest-path ui/Cargo.toml` in another shell with `ply` on `PATH`.

For a Mac-only installation, install Xcode Command Line Tools, rustup and OpenSSL development files (`brew install openssl@3`), then run the following in a trusted Ply checkout. This installs the normal desktop updater without configuring SSH or installing anything on Linux:

```sh
./deploy/install-updates.sh --local-only
open "$HOME/Applications/Ply.app"
```

For both workspaces, use the same Mac prerequisites and a trusted SSH alias or `user@host`. With rustup on the Mac and Rust on the Linux host, this installs a missing server over SSH, checks the connection, builds the Mac app and enables updates. On Debian and Ubuntu the host installer uses apt for missing system packages (root or passwordless sudo required).

```sh
./deploy/install-updates.sh --host my-linux-host
```

This installs Ply at `~/Applications/Ply.app` and builds updates from `main`. Choose **Restart Ply** from ⌘K to switch to the latest build.

Open `/connect-phone` on your Mac and scan the QR code in Ply on your iPhone. On the same local network, compare the fingerprints and approve on your Mac. Ply on the phone connects directly to the Linux host over SSH. If your network blocks pairing, use **Use pairing code instead**. See [iPhone setup](ios/README.md#build-and-pair).

On iPhone, **Settings → Notifications → Agent pings** can send a push after 1–60 minutes when your Mac is idle. Inferred alerts are optional. [Apple push setup and activity detection](ios/README.md#waiting-for-you-notifications).

### Measuring desktop startup

Ply replaces `~/Library/Application Support/Ply/startup.json` on macOS (`~/.config/ply/startup.json` on Linux) after each launch. `at_ms` gives milestones in milliseconds since the app entered `run()`. `elapsed_ms` ends at the frame after the restored panes are drawn, or at a 30-second timeout. Hidden chats and terminal replay count toward readiness. Hidden dashboards and plugins load when shown and count as `deferred_views` instead.

For the first snapshot, `first_byte_ms` includes the server wait and round trip. Subtract it from `request_ms` to estimate the remaining transfer time. `decode_ms` is separate. The report contains timings and counts, not session IDs, paths or content. The local report works without Sentry.

With Sentry configured, Ply reports each failed gateway attempt, including attempts followed by a successful retry. Reports include the operation, model family, failure category, attempt number, elapsed time and HTTP status when available. They exclude cancelled requests, raw diagnostics, prompts and responses.

To keep launch history in Sentry, configure the desktop with the Ply project’s public DSN in `~/.local/state/ply/sentry-dsn` (or `PLY_SENTRY_DSN`, which takes precedence) and restart. In Sentry Trace Explorer, filter by `transaction:desktop.startup`. Each completed or timed-out launch submits one transaction with the aggregate report in `extra.timing`. The child spans measure time from launch to each milestone, including `visible_ready` and `panes_ready`; they overlap, so don’t add them together. Timeouts have `deadline_exceeded` status. Launches taking at least two seconds or timing out also report **Slow desktop startup** as a warning.

### Updating the host

**⌘K → Update daemon** builds `main` on the host while you work. If the binary is unchanged, it skips the restart. Otherwise it waits for imports to finish, queues new turns and gives active turns up to 90 seconds to finish or pause between tool batches. If the updater disconnects while waiting, the pause expires after 10 seconds. The first update from an older daemon can only wait for a quiet moment.

The desktop reconnects automatically. Sessions interrupted by the update continue from saved history, including after a rollback. Stopped sessions stay stopped. A command still running at the deadline can be interrupted after making changes, so agents are asked to check what finished before repeating work. Use `job run` for long commands that must survive a restart. If the health check fails, the updater restores and checks the previous binary. Build logs are in `~/.cache/ply/daemon/update.log` on the host.

The [daemon updater](deploy/update-daemon.py) needs Python 3, Git, Cargo, and a systemd service with `KillMode=process`. **Update daemon** can start a stopped service for the default home. It supports a user service or the system service when connected as root. The binary must be `~/.local/bin/ply` or `/usr/local/bin/ply` (non-interactive sudo required if the latter directory is not writable).

To stop one agent’s builds from taking over the host, set limits in `ply.service` (systemd 254 or later). They apply to all commands an agent has running, together:

```ini
[Service]
Delegate=yes
DelegateSubgroup=ply-daemon
Environment="PLY_AGENT_CPU_MAX=1000000 100000"
Environment=PLY_AGENT_MEMORY_MAX=64G
Environment=PLY_AGENT_SWAP_MAX=0
```

This allows 10 cores and 64 GB per agent. The values use the cgroup v2 formats of `cpu.max`, `memory.max` and `memory.swap.max`.
