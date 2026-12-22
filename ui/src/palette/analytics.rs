use super::*;
mod ranking;
use charts::{Brush, Chart, RESET, Sample, amount, small};
use quota::{GOLD, bold, card, row, rule, space, stamp};
use std::{cell::Cell, rc::Rc};

const REFRESH_MS: u64 = 30_000;

const CONTEXT: &[(&str, u32)] = &[
    ("System", 0x8c86cf),
    ("User", 0x6da6e3),
    ("Assistant", 0x64bc93),
    ("Calls", 0xe7b867),
    ("Outputs", 0xd67a61),
    ("Total only", 0x71757c),
];
const USAGE: &[(&str, u32)] = &[
    ("Cached", 0x65b38b),
    ("Uncached", 0x669fe2),
    ("Output", 0xe4ac60),
    ("Unsplit", 0x81858c),
    ("Private maintenance", 0xb798ed),
];

#[derive(Default)]
pub(super) struct Panel {
    state: State,
    request: Value,
    updated: Option<i64>,
    last_attempt: Option<i64>,
    stale: bool,
    expanded: Option<String>,
    detail: Option<(String, String)>,
    window: &'static str,
    provider: &'static str,
}
#[derive(Default)]
pub(crate) struct Cache {
    recent: std::collections::VecDeque<(Value, i64, State)>,
    pending: Vec<Value>,
    focus: String,
    warmed: bool,
}

#[derive(Clone, Default)]
enum State {
    #[default]
    Loading,
    Failed(String),
    Ready(Box<Timeline>),
    Ranked(Rc<Value>),
}
#[derive(Clone)]
pub(super) struct Timeline {
    context: Chart,
    usage: [Chart; 3],
    mode: usize,
    episodes: Rc<[Episode]>,
    selected: usize,
    full: (i64, i64),
    window: (i64, i64),
    brush: Rc<Brush>,
    summary: String,
    usage_heading: &'static str,
    maintenance: Option<SharedString>,
    gaps: SharedString,
    resets: bool,
    cache_rate: SharedString,
    cache_partial: bool,
}
struct Episode {
    time: i64,
    title: String,
    summary: String,
    breakdown: String,
    rows: Rc<[[String; 7]]>,
}
impl Episode {
    fn render(&self, index: usize) -> Div {
        let mut section = div()
            .flex()
            .flex_col()
            .gap(unit(4.))
            .child(div().text_size(unit(14.)).child(self.summary.clone()));
        if !self.breakdown.is_empty() {
            section = section.child(
                div()
                    .text_size(unit(13.))
                    .text_color(rgb(DIM))
                    .child(self.breakdown.clone()),
            );
        }
        let rows = self.rows.clone();
        if rows.is_empty() {
            return section;
        }
        let line = |cells: &[String; 7], header: bool| {
            let mut r = row().gap(unit(6.)).h(unit(22.));
            for (i, cell) in cells.iter().enumerate() {
                let color = if header {
                    DIM
                } else {
                    match i {
                        2 => USAGE[0].1,
                        3 => USAGE[1].1,
                        4 => USAGE[2].1,
                        _ => FG,
                    }
                };
                r = r.child(
                    small(cell.clone(), color)
                        .when(i != 1, |d| d.w(unit(if i == 0 { 63. } else { 78. })))
                        .when(i == 1, |d| d.flex_1().min_w_0().truncate())
                        .when(i > 1, |d| d.text_right()),
                );
            }
            r
        };
        let header = [
            "Time",
            "Usage / resulting action",
            "Cached",
            "Uncached",
            "Output",
            "Cache hit",
            "Cost",
        ]
        .map(str::to_owned);
        let count = rows.len();
        section.child(
            div().id(("episode", index)).overflow_x_scroll().child(
                div().min_w(unit(690.)).child(line(&header, true)).child(
                    uniform_list(("requests", index), count, move |range, _, _| {
                        range.map(|i| line(&rows[i], false)).collect::<Vec<_>>()
                    })
                    .h(unit(22. * count.min(5) as f32))
                    .w_full(),
                ),
            ),
        )
    }
}
fn aggregate(p: &Value) -> bool {
    p["aggregate"] == true || p["kind"] == "turn"
}

