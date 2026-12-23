use super::*;

const HEIGHT: f32 = 18.;

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Collapsed {
    subagents: bool,
    tools: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Group {
    Subagents,
    Tools,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Self::Subagents => "Subagents",
            Self::Tools => "Background tools",
        }
    }

    pub fn folded(self, state: Collapsed) -> bool {
        match self {
            Self::Subagents => state.subagents,
            Self::Tools => state.tools,
        }
    }

    pub fn set(self, state: &mut Collapsed, folded: bool) {
        match self {
            Self::Subagents => state.subagents = folded,
            Self::Tools => state.tools = folded,
        }
    }
}

#[derive(Default)]
pub(super) struct Live {
    subagents: Vec<Task>,
    tools: Vec<Task>,
    offsets: [usize; 2],
    pub waiting: Option<String>,
    // Partial polls can return a session row without its activity.
    pub requested: bool,
}

struct Task {
    agent: Option<SharedString>,
    name: SharedString,
    task: SharedString,
    started: u64,
}

impl Live {
    pub fn update(&mut self, enabled: bool, data: &Value) {
        if !enabled {
            *self = Self::default();
            return;
        }
        if !self.requested {
            return;
        }
        let tasks = |group: &str| {
            live::rows(&data[group])
                .iter()
                .map(|r| Task {
                    agent: r["id"].as_str().map(|id| id.to_owned().into()),
                    name: live::s(&r["name"]).to_owned().into(),
                    task: live::s(&r["task"])
                        .trim()
                        .replace(['\r', '\n', '\t'], " ")
                        .into(),
                    started: r["started"].as_u64().unwrap(),
                })
                .collect()
        };
        let waiting = match live::rows(&data["waiting_for"]) {
            [] => None,
            [one] => Some(format!("Waiting for {}", live::s(one))),
            [a, b] if a != b => Some(format!("Waiting for {} and {}", live::s(a), live::s(b))),
            names => Some(format!("Waiting for {} subagents", names.len())),
        };
        self.subagents = tasks("subagents");
        self.tools = tasks("tools");
        self.waiting = waiting;
        for (offset, len) in self
            .offsets
            .iter_mut()
            .zip([self.subagents.len(), self.tools.len()])
        {
            if *offset >= len {
                *offset = 0;
            }
        }
    }
}

pub(super) fn elapsed(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!(
            "{}h {}m {}s",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        ),
    }
}

impl Task {
    fn row(&self, index: usize, now: u64, timed: bool, cx: &mut Context<Preview>) -> Stateful<Div> {
        let accent = crate::Theme::current(cx).accent();
        let ink = if self.agent.is_some() { 0x64b5ff } else { DIM };
        let task = self.task.clone();
        div()
            .id(("pinned-task", index))
            .flex()
            .flex_1()
            .min_w_0()
            .h(unit(HEIGHT))
            .items_center()
            .gap(unit(6.))
            .child(spinner(10., ink))
            .child(
                div()
                    .w(unit(36.))
                    .flex_none()
                    .truncate()
                    .text_color(rgb(ink))
                    .child(self.name.clone()),
            )
            .child(div().flex_1().min_w_0().truncate().child(task.clone()))
            .when(timed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(rgb(DIM))
                        .child(elapsed(now.saturating_sub(self.started) / 1000)),
                )
            })
            .tooltip(move |_, cx| cx.new(|_| quota::Tip(task.clone())).into())
            .when_some(self.agent.clone(), |d, agent| {
                d.cursor_pointer()
                    .hover(|d| d.text_color(rgb(accent)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.open(&agent, window, cx);
                    }))
            })
    }
}

