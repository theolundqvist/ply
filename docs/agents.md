# Agents and the shell

Use `ply --help` to explore eight groups: `agent`, `job`, `schedule`, `reply`, `context`, `ui`, `file` and `mcp`. `ply help host` lists host administration commands.

Agents use `rg` to search, `git diff` to review changes and `ply agent spawn` to start other agents:

```bash
ply agent spawn -m astra -e high 'Review the offline map changes.'
ply agent tree
```

Use `-m neon`, `-m astra`, `-m fable`, `-m opus`, `-m sonnet` or `-m sol` for both agents and subagents. Ply stores the alias and resolves it through the [model catalog](../src/catalog.rs) at request time, so a model upgrade does not require changing spawn commands.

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

If a working directory is missing, including behind a dangling link, Ply recreates it empty and tells the agent. If it can’t be created, work continues in your home directory. This covers commands, jobs, terminals, schedules and new agents. Deleted files and Git checkouts are not restored.

In the native shell tool, start a command with a separate `# yield 2s` line to keep working if the batch still runs after two seconds. The result arrives automatically. The timeout still applies. This is not a persistent job. A possible broken pipe is explained alongside the original failure. Workspace hints show available command alternatives when common tools are missing.

`limit` counts characters separately for stdout and stderr. The default (`null`) keeps the first and last 5,000 characters; `0` is unlimited. A truncated preview includes the omitted count and the path to the full output on the host.

`ply file inspect 01.png 02.png` lets the model read images without putting them in chat. It recognizes PNG, JPEG, GIF and WebP by their contents, even if the filename is wrong. Antigravity uses its native image reader. `ply file display result.png` shows you the file without adding its pixels to model context.

`ply file display --table old.png new.png` puts each image in its own clickable cell. For labeled rows, use `ply file display --table '[["Case","Before","After"],["Map",{"file":"old.png"},{"file":"new.png"}]]'`. Only the row and file counts go back to the model.

### Keys, pastes and uploads

`ply file request` lets an agent ask for something it shouldn't see in chat:

```bash
ply file request .env --env STRIPE_SECRET_KEY --note 'Test key from dashboard.stripe.com/test/apikeys'
ply file request import/customers.csv --note 'Export from the old CRM'
```

The command returns immediately. The request waits on the host until you answer, so no app needs to be open. It appears above the composer on desktop and iPhone, in the agent's chat and the chats above it, and marks an idle chat as waiting on you. Click **Fill in** to enter the values, paste text or choose a file. **Decline** tells the agent no. From any terminal on the host, such as SSH, use `ply file requests` and `ply file fill ID` instead. Input is hidden. Add a path to hand over a file.

With `--env`, Ply merges the values into the dotenv file and keeps every other line. Without it, your text or file is saved at the path. An existing file is only replaced if the agent passed `--replace`. New files are readable by your account only. The agent is woken with the names it asked for, or the file's size and original name. The contents are never stored in the session, and the agent is warned if Git doesn't ignore the dotenv file.

This keeps secrets out of chats and model requests by default. **It is not a sandbox:** agents run as your user and can still read the file.

Choose **Auto (Jev)** under `/effort` or Default effort, or pass `-e auto` to `ply agent spawn` or `ply agent model`. Auto keeps your model and asks `typesafe/jev-latest` through the OMP gateway to choose low, medium, high or extra high once per turn. Only the first 16,000 characters of the incoming prompt go to Jev, not attachments, tools or earlier messages. Tool calls and steering keep that turn’s choice. If Jev is unavailable or takes more than two seconds, Ply requests high, adjusted to the model’s supported levels. The session header changes from `auto` to the chosen level, for example `medium (auto)`, before generation starts. `ply agent logs ID` shows the requested level and its source in usage events. The default remains high.

`ply context meter` shows how much room is left and how much input came from cache. `ply context list --largest 10` ranks active messages by estimated tokens (text and shell command bytes divided by four, excluding images). Use `--origin human` to revisit instructions or `--origin tool --largest 10` to find bulky results. Plain `list` includes hidden entries in conversation order. `ply context read ID` shows the full entry. Agents can `ply context drop` and `ply context restore` messages without deleting the original conversation.

`/compact` asks the agent to trim redundant context itself. `/compact soft` summarizes older turns with the current model and keeps the latest turn verbatim. Both leave the original transcript searchable.

If the gateway rejects a request with `context_length_exceeded` before any output, Ply retries once without older tool exchanges, if available. It keeps user messages, assistant replies and the latest turn. Only a successful retry saves the change. Use `ply context list` and `ply context read` to inspect omitted exchanges, or `ply context restore` to bring them back.

**Settings → Preferred max context** gives an advisory reminder at 90% of the preference (300k tokens by default). **Hard context limit** tells the agent to compact now at 600k tokens by default, or 90% of the model’s input window if lower. The agent chooses what to trim. **Ctrl+C** stops the focused agent’s current turn.

When a session goes idle, Ply checks for older context to trim before estimated cache expiry, independently of the active-work reminder. This includes background agents and subagents. For Astra and Sol that's 25 minutes after the last request started. Cache reuse isn't guaranteed. Cleanup aims for about 50K tokens while preserving decisions, outstanding work and useful evidence. A successful edit batch ends cleanup without sending the shortened history back to the model. New work takes priority; stopping or closing the session cancels cleanup.

Antigravity can’t share its live cache with a separate cleanup session. For idle review, Ply sends the user’s instructions, recent answers and an index of older exchanges with IDs for reading the full text. This does not shorten the working chat unless the model chooses an edit.

If the gateway refuses a connection or Codex is temporarily at capacity, Ply shows a countdown and retries the unanswered request up to ten times. Connection retries wait 1, 2, 4, then 8 seconds. Codex uses `retry-after-ms` or exponential backoff. Stop cancels the wait. Ply won’t replay a partial reply or a request that disconnected after reaching the gateway.
