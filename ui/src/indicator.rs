use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Indicator {
    label: &'static str,
    color: u32,
}

impl Indicator {
    // Inference is advisory. Never change the runtime state used by Stop,
    // steering, model selection, etc. Old servers only know that state.
    pub fn new(runtime: &str, inferred: &str) -> Self {
        let (label, color) = match (runtime, inferred) {
            ("interrupted" | "killed" | "killing", _) => ("Stopped", 0x9299a4),
            ("error", _) | (_, "erroring") => ("Erroring", 0xff8078),
            (_, "waiting_user") => ("Waiting for you", 0xffc15c),
            (_, "waiting_other") => ("Waiting on something else", 0xc39aff),
            ("running", _) | (_, "working") => ("Working", 0x64b5ff),
            _ => ("Done", 0x9299a4),
        };
        Self { label, color }
    }

    pub fn dot(self, key: (&'static str, usize)) -> impl IntoElement + use<> {
        div()
            .id(key)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .w(unit(10.))
            .h(unit(18.))
            .child(div().size(unit(8.)).rounded_full().bg(rgb(self.color)))
            .tooltip(move |_, cx| cx.new(|_| quota::Tip(self.label.into())).into())
    }

    pub fn hint(self) -> &'static str {
        match self.label {
            "Done" => "",
            "Waiting on something else" => "Waiting",
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Indicator;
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
