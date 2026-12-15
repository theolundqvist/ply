pub struct Agent {
    pub name: &'static str,
    pub project: &'static str,
    pub model: &'static str,
    pub state: &'static str,
    pub time: &'static str,
    pub task: &'static str,
    pub reply: &'static str,
    pub branch: &'static str,
    pub pr: &'static str,
    pub change: &'static str,
    pub file: &'static str,
    pub before: &'static str,
    pub after: &'static str,
    pub test: &'static str,
}

pub const AGENTS: &[Agent] = &[
    Agent {
        name: "Edge cache rollout",
        project: "scape",
        model: "Astra",
        state: "Review",
        time: "now",
        task: "Can we cut feed latency? Start with a 10% canary and compare it with production.",
        reply: "The feed handler was fetching the same metadata on every request. I added a short edge cache and rolled it out to 10% of traffic.",
        branch: "perf/feed-cache",
        pr: "#1842",
        change: "Cache feed metadata at the edge",
        file: "src/feed/cache.rs",
        before: "let meta = fetch(&key).await?;",
        after: "let meta = edge.get(&key, ttl).await?;",
        test: "feed_cache",
    },
    Agent {
        name: "Timeline gestures",
        project: "scape",
        model: "Opus",
        state: "Running",
        time: "2m",
        task: "Smooth out the jump when a pinch turns into a timeline scrub.",
        reply: "The gesture recognizer kept the previous drag origin. I reset it when the touch count changes and started a replay of the trackpad traces.",
        branch: "fix/scrub-origin",
        pr: "#1837",
        change: "Reset drag origin on touch changes",
        file: "src/timeline/gesture.rs",
        before: "self.origin = last;",
        after: "self.origin = touch.center();",
        test: "timeline_drag",
    },
    Agent {
        name: "Export queue",
        project: "scape",
        model: "Sol",
        state: "Idle",
        time: "18m",
        task: "Keep the export queue moving if an encoder drops a frame.",
        reply: "Dropped frames now release their queue slots. A regression test covers the failure during the last frame of an export.",
        branch: "fix/export-slot",
        pr: "#1834",
        change: "Release skipped export slots",
        file: "src/export/queue.rs",
        before: "queue.defer(frame);",
        after: "queue.release(frame.id);",
        test: "export_slot",
    },
    Agent {
        name: "Billing webhooks",
        project: "scape",
        model: "Fable",
        state: "Review",
        time: "31m",
        task: "Make webhook delivery safe to retry when the provider times out.",
        reply: "Deliveries are now keyed by provider event ID. The replay covers retries both before and after the acknowledgement.",
        branch: "fix/webhook-retry",
        pr: "#1831",
        change: "Deduplicate webhook deliveries",
        file: "src/billing/events.rs",
        before: "store.insert(&event)?;",
        after: "store.upsert(event.id, &event)?;",
        test: "webhook_retry",
    },
    Agent {
        name: "Thread recovery",
        project: "relay",
        model: "Neon",
        state: "Running",
        time: "1m",
        task: "Restore a conversation after the remote host reconnects.",
        reply: "The client now resumes at the last acknowledged event. I started a reconnect run with interleaved streams.",
        branch: "sync/resume",
        pr: "#326",
        change: "Resume threads from the last event",
        file: "src/streams/resume.rs",
        before: "let start = 0;",
        after: "let start = cursor.last_ack();",
        test: "resume_stream",
    },
    Agent {
        name: "Release notes",
        project: "relay",
        model: "Astra",
        state: "Idle",
        time: "1h",
        task: "Group the release notes by area instead of by author.",
        reply: "I grouped commits by area, kept the contributor credits, and regenerated the release preview.",
        branch: "docs/release",
        pr: "#321",
        change: "Group release notes by area",
        file: "src/release/notes.rs",
        before: "notes.group_by(author);",
        after: "notes.group_by(area);",
        test: "group_notes",
    },
    Agent {
        name: "Token refresh",
        project: "orbit",
        model: "Opus",
        state: "Idle",
        time: "3h",
        task: "Refresh the client session before the next background sync.",
        reply: "The refresh now runs before the sync lock is taken, so a slow request no longer holds the queue.",
        branch: "sync/refresh",
        pr: "#98",
        change: "Refresh sessions ahead of sync",
        file: "src/sync/session.rs",
        before: "session.refresh_later();",
        after: "session.refresh().await?;",
        test: "sync_refresh",
    },
];

pub const JOBS: &[(&str, &str, usize, &str)] = &[
    (
        "canary watch --traffic 10%",
        "Running",
        0,
        "14:25   p95  88 ms   errors 0.02%\n14:30   p95  86 ms   errors 0.02%\n14:35   p95  82 ms   errors 0.02%",
    ),
    (
        "replay gestures --trackpad",
        "Running",
        1,
        "Loaded 64 trackpad traces\nPinch to drag     ok\nDrag to pinch     ok\nReplaying trace 19 / 64",
    ),
    (
        "cargo test resume_stream",
        "Running",
        4,
        "running 3 tests\nresume_stream::single_stream ... ok\nresume_stream::interleaved ... ok",
    ),
    (
        "cargo test feed_cache",
        "Exited 0",
        0,
        "running 12 tests\ntest result: ok. 12 passed; 0 failed",
    ),
];

pub const RULES: &[(&str, &str)] = &[
    ("Morning PR digest", "Weekdays at 08:30"),
    ("Watch canary latency", "Every 5 minutes"),
    ("Draft release notes", "Fridays at 16:00"),
];

#[derive(Default)]
pub struct Session {
    pub messages: Vec<String>,
    pub draft: String,
    pub command: String,
    pub history: Vec<String>,
    pub reviewed: bool,
    pub tools: bool,
    pub checks: bool,
    pub effort: usize,
    pub file: usize,
    pub cleared: bool,
}

impl Session {
    pub fn run(&mut self, agent: &Agent) {
        let cmd = std::mem::take(&mut self.command);
        let cmd = cmd.trim();
        if cmd == "clear" {
            self.history.clear();
            self.cleared = true;
            return;
        }
        if cmd.is_empty() {
            return;
        }
        self.history.push(format!("$ {cmd}"));
        self.history.push(match cmd {
            "help" => "Preview shell: pwd, ls, git status, git diff, cargo test, clear".into(),
            "pwd" => format!("/home/theo/{}", agent.project),
            "ls" => "Cargo.lock   Cargo.toml   src/   tests/".into(),
            "git status" => format!("On branch {} · working tree clean", agent.branch),
            "git diff" => format!("- {}\n+ {}", agent.before, agent.after),
            "cargo test" => format!(
                "test {} ... ok\ntest result: ok. 12 passed; 0 failed",
                agent.test
            ),
            _ => "Preview shell only. Type help for available commands.".into(),
        });
    }
}
