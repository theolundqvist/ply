//! One launch, from entry into run() to the frame after restored content is drawn.
//! Keep only aggregate numbers; never log requests, pane IDs, titles or errors.
use super::{BTreeMap, Context, Preferences, Preview, Value, Window, json, telemetry};
use serde::Serialize;
use std::{
    io::Write,
    time::{Duration, Instant},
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
        cx.background_executor()
            .spawn(async move {
                let mut stats = json!(launch);
                stats["timed_out"] = timed_out.into();
                stats["elapsed_ms"] = json!(elapsed.as_millis());
                if timed_out || elapsed >= SLOW {
                    telemetry::slow("Slow desktop startup", stats.clone());
                }
                let path = Preferences::path().with_file_name("startup.json");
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
