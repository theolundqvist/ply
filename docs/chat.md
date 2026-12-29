# Reading a chat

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

The desktop typesets LaTeX in chats and Markdown files: `\(…\)` and `$…$` inline, and `\[…\]`, `$$…$$` and `math` code blocks on their own row. Wide formulas scroll sideways. Copying a formula copies its LaTeX. Prices, code and formulas that don't parse stay as text.

Agents post corrections as new replies. Older chats retain their edits and folded updates. Expand **Earlier update** or choose **Show edits** to inspect them. Private context edits do not change the conversation you see.