impl Pane {
    pub(super) fn pinned(
        &self,
        id: usize,
        inset: f32,
        width: f32,
        height: f32,
        cx: &mut Context<Preview>,
    ) -> Option<Div> {
        let tasks = &self.live;
        let total = tasks.subagents.len() + tasks.tools.len();
        if total == 0 {
            return None;
        }
        let now = jiff::Timestamp::now().as_millisecond() as u64;
        let mut panel = div()
            .mx(px(inset))
            .flex_none()
            .text_size(unit(12.))
            .line_height(unit(HEIGHT))
            .text_color(rgb(FG));
        let groups = [
            (Group::Subagents, &tasks.subagents),
            (Group::Tools, &tasks.tools),
        ];
        let open = groups
            .iter()
            .filter(|(group, rows)| !rows.is_empty() && !group.folded(self.collapsed_activity))
            .count();
        for (group, rows) in groups {
            if rows.is_empty() {
                continue;
            }
            let label = group.label();
            let folded = group.folded(self.collapsed_activity);
            let single = total == 1 && !folded;
            let shared = rows.len() > 1
                && rows
                    .iter()
                    .all(|task| task.started.abs_diff(rows[0].started) < 1000);
            let mut toggle = div()
                .id((label, id))
                .flex()
                .h(unit(HEIGHT))
                .items_center()
                .cursor_pointer()
                .text_color(rgb(DIM))
                .hover(|d| d.text_color(rgb(FG)))
                .child(
                    div()
                        .flex_none()
                        .w(unit(14.))
                        .child(if folded { "▸" } else { "▾" }),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    let pane = view.panes.get_mut(&id).unwrap();
                    group.set(&mut pane.collapsed_activity, !folded);
                    pane.live.offsets[group as usize] = 0;
                    view.save_workspace(cx);
                    cx.notify();
                }));
            if single {
                toggle = toggle.child(rows[0].row(0, now, true, cx).text_color(rgb(FG)));
            } else {
                let mut heading = format!("{label} · {} running", rows.len());
                if shared {
                    heading.push_str(" · ");
                    heading.push_str(&elapsed(now.saturating_sub(rows[0].started) / 1000));
                }
                toggle = toggle.child(div().truncate().child(heading));
            }
            panel = panel.child(toggle);
            if !folded && !single {
                let cell_width = if shared { 228. } else { 270. };
                let columns =
                    (((width - 14.) / cell_width).floor().clamp(1., 3.) as usize).min(rows.len());
                let limit =
                    columns * (height * 0.24 / open as f32 / HEIGHT).floor().clamp(1., 3.) as usize;
                let start = tasks.offsets[group as usize] / limit * limit;
                let end = (start + limit).min(rows.len());
                let mut body = div()
                    .id(("pinned-rows", group as usize))
                    .h(unit(
                        HEIGHT * rows.len().min(limit).div_ceil(columns) as f32,
                    ))
                    .pl(unit(14.));
                for base in (start..end).step_by(columns) {
                    let line = div().flex().h(unit(HEIGHT)).w_full().children(
                        (base..(base + columns).min(end)).map(|i| {
                            div()
                                .flex()
                                .flex_none()
                                .w(relative(1. / columns as f32))
                                .min_w_0()
                                .when(i != base, |d| {
                                    d.border_l_1().border_color(rgb(RULE)).pl(unit(12.))
                                })
                                .when(i + 1 < base + columns, |d| d.pr(unit(12.)))
                                .child(rows[i].row(i, now, !shared, cx))
                        }),
                    );
                    body = body.child(line);
                }
                panel = panel.child(body);
                if rows.len() > limit {
                    let remaining = rows.len() - end;
                    let label = if remaining == 0 {
                        "Back to first".into()
                    } else {
                        format!("+{remaining} more")
                    };
                    panel = panel.child(
                        div()
                            .id(("more-tasks", group as usize))
                            .h(unit(HEIGHT))
                            .pl(unit(14.))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .hover(|d| d.text_color(rgb(FG)))
                            .child(label)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.panes.get_mut(&id).unwrap().live.offsets[group as usize] =
                                    if remaining == 0 { 0 } else { end };
                                cx.notify();
                            })),
                    );
                }
            }
        }
        Some(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::Live;
    use serde_json::json;

    #[test]
    fn switching_off_ignores_in_flight_work_and_reenabling_uses_fresh_data() {
        let mut live = Live {
            requested: true,
            ..Default::default()
        };
        let data = json!({"subagents":[{"id":"a","started":12}],"tools":[{"started":15}],"waiting_for":["A"]});
        live.update(true, &data);
        assert_eq!((live.subagents.len(), live.tools.len()), (1, 1));
        assert!(live.waiting.is_some());
        live.update(false, &data);
        assert!(live.subagents.is_empty() && live.tools.is_empty() && live.waiting.is_none());
        live.requested = true;
        live.update(true, &json!({"tools":[{"started":42}]}));
        assert!(live.subagents.is_empty() && live.tools.len() == 1 && live.tools[0].started == 42);
        live.requested = false;
        live.update(true, &serde_json::Value::Null);
        assert_eq!(live.tools.len(), 1);
    }
}
