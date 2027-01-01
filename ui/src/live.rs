use super::*;
use extensions::Field;
use remote::Update;
use std::time::Duration;

// Only a recent-input bit leaves the Mac. Unlike window focus this includes
// typing or moving the pointer in other applications. No event tap needed.
#[cfg(target_os = "macos")]
fn recent_input() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    }
    // kCGEventSourceStateHIDSystemState, kCGAnyInputEventType
    unsafe { CGEventSourceSecondsSinceLastEventType(1, u32::MAX) < 5.0 }
}

#[cfg(not(target_os = "macos"))]
fn recent_input() -> bool {
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Poll {
    Visible,
    Restore,
    Live,
    // Between workspace sweeps only refresh visible chats and ongoing work.
    Fast,
}

impl Poll {
    fn includes(self, tab: &Tab, id: usize, busy: bool) -> bool {
        match self {
            Self::Visible => tab.visible(id),
            Self::Fast => busy || tab.visible(id),
            Self::Restore | Self::Live => true,
        }
    }

    fn periodic(since_full: Option<Duration>) -> Self {
        if since_full.is_some_and(|elapsed| elapsed < Duration::from_millis(600)) {
            Self::Fast
        } else {
            Self::Live
        }
    }
}

impl Tab {
    // The restored tab hasn't rendered yet, so rects still describes the
    // placeholder. Use the layout, including zoom, to choose the first batch.
    fn visible(&self, id: usize) -> bool {
        if self.zoom {
            self.focus == id
        } else {
            self.tree.contains(id)
        }
    }

    fn restore_poll(&self, chats: impl Iterator<Item = usize>) -> Poll {
        let mut visible = false;
        let mut hidden = false;
        for id in chats {
            if self.visible(id) {
                visible = true;
            } else {
                hidden = true;
            }
            if visible && hidden {
                return Poll::Visible;
            }
        }
        Poll::Restore
    }
}

pub const COMMAND_RESULT: usize = usize::MAX - 13;
pub(super) const SNAPSHOT: usize = usize::MAX;
pub const FORK: usize = usize::MAX - 1;
pub const JOBS: usize = usize::MAX - 2;
pub const SESSIONS: usize = usize::MAX - 7;
pub const CATALOG: usize = usize::MAX - 6;
pub const CONTEXT_LIMIT: usize = usize::MAX - 12;
pub const JEV_STATUS: usize = usize::MAX - 15;
pub const HARD_CONTEXT: usize = usize::MAX - 16;
pub fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
pub(super) fn tokens_short(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let (unit, suffix) = if n >= 1_000_000 {
        (1_000_000., "M")
    } else {
        (1000., "K")
    };
    let v = n as f64 / unit;
    if v >= 100. || (v * 10.).round() % 10. == 0. {
        format!("{v:.0}{suffix}")
    } else {
        format!("{v:.1}{suffix}")
    }
}

#[derive(Default)]
struct Price {
    subtotal: f64,
    missing: u64,
    missing_history: bool,
}

impl Price {
    fn add(&mut self, row: &Value) {
        if let Some(full) = row["usd"].as_f64() {
            self.subtotal += full;
        } else {
            self.subtotal += row["priced_usd"].as_f64().unwrap_or_default();
            self.missing += row["unpriced_calls"].as_u64().unwrap_or(1);
            self.missing_history |= row["missing_history"] == true;
        }
    }
    fn incomplete(&self) -> bool {
        self.missing > 0 || self.missing_history
    }
    fn label(&self) -> String {
        let n = self.subtotal;
        if n == 0. && self.incomplete() {
            "Cost unavailable".into()
        } else if n > 0. && n < 0.01 {
            if self.incomplete() {
                "<$0.01 priced"
            } else {
                "<$0.01"
            }
            .into()
        } else if self.incomplete() {
            format!("≥${:.2}", (n * 100.).floor() / 100.)
        } else if n > 0. && n < 1. {
            format!("${n:.2}")
        } else {
            format!("${n:.1}")
        }
    }
}

pub fn breakdown(data: &Value, id: &str) -> Vec<(&'static str, String)> {
    let calls = || rows(data).iter().filter(|r| r["agent"] == id);
    let mut result = Vec::new();
    let mut price = Price::default();
    for row in calls() {
        price.add(row);
    }
    for (name, key, cost) in [
        ("Uncached input", "input", "uncached_usd"),
        ("    of which cache writes", "written", "written_usd"),
        ("Cache reads", "cached", "cached_usd"),
        ("Output", "output", "output_usd"),
    ] {
        let total: Option<u64> = calls()
            .map(|r| {
                let count = r[key].as_u64()?;
                if key == "input" {
                    count.checked_sub(r["cached"].as_u64()?)
                } else {
                    Some(count)
                }
            })
            .sum();
        let subtotal: Option<f64> = calls().map(|r| r[cost].as_f64()).sum();
        let tokens = total.map_or_else(|| "—".into(), |n| format!("{n} tokens"));
        let value = match subtotal {
            None => tokens,
            Some(0.) if price.incomplete() => tokens,
            Some(subtotal) => format!("{tokens} · {}", Price { subtotal, ..price }.label()),
        };
        result.push((name, value));
    }
    if let Some(extra) = calls().find_map(|r| r.get("subagents")) {
        let mut children = Price::default();
        children.add(extra);
        result.push(("Subagents", children.label()));
        price.add(extra);
    }
    result.push(("Estimated API equivalent", price.label()));
    if price.missing > 0 {
        result.push(("Requests without cost", price.missing.to_string()));
    }
    if price.missing_history {
        result.push(("Imported history", "Cost unavailable".into()));
    }
    result
}

pub fn usage(data: &Value, id: &str, cron: bool) -> String {
    let UsageParts { context, spend, .. } = usage_parts(data, id, cron);
    if cron {
        spend
    } else {
        format!("{context} · {spend}")
    }
}

pub(super) struct Handoff {
    seq: i64,
    pub(super) target: String,
    effort: String,
}

impl Handoff {
    fn read(row: &Value) -> Option<Self> {
        Some(Self {
            seq: row["handoff_seq"].as_i64()?,
            target: row["handoff"].as_str()?.into(),
            effort: row["handoff_effort"].as_str()?.into(),
        })
    }

    pub(super) fn bar(
        &self,
        id: usize,
        view: &Preview,
        width: f32,
        cx: &mut Context<Preview>,
    ) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let wide = width / view.settings.scale() > 560.;
        let target = view.models.name(&self.target);
        let label = if wide {
            format!("Switching to {target} · New messages will wait")
        } else {
            format!("→ {target}")
        };
        let mut bar = div()
            .flex_none()
            .flex()
            .gap(unit(10.))
            .items_center()
            .text_size(unit(14.))
            .line_height(unit(24.))
            .bg(rgb(0x242424))
            .border_t_1()
            .border_color(rgb(RULE))
            .px(unit(12.))
            .py(unit(6.))
            .child(div().flex_1().min_w_0().truncate().child(label));
        for (now, action, shortcut) in [
            (
                true,
                "Switch now",
                if cfg!(target_os = "macos") {
                    "⌥↵"
                } else {
                    "Alt+Enter"
                },
            ),
            (false, "Cancel", "Esc"),
        ] {
            bar = bar.child(
                div()
                    .id((action, id))
                    .flex_none()
                    .cursor_pointer()
                    .text_color(rgb(if now { accent } else { DIM }))
                    .hover(|d| d.text_color(rgb(FG)))
                    .child(action)
                    .when(wide, |d| {
                        d.child(
                            div()
                                .ml(unit(5.))
                                .text_size(unit(12.))
                                .text_color(rgb(DIM))
                                .child(shortcut),
                        )
                        .flex()
                        .items_center()
                    })
                    .on_click(cx.listener(move |v, _, _, _| v.finish_handoff(id, now))),
            );
        }
        bar
    }
}

