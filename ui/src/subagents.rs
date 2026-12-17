use super::*;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Children {
    pub groups: Value,
    legacy_refresh: Option<Instant>,
}

impl Children {
    pub fn refresh_due(&self) -> bool {
        self.groups.is_null()
            || self
                .legacy_refresh
                .is_some_and(|last| last.elapsed() >= Duration::from_secs(5))
    }

    pub fn update(&mut self, data: &mut Value) {
        if data["children"].is_object() {
            self.groups = data["children"].take();
            self.legacy_refresh = None;
        } else if data["crons"].is_array() {
            // Legacy snapshots only include non-open children in directory
            // responses. Keep this aggregate intact between those responses.
            self.legacy_refresh = Some(Instant::now());
            let mut groups = serde_json::Map::new();
            for row in live::rows(&data["sessions"]) {
                if row["state"] == "killed" {
                    continue;
                }
                let Some(parent) = row["parent"].as_str() else {
                    continue;
                };
                let group = groups
                    .entry(parent)
                    .or_insert_with(|| json!({"count":0,"running":[]}));
                group["count"] = (group["count"].as_u64().unwrap() + 1).into();
                if row["state"] == "running" {
                    group["running"]
                        .as_array_mut()
                        .unwrap()
                        .push(row["id"].clone());
                }
            }
            self.groups = Value::Object(groups);
        }
    }
}

impl Preview {
    pub(super) fn parent_link(&self, id: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let accent = crate::Theme::current(cx).accent();
        let (parent, hint) = self.panes[&id].parent.clone()?;
        Some(
            div()
                .id(("pane-parent", id))
                .flex_none()
                .px(unit(3.))
                .mx(unit(-3.))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(accent)))
                .child("↑")
                .tooltip(move |_, cx| cx.new(|_| quota::Tip(hint.clone())).into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.tabs[v.current].focus = id;
                    v.open(&parent, w, cx);
                }))
                .into_any_element(),
        )
    }

    pub(super) fn subagents(
        &self,
        agent: &str,
        key: (&'static str, usize),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let accent = crate::Theme::current(cx).accent();
        let group = &self.children.groups[agent];
        let count = group["count"].as_u64().filter(|n| *n > 0)?;
        let options = &self.extensions.subagents;
        let working = if self.jev_status && options.show_working {
            Indicator::working_child(group, &self.indicators)
                .map(|state| self.extensions.styled(state))
        } else {
            None
        };
        let parent = agent.to_owned();
        let pane = key.0 == "pane-subagents";
        let dot = if pane {
            "pane-child-working"
        } else {
            "session-child-working"
        };
        Some(
            div()
                .id(key)
                .flex_none()
                .flex()
                .items_center()
                .gap(unit(4.))
                .text_color(rgb(DIM))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(accent)))
                .when_some(working, |d, state| d.child(state.dot((dot, key.1))))
                .child(if let Some(label) = &options.label {
                    label.replace("{count}", &count.to_string())
                } else if count == 1 {
                    "1 subagent".to_owned()
                } else {
                    format!("{count} subagents")
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    if pane {
                        v.tabs[v.current].focus = key.1;
                    }
                    v.show_scoped(Page::Sessions, Some(parent.clone()), cx);
                    v.refocus(w, cx);
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Children, json};

    #[test]
    fn legacy_directory_survives_partial_polls_until_replaced() {
        let mut children = Children::default();
        assert!(children.refresh_due());
        children.update(&mut json!({"crons":[],"sessions":[
            {"id":"a"}, {"id":"b","parent":"a","state":"running"},
            {"id":"dead","parent":"a","state":"killed"},
            {"id":"c","parent":"a","state":"idle"}, {"id":"d","parent":"c","state":"running"}
        ]}));
        assert!(!children.refresh_due());
        children.update(&mut json!({"sessions":[{"id":"a"}]}));
        assert_eq!(children.groups["a"], json!({"count":2,"running":["b"]}));
        assert_eq!(children.groups["c"]["count"], 1);
        children.update(&mut json!({"children":{}}));
        assert_eq!(children.groups, json!({}));
        assert!(children.legacy_refresh.is_none());
    }
}
