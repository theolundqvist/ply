//! One launch, from entry into run() to the frame after restored content is drawn.
//! Keep only aggregate numbers; never log requests, pane IDs, titles or errors.
use super::{BTreeMap, Context, Preview, Value, Window, json, telemetry};
use serde::Serialize;
use std::{
    io::Write,
    time::{Duration, Instant, SystemTime},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const SLOW: Duration = Duration::from_secs(2);

#[derive(Default, Serialize)]
pub(super) struct Transfer {
    pub bytes: usize,
    pub first_byte_ms: u128,
    pub request_ms: u128,
    pub decode_ms: u128,
}

#[derive(Default, Serialize)]
struct Panes {
    total: usize,
    visible: usize,
    chats: usize,
    deferred_views: usize,
    waiting_chats: usize,
    waiting_views: usize,
    waiting_terminals: usize,
    waiting_visible: usize,
}

impl Panes {
    fn ready(&self) -> bool {
        self.waiting_chats + self.waiting_views + self.waiting_terminals == 0
    }
}

#[derive(Serialize)]
pub(super) struct Startup {
    #[serde(skip)]
    start: Instant,
    at_ms: BTreeMap<&'static str, u128>,
    pub snapshot: Option<Transfer>,
    pub background: Option<Transfer>,
    pub events: usize,
    pub disconnects: usize,
    pub errors: usize,
    pub pages: usize,
    tabs: usize,
    panes: Panes,
}

impl Startup {
    pub fn new(start: Instant, cx: &mut Context<Preview>) -> Self {
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(TIMEOUT.saturating_sub(start.elapsed()))
                .await;
            let _ = view.update(cx, |v, cx| v.finish_startup(true, cx));
        })
        .detach();
        Self::begin(start)
    }

    fn begin(start: Instant) -> Self {
        let mut launch = Self {
            start,
            at_ms: Default::default(),
            snapshot: None,
            background: None,
            events: 0,
            disconnects: 0,
            errors: 0,
            pages: 0,
            tabs: 0,
            panes: Default::default(),
        };
        launch.mark("window");
        launch
    }

    pub fn mark(&mut self, stage: &'static str) {
        self.at_ms
            .entry(stage)
            .or_insert_with(|| self.start.elapsed().as_millis());
    }

    fn report(&self, end: SystemTime, elapsed: Duration, timed_out: bool) -> Value {
        let mut stats = json!(self);
        stats["timed_out"] = timed_out.into();
        stats["elapsed_ms"] = json!(elapsed.as_millis());
        sentry::Hub::with_active(|_| {
            // Reconstruct from the monotonic milestones. Neither executor queue
            // time nor a wall clock adjustment should inflate startup duration.
            let start = end - elapsed;
            let tx = sentry::start_transaction_with_timestamp(
                sentry::TransactionContext::new("desktop.startup", "app.startup"),
                start,
            );
            tx.set_tag("component", "desktop");
            tx.set_status(if timed_out {
                sentry::protocol::SpanStatus::DeadlineExceeded
            } else {
                sentry::protocol::SpanStatus::Ok
            });
            tx.set_extra("timing", stats.clone());
            tx.set_data("panes.total", self.panes.total.into());
            tx.set_data("tabs", self.tabs.into());
            // These are overlapping time-to-ready milestones, not additive stages.
            for key in [
                "first_frame",
                "connected",
                "visible_ready",
                "chats_ready",
                "panes_ready",
            ] {
                if let Some(&ms) = self.at_ms.get(key) {
                    tx.start_child_with_details(
                        "app.startup.milestone",
                        key,
                        Default::default(),
                        start,
                    )
                    .finish_with_timestamp(start + Duration::from_millis(ms as u64));
                }
            }
            tx.finish_with_timestamp(end);
            if timed_out || elapsed >= SLOW {
                telemetry::slow("Slow desktop startup", stats.clone());
            }
        });
        stats
    }

    fn observe(&mut self, tabs: usize, panes: Panes) -> bool {
        self.tabs = tabs;
        self.panes = panes;
        if !self.at_ms.contains_key("snapshot_applied") {
            return false;
        }
        if self.panes.waiting_chats == 0 {
            self.mark("chats_ready");
        }
        if self.panes.waiting_visible == 0 {
            self.mark("visible_ready");
        }
        if !self.panes.ready() {
            return false;
        }
        self.mark("panes_ready");
        true
    }
}

