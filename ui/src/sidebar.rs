//! Optional history rail. Both layouts use the same tabs, pane tree and workspace.
use super::*;

pub(super) const WIDTH: std::ops::RangeInclusive<f32> = 140.0..=480.;

// Keep a usable chat column on small windows without overwriting the saved width.
fn width(saved: u16, scale: f32, viewport: f32) -> f32 {
    (f32::from(saved).clamp(*WIDTH.start(), *WIDTH.end()) * scale).min((viewport - 280.).max(0.))
}

fn row_hover(row: Stateful<Div>, drop_target: bool, accent: u32) -> Stateful<Div> {
    let (background, text) = if drop_target {
        (0x2a2a2a, accent)
    } else {
        (rail::HOVER, FG)
    };
    row.hover(|d| d.bg(rgb(background)).text_color(rgb(text)))
}

impl Preview {
    pub(super) fn sidebar_width(&self, window: &Window) -> f32 {
        width(
            self.settings.sidebar,
            self.settings.scale(),
            window.viewport_size().width.into(),
        )
    }
    pub(super) fn sidebar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let accent = Theme::current(cx).accent();
        let row = unit(ROW + 9.);
        let mut list = div()
            .id("tabs")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(unit(6.))
            .overflow_y_scroll()
            .track_scroll(&self.sidebar);
        let current = self.tabs[self.current].project_path();
        let visible = self.visible_tabs();
        let mut entries = self.sidebar_entries();
        // Keep the text editor mounted even if a live status change hides its tab.
        if self.rename.is_some() && !visible.contains(&self.current) {
            entries.insert(0, rail::Entry::Tab(self.current));
        }
        let mixed = visible
            .iter()
            .any(|&i| self.tabs[i].project_path() != current);
        let now = rail::now();
        for (n, item) in self.sidebar_rows(entries).into_iter().enumerate() {
            let entry = match item {
                rail::Row::Day(label) => {
                    list = list.child(
                        div()
                            .flex_none()
                            .px(unit(10.))
                            .pt(unit(12.))
                            .pb(unit(4.))
                            .text_size(unit(12.))
                            .text_color(rgb(rail::FAINT))
                            .child(label),
                    );
                    continue;
                }
                rail::Row::Entry(entry) => entry,
            };
            let (tab, title, indicator, updated, id) = match &entry {
                rail::Entry::Tab(i) => {
                    let t = &self.tabs[*i];
                    let title = self.tab_label(t);
                    let id = ElementId::from(("tab", *i));
                    (
                        Some(t),
                        title,
                        self.tab_indicator(t),
                        self.tab_updated(t),
                        id,
                    )
                }
                rail::Entry::Session(agent) => {
                    let Some(r) = self.session_row(agent) else {
                        continue;
                    };
                    let title = SharedString::from(
                        self.settings.chat_title(live::s(&r["title"])).into_owned(),
                    );
                    let updated = r["updated"].as_i64().unwrap_or(0);
                    let id = ElementId::Name(format!("session-{agent}").into());
                    (None, title, self.session_indicator(r), updated, id)
                }
            };
            let index = match entry {
                rail::Entry::Tab(i) => Some(i),
                rail::Entry::Session(_) => None,
            };
            let active = index == Some(self.current);
            if active && let Some(input) = &self.rename {
                list = list.child(
                    div()
                        .flex_none()
                        .h(row)
                        .flex()
                        .items_center()
                        .px(unit(10.))
                        .text_color(rgb(FG))
                        .child(input.clone()),
                );
                continue;
            }
            let item = div()
                .id(id)
                .flex_none()
                .h(row)
                .flex()
                .items_center()
                .gap(unit(10.))
                .px(unit(10.))
                .rounded(unit(8.))
                .cursor_pointer()
                .when(active || indicator.unread, |d| d.text_color(rgb(FG)))
                .when(active, |d| d.bg(rgb(rail::SELECTED)))
                .when(!active, |d| {
                    row_hover(d, tab.is_some() && self.moving.is_some(), accent)
                })
                .child(rail::marker(indicator, ("ring", n)))
                .when_some(tab.filter(|t| mixed && t.project), |d, t| {
                    d.child(self.settings.project_tile(&t.cwd, 16.))
                })
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_size(unit(12.))
                        .text_color(rgb(rail::FAINT))
                        .child(rail::age(updated, now)),
                );
            let item = match (index, tab) {
                (Some(i), Some(t)) => item
                    .when(!active, |d| {
                        d.on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, w, cx| {
                                if this.moving.is_some() {
                                    this.move_to_tab(i, cx);
                                    this.refocus(w, cx);
                                    cx.stop_propagation();
                                }
                            }),
                        )
                    })
                    .on_drag(
                        drag::TabDrag {
                            pane: t.focus,
                            title,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                        d.bg(rgb(0x2a2a2a)).text_color(rgb(accent))
                    })
                    .on_drop(cx.listener(move |this, drag: &drag::TabDrag, _, cx| {
                        this.drop_tab(drag, i, cx);
                    })),
                _ => item,
            };
            list = list.child(
                item.on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                    this.apply_name(cx);
                    this.open_entry(&entry, w, cx);
                    if e.click_count() >= 2 {
                        this.rename(cx);
                    }
                    this.refocus(w, cx);
                })),
            );
        }
        // The empty space after the last tab is also a drop target.
        list = list.child(
            div()
                .flex_1()
                .min_h(row)
                .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                    d.border_t_2().border_color(rgb(accent))
                })
                .on_drop(cx.listener(|this, drag: &drag::TabDrag, _, cx| {
                    if let Some(&target) = this.visible_tabs().last() {
                        this.drop_tab(drag, target, cx);
                    }
                })),
        );
        let mut tools = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(unit(14.))
            .py(unit(8.))
            .gap(unit(4.))
            .text_size(unit(12.))
            .text_color(rgb(0x9b9b9b))
            .when_some(self.leader.as_ref(), |d, k| {
                d.child(k.display(shortcuts::OS).to_string())
            });
        if let Some(filter) = &self.filter {
            let label = filter.name.as_deref().unwrap_or(&filter.source);
            let outside = !visible.contains(&self.current);
            tools = tools.child(
                div()
                    .flex()
                    .gap(unit(8.))
                    .child(
                        div()
                            .id("active-filter")
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .text_color(rgb(accent))
                            .truncate()
                            .child(format!(
                                "{} · {}{}",
                                label,
                                visible.len(),
                                if outside { " · current outside" } else { "" }
                            ))
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.show(Page::FilterTabs, cx);
                                v.refocus(w, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("clear-filter")
                            .cursor_pointer()
                            .child("×")
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.filter = None;
                                v.reveal_tab(v.current);
                                v.refocus(w, cx);
                            })),
                    ),
            );
        }
        let tools = self.workspace_status(tools, cx);
        let top = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            50.
        } else {
            10.
        };
        div()
            .absolute()
            .left_0()
            .top_0()
            .h_full()
            .w(px(self.sidebar_width(window)))
            .flex()
            .flex_col()
            .bg(rgb(rail::SURFACE))
            .border_r_1()
            .border_color(rgb(0x2a2a2a))
            .text_size(unit(13.))
            .text_color(rgb(0x9b9b9b))
            .child(window_grip().flex_none().h(px(top)))
            .child(list)
            .child(tools)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right(px(-3.))
                    .w(px(6.))
                    .h_full()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_drag = true;
                            cx.stop_propagation();
                        }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{row_hover, width};
    use gpui::{InteractiveElement, div};

    #[test]
    fn inactive_tab_can_highlight_a_pane_drag() {
        // GPUI panics if a drag target registers a second hover style.
        for drop_target in [false, true] {
            let _row = row_hover(div().id(("tab", 1usize)), drop_target, 0x4488ff);
        }
    }

    #[test]
    fn resizing_respects_scale_limits_and_chat_space() {
        assert_eq!(width(200, 1.5, 1200.), 300.);
        assert_eq!(width(480, 2., 580.), 300.);
        assert_eq!(width(0, 1., 1400.), 140.);
        assert_eq!(width(600, 1., 1400.), 480.);
    }
}
