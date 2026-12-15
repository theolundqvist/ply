use super::*;
use quota::{GOLD, SOFT, Tip, bold, card, label, mono, row, rule, space};

const PAPER: u32 = 0xf3f3f3;
const TEXT: u32 = 0xc3c3c3;

fn small(text: impl Into<SharedString>, ink: u32) -> Div {
    label(text, ink).text_size(unit(13.)).line_height(unit(18.))
}
fn heading(title: &'static str) -> Div {
    bold(title).text_size(unit(17.)).line_height(unit(23.))
}
fn col() -> Div {
    div().flex().flex_col().min_w_0()
}
fn inline() -> Div {
    div().flex().items_center().flex_none()
}
fn check(on: bool) -> Div {
    div()
        .size(unit(16.))
        .flex_none()
        .rounded(unit(4.))
        .when(!on, |d| {
            d.border_1().border_color(rgb(0x737373)).bg(rgb(0x1d1d1d))
        })
        .when(on, |d| {
            d.bg(rgb(ACCENT)).child(
                canvas(
                    |_, _, _| (),
                    |b, _, w, _| {
                        let scale = f32::from(b.size.width) / 16.;
                        let xy = |x: f32, y: f32| b.origin + point(px(x * scale), px(y * scale));
                        let mut p = PathBuilder::stroke(px(1.9 * scale));
                        p.move_to(xy(3.2, 8.));
                        p.line_to(xy(6.7, 11.3));
                        p.line_to(xy(12.8, 4.7));
                        w.paint_path(p.build().unwrap(), rgb(0x183a22));
                    },
                )
                .size_full(),
            )
        })
}
fn quiet(text: &'static str) -> Div {
    small(text, FG)
        .line_height(unit(25.))
        .px(unit(9.))
        .bg(rgb(0x323232))
        .rounded(unit(5.))
}
fn action<T: Into<SharedString>>(
    text: T,
    action: &'static str,
    enabled: bool,
    cx: &Context<Preview>,
) -> impl IntoElement + use<T> {
    label(text, if enabled { 0x142a19 } else { DIM })
        .id(action)
        .text_size(unit(14.))
        .font_weight(FontWeight::BOLD)
        .line_height(unit(34.))
        .px(unit(16.))
        .rounded(unit(6.))
        .text_center()
        .bg(rgb(if enabled { ACCENT } else { 0x353535 }))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(rgb(0xa6e9a9)))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.submit_import(action, cx);
                    cx.notify();
                }))
        })
}
fn number(n: usize) -> String {
    let mut text = n.to_string();
    for i in (1..text.len()).rev().skip(2).step_by(3) {
        text.insert(i, ',');
    }
    text
}
fn search(input: &Entity<TextInput>, cx: &App) -> Div {
    inline()
        .h(unit(33.))
        .px(unit(11.))
        .gap(unit(9.))
        .bg(rgb(0x191919))
        .border_1()
        .border_color(rgb(0x464646))
        .rounded(unit(6.))
        .child(
            canvas(
                |_, _, _| (),
                |b, _, w, _| {
                    let scale = f32::from(b.size.width) / 15.;
                    let mut path = PathBuilder::stroke(px(1.45 * scale));
                    let xy = |x: f32, y: f32| b.origin + point(px(x * scale), px(y * scale));
                    path.move_to(xy(11., 6.));
                    for i in 1..=24 {
                        let a = std::f32::consts::TAU * i as f32 / 24.;
                        path.line_to(xy(6. + 5. * a.cos(), 6. + 5. * a.sin()));
                    }
                    path.move_to(xy(9.5, 9.5));
                    path.line_to(xy(14., 14.));
                    w.paint_path(path.build().unwrap(), rgb(DIM));
                },
            )
            .size(unit(15.))
            .flex_none(),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_size(unit(14.))
                .when(input.read(cx).value().is_empty(), |d| {
                    d.child(
                        label("Filter by title, project or model", DIM)
                            .absolute()
                            .left_0(),
                    )
                })
                .child(input.clone()),
        )
}
fn panes(count: usize) -> Div {
    let mut rects = Vec::new();
    grid(&(0..count).collect::<Vec<_>>()).arrange(
        Rect {
            min: [0., 0.],
            max: [63., 40.],
        },
        &mut rects,
        &mut Vec::new(),
    );
    div()
        .relative()
        .flex_none()
        .w(px(65.))
        .h(px(42.))
        .border_1()
        .border_color(rgb(0x73987a))
        .bg(rgb(0x73987a))
        .overflow_hidden()
        .rounded(unit(5.))
        .children(rects.into_iter().map(|(i, r)| {
            at(r)
                .bg(rgb(if i == 0 { 0x375341 } else { 0x2a382d }))
                .flex()
                .items_center()
                .justify_center()
                .when(count <= 6, |d| {
                    d.child(mono((i + 1).to_string(), ACCENT).text_size(px(11.)))
                })
        }))
}