impl Preview {
    pub(super) fn finish_handoff(&mut self, id: usize, now: bool) {
        let Some(p) = self.panes.get(&id) else { return };
        let Some(h) = &p.handoff else { return };
        let (model, effort) = if now {
            (&h.target, &h.effort)
        } else {
            (&p.model, &p.effort)
        };
        let q = json!({"op":"model","args":[p.agent,"-m",model,"-e",effort],"instant":true,"handoff_seq":h.seq});
        if self.tx.send((id, q)).is_err() {
            self.error = Some("Bridge stopped".into());
        }
    }
}

struct UsageParts {
    context: String,
    spend: String,
    counts: Option<(u64, u64)>,
}

impl UsageParts {
    fn fraction(&self) -> Option<f32> {
        let (used, limit) = self.counts?;
        Some((used as f32 / limit as f32).min(1.))
    }

    fn context_tip(&self) -> String {
        match self.counts {
            Some((used, limit)) => format!(
                "{:.1}% context · {used}/{limit} tokens",
                used as f64 * 100. / limit as f64
            ),
            None => format!("Context: {}", self.context),
        }
    }
}

fn context_ring(scale: f32, fraction: Option<f32>, accent: u32) -> impl IntoElement {
    use std::f32::consts::TAU;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let size = f32::from(bounds.size.width);
            let mut stroke = |sweep: f32, color: Rgba| {
                if sweep <= 0. {
                    return;
                }
                let mut path = PathBuilder::stroke(px(size / 8.));
                rail::arc(&mut path, bounds.center(), size * 0.42, -TAU / 4., sweep);
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            stroke(TAU, rgba(DIM << 8 | 0x66));
            stroke(TAU * fraction.unwrap_or_default(), rgb(accent));
        },
    )
    .size(unit(16. * scale))
    .flex_none()
}

fn usage_parts(data: &Value, id: &str, cron: bool) -> UsageParts {
    let mut cost = Price::default();
    let mut last = 0;
    let mut tokens = None;
    let mut capacity = None;
    for row in rows(data)
        .iter()
        .filter(|r| r[if cron { "cron" } else { "agent" }] == id)
    {
        cost.add(row);
        if !cron && let Some(children) = row.get("subagents") {
            cost.add(children);
        }
        if let Some(seq) = row["last"].as_i64().filter(|&x| x >= last) {
            last = seq;
            tokens = row["tokens"].as_u64();
            capacity = row["capacity"].as_u64();
        }
    }
    let price = if cost.incomplete() && cost.subtotal < 0.01 {
        cost.label()
    } else {
        format!("{} API", cost.label())
    };
    let used = tokens
        .map(tokens_short)
        .unwrap_or_else(|| if last == 0 { "0" } else { "—" }.into());
    let limit = capacity.map(tokens_short).unwrap_or_else(|| "—".into());
    UsageParts {
        context: format!("{used}/{limit}"),
        spend: price,
        counts: tokens.zip(capacity.filter(|n| *n > 0)),
    }
}

#[cfg(test)]
mod pricing_tests {
    use super::{breakdown, json, usage_parts};

    #[test]
    fn ring_uses_latest_exact_counts_and_tolerates_unknown_or_exceeded_limits() {
        let parts = |tokens: u64, capacity: u64| {
            usage_parts(
                &json!([
                    {"agent":"a","last":2,"tokens":tokens,"capacity":capacity},
                    {"agent":"a","last":1,"tokens":50,"capacity":100}
                ]),
                "a",
                false,
            )
        };
        assert_eq!(parts(59233, 922000).fraction(), Some(59233. / 922000.));
        assert_eq!(
            parts(59233, 922000).context_tip(),
            "6.4% context · 59233/922000 tokens"
        );
        assert_eq!(parts(0, 100).fraction(), Some(0.));
        assert_eq!(parts(110, 100).fraction(), Some(1.));
        assert_eq!(parts(10, 0).fraction(), None);
        assert_eq!(usage_parts(&json!([]), "a", false).fraction(), None);
    }

    #[test]
    fn pane_price_counts_subagents_once_without_changing_context_or_cron_cost() {
        let mut usage = json!([
            {"agent":"a","usd":1.0,"last":3,"tokens":72,"capacity":8000,
             "subagents":{"priced_usd":4.0,"unpriced_calls":0,"missing_history":false}},
            {"agent":"a","cron":"timer","usd":2.0,"last":2,"tokens":12},
            {"agent":"b","usd":4.0,"last":4,"tokens":50}
        ]);
        let parts = usage_parts(&usage, "a", false);
        assert_eq!(parts.context, "72/8K");
        assert_eq!(parts.spend, "$7.0 API");
        assert_eq!(parts.fraction(), Some(72. / 8000.));
        assert_eq!(usage_parts(&usage, "timer", true).spend, "$2.0 API");
        usage[0]["subagents"]["unpriced_calls"] = 1.into();
        assert_eq!(usage_parts(&usage, "a", false).spend, "≥$7.00 API");
        assert!(breakdown(&usage, "a").contains(&("Subagents", "≥$4.00".into())));
    }
}

