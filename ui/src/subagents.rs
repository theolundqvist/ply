use super::*;

impl Preview {
    pub(super) fn subagents(
        &self,
        agent: &str,
        key: (&'static str, usize),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let group = &self.children[agent];
        let count = group["count"].as_u64().filter(|n| *n > 0)?;
        let options = &self.extensions.subagents;
        let working = if options.show_working {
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
                .hover(|d| d.text_color(rgb(ACCENT)))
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