fn private(p: &Value) -> bool {
    matches!(s(&p["kind"]), "idle" | "handoff" | "soft")
}

fn usage_label(p: &Value) -> &'static str {
    match s(&p["kind"]) {
        "idle" => "Private idle check",
        "handoff" => "Private model handoff",
        "soft" => "Summary",
        "auxiliary" => "Auxiliary",
        "inactive" => "Inactive branch",
        "step" => "Imported step",
        _ => "",
    }
}

fn spend(sum: f64, priced: usize, total: usize) -> String {
    if priced == 0 {
        "—".to_owned()
    } else {
        format!("{}${sum:.2}", if priced < total { "≥" } else { "" })
    }
}

fn request_row(p: &Value, action: String) -> [String; 7] {
    let counts = p["input"].as_u64().zip(p["cached"].as_u64());
    let fresh = counts.map_or_else(
        || "—".into(),
        |(i, c)| amount(i.saturating_sub(c) as f64, false),
    );
    let hit = counts.filter(|(i, _)| *i > 0).map_or_else(
        || "—".into(),
        |(i, c)| format!("{:.1}%", 100. * c as f64 / i as f64),
    );
    [
        stamp(time(p), "%H:%M:%S"),
        action,
        tokens(&p["cached"]),
        fresh,
        tokens(&p["output"]),
        hit,
        cost(&p["usd"]),
    ]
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
    fn cache_heading(&self, cx: &App) -> Div {
        let accent = crate::Theme::current(cx).accent();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(unit(6.))
            .child(
                bold(self.cache_rate.clone())
                    .text_size(unit(26.))
                    .line_height(unit(32.))
                    .text_color(rgb(accent)),
            )
            .child(small(
                if self.cache_partial {
                    "cached · partial"
                } else {
                    "cached"
                },
                DIM,
            ))
    }

    fn zoom(&mut self, range: (i64, i64)) {
        let (start, end) = range;
        if start >= end
            || self.window == range
            || !(self.context.has_points(start, end) || self.usage[0].has_points(start, end))
        {
            return;
        }
        self.window = range;
        self.context.zoom(start, end);
        for chart in &mut self.usage {
            chart.zoom(start, end);
        }
        if let Some(i) = self
            .episodes
            .iter()
            .rposition(|e| self.context.contains(e.time))
        {
            self.selected = i;
        }
    }
    fn plot(
        &self,
        chart: &Chart,
        width: f32,
        height: f32,
        cursor: Rc<Cell<Option<i64>>>,
        cx: &Context<Preview>,
    ) -> Div {
        let brush = self.brush.clone();
        let focus = self.episodes.get(self.selected).map(|e| e.time);
        let release =
            |v: &mut Preview, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Preview>| {
                if let Some(State::Ready(t)) = v.panel.as_mut().map(|p| &mut p.analytics.state)
                    && let Some((a, b)) = t.brush.finish(event.position.x)
                {
                    let (start, end) = t.window;
                    let at = |f: f64| start + ((end - start) as f64 * f).round() as i64;
                    t.zoom((at(a), at(b)));
                }
                cx.notify();
            };
        chart
            .linked(width, height, focus, cursor, Some(brush.clone()))
            .cursor(CursorStyle::Crosshair)
            .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            .on_mouse_down(MouseButton::Left, move |event, w, cx| {
                brush.begin(event.position.x);
                w.refresh();
                cx.stop_propagation();
            })
            .on_mouse_up(MouseButton::Left, cx.listener(release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
    }
    fn parse(data: Value) -> Self {
        let points = rows(&data["points"]);
        let mut context = Vec::with_capacity(points.len());
        let mut tokens_plot = Vec::with_capacity(points.len());
        let mut costs = Vec::with_capacity(points.len());
        let mut sum = 0.;
        let mut priced = 0;
        let (mut private_count, mut private_priced, mut private_usd) = (0, 0, 0.);
        let mut turns = 0;
        let (mut all_input, mut all_cached) = (0., 0.);
        let mut cache_partial = false;
        let mut context_index = Vec::with_capacity(points.len());
        for p in points {
            let time = time(p);
            let c = &p["context"];
            context_index.push(if matches!(s(&p["kind"]), "inference" | "turn") {
                let index = context.len();
                context.push(Sample {
                    time,
                    parts: [
                        "system",
                        "user",
                        "assistant",
                        "calls",
                        "outputs",
                        "total_only",
                    ]
                    .map(|key| c[key].as_f64().unwrap_or_default()),
                    missing: !c.is_object(),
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
            if aggregate(p) {
                turns += 1;
                append(&mut note, "Turn total");
            } else {
                append(&mut note, "Request");
            }
            let label = usage_label(p);
            if !label.is_empty() {
                append(&mut note, label);
            }
            if let Some((i, cached)) = input.zip(cached).filter(|(i, _)| *i > 0.) {
                append(&mut note, &format!("{:.1}% cached", 100. * cached / i));
            }
            if p["written"].as_u64().unwrap_or_default() > 0 {
                append(&mut note, &format!("{} written", tokens(&p["written"])));
            }
            let mut parts = [0.; 6];
            if let Some((i, c)) = input.zip(cached) {
                all_input += i;
                all_cached += c;
                parts[0] = c;
                parts[1] = (i - c).max(0.);
            } else {
                cache_partial = true;
                parts[3] = input.unwrap_or_default();
            }
            parts[2] = output.unwrap_or_default();
            let maintenance = private(p);
            if maintenance {
                private_count += 1;
                let fresh = input.zip(cached).map_or_else(
                    || "—".to_owned(),
                    |(i, c)| amount((i - c).max(0.), false),
                );
                append(
                    &mut note,
                    &format!(
                        "Cached {} · Uncached {fresh} · Output {}",
                        tokens(&p["cached"]),
                        tokens(&p["output"])
                    ),
                );
                parts = [0., 0., 0., 0., parts.iter().sum(), 0.];
            }
            tokens_plot.push(Sample {
                time,
                parts,
                note: note.clone(),
                missing: input.is_none() || cached.is_none() || output.is_none(),
                ..Default::default()
            });
            let mut parts = [0.; 6];
            if let Some(n) = total {
                sum += n;
                priced += 1;
                if maintenance {
                    private_priced += 1;
                    private_usd += n;
                    parts[4] = n;
                    if p["uncached_usd"].is_number() {
                        append(
                            &mut note,
                            &format!(
                                "Cached {} · Uncached {} · Output {}",
                                cost(&p["cached_usd"]),
                                cost(&p["uncached_usd"]),
                                cost(&p["output_usd"])
                            ),
                        );
                    }
                } else if let (Some(c), Some(u), Some(o)) = (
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
                ..Default::default()
            });
        }
        let index = |p: &Value| {
            p.as_u64()
                .and_then(|i| context_index.get(i as usize).copied().flatten())
        };
        let resets = rows(&data["resets"]);
        for reset in resets {
            let t = time(reset);
            let note = format!("Session reset · {}", outcome(reset));
            if let Some(i) = index(&reset["after_point"]).filter(|&i| context[i].time == t) {
                context[i].reset = true;
                append(&mut context[i].note, &note);
            } else {
                context.push(Sample {
                    time: t,
                    note,
                    reset: true,
                    missing: true,
                    ..Default::default()
                });
            }
        }
        let mut operations = BTreeMap::<usize, (String, bool)>::new();
        for tool in rows(&data["tools"]) {
            let mut op = format!("context {}", s(&tool["op"]));
            if let Some(n) = tool["count"].as_u64() {
                op.push_str(&format!(" ×{n}"));
            }
            if let Some(point) = tool["point"].as_u64() {
                let (label, edited) = operations.entry(point as usize).or_default();
                append(label, &op);
                *edited |= matches!(s(&tool["op"]), "drop" | "replace" | "restore");
            }
            if let Some(i) = index(&tool["point"]) {
                append(&mut context[i].note, &op);
            } else if tool["point"].is_null() {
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
            let requests = rows(&e["requests"]);
            let turns = requests
                .iter()
                .filter_map(|r| points.get(r.as_u64()? as usize))
                .filter(|p| aggregate(p))
                .count();
            let count = |n, unit| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
            let units = match (requests.len() - turns, turns) {
                (0, 0) => "No separate usage".to_owned(),
                (0, n) => count(n, "turn"),
                (n, 0) => count(n, "request"),
                (n, t) => format!("{} + {}", count(n, "request"), count(t, "turn")),
            };
            let detail = format!(
                "{} · {} · Cost {} · Next {}",
                outcome(e),
                units,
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
            let mut calls = Vec::new();
            let after_index = e["after_point"].as_u64();
            let mut included = false;
            let mut peak = None;
            let mut prior_edit = None;
            for r in requests {
                let Some(i) = r.as_u64() else { continue };
                let Some(p) = points.get(i as usize) else {
                    continue;
                };
                if let Some(usd) = p["usd"].as_f64()
                    && peak.is_none_or(|(max, _, _)| usd > max)
                {
                    peak = Some((usd, time(p), aggregate(p)));
                }
                let (mut action, edited) =
                    operations.get(&(i as usize)).cloned().unwrap_or_default();
                if let Some(cached) = prior_edit.take() {
                    action = format!(
                        "Cache {} → {}  {action}",
                        tokens(cached),
                        tokens(&p["cached"])
                    );
                } else if Some(i) == after_index {
                    append(&mut action, "First after edit");
                }
                included |= Some(i) == after_index;
                if edited {
                    prior_edit = Some(&p["cached"]);
                }
                if private(p) {
                    append(&mut action, usage_label(p));
                }
                if action.is_empty() {
                    action = s(&p["model"]).to_owned();
                }
                calls.push(request_row(p, action));
            }
            if !included && let Some(p) = after {
                calls.push(request_row(p, "First after edit · outside turn".into()));
            }
            let mut breakdown = String::new();
            if e["uncached_usd"].is_number() {
                breakdown = format!(
                    "Uncached {}   ·   Cached {}   ·   Output {}",
                    cost(&e["uncached_usd"]),
                    cost(&e["cached_usd"]),
                    cost(&e["output_usd"])
                );
            }
            if let Some((before, after)) = e["before"].as_i64().zip(e["after"].as_i64())
                && before > after
            {
                append(&mut breakdown, &format!("Window down {} tokens", before - after));
            }
            if let Some((usd, at, turn)) = peak {
                let unit = if turn { "turn" } else { "request" };
                append(
                    &mut breakdown,
                    &format!("Highest {unit} ${usd:.4} at {}", stamp(at, "%H:%M:%S")),
                );
            }
            episodes.push(Episode {
                time: t,
                title: format!("{}   {}", stamp(time(e), "%d %b %H:%M:%S"), kind),
                summary: detail,
                breakdown,
                rows: calls.into(),
            });
        }
        let times = context.iter().chain(&tokens_plot).map(|p| p.time);
        let start = times.clone().min().unwrap_or(0);
        let end = times.max().unwrap_or(start);
        let usage_heading = if turns == 0 {
            "Per request"
        } else if turns == points.len() {
            "Per turn"
        } else {
            "Requests & turns"
        };
        let mut gaps = String::new();
        if turns > 0 {
            append(
                &mut gaps,
                "Turn totals include all internal calls and can exceed the context window.",
            );
        }
        if let Some(usd) = data["imported_usd"].as_f64() {
            append(
                &mut gaps,
                &format!("Imported history total ${usd:.2} shown separately, not added to dated costs."),
            );
        }
        for gap in rows(&data["gaps"]) {
            append(&mut gaps, s(gap));
        }
        let costs = Chart::new(costs, USAGE, true, true, false).domain(start, end);
        let cumulative = costs.cumulative_cost();
        Self {
            context: Chart::new(context, CONTEXT, false, false, false).domain(start, end),
            usage: [
                Chart::new(tokens_plot, USAGE, false, true, false).domain(start, end),
                costs,
                cumulative,
            ],
            mode: 0,
            cache_rate: if all_input > 0. {
                format!("{:.1}%", 100. * all_cached / all_input).into()
            } else {
                "—".into()
            },
            cache_partial: cache_partial && all_input > 0.,
            selected: episodes.len().saturating_sub(1),
            summary: format!(
                "{} records   ·   {} context operations   ·   {} API equivalent",
                points.len(),
                rows(&data["tools"]).len(),
                spend(sum, priced, points.len())
            ),
            usage_heading,
            maintenance: (private_count > 0).then(|| {
                let cost = if private_priced == 0 {
                    "Cost unknown".to_owned()
                } else {
                    format!(
                        "{} included in session cost",
                        spend(private_usd, private_priced, private_count)
                    )
                };
                format!("Private maintenance ×{private_count} · {cost}").into()
            }),
            gaps: gaps.into(),
            resets: !resets.is_empty(),
            episodes: episodes.into(),
            full: (start, end),
            window: (start, end),
            brush: Default::default(),
        }
    }
}
impl Preview {
    pub(crate) fn refresh_analytics(&mut self, cx: &mut Context<Self>) {
        if !self.online || self.initial || self.startup.is_some() {
            return;
        }
        if let Some(menu) = &self.panel {
            if menu.page == Analytics
                && menu
                    .analytics
                    .last_attempt
                    .is_some_and(|at| rail::now().abs_diff(at) >= REFRESH_MS)
                && !self
                    .analytics_cache
                    .pending
                    .contains(&menu.analytics.request)
            {
                self.fetch_analytics(menu.analytics.request.clone(), true, cx);
                cx.notify();
            }
            return;
        }
        let Some(pane) = self
            .tabs
            .get(self.current)
            .and_then(|t| self.panes.get(&t.focus))
        else {
            return;
        };
        let cache = &mut self.analytics_cache;
        if cache.focus != pane.agent {
            cache.focus.clone_from(&pane.agent);
            cache.warmed = false;
            return;
        }
        if cache.warmed
            || pane.agent.is_empty()
            || !pane.history.received
            || !cache.pending.is_empty()
        {
            return;
        }
        cache.warmed = true;
        self.fetch_analytics(json!([pane.agent]), false, cx);
    }

    pub(super) fn load_analytics(&mut self, cx: &mut Context<Self>) {
        let p = &self.panes[&self.tabs[self.current].focus];
        let panel = &mut self.panel.as_mut().unwrap().analytics;
        let args = if !panel.window.is_empty() && panel.detail.is_none() {
            json!(["--top", panel.window, panel.provider])
        } else {
            json!([panel.detail.as_ref().map_or(p.agent.as_str(), |(id, _)| id)])
        };
        if panel.request != args {
            panel.request = args.clone();
            panel.stale = false;
            panel.expanded = None;
            panel.updated = None;
            panel.last_attempt = None;
            panel.state = State::Loading;
            if let Some((_, at, state)) = self
                .analytics_cache
                .recent
                .iter()
                .find(|(q, _, _)| q == &args)
            {
                panel.state = state.clone();
                panel.updated = Some(*at);
                panel.last_attempt = Some(*at);
            }
        }
        self.fetch_analytics(args, false, cx);
    }

    fn fetch_analytics(&mut self, args: Value, force: bool, cx: &mut Context<Self>) {
        let cache = &mut self.analytics_cache;
        if cache.pending.contains(&args)
            || (!force
                && cache
                    .recent
                    .iter()
                    .any(|(q, at, _)| q == &args && rail::now().abs_diff(*at) < REFRESH_MS))
        {
            return;
        }
        cache.pending.push(args.clone());
        let host = self.target;
        cx.spawn(async move |view, cx| {
            let result = remote::metadata(host, json!({"op":"analytics","args":args})).await;
            let _ = view.update(cx, |v, cx| {
                let cache = &mut v.analytics_cache;
                cache.pending.retain(|q| q != &args);
                let mut visible = v
                    .panel
                    .as_mut()
                    .filter(|p| p.page == Analytics && p.analytics.request == args);
                let at = rail::now();
                if let Some(menu) = &mut visible {
                    menu.analytics.last_attempt = Some(at);
                }
                let state = match result {
                    Ok(data) if args[0] == "--top" => State::Ranked(Rc::new(data)),
                    Ok(data) => State::Ready(Box::new(Timeline::parse(data))),
                    Err(error) => {
                        if let Some(menu) = visible {
                            if menu.analytics.updated.is_some() {
                                menu.analytics.stale = true;
                            } else {
                                menu.analytics.state = State::Failed(error);
                            }
                            cx.notify();
                        }
                        return;
                    }
                };
                cache.recent.retain(|(q, _, _)| q != &args);
                cache.recent.push_front((args, at, state.clone()));
                cache.recent.truncate(4);
                if let Some(menu) = visible {
                    let panel = &mut menu.analytics;
                    let mut state = state;
                    if let (State::Ready(old), State::Ready(new)) = (&panel.state, &mut state) {
                        new.mode = old.mode;
                        if old.window != old.full {
                            new.zoom(old.window);
                        }
                        if old.selected + 1 < old.episodes.len() {
                            new.selected = old.selected.min(new.episodes.len().saturating_sub(1));
                        }
                    }
                    panel.state = state;
                    panel.updated = Some(at);
                    panel.stale = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn analytics_key(&mut self, key: &str, cmd: bool, cx: &mut Context<Self>) -> bool {
        let menu = self.panel.as_mut().unwrap();
        let panel = &mut menu.analytics;
        if matches!(
            key,
            "current" | "top" | "5h" | "24h" | "7d" | "codex" | "all"
        ) {
            panel.detail = None;
            match key {
                "current" => *panel = Panel::default(),
                "top" if panel.window.is_empty() => {
                    panel.window = "24h";
                    panel.provider = "codex";
                }
                "top" => (),
                "5h" => panel.window = "5h",
                "24h" => panel.window = "24h",
                "7d" => panel.window = "7d",
                "codex" => panel.provider = "codex",
                _ => panel.provider = "all",
            }
            self.load_analytics(cx);
            cx.notify();
            return true;
        }
        if cmd && key == "r" {
            let request = panel.request.clone();
            self.fetch_analytics(request, true, cx);
            cx.notify();
            return true;
        }
        if let State::Ready(t) = &mut panel.state {
            match key {
                "left" | "up" => t.selected = t.selected.saturating_sub(1),
                "right" | "down" => {
                    t.selected = (t.selected + 1).min(t.episodes.len().saturating_sub(1))
                }
                "tab" | "space" => t.mode = (t.mode + 1) % t.usage.len(),
                "tokens" => t.mode = 0,
                "usd" => t.mode = 1,
                "cumulative" => t.mode = 2,
                "0" => t.zoom(t.full),
                "3" => t.zoom(((t.full.1 - 3 * 3_600_000).max(t.full.0), t.full.1)),
                _ => return true,
            }
            cx.notify();
        }
        true
    }
    pub(super) fn analytics_panel(&self, menu: &Palette, w: &Window, cx: &Context<Self>) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let scale = self.settings.scale();
        let width = (f32::from(w.viewport_size().width) / scale - 24.).min(1090.);
        let pad = 18.;
        let inner = (width - 2. * pad - 2. / scale).max(420.);
        let height = f32::from(w.viewport_size().height) / scale - 28.;
        let button = |name: &'static str, key: &'static str, active: bool| {
            small(name, if active { accent } else { FG })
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
        let panel = &menu.analytics;
        let current = panel.window.is_empty();
        let mut head = row()
            .h(unit(50.))
            .gap(unit(10.))
            .child(button("This session", "current", current))
            .child(button(
                if panel.detail.is_some() {
                    "← All sessions"
                } else {
                    "All sessions"
                },
                "top",
                !current && panel.detail.is_none(),
            ))
            .child(space());
        if let State::Ready(t) = &panel.state {
            if inner > 1030. {
                head = head.child(small(t.summary.clone(), DIM));
            }
            if inner > 540. {
                head = head.child(t.cache_heading(cx));
            }
        }
        let mut body = div()
            .flex()
            .flex_col()
            .w(unit(inner))
            .gap(unit(7.))
            .pb(unit(14.))
            .child(
                head.when_some(panel.updated, |d, at| {
                    let updating = self.analytics_cache.pending.contains(&panel.request);
                    let label = if updating {
                        "Updating"
                    } else if panel.stale {
                        "Refresh failed"
                    } else {
                        "Updated"
                    };
                    d.when(inner > 680., |d| {
                        d.child(small(
                            format!("{label} {}", stamp(at, "%H:%M:%S")),
                            if panel.stale { GOLD } else { DIM },
                        ))
                    })
                })
                .child(button("Refresh", "r", false))
                .child(button("Esc", "escape", false)),
            )
            .child(rule());
        if let Some((id, title)) = &panel.detail {
            body = body.child(small(
                format!("{title}  ·  {id}  ·  Full timeline, all models"),
                GOLD,
            ));
        } else if !current {
            body = body.child(
                row()
                    .gap(unit(7.))
                    .child(button("Codex", "codex", panel.provider == "codex"))
                    .child(button("All models", "all", panel.provider == "all"))
                    .child(space())
                    .child(button("5h", "5h", panel.window == "5h"))
                    .child(button("24h", "24h", panel.window == "24h"))
                    .child(button("7d", "7d", panel.window == "7d")),
            );
        }
        match &panel.state {
            State::Ranked(report) => body = body.child(panel.ranking_view(report, inner, cx)),
            State::Failed(e) => body = body.child(div().child(e.clone()).text_color(rgb(GOLD))),
            State::Ready(t) => {
                let selected = t.episodes.get(t.selected);
                let latest = t.context.latest();
                let rows = selected.map_or(0, |e| e.rows.len().min(5));
                let h = ((height
                    - 326.
                    - if rows == 0 {
                        0.
                    } else {
                        50. + 22. * rows as f32
                    })
                    / 2.)
                    .clamp(85., 217.);
                let cursor = Rc::new(Cell::new(None));
                if inner <= 540. {
                    body = body.child(t.cache_heading(cx));
                }
                if inner <= 1030. {
                    body = body.child(small(t.summary.clone(), DIM));
                }
                body = body
                    .child(
                        row()
                            .gap(unit(11.))
                            .flex_wrap()
                            .child(bold("Main context"))
                            .child(t.context.legend())
                            .child(space())
                            .child(small(
                                latest.map_or_else(|| "No reading".to_owned(), |n| format!("Latest {}", amount(n, false))),
                                accent,
                            ))
                            .when(t.full.1-t.full.0>3*3_600_000,|d| d.child(button("Last 3h","3",t.window.0==t.full.1-3*3_600_000 && t.window.1==t.full.1)))
                            .when(t.window!=t.full,|d|d.child(button("Reset zoom","0",false))),
                    )
                    .child(t.plot(&t.context,inner,h,cursor.clone(),cx))
                    .child(
                        row()
                            .gap(unit(10.))
                            .flex_wrap()
                            .child(small("Drag to zoom · Measured total, estimated shares", DIM))
                            .child(small("● Context command", FG))
                            .child(small("● Compaction", GOLD))
                            .when(t.resets, |d| d.child(small("┃ Session reset", RESET))),
                    )
                    .child(rule());
                let usage = &t.usage[t.mode];
                body = body
                    .child(
                        row()
                            .gap(unit(9.))
                            .flex_wrap()
                            .child(bold(if t.mode == 2 {
                                "Session cost"
                            } else {
                                t.usage_heading
                            }))
                            .child(usage.legend())
                            .child(space())
                            .child(button("Tokens", "tokens", t.mode == 0))
                            .child(button("USD", "usd", t.mode == 1))
                            .child(button("Cumulative USD", "cumulative", t.mode == 2)),
                    )
                    .child(t.plot(usage, inner, h, cursor, cx))
                    .when_some(t.maintenance.clone(), |d, text| {
                        d.child(small(text, USAGE[4].1))
                    })
                    .when(!t.gaps.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(unit(12.))
                                .line_height(unit(17.))
                                .text_color(rgb(DIM))
                                .child(t.gaps.clone()),
                        )
                    })
                    .child(rule());
                if let Some(episode) = selected {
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
                                .child(small(episode.title.clone(), GOLD))
                                .child(space())
                                .child(button("← Previous", "left", false))
                                .child(button("Next →", "right", false)),
                        )
                        .child(episode.render(t.selected));
                } else {
                    body = body.child(small("No recorded compactions", DIM));
                }
            }
            State::Loading => {
                body = body.child(small(
                    if current || panel.detail.is_some() {
                        "Reading session history…"
                    } else {
                        "Ranking sessions and subagents…"
                    },
                    DIM,
                ))
            }
        }
        card(width, pad).child(
            div()
                .id(if matches!(panel.state, State::Ranked(_)) {
                    "analytics-ranking"
                } else {
                    "session-analytics"
                })
                .max_h(unit(height))
                .overflow_scroll()
                .child(body),
        )
    }
}