fn pair(left: &str, right: &str, show_left: bool, show_right: bool) -> Option<String> {
    match (show_left, show_right) {
        (true, true) => Some(format!("{left} · {right}")),
        (true, false) => Some(left.into()),
        (false, true) => Some(right.into()),
        _ => None,
    }
}
impl Pane {
    pub(super) fn new(target: Target, settings: &Preferences, cx: &mut App) -> Self {
        let now = rail::now();
        Self {
            target,
            term: None,
            view: None,
            parent: None,
            last_reply: None,
            started: None,
            sent: now,
            sent_here: 0,
            updated: now,
            interrupt_scroll: false,
            agent: String::new(),
            agent_cwd: None,
            cleared: None,
            title: "New agent".into(),
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            resolved_effort: None,
            handoff: None,
            cursor: 0,
            history: Default::default(),
            tool_view: settings.tool_view(),
            blocks: vec![],
            stream: Default::default(),
            import_source: None,
            continuing: false,
            outbox: Default::default(),
            scroll: ListState::new(0, ListAlignment::Top, px(900.)),
            input: cx.new(TextInput::composer),
            state: "idle".into(),
            indicator: Indicator::new("idle", ""),
            activity: String::new(),
            live: Default::default(),
            collapsed_activity: settings.collapsed_activity,
            next_check: None,
            queued: Vec::new(),
            file_requests: Vec::new(),
            smooth: None,
            following: true,
            expanded: Default::default(),
            restore_offset: None,
            page: None,
        }
    }
}
impl Preview {
    pub(super) fn listen(
        rx: async_channel::Receiver<Update>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(mut update) = rx.recv().await {
                if let Update::Reply(COMMAND_RESULT,_,_) = &update { continue; }
                if let Update::Reply(SNAPSHOT,reply,_) = &mut update {
                    let command = reply["ok"]["command"].take();
                    if view.update_in(cx, |v,w,cx| {
                        v.update_live(update,v.foreground && w.is_window_active() && w.is_visible(),cx);
                        if command.is_object() { v.remote_action(command,w,cx); }
                        cx.notify();
                    }).is_err() { break; }
                    continue;
                }
                if view
                    .update(cx, |v, cx| {
                        let empty_read=matches!(&update,Update::Reply(_,r,_) if r["ok"]["base64"]=="" && r["ok"]["eof"]==false);
                        v.update_live(update, false, cx);
                        if !empty_read{cx.notify();}
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let mut last = std::time::Instant::now();
            let mut tick = last;
            let mut quota_check = last;
            loop {
                let Ok(delay) = view.update(cx, |v, cx| {
                    if tick.elapsed() >= Duration::from_secs(1) {
                        tick = std::time::Instant::now();
                        v.save_workspace(cx);
                        v.poll_import();
                        v.refresh_views(cx);
                        v.refresh_analytics(cx);
                        if v.online
                            && v.panel.as_ref().is_some_and(|p| {
                                matches!(p.page, Page::Usage | Page::Accounts | Page::AddAccount)
                            })
                            && quota_check.elapsed()
                                >= Duration::from_secs(
                                    if v.quota.awaiting_sample.is_some()
                                        || v.quota.data["sampled"].as_i64().unwrap_or_default() == 0
                                        || v.panel
                                            .as_ref()
                                            .is_some_and(|p| p.page == Page::Accounts)
                                    {
                                        2
                                    } else {
                                        15
                                    },
                                )
                        {
                            quota_check = tick;
                            v.request_quota(
                                json!({"op":"quota","after":v.quota.data["sampled"]}),
                                cx,
                            );
                        }
                        if v.pr_refresh
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(20))
                        {
                            v.refresh_prs(cx);
                        }
                        if v.panes.values().any(|p| p.state == "running") {
                            cx.notify();
                        }
                    }
                    let mut terminal = false;
                    if v.online {
                        for (id, p) in &mut v.panes {
                            if !p.continuing {
                                p.outbox.pump(v.target, &v.tx, *id, &p.agent);
                            }
                            if let Some(t) = &mut p.term
                                && t.active()
                            {
                                terminal = true;
                                t.request_read(&v.tx, *id);
                            }
                        }
                    }
                    let active = v
                        .panes
                        .values()
                        .any(|p| p.state == "running" || p.pending());
                    if last.elapsed() >= Duration::from_millis(if active { 150 } else { 1200 }) {
                        v.poll_snapshot(Poll::periodic(v.last_full_poll.map(|t| t.elapsed())));
                        last = std::time::Instant::now();
                    }
                    if terminal {
                        return 65;
                    }
                    if active { 160 } else { 1300 }
                }) else {
                    break;
                };
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
            }
        })
        .detach();
    }
    pub(super) fn poll_workspace(&mut self) {
        // A fresh workspace still needs a directory to choose a recent session.
        if self.initial {
            self.poll();
            return;
        }
        let chats = self
            .panes
            .iter()
            .filter_map(|(&id, p)| (!p.agent.is_empty()).then_some(id));
        let poll = self.tabs[self.current].restore_poll(chats);
        self.poll_snapshot(poll);
    }

    pub fn poll(&mut self) {
        self.poll_snapshot(Poll::Live);
    }

