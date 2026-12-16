use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Indicator {
    pub state: &'static str,
    pub label: &'static str,
    pub color: u32,
    pub unread: bool,
}

impl Indicator {
    // Inference is advisory. Never change the runtime state used by Stop,
    // steering, model selection, etc. Old servers only know that state.
    pub fn new(runtime: &str, inferred: &str) -> Self {
        let (state, label, color) = match (runtime, inferred) {
            ("interrupted" | "killed" | "killing", _) => ("stopped", "Stopped", 0x9299a4),
            ("error", _) | (_, "erroring") => ("erroring", "Erroring", 0xff8078),
            (_, "waiting_user") => ("waiting_user", "Waiting for you", 0xffc15c),
            (_, "waiting_other") => ("waiting_other", "Waiting on something else", 0xc39aff),
            ("running", _) | (_, "working") => ("working", "Working", 0x64b5ff),
            _ => ("done", "Idle", 0x9299a4),
        };
        Self {
            state,
            label,
            color,
            unread: false,
        }
    }

    pub fn session(runtime: &str, updated: &Value, info: &Value) -> Self {
        let inferred = if info["runtime"] == runtime
            && (runtime == "running" || info["updated"] == *updated)
        {
            live::s(&info["state"])
        } else {
            ""
        };
        Self::new(runtime, inferred)
    }

    pub fn working_child(group: &Value, indicators: &Value) -> Option<Self> {
        live::rows(&group["running"])
            .iter()
            .map(|id| Self::session("running", &Value::Null, &indicators[live::s(id)]))
            .find(|state| state.state == "working")
    }

    pub fn unread(mut self, unread: bool) -> Self {
        self.unread = unread;
        // Keep the extension key stable; the desktop label follows read state.
        if self.state == "done" {
            self.label = if unread { "Done" } else { "Idle" };
            self.color = if unread { 0x64dc91 } else { 0x9299a4 };
        }
        self
    }

    pub fn dot(self, key: (&'static str, usize)) -> impl IntoElement + use<> {
        let tooltip: SharedString = if self.unread {
            format!("{} · Unread", self.label).into()
        } else {
            self.label.into()
        };
        div()
            .id(key)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .w(unit(10.))
            .h(unit(18.))
            .child(
                div()
                    .size(unit(8.))
                    .rounded_full()
                    .bg(rgb(self.color))
                    .when(self.unread && self.state != "done", |d| {
                        d.size(unit(10.)).border_1().border_color(rgb(0xfafafa))
                    }),
            )
            .tooltip(move |_, cx| cx.new(|_| quota::Tip(tooltip.clone())).into())
    }

    pub fn hint(self) -> &'static str {
        match self.label {
            "Done" => "Unread",
            "Idle" => "",
            "Waiting on something else" => "Waiting",
            other => other,
        }
    }
}

// One cursor per conversation, including panes that have since been closed.
// First launch with this feature treats existing history as already read.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Reads {
    pub baseline: Option<i64>,
    seen: BTreeMap<String, i64>,
}

impl Reads {
    pub fn unread(&self, id: &str, seq: i64) -> bool {
        self.baseline
            .is_some_and(|start| seq > self.seen.get(id).copied().unwrap_or(start))
    }

    pub fn mark(&mut self, id: &str, seq: i64) {
        if self.unread(id, seq) {
            self.seen.insert(id.into(), seq);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Indicator, Reads};

    #[test]
    fn unread_is_per_session_and_survives_reopen() {
        let mut reads = Reads {
            baseline: Some(10),
            ..Default::default()
        };
        assert!(!reads.unread("a", 10));
        assert!(reads.unread("a", 11));
        reads.mark("a", 11);
        reads.mark("a", 9);
        reads.mark("b", 20);
        let reads: Reads = serde_json::from_str(&serde_json::to_string(&reads).unwrap()).unwrap();
        assert!(!reads.unread("a", 11));
        assert!(reads.unread("a", 12));
        assert!(!reads.unread("b", 20));
        let done = Indicator::new("idle", "done");
        assert_eq!(done.unread(true).label, "Done");
        assert_eq!(done.unread(true).unread(false).label, "Idle");
        assert_eq!(done.unread(true).hint(), "Unread");
        assert_ne!(done.unread(true).color, done.color);
        for state in ["waiting_user", "waiting_other", "erroring", "working"] {
            let i = Indicator::new("idle", state);
            assert_eq!(i.unread(true).color, i.color);
        }
    }

    #[test]
    fn child_dot_skips_waits_and_ignores_stale_idle_labels() {
        use serde_json::json;
        let labels = json!({"a":{"runtime":"running","state":"waiting_other"},
                            "b":{"runtime":"idle","state":"waiting_user"}});
        assert_eq!(
            Indicator::working_child(&json!({"running":["a"]}), &labels),
            None
        );
        for id in ["b", "unknown"] {
            assert_eq!(
                Indicator::working_child(&json!({"running":["a",id]}), &labels),
                Some(Indicator::new("running", "working"))
            );
        }
    }

    #[test]
    fn distinct_states_and_old_daemon_fallback() {
        let colors = [
            "done",
            "working",
            "waiting_user",
            "waiting_other",
            "erroring",
        ]
        .map(|state| Indicator::new("idle", state).color);
        assert_eq!(
            colors
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            5
        );
        assert_eq!(Indicator::new("running", "").hint(), "Working");
        assert_eq!(Indicator::new("error", "").hint(), "Erroring");
        assert_eq!(Indicator::new("running", "waiting_other").hint(), "Waiting");
        assert_eq!(Indicator::new("interrupted", "").hint(), "Stopped");
    }
}
