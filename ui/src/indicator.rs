use super::*;

const ORANGE: u32 = 0xffa64d;
const RED: u32 = 0xff8078;
const GREEN: u32 = 0x64dc91;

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
            ("error", _) | (_, "erroring") => ("erroring", "Errored", RED),
            (_, "waiting_user") => ("waiting_user", "Waiting on you", ORANGE),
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
            self.color = if unread { GREEN } else { 0x9299a4 };
        }
        self
    }

    pub fn alert(self) -> &'static str {
        match self.state {
            "waiting_user" => "Waiting for you",
            "erroring" => "Hit an error",
            _ => "New reply",
        }
    }

    pub fn tab_number_color(self) -> Option<u32> {
        matches!(self.color, ORANGE | RED | GREEN).then_some(self.color)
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
                        d.shadow(vec![BoxShadow {
                            color: rgba((self.color << 8) | 0xb3).into(),
                            offset: Default::default(),
                            blur_radius: px(4.),
                            spread_radius: px(1.),
                            inset: false,
                        }])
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
    pub fn through(&self, id: &str) -> Option<i64> {
        let start = self.baseline?;
        Some(self.seen.get(id).copied().unwrap_or(start))
    }

    pub fn unread(&self, id: &str, seq: i64) -> bool {
        self.through(id).is_some_and(|seen| seq > seen)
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
    fn only_orange_red_and_green_tint_tab_numbers() {
        for (state, unread, expected) in [
            ("waiting_user", false, Some(0xffa64d)),
            ("erroring", false, Some(0xff8078)),
            ("done", true, Some(0x64dc91)),
            ("done", false, None),
            ("working", true, None),
            ("waiting_other", false, None),
        ] {
            let i = Indicator::new("idle", state).unread(unread);
            assert_eq!(i.tab_number_color(), expected, "{state}");
        }
    }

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
        assert_eq!(Indicator::new("error", "").hint(), "Errored");
        assert_eq!(Indicator::new("running", "waiting_other").hint(), "Waiting");
        assert_eq!(Indicator::new("interrupted", "").hint(), "Stopped");
    }
}