    fn poll_snapshot(&mut self, poll: Poll) {
        // Lifetime tracking always includes hidden agents, even on a partial read.
        self.sync_agents();
        if !self.online || self.polling.is_some() || !self.workspace.loaded {
            return;
        }
        let mut poll = match poll {
            Poll::Fast if self.initial || self.panel.is_some() || self.startup.is_some() => {
                Poll::Live
            }
            other => other,
        };
        let mut opened = json!({});
        let mut edit_after = json!({});
        let mut skipped = false;
        let mut previews = true;
        for (&id, p) in &mut self.panes {
            if p.agent.is_empty() {
                continue;
            }
            let busy =
                p.state == "running" || p.pending() || !p.queued.is_empty() || !p.history.received;
            p.live.requested = poll.includes(&self.tabs[self.current], id, busy);
            if !p.live.requested {
                skipped = true;
                continue;
            }
            p.history.polled = p.cursor;
            opened[&p.agent] = json!(p.cursor);
            previews &= p.tool_view.previews();
            if let Some(head) = p.history.edits.head {
                edit_after[&p.agent] = head.into();
            }
        }
        // Don't defer global state when there was no idle pane to skip.
        if poll == Poll::Fast && !skipped {
            poll = Poll::Live;
        }
        let full = poll != Poll::Fast;
        let picker = self.panel.as_ref().filter(|p| p.page == Page::Sessions);
        let session_rows = rows(&self.session_results["rows"]);
        let visible = if picker.is_some() {
            self.visible_sessions
                .iter()
                .filter_map(|&i| session_rows.get(i))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut indicators: Vec<_> = visible.iter().map(|r| &r["id"]).collect();
        // A running agent can finish while Working is collapsed or filtered
        // out. Keep it observed so it can move into an unread group.
        if picker.is_some_and(|p| p.session_parent.is_none()) {
            for row in session_rows {
                let runtime = row["live"]["runtime"]
                    .as_str()
                    .unwrap_or_else(|| s(&row["state"]));
                if runtime == "running" && !indicators.contains(&&row["id"]) {
                    indicators.push(&row["id"]);
                }
            }
        }
        let mut children = Vec::new();
        if full && self.shown(Field::Subagents) {
            children.extend(opened.as_object().unwrap().keys().map(String::as_str));
        }
        if self.extensions.session_list.has_subagents() {
            children.extend(visible.iter().map(|r| s(&r["id"])));
        }
        if self.extensions.subagents.show_working {
            for parent in &children {
                indicators.extend(rows(&self.children.groups[*parent]["running"]));
            }
        }
        // Open panes are always observed. Give picker and child indicators
        // priority over history within the observer's 200 extra slots.
        if full && self.settings.sidebar_mode && indicators.len() < 200 {
            let known: std::collections::HashSet<_> = indicators.iter().copied().map(s).collect();
            let slots = 200 - indicators.len();
            indicators.extend(
                self.history_index
                    .roots()
                    .map(|r| &r["id"])
                    .filter(|id| opened.get(s(id)).is_none() && !known.contains(s(id)))
                    .take(slots),
            );
        }
        let history = self.settings.sidebar_mode
            && poll == Poll::Live
            && self
                .history_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5));
        let directory = self.initial
            // Current hosts include child counts without a full directory.
            // Legacy hosts can fall back on the next live poll.
            || (poll == Poll::Live && !children.is_empty() && self.children.refresh_due())
            || self.panel.as_ref().is_some_and(|p| p.page.directory());
        let (children_only, parent) = match self.panel.as_ref().map(|m| m.page) {
            Some(Page::SessionUsage) => (
                true,
                Some(self.panes[&self.tabs[self.current].focus].agent.as_str()),
            ),
            Some(Page::Subagents) => (
                true,
                self.panel
                    .as_ref()
                    .and_then(|m| m.session_parent.as_deref()),
            ),
            _ => (false, None),
        };
        if let Some(launch) = &mut self.startup {
            launch.mark("snapshot_queued");
        }
        let mut request = views::capabilities(json!({
            "op":"desktop", "commands":true, "recent_input":self.report_activity && recent_input(),
            "children":full.then_some(children), "read_baseline":self.workspace.reads.baseline.is_none() || self.alerts.needs_baseline(&self.settings),
            "ping_version":self.ping_inbox.version, "pings":notifications::enabled(&self.settings),
            "indicators":full.then_some(indicators), "placement_after":self.workspace.placement, "windowed":true, "tool_previews":previews,
            "opened":opened, "edit_after":edit_after, "directory":directory,
            "directory_children":children_only, "directory_parent":parent, "live_activity":self.settings.show_live_activity,
            "file_requests":true,
            "defer_usage":poll != Poll::Live || self.initial
        }));
        if alerts::enabled(&self.settings) && self.unread_alerts.baseline.is_none() {
            request["read_baseline"] = true.into();
        }
        if history {
            request["sidebar_history"] = true.into();
            // Legacy hosts can provide a full directory instead.
            request["directory"] = true.into();
            request["history_only"] = (!directory).into();
            self.history_at = Some(std::time::Instant::now());
        }
        self.history_requested = history && !children_only;
        self.polling = self.tx.send((SNAPSHOT, request)).ok().map(|_| poll);
        if self.polling == Some(Poll::Live) {
            self.last_full_poll = Some(std::time::Instant::now());
        }
    }
    fn update_live(&mut self, u: Update, active: bool, cx: &mut Context<Self>) {
        match u {
            Update::Connected(mut info) => {
                #[cfg(target_os = "macos")]
                if !self.target.is_mac() {
                    cloud_bash::connected(cx);
                }
                if let Some(launch) = &mut self.startup {
                    launch.mark("connected");
                }
                self.online = true;
                if self.quota.needs_sample() {
                    self.request_quota(json!({"op":"quota"}), cx);
                }
                self.ping_inbox = Default::default();
                self.report_activity = false;
                self.workspace.agents = None;
                self.error = None;
                if let Err(e) = self.load_preferences(&mut info) {
                    self.error = Some(format!("Could not load preferences: {e}").into());
                }
                self.history_at = None;
                self.sync_alerts(cx);
                self.apply_tool_view();
                self.jev_status = info["jev_status"] == true;
                if let Some(n) = info["hard_context"].as_u64() {
                    self.hard_context = n as u16;
                }
                if let Some(n) = info["preferred_context"].as_u64() {
                    self.preferred_context = n as u16;
                }
                self.models.extend(info["models"].take());
                self.filter_models(cx);
                #[cfg(feature = "plugins")]
                {
                    self.plugin_catalog = palette::PluginCatalog::connected(&info["plugins"]);
                    self.load_plugins(cx);
                }
                if self.workspace.loaded {
                    self.poll();
                    self.recover_import();
                } else {
                    if let Some(launch) = &mut self.startup {
                        launch.mark("workspace_queued");
                    }
                    let _ = self.tx.send((workspace::LOAD, json!({"op":"workspace"})));
                }
            }
            Update::Offline(e) => {
                if let Some(launch) = &mut self.startup {
                    launch.disconnects += 1;
                }
                self.online = false;
                self.preferences.offline();
                for pane in self.panes.values_mut() {
                    if let Some(dashboard) = pane.dashboard_mut() {
                        dashboard.offline();
                    }
                }
                self.error = Some(e.into());
            }
            Update::Delivery(id, request, reply) => {
                if let Some(p) = self.panes.get_mut(&id)
                    && let Some(agent) = p.outbox.receive(request, reply, &mut p.queued)
                {
                    p.agent = agent;
                    p.state = "running".into();
                    p.outbox.pump(self.target, &self.tx, id, &p.agent);
                    // A snapshot already on the wire may not include a new agent.
                    // Coalesce rapid receipts, but never wait for the idle timer.
                    if self.polling.is_some() {
                        self.poll_after_send = true;
                    } else {
                        self.poll_snapshot(Poll::Fast);
                    }
                }
            }
            Update::Reply(id, reply, _)
                if self
                    .panes
                    .get(&id)
                    .and_then(Pane::instruction_input)
                    .is_some() =>
            {
                self.instruction_reply(id, reply, cx)
            }
            Update::Reply(id, mut reply, timing) => {
                if let Some(launch) = &mut self.startup {
                    if reply["error"].is_string() {
                        launch.errors += 1;
                    } else if id == workspace::LOAD {
                        launch.mark("workspace_received");
                    } else if let Some(timing) = timing {
                        if launch.snapshot.is_none() {
                            launch.mark("snapshot_received");
                            launch.snapshot = Some(timing);
                        } else {
                            launch.mark("background_received");
                            launch.background = Some(timing);
                        }
                        launch.events += reply["ok"]["events"]
                            .as_object()
                            .into_iter()
                            .flat_map(|map| map.values())
                            .map(|batch| rows(batch).len())
                            .sum::<usize>();
                    }
                }
                if let Some(p) = self.panes.get_mut(&id)
                    && let Some(dashboard) = p.dashboard_mut()
                {
                    p.title = dashboard.receive(reply);
                    return;
                }
                if matches!(id, import::STATUS | import::CONTINUE | import::SPEND) {
                    self.import_reply(id, reply, cx);
                    return;
                }
                if id == CATALOG {
                    self.models.receive(reply);
                    self.filter_models(cx);
                    return;
                }
                if id == preferences::SAVE {
                    let previous = (self.settings.sidebar_mode, self.settings.notify);
                    if let Err(e) = self.preferences_reply(reply) {
                        self.error = Some(format!("Could not save preferences: {e}").into());
                    } else {
                        if previous != (self.settings.sidebar_mode, self.settings.notify) {
                            self.sync_alerts(cx);
                        }
                        self.apply_tool_view();
                        self.save_workspace(cx);
                    }
                    return;
                }
                if id == workspace::AGENTS {
                    if let Some(err) = reply["error"].as_str() {
                        if err == "unknown operation: agent-panes" {
                            self.error =
                                Some("Update daemon to enable automatic agent cleanup".into());
                        } else {
                            self.workspace.agents = None;
                            self.error = Some(err.to_owned().into());
                        }
                    }
                    return;
                }
                if id == workspace::SAVE || id == workspace::LOAD {
                    self.workspace_reply(id, reply, cx);
                    if id == workspace::LOAD && self.workspace.loaded {
                        self.recover_import();
                    }
                    return;
                }
                if id == notifications::PING_EDIT {
                    self.ping_inbox.ack();
                }
                let batch = if id == SNAPSHOT {
                    self.polling.take()
                } else {
                    None
                };
                let visible_batch = batch == Some(Poll::Visible);
                let fast = batch == Some(Poll::Fast);
                if let Some(err) = reply["error"].as_str() {
                    self.error = Some(if err == "unknown operation: compact" {
                        "Compaction needs a newer server. Use Update daemon in the command palette."
                            .into()
                    } else {
                        err.to_string().into()
                    });
                    if let Some(p) = self.panes.get_mut(&id)
                        && let Some(t) = &mut p.term
                    {
                        t.failed();
                        if t.job.is_empty() {
                            p.term = None;
                            p.title = "New agent".into();
                            self.refocus_needed = true;
                        }
                    }
                    return;
                }
                let data = &mut reply["ok"];
                if id == JEV_STATUS {
                    self.jev_status = data == true;
                    return;
                }
                if id == CONTEXT_LIMIT || id == HARD_CONTEXT {
                    if let Some(n) = data.as_u64() {
                        if id == HARD_CONTEXT {
                            self.hard_context = n as u16;
                        } else {
                            self.preferred_context = n as u16;
                        }
                    }
                    return;
                }
                if id == SESSIONS {
                    self.session_reply(data, cx);
                    return;
                }
                if id == JOBS {
                    self.jobs = data.take();
                    return;
                }
                if id == FORK {
                    let cwd = data["cwd"]
                        .as_str()
                        .unwrap_or(&self.tabs[self.current].cwd)
                        .to_owned();
                    let pane = self.new_tab("Fork", cwd, cx);
                    let fork = self.panes.get_mut(&pane).unwrap();
                    fork.agent = s(&data["id"]).into();
                    fork.history.opening_fork = true;
                    fork.latest(pane, cx);
                    self.refocus_needed = true;
                    self.poll();
                    return;
                }
                if id != SNAPSHOT {
                    if let Some(t) = self.panes.get_mut(&id).and_then(|p| p.term.as_mut()) {
                        let pending_close = t.closing && t.job.is_empty();
                        if let Err(err) = t.reply(data, id, &self.tx) {
                            t.failed();
                            self.error = Some(err.into());
                        } else if pending_close || (t.closing && !t.active()) {
                            t.closing = false;
                            self.close_pane(id, false, cx);
                            self.refocus_needed = true;
                        }
                        return;
                    }
                    self.error = None;
                    if let Some(p) = self.panes.get_mut(&id) {
                        if data["compact"].is_string() {
                            p.latest(id, cx);
                        }
                        if let Some(m) = data["model"].as_str() {
                            p.model = registry::model_id(m).into_owned();
                            p.handoff = Handoff::read(data);
                        }
                        if let Some(e) = data["effort"].as_str() {
                            p.effort = e.to_owned();
                        }
                    }
                    self.poll();
                    return;
                }
                if self.workspace.reads.baseline.is_none() {
                    self.workspace.reads.baseline = data["read_baseline"].as_i64();
                }
                if alerts::enabled(&self.settings) && self.unread_alerts.baseline.is_none() {
                    self.unread_alerts.baseline = data["read_baseline"].as_i64();
                }
                self.report_activity = data["report_activity"] == true;
                // Indicators and subagent groups are whole-workspace maps. The
                // fast path doesn't request either, so never clear hidden state.
                if !fast {
                    self.indicators = data["indicators"].take();
                    self.children.update(data);
                }
                // Keep the last observation when a session moves out of view
                // (including into a collapsed group) instead of bouncing back.
                if self
                    .panel
                    .as_ref()
                    .is_some_and(|p| p.page == Page::Sessions)
                    && let Some(rows) = self.session_results["rows"].as_array_mut()
                {
                    for row in rows {
                        let info = &self.indicators[s(&row["id"])];
                        if info.is_object()
                            && info["updated"].as_i64() >= row["live"]["updated"].as_i64()
                        {
                            row["live"] = info.clone();
                        }
                    }
                }
                let first = self.initial;
                if self.initial {
                    self.initial = false;
                    if self.settings.reopen
                        && let Some(row) = rows(&data["sessions"])
                            .iter()
                            .find(|r| r["parent"].is_null() && r["state"] != "killed")
                        && let Some(p) = self.panes.get_mut(&0)
                        && p.agent.is_empty()
                        && !p.pending()
                        && p.input.read(cx).value().is_empty()
                    {
                        p.agent = s(&row["id"]).into();
                    }
                    self.open_requested_chat(cx);
                }
                if self.settings.sidebar_mode {
                    if let Value::Array(history) = data["sidebar_history"].take() {
                        self.history_index.replace(history);
                    } else if self.history_requested && data["crons"].is_array() {
                        // Older daemons have no separate history. Don't let a
                        // menu-scoped list of children erase the last roots.
                        self.history_index.replace(
                            rows(&data["sessions"])
                                .iter()
                                .filter(|r| r["parent"].is_null())
                                .take(500)
                                .cloned()
                                .collect(),
                        );
                    }
                }
                let reading = self.reading_focus(active);
                let sessions: std::collections::HashMap<_, _> = rows(&data["sessions"])
                    .iter()
                    .map(|r| (s(&r["id"]), r))
                    .collect();
                for (&id, p) in &mut self.panes {
                    if p.agent.is_empty() {
                        continue;
                    }
                    if let Some(&row) = sessions.get(p.agent.as_str()) {
                        p.title = s(&row["title"]).to_owned().into();
                        let model = registry::model_id(s(&row["model"]));
                        if model != p.model {
                            p.model = model.into_owned();
                        }
                        p.effort = s(&row["effort"]).into();
                        p.resolved_effort = row["resolved_effort"].as_str().map(str::to_owned);
                        p.state = s(&row["state"]).into();
                        let info = &self.indicators[&p.agent];
                        p.indicator = Indicator::session(&p.state, &row["updated"], info);
                        p.started = row["started"].as_u64();
                        if self.settings.sidebar_mode {
                            p.updated = row["updated"].as_i64().unwrap_or(p.updated);
                            if let Some(history) = self.history_index.get(&p.agent) {
                                p.sent = rail::sent(history).max(p.sent_here);
                            }
                        }
                        p.activity = s(&row["activity"]).into();
                        // A snapshot requested before switching off can still arrive.
                        p.live.update(
                            self.settings.show_live_activity,
                            &data["live_activity"][&p.agent],
                        );
                        if p.live.requested {
                            p.file_requests =
                                file_request::FileRequest::list(&data["file_requests"][&p.agent]);
                        }
                        if p.live.waiting.is_some() {
                            p.indicator = Indicator::new("running", "waiting_other");
                        }
                        p.next_check = row["next_check"].as_i64();
                        p.handoff = Handoff::read(row);
                        if p.handoff.is_some() {
                            p.indicator = Indicator::new("running", "working");
                        }
                        // A directory request sent during spawn can already list the
                        // new session, but won't include its queue or transcript yet.
                        if p.history.received
                            || data["head"][&p.agent].is_number()
                            || data["events"][&p.agent].is_array()
                            || data["queued"][&p.agent].is_array()
                        {
                            Queued::reconcile(
                                &mut p.queued,
                                rows(&data["queued"][&p.agent]),
                                rows(&data["queue_seqs"][&p.agent]),
                                (p.state == "running").then(|| rows(&data["events"][&p.agent])),
                                |seq| Self::load_queued(self.target, id, &p.agent, seq, cx),
                            );
                        }
                        p.parent = row["parent"].as_str().map(|parent| {
                            let name = row["parent_title"]
                                .as_str()
                                .or_else(|| {
                                    rows(&self.sessions)
                                                .iter()
                                                .find(|r| r["id"] == parent)?["title"]
                                                .as_str()
                                })
                                .filter(|name| !name.is_empty())
                                .unwrap_or(parent);
                            (parent.to_owned(), format!("Go to parent: {name}").into())
                        });
                        if p.agent_cwd.as_deref() != row["cwd"].as_str() {
                            p.agent_cwd = row["cwd"].as_str().map(str::to_owned);
                        }
                    } else if fast {
                        continue;
                    }
                    if !p.history.received {
                        p.tool_view = self.settings.visibility_for(&p.agent);
                    }
                    p.track_unread(reading == Some(id), &self.workspace.reads);
                    p.snapshot(id, data, &mut self.workspace.reads, cx);
                    p.apply_revisions(data, cx);
                }
                self.ping_inbox.refresh(data);
                if self.ping_inbox.items.is_empty()
                    && self.panel.as_ref().is_some_and(|p| p.page == Page::Inbox)
                {
                    self.panel = None;
                    self.refocus_needed = true;
                }
                if !visible_batch {
                    // One at a time, so history never delays the chat being read.
                    if !self.panes.values().any(|p| p.history.loading.is_some()) {
                        for (&id, p) in &mut self.panes {
                            if p.is_chat() && p.deepen(id, cx) {
                                break;
                            }
                        }
                    }
                    self.notify_waits(data, active, cx);
                    if self.settings.sidebar_mode {
                        self.unread_alerts.active = active;
                        self.sync_alerts(cx);
                    }
                }
                for tab in &mut self.tabs {
                    if let Some(id) = tab.title_pane
                        && let Some(p) = self.panes.get(&id)
                        && !p.agent.is_empty()
                        && p.title != "New agent"
                    {
                        tab.session_title(id, &p.title);
                    }
                }
                if data["edits"]
                    .as_object()
                    .is_some_and(|changes| !changes.is_empty())
                    || data["events"].as_object().is_some_and(|events| {
                        events.values().any(|batch| {
                            rows(batch)
                                .iter()
                                .any(|e| e["kind"] == "assistant" || e["kind"] == "user")
                        })
                    })
                {
                    self.refresh_prs(cx);
                }
                if data["usage"].is_array() {
                    self.usage = data["usage"].take();
                }
                if data["crons"].is_array() {
                    self.crons = data["crons"].take();
                    self.sessions = data["sessions"].take();
                }
                if let Some(launch) = &mut self.startup {
                    launch.mark("snapshot_applied");
                }
                let placed = self.apply_placements(rows(&data["placements"]), cx);
                let sent = std::mem::take(&mut self.poll_after_send);
                if visible_batch {
                    // Use the newly applied cursors for visible chats and zero
                    // for the rest. No idle polling delay or duplicate history.
                    self.poll_snapshot(Poll::Restore);
                } else if placed
                    || first
                    || data["events"]
                        .as_object()
                        .is_some_and(|map| map.values().any(|events| rows(events).len() == 200))
                {
                    self.poll();
                } else if sent {
                    self.poll_snapshot(Poll::Fast);
                }
            }
        }
    }
    pub(super) fn submit(&mut self, cx: &mut Context<Self>) {
        let id = self.tabs[self.current].focus;
        let p = self.panes.get_mut(&id).unwrap();
        if !p.is_chat() {
            return;
        }
        let draft = p.input.read(cx);
        let message = draft.value();
        if message.trim().is_empty() {
            return;
        }
        if let Some(file) = draft.files.iter().find(|f| f.missing()) {
            self.error = Some(
                format!(
                    "{} isn’t on this device. Remove it or attach it again before sending.",
                    file.name
                )
                .into(),
            );
            return;
        }
        let key = match remote::key() {
            Ok(k) => k,
            Err(e) => {
                self.error = Some(e.to_string().into());
                return;
            }
        };
        let q = if p.agent.is_empty() {
            json!({"op":"spawn","desktop_pane":true,"key":key,"cwd":p.working_directory(&self.tabs[self.current]),"args":["-m",p.model,"-e",p.effort,"--",message]})
        } else {
            json!({"op":"send","key":key,"args":[p.agent,"--steer","--",message]})
        };
        if self.settings.sidebar_mode {
            p.sent_here = rail::now();
            p.sent = p.sent_here;
            p.updated = p.sent_here;
        }
        p.outbox.push(q, draft.files.clone());
        p.input.update(cx, |field, cx| {
            field.restore(String::new(), 0..0, false, vec![], cx)
        });
        if self.online && !p.continuing {
            p.outbox.pump(self.target, &self.tx, id, &p.agent);
        }
        p.latest(id, cx);
        if self.settings.sidebar_mode {
            self.reveal_tab(self.current);
        }
        cx.notify();
    }
    fn load_queued(host: Target, id: usize, agent: &str, seq: i64, cx: &mut Context<Self>) {
        let request = json!({"op":"transcript","agent":agent,"message":seq});
        cx.spawn(async move |view, cx| {
            let result = remote::metadata(host, request).await;
            let _ = view.update(cx, |v, cx| {
                let Some(message) = v
                    .panes
                    .get_mut(&id)
                    .and_then(|p| p.queued.iter_mut().find(|m| m.seq == Some(seq)))
                else {
                    return;
                };
                match result {
                    Ok(Value::String(text)) => message.body = Some(text.into()),
                    _ => v.error = Some("Could not load the full queued message.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn paste(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let id = self.tabs[self.current].focus;
        if let Some(input) = self.panes[&id].instruction_input() {
            input.update(cx, |field, cx| field.paste_text(w, cx));
            return;
        }
        if self.panes[&id].term.is_some() {
            if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                self.term_input(id, text, true);
            }
            return;
        }
        let p = self.panes.get_mut(&id).unwrap();
        if !p.is_chat() {
            return;
        }
        match attachments::paste(cx) {
            Ok(files) if files.is_empty() => {
                p.input.update(cx, |field, cx| field.paste_text(w, cx))
            }
            Ok(files) => p.input.update(cx, |field, cx| field.attach(files, w, cx)),
            Err(e) => self.error = Some(e.into()),
        }
    }
    pub(super) fn details(&self, id: usize, width: f32, cx: &mut Context<Self>) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let p = &self.panes[&id];
        if let Some(view) = &p.view {
            return view.details(cx);
        }
        let scale = self.bar_scale(cx);
        let compact = width < 320.;
        let override_level = self.settings.chat_visibility.get(&p.agent);
        let model = self.shown(Field::Model);
        let mut reserve = if override_level.is_some() { 80. } else { 0. };
        let picker = self.host_tabs && (self.target.is_mac() || p.agent.is_empty());
        if picker {
            reserve += 66.;
        }
        let remaining = width - reserve;
        let context = self.shown(Field::Context);
        let spend = self.shown(Field::Spend);
        let ring = self.settings.context_ring && context;
        let metrics = if self.usage.is_array() && (context || spend) {
            let parts = usage_parts(&self.usage, &p.agent, false);
            let used = &parts.context;
            let price = &parts.spend;
            let (tokens, cost) = if remaining < 470. {
                let tokens = used.split_once('/').map_or(used.as_str(), |(n, _)| n);
                let cost = match price.as_str() {
                    "Cost unavailable" => "$—",
                    _ => price.trim_end_matches(" API"),
                };
                (tokens, cost)
            } else {
                (used.as_str(), price.as_str())
            };
            let label = pair(tokens, cost, context && !ring, spend);
            let fraction = parts.fraction();
            let full = if ring {
                parts.context_tip()
            } else {
                parts.context
            };
            pair(&full, price, context, spend).map(|tip| (label, SharedString::from(tip), fraction))
        } else {
            None
        };
        let minimum = metrics.as_ref().map_or(0., |(label, _, _)| {
            let model_width = if model && remaining >= 200. { 48. } else { 0. };
            let ring_width = if ring {
                if spend { 22. } else { 16. }
            } else {
                0.
            };
            model_width
                + 12.
                + ring_width
                + 7. * label.as_ref().map_or(0, |s| s.chars().count()) as f32
        });
        let mut details = div()
            .flex()
            .flex_1()
            .justify_end()
            .text_size(unit(13. * scale))
            .min_w(unit((reserve + minimum) * scale))
            .overflow_hidden()
            .gap(unit(if compact { 6. } else { 10. } * scale))
            .items_center()
            .text_color(rgb(DIM));
        // Paging back through history must not flash a label in a hidden slot.
        if self.settings.show_latest_button {
            if p.history.loading.is_some() {
                details = details.child("Loading…");
            } else if !p.at_bottom() {
                details = details.child(
                    div()
                        .id(("latest", id))
                        .text_color(rgb(accent))
                        .cursor_pointer()
                        .child("Latest ↓")
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.panes.get_mut(&id).unwrap().latest(id, cx);
                            cx.notify();
                        })),
                );
            }
        }
        if let Some(level) = override_level {
            details = details.child(
                div()
                    .id(("chat-visibility", id))
                    .flex_none()
                    .cursor_pointer()
                    .text_color(rgb(accent))
                    .hover(|d| d.text_color(rgb(FG)))
                    .child(format!("Collapse {}", level.level()))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.tabs[v.current].focus = id;
                        v.show(Page::ChatCollapse, cx);
                        v.refocus_needed = true;
                        cx.notify();
                    })),
            );
        }
        #[cfg(target_os = "macos")]
        if picker {
            let here = self.target;
            details = details.child(
                div()
                    .id(("execution-host", id))
                    .flex_none()
                    .cursor_pointer()
                    .px(unit(3. * scale))
                    .rounded(unit(4. * scale))
                    .when(self.target.is_mac(), |d| d.text_color(rgb(accent)))
                    .hover(|d| d.text_color(rgb(FG)).bg(rgb(RULE)))
                    .child(format!("{} ▾", here.label()))
                    .tooltip(|_, cx| {
                        cx.new(|_| quota::Tip("Choose where to start a new chat".into()))
                            .into()
                    })
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.tabs[v.current].focus = id;
                        v.show(Page::Location, cx);
                        v.refocus(w, cx);
                    })),
            );
        }
        let label = if remaining < 400. || p.model.contains('/') {
            p.model.as_str()
        } else {
            self.models.name(&p.model)
        };
        let effort = match (&*p.effort, &p.resolved_effort) {
            ("auto", Some(level)) => format!("{level} (auto)"),
            _ => p.effort.clone(),
        };
        let show_effort =
            self.shown(Field::Effort) && (!model || remaining >= 400. || p.effort == "auto");
        let model_label = if self.settings.context_ring && model && show_effort {
            Some(format!("{label}, {effort}"))
        } else {
            pair(label, &effort, model, show_effort)
        };
        details
            .when_some(model_label, |d, text| {
                d.child(
                    div()
                        .id(("model", id))
                        .ml(unit(4. * scale))
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(accent)))
                        .child(text)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.tabs[v.current].focus = id;
                            v.show(if !model { Page::Effort } else { Page::Model }, cx);
                            v.refocus_needed = true;
                            cx.notify();
                        })),
                )
            })
            .when(self.shown(Field::Pulls) && remaining >= 520., |d| {
                d.child(
                    div()
                        .id(("prs", id))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(FG)))
                        .child("PRs")
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.tabs[v.current].focus = id;
                            v.show(Page::Pulls, cx);
                            v.refocus(w, cx);
                        })),
                )
            })
            .when_some(metrics, |d, (label, text, fraction)| {
                d.child(
                    div()
                        .id(("usage", id))
                        .cursor_pointer()
                        .flex_none()
                        .px(unit(4. * scale))
                        .hover(|d| d.text_color(rgb(FG)))
                        .tooltip(move |_, cx| cx.new(|_| quota::Tip(text.clone())).into())
                        .when(ring, |d| {
                            d.flex()
                                .items_center()
                                .gap(unit(6. * scale))
                                .child(context_ring(scale, fraction, accent))
                        })
                        .children(label)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.tabs[v.current].focus = id;
                            v.show(Page::SessionUsage, cx);
                            v.refocus_needed = true;
                        })),
                )
            })
    }
    pub fn focus_existing(&mut self, id: usize) {
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if t.tree.contains(id) {
                t.focus = id;
                self.select(i);
                break;
            }
        }
    }
    pub(super) fn open_chat_link(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        let id = id.to_ascii_lowercase();
        if self.panes.values().any(|p| p.agent == id) || self.session_row(&id).is_some() {
            self.open(&id, w, cx);
            return;
        }
        // A pasted link need not belong to this host. Resolve short addresses
        // and reject missing targets before adding a pane to the workspace.
        let host = self.target;
        cx.spawn_in(w, async move |view, cx| {
            let result = remote::metadata(host, json!({"op":"show", "args":[id]})).await;
            let _ = view.update_in(cx, |v, w, cx| match result {
                Ok(row) if s(&row["id"]).starts_with(&id) => v.open(s(&row["id"]), w, cx),
                _ => {
                    v.error = Some(format!("Could not open chat {id} on this host").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub fn open(&mut self, agent: &str, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((&id, _)) = self.panes.iter().find(|(_, p)| p.agent == agent) {
            self.focus_existing(id);
        } else {
            let history = if self.settings.sidebar_mode {
                self.session_row(agent)
            } else {
                None
            };
            let row = history.or_else(|| {
                rows(&self.session_results["rows"])
                    .iter()
                    .chain(rows(&self.sessions))
                    .find(|r| r["id"] == agent)
            });
            let sent = history.map(rail::sent);
            let title = row.map(|r| s(&r["title"]).to_owned());
            let tab = &self.tabs[self.current];
            let cwd = row.and_then(|r| r["cwd"].as_str());
            let id = if self.panes[&tab.focus].blank(cx) {
                tab.focus
            } else {
                self.new_tab("New session", cwd.unwrap_or(&tab.cwd).to_owned(), cx)
            };
            let pane = self.panes.get_mut(&id).unwrap();
            pane.agent = agent.into();
            if let Some(sent) = sent {
                pane.sent = sent;
            }
            let t = &mut self.tabs[self.current];
            if let Some(title) = title {
                t.session_title(id, &title.into());
            }
            if self.settings.sidebar_mode {
                self.reveal_tab(self.current);
            }
            self.poll();
        }
        self.refocus(w, cx);
    }
}

#[cfg(test)]
mod restore_tests {
    use super::{Layout, Poll, Tab};

    #[test]
    fn fast_refresh_skips_only_idle_hidden_chats_between_full_sweeps() {
        use std::time::Duration;
        let mut tab = Tab::new("Workspace", 2, String::new());
        tab.tree = Layout::pair(Layout::Pane(1), Layout::Pane(2), true, 0.5);
        assert_eq!(Poll::periodic(None), Poll::Live);
        let fast = Poll::periodic(Some(Duration::from_millis(160)));
        assert_eq!(fast, Poll::Fast);
        assert!(fast.includes(&tab, 1, false));
        assert!(fast.includes(&tab, 2, false));
        assert!(fast.includes(&tab, 3, true));
        assert!(!fast.includes(&tab, 3, false));
        tab.zoom = true;
        assert!(!fast.includes(&tab, 1, false));
        assert!(fast.includes(&tab, 2, false));
        let sweep = Poll::periodic(Some(Duration::from_millis(640)));
        assert_eq!(sweep, Poll::Live);
        assert!(sweep.includes(&tab, 3, false));
        assert!(!Poll::Visible.includes(&tab, 3, true));
        assert!(Poll::Restore.includes(&tab, 3, false));
    }

    #[test]
    fn visible_first_only_when_both_batches_have_chats() {
        let mut tab = Tab::new("Workspace", 2, String::new());
        tab.tree = Layout::pair(Layout::Pane(1), Layout::Pane(2), true, 0.5);
        assert_eq!(tab.restore_poll([1, 2, 3].into_iter()), Poll::Visible);
        assert_eq!(tab.restore_poll([1, 2].into_iter()), Poll::Restore);
        assert_eq!(tab.restore_poll([3, 4].into_iter()), Poll::Restore);
        assert_eq!(tab.restore_poll([].into_iter()), Poll::Restore);
        tab.zoom = true;
        assert_eq!(tab.restore_poll([1, 2].into_iter()), Poll::Visible);
        assert!(tab.visible(2));
        assert!(!tab.visible(1));
    }
}
