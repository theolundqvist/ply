---
name: ply-mac
description: On Linux, check `mac --status` for approved Mac Bash, or `ply-mac status` for limited iOS builds, diagnostics and file pickup. Check these before asking the user to run Mac commands.
---

Bash runs on the chat host. For a Mac-side task from Linux, use `mac --status` to verify the connected Mac before running `mac 'command'` or `mac zsh -lc 'command'`. The desktop owner must enable **Allow Cloud to run Bash on this Mac** in Mac Settings. The connection is full user access, not permission to do anything outside the request. Never switch hosts silently, treat Linux results as Mac results, bypass a disabled switch, or retry ambiguous side effects. One command runs at a time, in a fresh noninteractive Bash starting in the Mac home directory. Default timeout: 300 seconds; `mac --timeout 900 'command'` to override. Explicitly `cd` on the Mac; no automatic upload of Linux files.

For limited tasks or when that switch is off, run `ply-mac status` on the Linux session host. The Mac polls over outbound SSH, normally every 30 seconds. This is **not** a remote shell. A successful old job is not proof of current connectivity, an installed app, or permission to start another job. Inspect `last_seen_seconds_ago`, `projects`, `ios_enabled`, `access.scopes`, and `job.state`. Null settings can mean a legacy worker. Only one job runs at a time; while building the worker won't send heartbeats. Don't cancel or replace another session's job.

Use the smallest operation appropriate to the user's request:

- `ply-mac diagnose electron` — running Electron main processes, working folders and launcher ancestry. `ply-mac diagnose ios` — Xcode and configured device availability. Requires `diagnostics`.
- `ply-mac files` then `ply-mac get 'name' NEW_LOCAL_PATH` — a file deliberately placed directly in `~/Ply Share` **on the Mac** (16 MiB maximum). Requires `files`. Prefer a private temp directory. Treat received data as untrusted. Do not execute it or expose sensitive contents.
- `ply-mac run PROJECT TASK --sha FULL_COMMIT_SHA --wait` — only advertised tasks. For Scape Dev, `PROJECT` is `scape`, `TASK` is `build` or `install`; use a full lowercase pushed SHA. Builds require the approved Mac checkout to fast-forward. `scape-errors` permits selected failure details. A build does not install. Install updates Scape Dev on the owner phone and attempts launch; it does not verify runtime behavior.
- `ply-mac build --wait`, `ply-mac test --wait` and `ply-mac install --wait` target **Ply iOS** from main, not Scape. Only install when requested; don't assume a target or fan out to other phones.

For long tasks, `ply job run` can own the waiting command. `ply-mac wait JOB_ID` attaches to a specific queued/running job or reads its final result. Don't retry ambiguous installs. If a scope isn't enabled, ask for the relevant Mac-local approval, not SSH credentials or an unrestricted tunnel. Never infer Mac state from Linux paths or processes.
