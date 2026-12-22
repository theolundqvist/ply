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
}

impl Desktop {
    pub(super) fn sidebar(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let accent = Theme::current(cx).accent();
        let sources = self.sidebar_sources(cx);
        let dual = sources.len() > 1;
        let row = unit(if dual { 44. } else { ROW + 9. });
        let focused = self.focused();
        let reveal = focused.update(cx, |v, _| v.history_index.reveal.take());
        let view = focused.read(cx);
        let mut list = div()
            .id("tabs")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(unit(6.))
            .overflow_y_scroll()
            .track_scroll(&view.sidebar);
        let current = view.tabs[view.current].project_path();
        let mixed = sources.iter().any(|source| {
            let host = source.host.read(cx);
            source
                .visible
                .iter()
                .any(|&i| host.tabs[i].project_path() != current)
        });
        let now = rail::now();
        for (n, item) in rail::merged(&sources).enumerate() {
            let (source, entry) = match item {
                rail::Row::Day(label) => {
                    list = list.child(
                        div()
                            .flex_none()
                            .px(unit(10.))
                            .pt(unit(12.))
                            .pb(unit(4.))
                            .text_size(unit(12.))
                            .text_color(rgb(rail::FAINT))
                            .child(label.clone()),
                    );
                    continue;
                }
                rail::Row::Entry(source, entry) => (source, entry.clone()),
            };
            let target = source.target;
            let foreground = self.active == target;
            let host = source.host.read(cx);
            let (tab, title, indicator, updated, id) = match &entry {
                rail::Entry::Tab(i) => {
                    if foreground && reveal == Some(*i) {
                        view.sidebar.scroll_to_item(n);
                    }
                    let t = &host.tabs[*i];
                    let title = host.tab_label(t);
                    let id = ElementId::from((target.label(), *i));
                    (
                        Some(t),
                        title,
                        host.tab_indicator(t),
                        host.tab_updated(t),
                        id,
                    )
                }
                rail::Entry::Session(agent) => {
                    let Some(r) = host.session_row(agent) else {
                        continue;
                    };
                    let title = SharedString::from(
                        host.settings.chat_title(live::s(&r["title"])).into_owned(),
                    );
                    let updated = r["updated"].as_i64().unwrap_or(0);
                    let id = ElementId::Name(format!("{}-session-{agent}", target.label()).into());
                    (None, title, host.session_indicator(r), updated, id)
                }
            };
            let anchor = tab.map(|tab| tab.focus);
            let active = foreground && entry == rail::Entry::Tab(host.current);
            if active && let Some(input) = &host.rename {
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
                    row_hover(
                        d,
                        foreground && tab.is_some() && host.moving.is_some(),
                        accent,
                    )
                })
                .child(rail::marker(indicator, ("ring", n)))
                .when_some(tab.filter(|t| mixed && t.project), |d, t| {
                    d.child(host.settings.project_tile(&t.cwd, 16.))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(title.clone()))
                        .when(dual, |d| {
                            d.line_height(unit(17.)).child(
                                div()
                                    .truncate()
                                    .text_size(unit(11.))
                                    .text_color(rgb(DIM))
                                    .child(format!(
                                        "{} · {}",
                                        target.label(),
                                        rail::age(updated, now)
                                    )),
                            )
                        }),
                )
                .when(!dual, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(unit(12.))
                            .text_color(rgb(rail::FAINT))
                            .child(rail::age(updated, now)),
                    )
                });
            let item = match anchor {
                Some(pane) => item
                    .when(foreground && !active, |d| {
                        d.on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, w, cx| {
                                if this.active == target {
                                    this.focused().update(cx, |v, cx| {
                                        if v.moving.is_some()
                                            && let Some(i) = v.tab_at_anchor(pane)
                                            && i != v.current
                                        {
                                            v.move_to_tab(i, cx);
                                            v.refocus(w, cx);
                                            cx.stop_propagation();
                                        }
                                    });
                                }
                            }),
                        )
                    })
                    .on_drag(
                        drag::TabDrag {
                            target,
                            pane,
                            title,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .drag_over::<drag::TabDrag>(move |d, drag, _, _| {
                        if drag.target == target {
                            d.bg(rgb(0x2a2a2a)).text_color(rgb(accent))
                        } else {
                            d
                        }
                    })
                    .on_drop(cx.listener(move |this, drag: &drag::TabDrag, _, cx| {
                        if drag.target == target {
                            this.sidebar_drop(drag, Some(pane), cx);
                        }
                    })),
                _ => item,
            };
            list = list.child(
                item.on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                    this.focused().update(cx, |v, cx| v.apply_name(cx));
                    this.focus(target, w, cx);
                    this.focused().update(cx, |v, cx| {
                        if v.target != target {
                            return;
                        }
                        if let Some(pane) = anchor {
                            let Some(i) = v.tab_at_anchor(pane) else {
                                return;
                            };
                            v.open_entry(&rail::Entry::Tab(i), w, cx);
                        } else {
                            v.open_entry(&entry, w, cx);
                        }
                        if e.click_count() >= 2 {
                            v.rename(cx);
                            v.refocus(w, cx);
                        }
                    });
                })),
            );
        }
        // Blank space moves a tab to the end of its own host's visible tabs.
        list = list.child(
            div()
                .flex_1()
                .min_h(row)
                .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                    d.border_t_2().border_color(rgb(accent))
                })
                .on_drop(cx.listener(|this, drag: &drag::TabDrag, _, cx| {
                    this.sidebar_drop(drag, None, cx);
                })),
        );
        focused.update(cx, |v, cx| v.sidebar_frame(list, window, cx))
    }

    fn sidebar_drop(&self, drag: &drag::TabDrag, anchor: Option<usize>, cx: &mut App) {
        if let Some((_, host)) = self.hosts().find(|(target, _)| *target == drag.target) {
            host.update(cx, |v, cx| {
                let index = match anchor {
                    Some(pane) => v.tab_at_anchor(pane),
                    None => v.visible_tabs().last().copied(),
                };
                if let Some(i) = index {
                    v.drop_tab(drag, i, cx);
                }
            });
        }
    }
}

impl Preview {
    // A daemon update can move or close a tab before its click/drop is delivered.
    fn tab_at_anchor(&self, pane: usize) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.tree.contains(pane))
    }

    fn sidebar_frame(&self, list: Stateful<Div>, window: &Window, cx: &mut Context<Self>) -> Div {
        let accent = Theme::current(cx).accent();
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
            let visible = self.visible_tabs();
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