impl Preview {
    pub(super) fn startup_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(launch) = &mut self.startup else {
            return;
        };
        if !launch.at_ms.contains_key("first_render") {
            launch.mark("first_render");
            cx.on_next_frame(window, |v, _, _| {
                if let Some(launch) = &mut v.startup {
                    launch.mark("first_frame");
                }
            });
        }
        if !self.workspace.loaded || launch.at_ms.contains_key("panes_ready") {
            return;
        }
        // Hidden tabs still load chats and terminals. Dashboard/plugin views only
        // request content when visible, so count deferred views separately.
        let mut panes = Panes {
            total: self.panes.len(),
            visible: self.rects.len(),
            ..Default::default()
        };
        for (&id, pane) in &self.panes {
            let visible = self.rects.iter().any(|&(n, _)| n == id);
            let pending = if let Some(view) = &pane.view {
                panes.deferred_views += usize::from(!visible);
                let waiting = visible && view.waiting_for_content();
                panes.waiting_views += usize::from(waiting);
                waiting
            } else if let Some(term) = &pane.term {
                let waiting = term.replaying();
                panes.waiting_terminals += usize::from(waiting);
                waiting
            } else if !pane.agent.is_empty() {
                panes.chats += 1;
                let waiting = !pane.history.received || pane.history.loading.is_some();
                panes.waiting_chats += usize::from(waiting);
                waiting
            } else {
                false
            };
            panes.waiting_visible += usize::from(visible && pending);
        }
        if launch.observe(self.tabs.len(), panes) {
            // render() builds the element tree before layout and paint. Wait
            // until the following frame rather than timing only tree creation.
            cx.on_next_frame(window, |v, _, cx| v.finish_startup(false, cx));
        }
    }

    fn finish_startup(&mut self, timed_out: bool, cx: &mut Context<Self>) {
        let Some(launch) = self.startup.take() else {
            return;
        };
        let elapsed = launch.start.elapsed();
        let end = SystemTime::now();
        let target = self.target;
        cx.background_executor()
            .spawn(async move {
                let stats = launch.report(end, elapsed, timed_out);
                let path = target.path().with_file_name("startup.json");
                if let Err(e) = save(&path, &stats) {
                    eprintln!("Could not save startup timings: {e}");
                }
            })
            .detach();
    }
}

fn save(path: &std::path::Path, stats: &Value) -> std::io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    writeln!(tmp, "{stats}")?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_trace_matches_local_report_and_warns_only_for_slow_or_timed_out_launches() {
        use sentry::protocol::EnvelopeItem;
        for (ms, timed_out, warnings) in [(635, false, 0), (2000, false, 1), (30000, true, 1)] {
            let mut launch = Startup::begin(Instant::now());
            launch.at_ms.insert("first_frame", 150);
            if !timed_out {
                launch.at_ms.insert("visible_ready", 490);
            }
            let elapsed = Duration::from_millis(ms);
            let end = SystemTime::now();
            let mut local = Value::Null;
            let envelopes = sentry::test::with_captured_envelopes_options(
                || {
                    local = launch.report(end, elapsed, timed_out);
                },
                telemetry::options("desktop"),
            );
            let mut traces = 0;
            let mut alerts = 0;
            for item in envelopes.iter().flat_map(|e| e.items()) {
                match item {
                    EnvelopeItem::Transaction(tx) => {
                        traces += 1;
                        assert_eq!(tx.name.as_deref(), Some("desktop.startup"));
                        assert_eq!(tx.start_timestamp, end - elapsed);
                        assert_eq!(tx.timestamp, Some(end));
                        assert_eq!(tx.tags["component"], "desktop");
                        assert_eq!(tx.extra["timing"], local);
                        assert_eq!(tx.spans.len(), if timed_out { 1 } else { 2 });
                        assert_eq!(
                            tx.spans[0].timestamp,
                            Some(end - elapsed + Duration::from_millis(150))
                        );
                    }
                    EnvelopeItem::Event(event) => {
                        alerts += 1;
                        assert_eq!(event.message.as_deref(), Some("Slow desktop startup"));
                        assert_eq!(event.extra["timing"], local);
                    }
                    _ => (),
                }
            }
            assert_eq!((traces, alerts), (1, warnings));
        }
    }

    #[test]
    fn waits_for_snapshot_even_without_saved_chats() {
        let mut launch = Startup::begin(Instant::now());
        assert!(!launch.observe(1, Panes::default()));
        assert!(!launch.at_ms.contains_key("visible_ready"));
        launch.mark("snapshot_applied");
        assert!(launch.observe(1, Panes::default()));
    }

    #[test]
    fn separates_visible_content_from_background_restores_and_lazy_views() {
        let mut launch = Startup::begin(Instant::now());
        launch.mark("snapshot_applied");
        assert!(!launch.observe(
            3,
            Panes {
                waiting_views: 1,
                waiting_visible: 1,
                waiting_chats: 2,
                ..Default::default()
            }
        ));
        assert!(!launch.at_ms.contains_key("visible_ready"));
        assert!(!launch.observe(
            3,
            Panes {
                waiting_chats: 1,
                ..Default::default()
            }
        ));
        assert!(launch.at_ms.contains_key("visible_ready"));
        assert!(!launch.at_ms.contains_key("chats_ready"));
        assert!(!launch.observe(
            3,
            Panes {
                waiting_terminals: 1,
                ..Default::default()
            }
        ));
        assert!(launch.at_ms.contains_key("chats_ready"));
        assert!(launch.observe(
            3,
            Panes {
                deferred_views: 2,
                ..Default::default()
            }
        ));
    }

    #[test]
    fn retries_preserve_first_milestones_and_new_reports_replace_old_ones() {
        let mut launch = Startup::begin(Instant::now());
        launch.mark("connected");
        let first = launch.at_ms["connected"];
        launch.start -= Duration::from_secs(2);
        launch.mark("connected");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("startup.json");
        save(&path, &json!({"old": true})).unwrap();
        save(&path, &json!(launch)).unwrap();
        let report: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(report["at_ms"]["connected"], json!(first));
        assert!(report.get("old").is_none());
    }
}