impl Imports {
    fn progress(&self) -> &str {
        if !self.sending.is_empty() {
            "Sending continuations…"
        } else if !self.accepted.is_empty() {
            "Saving workspace…"
        } else if self.request == Some("move") {
            "Moving sessions…"
        } else if self.request == Some("history") {
            "Importing history…"
        } else if self.request == Some("scan")
            || self.status.scanning && self.status.progress.is_empty()
        {
            "Scanning…"
        } else if self.checked.is_none() {
            "Checking sources…"
        } else if self.status.progress.is_empty() {
            "Ready"
        } else {
            self.status.progress.as_str()
        }
    }
    fn header(&self, cx: &Context<Preview>) -> Div {
        let title = row()
            .h(unit(54.))
            .gap(unit(14.))
            .child(bold("Import").text_size(unit(19.)))
            .child(
                small(self.progress().to_owned(), DIM)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right(),
            )
            .child(
                quiet("Rescan  ⌘R")
                    .id("import-scan")
                    .when(self.editable(), |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(rgb(RULE)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.import_request("scan");
                                cx.notify();
                            }))
                    })
                    .when(!self.editable(), |d| d.text_color(rgb(DIM))),
            )
            .child(
                quiet("Esc")
                    .id("import-close")
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(RULE)))
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.panel = None;
                        v.refocus(w, cx);
                    })),
            );
        let mut tabs = row().h(unit(39.)).gap(unit(23.));
        for (live, name) in [(false, "History"), (true, "Live & recent")] {
            let active = live == self.live;
            tabs = tabs.child(
                label(name, if active { ACCENT } else { SOFT })
                    .id(name)
                    .line_height(unit(37.))
                    .cursor_pointer()
                    .when(active, |d| d.border_b_1().border_color(rgb(ACCENT)))
                    .hover(|d| d.text_color(rgb(ACCENT)))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.import_tab(live);
                        v.refocus(w, cx);
                    })),
            );
        }
        let sessions = small("Sessions  ⌘S", SOFT)
            .id("import-sessions")
            .cursor_pointer()
            .hover(|d| d.text_color(rgb(FG)))
            .on_click(cx.listener(|v, _, w, cx| {
                v.show(Page::Sessions, cx);
                v.refocus(w, cx);
            }));
        div()
            .child(title)
            .child(rule())
            .child(tabs.child(small("Tab", DIM)).child(space()).child(sessions))
            .child(rule())
    }
    fn errors(&self, cx: &Context<Preview>) -> Div {
        let errors = self.error.iter().chain(&self.status.errors);
        row()
            .h(unit(50.))
            .gap(unit(10.))
            .child(
                div()
                    .id("import-errors")
                    .flex_1()
                    .min_w_0()
                    .max_h(unit(42.))
                    .overflow_y_scroll()
                    .text_size(unit(13.))
                    .text_color(rgb(GOLD))
                    .children(errors.map(|message| div().child(message.clone()))),
            )
            .child(
                quiet(if self.error.is_some() || self.history {
                    "Retry  ⌘T"
                } else {
                    "Rescan  ⌘R"
                })
                .id("import-retry")
                .cursor_pointer()
                .hover(|d| d.bg(rgb(RULE)))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.retry_import();
                    cx.notify();
                })),
            )
    }
    fn history(&self, width: f32, height: f32, cx: &Context<Preview>) -> Div {
        let compact = width < 820.;
        let sources = &self.status.sources;
        let total = self.sources().count();
        let paseo = self.sources().find(|s| s.id == "paseo");
        let (overlap, imported) = if paseo.is_some() {
            self.sources()
                .fold((0, 0), |(n, m), s| (n + s.overlap, m + s.overlap_imported))
        } else {
            (0, 0)
        };
        let new = self.sources().map(Source::new_count).sum::<usize>() - (overlap - imported);
        let matched = self.sources().map(|s| s.matched).sum::<usize>() - imported;
        let max = sources
            .iter()
            .map(Source::new_count)
            .max()
            .unwrap_or_default()
            .max(1);
        let col_w = if compact { 67. } else { 96. };
        let right = |s| small(s, DIM).w(unit(col_w)).text_right();
        let all = total != 0 && total == sources.len();
        let header = row()
            .px(unit(12.))
            .h(unit(34.))
            .child(
                inline()
                    .id("import-all")
                    .gap(unit(14.))
                    .flex_1()
                    .min_w_0()
                    .when(self.editable(), |d| {
                        d.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                            v.imports.toggle_all();
                            cx.notify();
                        }))
                    })
                    .child(check(all))
                    .child(small("Source", DIM).w(unit(172.)))
                    .when(!compact, |d| d.child(small("Includes", DIM))),
            )
            .child(right("Found"))
            .child(right("Matched"))
            .child(
                right(if compact { "New" } else { "New sessions" }).w(unit(if compact {
                    60.
                } else {
                    308.
                })),
            );
        let mut list = div()
            .id("import-sources")
            .track_scroll(&self.source_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if sources.is_empty() {
            list = list.child(
                label(
                    if self.busy() || self.request.is_some() {
                        "Scanning sources…"
                    } else {
                        "No sources found. Rescan to check again."
                    },
                    DIM,
                )
                .py(unit(18.)),
            );
        }
        for (index, source) in sources.iter().enumerate() {
            let n = source.new_count();
            let count = |n, ink| {
                mono(number(n), ink)
                    .w(unit(col_w))
                    .text_right()
                    .text_size(unit(14.))
            };
            let meter = div()
                .w(unit(194.))
                .h(unit(5.))
                .rounded(unit(2.))
                .bg(rgb(0x393939))
                .child(
                    div()
                        .w(relative(n as f32 / max as f32))
                        .h_full()
                        .bg(rgb(ACCENT))
                        .rounded(unit(2.)),
                );
            let name = label(source.name.clone(), PAPER);
            let detail = label(source.detail.clone(), TEXT)
                .text_size(unit(if compact { 13. } else { 14. }))
                .truncate();
            let names = if compact {
                col().flex_1().child(name.truncate()).child(detail)
            } else {
                inline()
                    .flex_1()
                    .min_w_0()
                    .child(name.w(unit(172.)).truncate())
                    .child(detail.flex_1().min_w_0())
            };
            list = list
                .child(
                    row()
                        .id(("import-source", index))
                        .when(self.source_focus == Some(index), |d| d.bg(rgb(0x304536)))
                        .h(unit(54.))
                        .px(unit(12.))
                        .when(self.editable(), |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(rgb(0x2a2a2a)))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.imports.source_focus = Some(index);
                                    v.imports.toggle(index);
                                    cx.notify();
                                }))
                        })
                        .child(check(!self.excluded.contains(&source.id)).mr(unit(14.)))
                        .child(names)
                        .child(count(source.found, FG))
                        .child(count(source.matched, SOFT))
                        .when(!compact, |d| {
                            d.child(
                                inline()
                                    .w(unit(240.))
                                    .justify_end()
                                    .when(n > 0, |d| d.child(meter)),
                            )
                        })
                        .child(
                            count(n, if n > 0 { ACCENT } else { DIM }).w(unit(if compact {
                                60.
                            } else {
                                68.
                            })),
                        ),
                )
                .child(rule().bg(rgb(0x303030)));
        }
        if let Some(paseo) = paseo {
            let mut note = String::new();
            if overlap > 0 {
                note = format!(
                    "{} shared with other selected sources, counted once. ",
                    number(overlap)
                );
            }
            if paseo.missing > 0 {
                note.push_str(&format!(
                    "{} without a local transcript.",
                    number(paseo.missing)
                ));
            }
            if !note.is_empty() {
                list = list.child(
                    row()
                        .min_h(unit(46.))
                        .gap(unit(10.))
                        .px(unit(12.))
                        .child(small("Paseo", FG).font_weight(FontWeight::SEMIBOLD))
                        .child(small(note, TEXT).flex_1()),
                );
            }
        }
        let summary = format!(
            "{} new session{}",
            number(new),
            if new == 1 { "" } else { "s" }
        );
        let counts = format!("{} already imported", number(matched));
        let selection = format!("{total} of {} sources", sources.len());
        let footer = row()
            .h(unit(72.))
            .gap(unit(13.))
            .child(if compact {
                col()
                    .flex_1()
                    .child(bold(summary))
                    .child(small(selection, DIM))
            } else {
                inline()
                    .gap(unit(13.))
                    .flex_1()
                    .child(bold(summary).text_size(unit(16.)))
                    .child(label("·", DIM))
                    .child(label(counts, DIM).text_size(unit(14.)))
                    .when(!all, |d| d.child(small(selection, DIM)))
            })
            .child(action(
                "Import history  ⌘↵",
                "history",
                self.editable() && total > 0,
                cx,
            ));
        col().h(unit(height)).w_full()
            .child(col().h(unit(if compact { 93. } else { 83. })).flex_none().justify_center().gap(unit(4.))
                .child(heading("Import session history"))
                .child(div().text_color(rgb(TEXT)).text_size(unit(14.)).child(
                    "↑↓ Navigate    ↵ Toggle source    ⌘A All / none    ·    History leaves running sessions alone.")))
            .child(header).child(rule()).child(list).child(rule()).child(footer)
    }
    fn session_row(
        &self,
        pos: usize,
        compact: bool,
        now: i64,
        cx: &Context<Preview>,
    ) -> impl IntoElement + use<> {
        let index = self.visible[pos];
        let s = &self.status.sessions[index];
        let selected = self.selected.contains(&s.id);
        let project = s
            .cwd
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default();
        let mut text = col().flex_1().overflow_hidden().child(
            inline()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .gap(unit(8.))
                .child(
                    label(s.title.clone(), PAPER)
                        .flex_shrink(1.)
                        .min_w_0()
                        .truncate(),
                )
                .when(s.subagents > 0, |d| {
                    let suffix = if s.subagents == 1 { "" } else { "s" };
                    d.child(small(format!("+{} subagent{suffix}", s.subagents), SOFT))
                }),
        );
        if let Some(reason) = &s.blocked {
            text = text.child(small(reason.clone(), GOLD).w_full().truncate());
        } else if compact {
            text = text.child(
                small(
                    format!("{project}   ·   {}   ·   {}", s.source, s.model),
                    SOFT,
                )
                .w_full()
                .truncate(),
            );
        }
        let tip = s.blocked.clone().unwrap_or_else(|| {
            format!("{}  ·  {}  ·  {}  ·  {}", s.title, s.cwd, s.source, s.model)
        });
        let activity = if s.running {
            inline()
                .gap(unit(7.))
                .child(div().size(unit(7.)).bg(rgb(ACCENT)).rounded_full())
                .child(small("Running", ACCENT))
        } else {
            inline().child(mono(palette::age(now - s.updated), TEXT))
        };
        let steps = mono(number(s.steps), ACCENT)
            .id(("import-steps", index))
            .w(unit(62.))
            .text_right()
            .line_height(unit(30.))
            .rounded(unit(5.))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(RULE)).text_color(rgb(PAPER)))
            .tooltip(|_, cx| cx.new(|_| Tip("Preview conversation".into())).into())
            .on_click(cx.listener(move |v, _, _, cx| {
                cx.stop_propagation();
                v.preview_session(index, cx);
                cx.notify();
            }));
        div().h(unit(51.)).py(unit(1.)).child(
            row()
                .id(("import-session", index))
                .h(unit(49.))
                .px(unit(11.))
                .gap(unit(13.))
                .rounded(unit(6.))
                .when(selected, |d| d.bg(rgb(0x29342c)))
                .when(self.focus == Some(pos), |d| {
                    d.bg(rgb(if selected { 0x35473a } else { 0x343434 }))
                })
                .when(self.editable() && s.blocked.is_none(), |d| {
                    d.cursor_pointer()
                        .hover(move |d| d.bg(rgb(if selected { 0x35473a } else { 0x2c2c2c })))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.imports.focus = Some(pos);
                            v.imports.toggle(index);
                            cx.notify();
                        }))
                })
                .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone().into())).into())
                .child(if s.blocked.is_some() {
                    small("—", GOLD).w(unit(16.))
                } else {
                    check(selected)
                })
                .child(text)
                .when(!compact, |d| {
                    d.child(mono(project.to_owned(), TEXT).w(unit(105.)).truncate())
                        .child(
                            label(s.source.clone(), TEXT)
                                .text_size(unit(14.))
                                .w(unit(193.))
                                .truncate(),
                        )
                        .child(
                            label(s.model.clone(), TEXT)
                                .text_size(unit(14.))
                                .w(unit(150.))
                                .truncate(),
                        )
                })
                .child(steps)
                .child(inline().justify_end().w(unit(98.)).child(activity)),
        )
    }
    fn footer(&self, width: f32, cx: &Context<Preview>) -> Div {
        let n = self.selected.len();
        let mut running = 0;
        let mut children = 0;
        let mut paseo = false;
        for s in self.sessions() {
            running += s.running_agents.unwrap_or(usize::from(s.running));
            children += s.subagents;
            paseo |= s.paseo_handoff;
        }
        let destination = if n == 0 {
            inline().child(bold("Select sessions to move"))
        } else {
            inline()
                .gap(unit(4.))
                .children(
                    [("New tab", false), ("Current pane", true)].map(|(name, current)| {
                        let active = self.current_pane == current;
                        small(name, if active { ACCENT } else { FG })
                            .id(name)
                            .line_height(unit(24.))
                            .px(unit(9.))
                            .rounded(unit(5.))
                            .bg(rgb(if active { 0x304536 } else { 0x323232 }))
                            .when(self.can_switch(), |d| {
                                d.cursor_pointer().hover(|d| d.bg(rgb(0x424242))).on_click(
                                    cx.listener(move |v, _, _, cx| {
                                        v.imports.current_pane = current;
                                        cx.notify();
                                    }),
                                )
                            })
                    }),
                )
                .child(
                    small(
                        if cfg!(target_os = "macos") {
                            "⌘P"
                        } else {
                            "Ctrl+P"
                        },
                        DIM,
                    )
                    .ml(unit(5.)),
                )
        };
        let mut summary = if n == 0 {
            "↑↓ Navigate    ↵ Select    → Preview".to_owned()
        } else {
            format!("{n} pane{}", if n == 1 { "" } else { "s" })
        };
        if running > 0 {
            summary.push_str(&format!("  ·  {running} running"));
        }
        if children > 0 {
            let suffix = if children == 1 { "" } else { "s" };
            summary.push_str(&format!("  ·  {children} subagent{suffix}"));
        }
        let button = action(
            if n == 0 {
                "Move  ⌘↵".into()
            } else if width < 610. {
                format!("Move {n}  ⌘↵")
            } else {
                format!("Move {n} session{}  ⌘↵", if n == 1 { "" } else { "s" })
            },
            "move",
            self.editable() && n > 0,
            cx,
        );
        let summary = small(summary, TEXT)
            .id("import-summary")
            .w_full()
            .truncate()
            .when(paseo, |d| {
                d.tooltip(|_, cx| {
                    cx.new(|_| Tip("Moving archives the original sessions in Paseo.".into()))
                        .into()
                })
            });
        if width < 760. {
            return col()
                .h(unit(76.))
                .justify_center()
                .gap(unit(4.))
                .child(row().child(destination).child(space()).child(button))
                .child(summary);
        }
        row()
            .h(unit(76.))
            .gap(unit(17.))
            .when((2..=16).contains(&n), |d| d.child(panes(n)))
            .child(
                col()
                    .flex_1()
                    .gap(unit(5.))
                    .child(destination)
                    .child(summary),
            )
            .child(button)
    }
    fn live_list(
        &self,
        input: &Entity<TextInput>,
        width: f32,
        height: f32,
        cx: &mut Context<Preview>,
    ) -> Div {
        let compact = width < 890.;
        let running = self.status.sessions.iter().filter(|s| s.running).count();
        let matched = self.visible.len();
        let counts = if matched == self.status.sessions.len() {
            format!("{running} running  ·  {} recent", matched - running)
        } else {
            format!("{matched} results  ·  {} selected", self.selected.len())
        };
        let title = row()
            .h(unit(71.))
            .gap(unit(12.))
            .child(heading("Move sessions"))
            .when(width >= 640., |d| d.child(small(counts, DIM)))
            .when(width >= 840. && !self.selected.is_empty(), |d| {
                d.child(small("↑↓ Navigate   ↵ Select   → Preview", DIM))
            })
            .child(space())
            .child(search(input, cx).w(unit((width - 164.).min(308.))));
        let head = row()
            .px(unit(11.))
            .h(unit(33.))
            .gap(unit(13.))
            .child(div().flex_none().w(unit(16.)))
            .child(small("Session", DIM).flex_1())
            .when(!compact, |d| {
                d.child(small("Project", DIM).w(unit(105.)))
                    .child(small("Source", DIM).w(unit(193.)))
                    .child(small("Model", DIM).w(unit(150.)))
            })
            .child(small("Steps", DIM).w(unit(62.)).text_right())
            .child(small("Last active  ↓", DIM).w(unit(98.)).text_right());
        let mut list = div().flex_1().min_h_0().py(unit(5.));
        if matched == 0 {
            list = list.child(
                label(
                    if !input.read(cx).value().trim().is_empty() {
                        "No matching sessions"
                    } else if self.busy() || self.request.is_some() {
                        "Checking sessions…"
                    } else {
                        "No live or recent sessions found"
                    },
                    DIM,
                )
                .py(unit(18.)),
            );
        } else {
            let now = jiff::Timestamp::now().as_millisecond();
            list = list.child(
                uniform_list(
                    "import-list",
                    matched,
                    cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|pos| v.imports.session_row(pos, compact, now, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            );
        }
        col()
            .w_full()
            .h(unit(height))
            .child(title)
            .child(head)
            .child(rule())
            .child(list)
            .child(rule())
            .child(self.footer(width, cx))
    }
}

impl Preview {
    pub(crate) fn import_progress(&self, id: usize, cx: &Context<Self>) -> Div {
        let i = &self.imports;
        let body = col()
            .flex_1()
            .min_h_0()
            .p(unit(14.))
            .gap(unit(10.))
            .items_center()
            .justify_center()
            .text_center()
            .text_size(unit(14.))
            .line_height(unit(20.))
            .text_color(rgb(TEXT))
            .overflow_hidden();
        let pane = &self.panes[&id];
        let error = if i.status.busy || i.moving || i.request.is_some() {
            i.error.as_deref()
        } else {
            let session = i
                .status
                .sessions
                .iter()
                .find(|s| Some(&s.id) == pane.import_source.as_ref());
            i.error
                .as_deref()
                .or_else(|| session.and_then(|s| s.blocked.as_deref()))
                .or_else(|| {
                    i.status
                        .errors
                        .iter()
                        .find(|s| s.starts_with(pane.title.as_ref()))
                        .map(String::as_str)
                })
                .or_else(|| i.status.errors.first().map(String::as_str))
                .or(Some(
                    "The move didn’t finish. Retry to rescan this session.",
                ))
        };
        if let Some(error) = error {
            return body
                .child(bold("Import needs attention"))
                .child(
                    div()
                        .w_full()
                        .max_h(relative(0.5))
                        .overflow_hidden()
                        .text_color(rgb(GOLD))
                        .child(error.to_owned()),
                )
                .child(
                    quiet("Retry")
                        .id(("retry-import", id))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(RULE)))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.retry_pane(id);
                            cx.notify();
                        })),
                );
        }
        let spinner = div().size(unit(24.)).flex_none().with_animation(
            ("import-spinner", id),
            Animation::new(Duration::from_millis(950)).repeat(),
            |d, phase| {
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, w, _| {
                            let r = f32::from(bounds.size.width) / 2.;
                            let center = bounds.origin + point(px(r), px(r));
                            let mut arc = PathBuilder::stroke(px(r * 0.18));
                            let at = |j| {
                                let a = std::f32::consts::TAU * (phase + j as f32 / 32.);
                                center + point(px(r * 0.88 * a.cos()), px(r * 0.88 * a.sin()))
                            };
                            arc.move_to(at(0));
                            for j in 1..=24 {
                                arc.line_to(at(j));
                            }
                            w.paint_path(arc.build().unwrap(), rgb(ACCENT));
                        },
                    )
                    .size_full(),
                )
            },
        );
        body.child(spinner)
            .child(div().w_full().max_w(unit(540.)).child(if self.online {
                i.progress().to_owned()
            } else {
                "Reconnecting…".into()
            }))
    }
    fn read_session(&self, reading: &Reading, height: f32, cx: &mut Context<Self>) -> Div {
        let back = quiet("←  Back")
            .id("import-back")
            .cursor_pointer()
            .hover(|d| d.bg(rgb(RULE)))
            .on_click(cx.listener(|v, _, w, cx| {
                v.import_tab(true);
                v.refocus(w, cx);
            }));
        let mut head = row()
            .h(unit(55.))
            .gap(unit(14.))
            .child(back)
            .child(bold(reading.title.clone()).flex_1().min_w_0().truncate());
        let p = &reading.pane;
        if p.history.newer {
            head = head.child(
                quiet("Latest  End")
                    .id("import-latest")
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(RULE)))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.transcript_pane(PREVIEW).latest(PREVIEW, cx);
                        cx.notify();
                    })),
            );
        }
        if p.history.loading.is_some() {
            head = head.child(small("Loading…", DIM));
        } else if p.history.older || p.history.error.is_some() {
            head = head.child(
                quiet(if p.history.error.is_some() {
                    "Retry  ↵"
                } else {
                    "Load older  ↵"
                })
                .id("import-older")
                .cursor_pointer()
                .hover(|d| d.bg(rgb(RULE)))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.preview_page(cx);
                    cx.notify();
                })),
            );
        }
        let (font, line) = self.chat_type(cx);
        let output = div()
            .id("import-transcript")
            .flex_1()
            .min_h_0()
            .py(unit(8.))
            .overflow_hidden()
            .on_scroll(cx.listener(|v, event: &ScrollEvent, w, cx| {
                v.scroll_chat(PREVIEW, event, w, cx);
            }))
            .text_size(unit(font))
            .line_height(unit(line))
            .when(
                p.blocks.is_empty() && p.history.loading.is_none() && p.history.error.is_none(),
                |d| {
                    d.child(label(
                        if p.history.older {
                            "Load older steps to see more."
                        } else {
                            "No messages to preview."
                        },
                        DIM,
                    ))
                },
            );
        col()
            .h(unit(height))
            .w_full()
            .child(head)
            .child(rule())
            .when_some(p.history.error.as_ref(), |d, (error, _)| {
                d.child(
                    div()
                        .py(unit(8.))
                        .text_color(rgb(GOLD))
                        .child(error.clone()),
                )
            })
            .child(p.transcript(output, PREVIEW, cx))
    }
    pub(crate) fn import_panel(
        &self,
        menu: &palette::Palette,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.settings.scale();
        let viewport = w.viewport_size();
        let width = (f32::from(viewport.width) / scale - 24.).min(1072.);
        let height = (f32::from(viewport.height) / scale - 24. - 2. / scale).min(670.);
        let pad = if width < 540. { 12. } else { 22. };
        let inner = width - 2. * pad - 2. / scale;
        let i = &self.imports;
        let errors = i.error.is_some() || !i.status.errors.is_empty();
        let available = height - 93. - 2. / scale - if errors { 50. } else { 0. };
        let h = available.max(286.);
        let body = if let Some(reading) = &menu.reading {
            self.read_session(reading, h, cx)
        } else if i.live {
            i.live_list(&menu.input, inner.max(408.), h, cx)
        } else {
            i.history(inner.max(408.), h, cx)
        };
        let content = div()
            .w(unit(inner.max(408.)))
            .child(i.header(cx))
            .when(errors, |d| d.child(i.errors(cx)))
            .child(body);
        card(width, pad).child(
            div()
                .id("import-card")
                .max_h(unit(height))
                .overflow_scroll()
                .child(content),
        )
    }
}
