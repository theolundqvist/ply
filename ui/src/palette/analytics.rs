use super::*;
use charts::{Chart, Sample, amount, small};
use quota::{GOLD, bold, card, row, rule, space, stamp};
use std::{cell::Cell, rc::Rc};

const CONTEXT: &[(&str, u32)] = &[
    ("System", 0x8c86cf),
    ("User", 0x6da6e3),
    ("Assistant", 0x64bc93),
    ("Calls", 0xe7b867),
    ("Outputs", 0xd67a61),
    ("Unknown", 0x71757c),
];
const USAGE: &[(&str, u32)] = &[
    ("Cached", 0x65b38b),
    ("Uncached", 0x669fe2),
    ("Output", 0xe4ac60),
    ("Unsplit", 0x81858c),
];

pub(super) enum State {
    Loading,
    Failed(String),
    Ready(Box<Timeline>),
}
pub(super) struct Timeline {
    context: Chart,
    usage: [Chart; 2],
    dollars: bool,
    episodes: Vec<(i64, String, String)>,
    selected: usize,
    gaps: String,
    summary: String,
}
fn cost(v: &Value) -> String {
    v.as_f64()
        .map_or_else(|| "—".into(), |n| format!("${n:.4}"))
}
fn tokens(v: &Value) -> String {
    v.as_f64().map_or_else(|| "—".into(), |n| amount(n, false))
}
fn outcome(e: &Value) -> String {
    let mut result = format!("{} → {}", tokens(&e["before"]), tokens(&e["after"]));
    if let (Some(b), Some(a)) = (
        e["before"].as_f64().filter(|n| *n > 0.),
        e["after"].as_f64(),
    ) {
        result.push_str(&format!(" ({:+.1}%)", (a - b) * 100. / b));
    }
    result
}
fn time(p: &Value) -> i64 {
    p["time"].as_i64().unwrap_or_default()
}
fn append(note: &mut String, text: &str) {
    if !note.is_empty() {
        note.push_str(" · ");
    }
    note.push_str(text);
}
impl Timeline {
    fn parse(data: Value) -> Self {
        let points = rows(&data["points"]);
        let mut context = Vec::with_capacity(points.len());
        let mut tokens_plot = Vec::with_capacity(points.len());
        let mut costs = Vec::with_capacity(points.len());
        let mut sum = 0.;
        let mut priced = 0;
        let mut context_index = Vec::with_capacity(points.len());
        for p in points {
            let time = time(p);
            let c = &p["context"];
            context_index.push(if c.is_object() {
                let index = context.len();
                context.push(Sample {
                    time,
                    parts: ["system", "user", "assistant", "calls", "outputs", "unknown"]
                        .map(|key| c[key].as_f64().unwrap_or_default()),
                    ..Default::default()
                });
                Some(index)
            } else {
                None
            });
            let input = p["input"].as_f64();
            let cached = p["cached"].as_f64();
            let output = p["output"].as_f64();
            let total = p["usd"].as_f64();
            let mut note = format!("{} · {}", s(&p["model"]), cost(&p["usd"]));
            if s(&p["kind"]) != "inference" {
                append(&mut note, s(&p["kind"]));
            }
            if let Some((i, cached)) = input.zip(cached).filter(|(i, _)| *i > 0.) {
                append(&mut note, &format!("{:.1}% cached", 100. * cached / i));
            }
            if p["written"].as_u64().unwrap_or_default() > 0 {
                append(&mut note, &format!("{} written", tokens(&p["written"])));
            }
            let mut parts = [0.; 6];
            if let Some((i, c)) = input.zip(cached) {
                parts[0] = c;
                parts[1] = (i - c).max(0.);
            } else {
                parts[3] = input.unwrap_or_default();
            }
            parts[2] = output.unwrap_or_default();
            tokens_plot.push(Sample {
                time,
                parts,
                note: note.clone(),
                missing: input.is_none() || cached.is_none() || output.is_none(),
                marker: false,
            });
            let mut parts = [0.; 6];
            if let Some(n) = total {
                sum += n;
                priced += 1;
                if let (Some(c), Some(u), Some(o)) = (
                    p["cached_usd"].as_f64(),
                    p["uncached_usd"].as_f64(),
                    p["output_usd"].as_f64(),
                ) {
                    parts[0] = c;
                    parts[1] = u;
                    parts[2] = o;
                } else {
                    parts[3] = n;
                }
            }
            costs.push(Sample {
                time,
                parts,
                note,
                missing: total.is_none(),
                marker: false,
            });
        }
        let index = |p: &Value| {
            p.as_u64()
                .and_then(|i| context_index.get(i as usize).copied().flatten())
        };
        for tool in rows(&data["tools"]) {
            let mut op = format!("context {}", s(&tool["op"]));
            if let Some(n) = tool["count"].as_u64() {
                op.push_str(&format!(" ×{n}"));
            }
            if let Some(i) = index(&tool["point"]) {
                append(&mut context[i].note, &op);
            } else {
                context.push(Sample {
                    time: time(tool),
                    note: op,
                    missing: true,
                    ..Default::default()
                });
            }
        }
        let mut episodes = Vec::new();
        for e in rows(&data["compactions"]) {
            let after = e["after_point"]
                .as_u64()
                .and_then(|i| points.get(i as usize));
            let kind = s(&e["kind"]);
            let n = e["calls"].as_u64().unwrap_or_default();
            let detail = format!(
                "{} · {} requests · Turn {} · Next {}",
                outcome(e),
                n,
                cost(&e["usd"]),
                after.map_or_else(|| "—".to_owned(), |p| cost(&p["usd"]))
            );
            let mut note = format!("{kind} · {detail}");
            if let Some(first) = e["point"].as_u64() {
                let last = e["after_point"].as_u64().unwrap_or(points.len() as u64);
                for tool in rows(&data["tools"]).iter().filter(|tool| {
                    tool["point"]
                        .as_u64()
                        .is_some_and(|p| (first..last).contains(&p))
                        && matches!(s(&tool["op"]), "drop" | "restore" | "replace")
                }) {
                    append(&mut note, s(&tool["op"]));
                    if let Some(n) = tool["count"].as_u64() {
                        note.push_str(&format!(" ×{n}"));
                    }
                }
            }
            let mut t = time(e);
            if let Some(i) = index(&e["after_point"]).or_else(|| index(&e["point"])) {
                let p = &mut context[i];
                t = p.time;
                p.marker = true;
                append(&mut p.note, &note);
            } else {
                context.push(Sample {
                    time: t,
                    note,
                    marker: true,
                    missing: true,
                    ..Default::default()
                });
            }
            episodes.push((
                t,
                format!("{}   {}", stamp(time(e), "%d %b %H:%M:%S"), kind),
                detail,
            ));
        }
        let times = context.iter().chain(&tokens_plot).map(|p| p.time);
        let start = times.clone().min().unwrap_or(0);
        let end = times.max().unwrap_or(start);
        let spend = if priced == 0 {
            "—".to_owned()
        } else {
            format!("{}${sum:.2}", if priced < points.len() { "≥" } else { "" })
        };
        Self {
            context: Chart::new(context, CONTEXT, false, false, false).domain(start, end),
            usage: [
                Chart::new(tokens_plot, USAGE, false, true, false).domain(start, end),
                Chart::new(costs, USAGE, true, true, false).domain(start, end),
            ],
            dollars: false,
            selected: episodes.len().saturating_sub(1),
            summary: format!(
                "{} records   ·   {} context operations   ·   {} API equivalent",
                points.len(),
                rows(&data["tools"]).len(),
                spend
            ),
            episodes,
            gaps: rows(&data["gaps"])
                .iter()
                .map(s)
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
}
impl Preview {
    pub(super) fn load_analytics(&mut self, cx: &mut Context<Self>) {
        let p = &self.panes[&self.tabs[self.current].focus];
        let q = json!({"op":"analytics","args":[p.agent]});
        let menu = self.panel.as_mut().unwrap();
        let id = menu.input.entity_id();
        menu.analytics = Some(State::Loading);
        menu.search = Some(cx.spawn(async move |view, cx| {
            let data = remote::metadata(q).await;
            let _ = view.update(cx, |v, cx| {
                if let Some(menu) = &mut v.panel
                    && menu.input.entity_id() == id
                {
                    menu.analytics = Some(match data {
                        Ok(data) => State::Ready(Box::new(Timeline::parse(data))),
                        Err(e) => State::Failed(e),
                    });
                    cx.notify();
                }
            });
        }));
    }
    pub(super) fn analytics_key(&mut self, key: &str, cmd: bool, cx: &mut Context<Self>) -> bool {
        if cmd && key == "r" {
            self.load_analytics(cx);
            return true;
        }
        if let Some(State::Ready(t)) = self.panel.as_mut().and_then(|m| m.analytics.as_mut()) {
            match key {
                "left" | "up" => t.selected = t.selected.saturating_sub(1),
                "right" | "down" => {
                    t.selected = (t.selected + 1).min(t.episodes.len().saturating_sub(1))
                }
                "tab" | "space" => t.dollars = !t.dollars,
                _ => return true,
            }
            cx.notify();
        }
        true
    }
    pub(super) fn analytics_panel(&self, menu: &Palette, w: &Window, cx: &Context<Self>) -> Div {
        let scale = self.settings.scale();
        let width = (f32::from(w.viewport_size().width) / scale - 24.).min(1090.);
        let pad = 18.;
        let inner = (width - 2. * pad - 2. / scale).max(420.);
        let height = f32::from(w.viewport_size().height) / scale - 28.;
        let button = |name: &'static str, key: &'static str, active: bool| {
            small(name, if active { ACCENT } else { FG })
                .id(name)
                .cursor_pointer()
                .px(unit(9.))
                .py(unit(4.))
                .rounded(unit(5.))
                .bg(rgb(if active { 0x303b32 } else { 0x313131 }))
                .hover(|d| d.bg(rgb(RULE)))
                .on_click(cx.listener(move |v, _, w, cx| {
                    if key == "escape" {
                        v.panel = None;
                        v.refocus(w, cx);
                    } else {
                        v.analytics_key(key, key == "r", cx);
                    }
                    cx.notify();
                }))
        };
        let mut head = row()
            .h(unit(50.))
            .gap(unit(10.))
            .child(bold("Session analytics").text_size(unit(18.)))
            .child(space());
        if let Some(State::Ready(t)) = menu.analytics.as_ref()
            && inner > 790.
        {
            head = head.child(small(t.summary.clone(), DIM));
        }
        let mut body = div()
            .flex()
            .flex_col()
            .w(unit(inner))
            .gap(unit(7.))
            .pb(unit(14.))
            .child(
                head.child(button("Refresh", "r", false))
                    .child(button("Esc", "escape", false)),
            )
            .child(rule());
        match menu.analytics.as_ref() {
            Some(State::Failed(e)) => {
                body = body.child(div().child(e.clone()).text_color(rgb(GOLD)))
            }
            Some(State::Ready(t)) => {
                let selected = t.episodes.get(t.selected);
                let focus = selected.map(|e| e.0);
                let h = ((height - 334.) / 2.).clamp(88., 217.);
                let cursor = Rc::new(Cell::new(None));
                if inner <= 790. {
                    body = body.child(small(t.summary.clone(), DIM));
                }
                body = body
                    .child(
                        row()
                            .gap(unit(11.))
                            .flex_wrap()
                            .child(bold("Context window"))
                            .child(t.context.legend()),
                    )
                    .child(t.context.linked(inner, h, focus, cursor.clone()))
                    .child(small(
                        "Estimated composition  ·  White: context command  ·  Gold: compaction",
                        DIM,
                    ))
                    .child(rule());
                let usage = &t.usage[t.dollars as usize];
                body = body
                    .child(
                        row()
                            .gap(unit(9.))
                            .flex_wrap()
                            .child(bold("Per request"))
                            .child(usage.legend())
                            .child(space())
                            .child(button(
                                "Tokens",
                                if t.dollars { "tab" } else { "" },
                                !t.dollars,
                            ))
                            .child(button("USD", if t.dollars { "" } else { "tab" }, t.dollars)),
                    )
                    .child(usage.linked(inner, h, focus, cursor))
                    .child(rule());
                if let Some((_, title, detail)) = selected {
                    body = body
                        .child(
                            row()
                                .gap(unit(10.))
                                .flex_wrap()
                                .child(bold(format!(
                                    "Compaction {} of {}",
                                    t.selected + 1,
                                    t.episodes.len()
                                )))
                                .child(small(title.clone(), GOLD))
                                .child(space())
                                .child(button("← Previous", "left", false))
                                .child(button("Next →", "right", false)),
                        )
                        .child(div().text_size(unit(14.)).child(detail.clone()));
                } else {
                    body = body.child(small("No recorded compactions", DIM));
                }
                if !t.gaps.is_empty() {
                    body = body.child(
                        div()
                            .text_size(unit(12.))
                            .line_height(unit(16.))
                            .text_color(rgb(GOLD))
                            .child(t.gaps.clone()),
                    );
                }
            }
            _ => body = body.child(small("Reading session history…", DIM)),
        }
        card(width, pad).child(
            div()
                .id("session-analytics")
                .max_h(unit(height))
                .overflow_scroll()
                .child(body),
        )
    }
}
