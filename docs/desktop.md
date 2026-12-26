# Desktop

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

Press **Ctrl+Tab** to go back to the pane you last viewed, in any tab. Keep **Ctrl** down and press **Tab** again to go further back, or add **Shift** to go forward.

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

![Finding terminal commands with ⌘K](images/commands.png)

| Mac (default tab layout) | Action |
| --- | --- |
| ⌘T | New tab |
| ⌘N / ⇧⌘N | Split right / down |
| ⌃H / J / K / L | Focus left / down / up / right |
| ⌃U / ⌃D | Previous / next prompt |
| ⇧⌘T | Open a remote terminal |
| ⌘W | Close pane |
| ⌘Z | Reopen the last closed pane |

Closing a top-level agent’s last pane starts a **30-second** countdown on the server. Reopen it with **⌘Z** or from Sessions to cancel the countdown. Closing a chat on the iPhone works the same way, even with no desktop connected. Closing a subagent pane only hides it. Quitting with panes open leaves their agents running.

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

![Claude, Codex and Antigravity usage history](images/usage.png)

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

[Customize the status bar and Sessions list](desktop-extensions.md) independently. This changes presentation only, not state inference or read tracking.

**Sessions** groups top-level Ply agents by status: Waiting on you, Errored, Done, Working, Idle, and Waiting on someone else. Completed agents stay in Done until you read their reply, then move to Idle. The most recently active agent comes first within each group. Click a heading to collapse it, or drag it onto another heading to change the order. The desktop remembers both settings. Click **All**, **Unread**, or **Read**, or cycle with Tab and Shift+Tab. Use ↑/↓ and Enter to open a session.

An idle agent with an enabled wake targeting it shows **Waiting on something else** until the schedule finishes or is disabled. A question for you or an error takes precedence.

In **⌘S → Sessions**, choose **All**, **Titles**, or **Messages** next to the search field. Switching keeps your search text. Exact chat titles come first in All and Titles. Messages requires three characters; All searches just titles until then. You can also type `title:` or `messages:` before a term.

To share a chat on the same host, hover over a Sessions result and click **Copy link**, or use **⌘K → Copy chat link** (`/copy-chat-link`) in the active chat. Paste `ply://chat/abcd1234` or `[Chat title](ply://chat/abcd1234)` in a Ply chat. Clicking the link in Ply desktop focuses the existing pane or opens the chat in a new tab. These are local references, not public sharing links.

Searching starts on the **All** read filter with the groups expanded. Clear the query to restore your previous filter and collapsed groups. History-only imports are searchable but stay out of the default list. Use `title:` to browse all top-level history. The Subagents picker and count exclude killed children by default. Search to include them, or enter `title:` to browse all direct children.

By default, the Sessions picker and each pane’s status bar use the same dot: blue for working, gray for done or stopped, amber for waiting for you, purple for other waits, and red for errors. A green dot means done with an unread reply. A matching glow marks unread replies in other states. Hover for the label. The picker loads local and cached labels for each page. A background observer refreshes open panes, visible results and running agents in the picker, filling the same cache as the CLI. The desktop never waits for Jev. Older daemons show only runtime state.

The desktop marks replies and errors read at the end of the focused chat. Scrolling another chat vertically marks it read through the loaded page without moving keyboard focus. Merely showing a background pane or opening the Sessions picker does not mark it read. Read positions are saved with the workspace, including for closed sessions. Existing history starts read when you first use this feature.

Run `ply agent states` on the host for a JSON snapshot of the 50 most recently updated Ply sessions, or `ply agent states ID` for one. `--limit N` changes the count. History-only imports are excluded from the list. The [observer](../src/states.rs) reads the session database on demand, outside the daemon. It never schedules, stops or wakes an agent.

Each row has `state` (`working`, `done`, `waiting_user`, `waiting_other` or `erroring`), `reason` and the original `runtime` state. `done` means inactive, not necessarily successful: `reason: stopped` distinguishes interruptions and kills. Turn errors and active provider backoff count as `erroring`. A failed shell command alone doesn't. Recognizable waits like `ply job wait`, `sleep` and `pr-cockpit listen` count as `waiting_other` after 30 seconds if all foreground commands are waits. Long builds still count as work.

A running top-level agent can use `ply ui notify` after explaining something in chat that warrants a ping. Reserve this for an alert the user requested or an urgent action, not routine questions or completion. Use `ply ui notify "Build failed — check signing"` for a concise, lock-screen-safe preview (one line, up to 100 characters), or omit the message for a generic body. The banner opens the calling chat. On iOS Apple receives the agent and tab names and the supplied message. Subagent completion notices go to the parent, not the phone. The host accepts one ping per turn, at most once per chat and three total per five minutes. Acceptance is not a delivery receipt.

On desktop, Inbox appears only while it contains at least one ping, read or unread. Click **Inbox** in the top right or search for **Inbox** in ⌘K. The count shows unread pings, even when banners are off. The host keeps up to 100 accepted `ply ui notify` messages, newest first. Click a row or press Enter to mark it read and open the chat. With the search field empty, Backspace deletes the selected ping without deleting the chat.

On macOS, select **Settings → Mac notifications** to turn immediate banners on or off. Enabling asks macOS for permission. If macOS blocks alerts or banners are off, choose **Open macOS Notification Settings** and enable notifications and banners for Ply. Return to Ply to refresh the status. **Send test notification** checks this Mac only, without invoking an agent, consuming its cooldown, or pinging your phone. Focus modes can still silence banners. With Ply running, immediate means the next desktop update. No banner if you’re in that chat, even if you switch away later. Click a banner to open the chat. No Apple push certificate needed.

**Inferred waits** is a separate opt-in. With Mac notifications on, it alerts once when an open top-level chat has a new unread reply waiting for you. It uses Jev if enabled or local question/approval heuristics otherwise. An explicit ping takes precedence. Enabling Jev alone never enables notifications.

**Settings → Waiting for you (Jev)** is off by default. When enabled, the observer sends Jev the final reply (first and last 2,048 characters for long replies) through the OMP gateway. Only reply hashes and labels are cached. `ply agent states --local` skips network requests. This setting is separate from Auto effort.
