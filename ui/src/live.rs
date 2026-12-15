use super::*;
use remote::Update;
use std::time::Duration;
const SNAPSHOT: usize = usize::MAX;
pub const FORK: usize = usize::MAX - 1;
pub const JOBS: usize = usize::MAX - 2;
pub const SESSIONS: usize = usize::MAX - 7;
pub const QUOTA: usize = usize::MAX - 8;
pub const CATALOG: usize = usize::MAX - 6;
pub fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn tokens_short(n: u64) -> String {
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
}

impl Price {
    fn add(&mut self, row: &Value) {
        if let Some(full) = row["usd"].as_f64() {
            self.subtotal += full;
        } else {
            self.subtotal += row["priced_usd"].as_f64().unwrap_or_default();
            self.missing += row["unpriced_calls"].as_u64().unwrap_or(1);
        }
    }
    fn label(&self) -> String {
        match (self.missing, self.subtotal) {
            (0, n) => format!("${n:.1}"),
            (_, 0.) => "Unpriced".into(),
            (_, n) => format!("≥${n:.1}"),
        }
    }
}

pub fn breakdown(data: &Value, id: &str) -> Vec<(&'static str, String)> {
    let calls = || rows(data).iter().filter(|r| r["agent"] == id);
    let mut result = Vec::new();
    for (name, key) in [
        ("Input including cache", "input"),
        ("Cache reads", "cached"),
        ("Cache writes", "written"),
        ("Output", "output"),
    ] {
        let total: Option<u64> = calls().map(|r| r[key].as_u64()).sum();
        result.push((
            name,
            total.map_or_else(|| "—".into(), |n| format!("{n} tokens")),
        ));
    }
    let mut price = Price::default();
    for row in calls() {
        price.add(row);
    }
    result.push(("Estimated API equivalent", price.label()));
    if price.missing > 0 {
        result.push(("Unpriced requests", price.missing.to_string()));
    }
    result
}

pub fn usage(data: &Value, id: &str, cron: bool) -> String {
    let mut cost = Price::default();
    let mut last = 0;
    let mut tokens = None;
    let mut capacity = None;
    for row in rows(data)
        .iter()
        .filter(|r| r[if cron { "cron" } else { "agent" }] == id)
    {
        cost.add(row);
        if let Some(seq) = row["last"].as_i64().filter(|&x| x >= last) {
            last = seq;
            tokens = row["tokens"].as_u64();
            capacity = row["capacity"].as_u64();
        }
    }
    let price = format!("{} API", cost.label());
    if cron {
        return price;
    }
    let used = tokens
        .map(tokens_short)
        .unwrap_or_else(|| if last == 0 { "0" } else { "—" }.into());
    let limit = capacity.map(tokens_short).unwrap_or_else(|| "—".into());
    format!("{used}/{limit} · {price}")
}
impl Pane {
    pub(super) fn new(settings: &Preferences, cx: &mut App) -> Self {
        Self {
            term: None,
            parent: false,
            cwd: settings.folder.clone(),
            last_reply: None,
            started: None,
            interrupt_scroll: false,
            agent: String::new(),
            title: "New agent".into(),
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            cursor: 0,
            blocks: vec![],
            stream: Default::default(),
            pending: None,
            scroll: ScrollHandle::new(),
            input: cx.new(TextInput::composer),
            state: "idle".into(),
            activity: String::new(),
            smooth: None,
            following: true,
            expanded: Default::default(),
            restore_offset: None,
            page: None,
        }
    }
    pub(super) fn append(&mut self, events: &Value, mut unmatched: impl FnMut(&Value)) {
        let follow = self.at_bottom();
        let previous = self.cursor;
        for e in rows(events) {
            let seq = e["seq"].as_i64().unwrap();
            if seq <= self.cursor {
                continue;
            }
            self.cursor = seq;
            let body = s(&e["body"]);
            let kind = s(&e["kind"]);
            match kind {
                "delta" => self.stream.push_str(body),
                "end" => self.stream.clear(),
                "media" => self.blocks.push(Block::media(&e["data"])),
                "shell" | "tool_call" => {
                    self.stream.working = true;
                    self.blocks.push(Block::tool(e, body));
                }
                "output" | "tool_result" | "tool" => {
                    if !self
                        .blocks
                        .iter_mut()
                        .rev()
                        .any(|b| b.append_result(e, body))
                    {
                        unmatched(e);
                    }
                }
                "user" => {
                    let files = rows(&e["data"]);
                    if !body.trim().is_empty() || !files.is_empty() {
                        self.blocks.push(Block::new(kind, body));
                        self.blocks.extend(files.iter().map(Block::media));
                    }
                }
                "assistant" | "error" => {
                    self.stream.clear();
                    self.stream.working = e["calls"].as_u64().is_some_and(|n| n > 0);
                    if !body.trim().is_empty() {
                        if kind == "assistant" && !self.stream.working {
                            self.last_reply = Some(body.to_owned());
                        }
                        let mut block = Block::new(kind, body);
                        block.work = self.stream.working;
                        self.blocks.push(block);
                    }
                }
                _ => (),
            }
        }
        if follow && self.cursor != previous {
            if previous == 0
                || self.scroll.bounds().size.height == px(0.)
                || rows(events).len() == 200
            {
                self.smooth = None;
                self.scroll.scroll_to_bottom();
            } else {
                self.smooth = Some(std::time::Instant::now());
            }
        }
    }

    pub fn seek(&mut self, index: usize) {
        self.interrupt_scroll = cfg!(target_os = "macos");
        self.smooth = None;
        self.page = Some(index);
        self.following = false;
        let row = self.reveal(index);
        self.scroll = ScrollHandle::new();
        self.scroll.scroll_to_top_of_item(row);
    }

    pub(super) fn jump(&mut self, next: bool) {
        if next && self.at_bottom() {
            return;
        }
        let from = self.page.unwrap_or_else(|| self.top_block());
        let target = if next {
            (from + 1..self.blocks.len()).find(|&i| self.blocks[i].user)
        } else {
            let end = if self.at_bottom() {
                self.blocks.len()
            } else {
                from
            };
            (0..end).rev().find(|&i| self.blocks[i].user)
        };
        if let Some(i) = target {
            self.seek(i);
        } else if next {
            self.interrupt_scroll = cfg!(target_os = "macos");
            self.smooth = None;
            self.page = None;
            self.following = true;
            self.scroll = ScrollHandle::new();
            self.scroll.scroll_to_bottom();
        }
    }
}
impl Preview {
    pub(super) fn listen(rx: async_channel::Receiver<Update>, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            while let Ok(update) = rx.recv().await {
                if view
                    .update(cx, |v, cx| {
                        let empty_read=matches!(&update,Update::Reply(_,r) if r["ok"]["base64"]=="" && r["ok"]["eof"]==false);
                        v.update_live(update, cx);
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
                        if v.online
                            && v.panel.as_ref().is_some_and(|p| {
                                matches!(p.page, Page::Usage | Page::Accounts | Page::AddAccount)
                            })
                            && quota_check.elapsed()
                                >= Duration::from_secs(
                                    if v.quota.data["sampled"].as_i64().unwrap_or_default() == 0 {
                                        2
                                    } else {
                                        15
                                    },
                                )
                        {
                            quota_check = tick;
                            let _ = v.tx.send((
                                QUOTA,
                                json!({"op":"quota","after":v.quota.data["sampled"]}),
                            ));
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
                        .any(|p| p.state == "running" || p.pending.is_some());
                    if last.elapsed() >= Duration::from_millis(if active { 150 } else { 1200 }) {
                        v.poll();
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
    pub fn poll(&mut self) {
        if !self.online || self.polling || !self.workspace.loaded {
            return;
        }
        let mut opened = json!({});
        for p in self.panes.values().filter(|p| !p.agent.is_empty()) {
            opened[&p.agent] = json!(p.cursor);
        }
        let directory = self.initial || self.panel.as_ref().is_some_and(|p| p.page.directory());
        self.polling = self
            .tx
            .send((
                SNAPSHOT,
                json!({"op":"desktop","opened":opened,"directory":directory}),
            ))
            .is_ok();
    }
    fn update_live(&mut self, u: Update, cx: &mut Context<Self>) {
        match u {
            Update::Connected(mut info) => {
                self.online = true;
                self.error = None;
                self.models.extend(info["models"].take());
                self.filter_models(cx);
                if self.workspace.loaded {
                    self.poll();
                    self.recover_import();
                } else {
                    let _ = self.tx.send((workspace::LOAD, json!({"op":"workspace"})));
                }
            }
            Update::Offline(e) => {
                self.online = false;
                self.error = Some(e.into());
            }
            Update::Reply(id, mut reply) => {
                if matches!(id, import::STATUS | import::CONTINUE) {
                    self.import_reply(id, reply, cx);
                    return;
                }
                if id == CATALOG {
                    self.models.receive(reply);
                    self.filter_models(cx);
                    return;
                }
                if id == workspace::SAVE || id == workspace::LOAD {
                    self.workspace_reply(id, reply, cx);
                    if id == workspace::LOAD && self.workspace.loaded {
                        self.recover_import();
                    }
                    return;
                }
                if id == SNAPSHOT {
                    self.polling = false;
                }
                if let Some(err) = reply["error"].as_str() {
                    self.error = Some(err.to_string().into());
                    if let Some(p) = self.panes.get_mut(&id) {
                        p.pending = None;
                        if let Some(t) = &mut p.term {
                            t.failed();
                            if t.job.is_empty() {
                                p.term = None;
                                p.title = "New agent".into();
                                self.refocus_needed = true;
                            }
                        }
                    }
                    return;
                }
                let data = &mut reply["ok"];
                if id == QUOTA {
                    if data.is_object() {
                        self.quota.data = data.take();
                    }
                    return;
                }
                if id == SESSIONS {
                    if self.panel.as_ref().is_some_and(|p| {
                        p.page == Page::Sessions && data["query"] == p.input.read(cx).value().trim()
                    }) {
                        self.session_results = data.take();
                    }
                    return;
                }
                if id == JOBS {
                    self.jobs = data.take();
                    return;
                }
                if id == FORK {
                    let pane = self.new_pane(cx);
                    self.panes.get_mut(&pane).unwrap().agent = s(&data["id"]).into();
                    self.tabs.push(Tab::new("Fork", pane));
                    self.select(self.tabs.len() - 1);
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
                        if data["accepted"] == true {
                            p.agent = s(&data["id"]).into();
                            p.state = "running".into();
                            if p.pending.take().as_deref() == Some(p.input.read(cx).value()) {
                                p.input = cx.new(TextInput::composer);
                                self.refocus_needed = true;
                            }
                            p.page = None;
                            p.following = true;
                            p.scroll.scroll_to_bottom();
                        }
                        if let Some(m) = data["model"].as_str() {
                            p.model = m.to_owned();
                        }
                    }
                    self.poll();
                    return;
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
                        && p.pending.is_none()
                        && p.input.read(cx).value().is_empty()
                    {
                        p.agent = s(&row["id"]).into();
                    }
                }
                for p in self.panes.values_mut() {
                    if p.agent.is_empty() {
                        continue;
                    }
                    if let Some(row) = rows(&data["sessions"]).iter().find(|r| r["id"] == p.agent) {
                        p.title = s(&row["title"]).to_owned().into();
                        p.model = s(&row["model"]).into();
                        p.effort = s(&row["effort"]).into();
                        p.state = s(&row["state"]).into();
                        p.started = row["started"].as_u64();
                        p.activity = s(&row["activity"]).into();
                        p.parent = row["parent"].is_string();
                        p.cwd = s(&row["cwd"]).into();
                    }
                    if let Some(events) = data["events"].get(&p.agent) {
                        p.append(events, |_| {});
                        if rows(events).len() < 200
                            && let Some(y) = p.restore_offset.take()
                        {
                            p.smooth = None;
                            p.scroll = ScrollHandle::new();
                            p.scroll.set_offset(point(px(0.), px(y)));
                        }
                    }
                }
                if data["events"].as_object().is_some_and(|events| {
                    events.values().any(|batch| {
                        rows(batch)
                            .iter()
                            .any(|e| e["kind"] == "assistant" || e["kind"] == "user")
                    })
                }) {
                    self.refresh_prs(cx);
                }
                if data["usage"].is_array() {
                    self.usage = data["usage"].take();
                }
                if data["crons"].is_array() {
                    self.crons = data["crons"].take();
                    self.sessions = data["sessions"].take();
                }
                if first
                    || data["events"]
                        .as_object()
                        .is_some_and(|map| map.values().any(|events| rows(events).len() == 200))
                {
                    self.poll();
                }
            }
        }
    }
    pub(super) fn submit(&mut self, cx: &App) {
        let id = self.tabs[self.current].focus;
        let p = self.panes.get_mut(&id).unwrap();
        if p.pending.is_some() {
            return;
        }
        let draft = p.input.read(cx);
        let message = draft.value();
        if message.trim().is_empty() {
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
            json!({"op":"spawn","key":key,"cwd":p.cwd,"args":["-m",p.model,"-e",p.effort,"--",message]})
        } else {
            json!({"op":"send","key":key,"args":[p.agent,"--steer","--",message]})
        };
        match remote::send(&self.tx, id, q, &draft.files) {
            Ok(()) => p.pending = Some(message.to_owned()),
            Err(e) => self.error = Some(e.into()),
        }
    }
    pub fn paste(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let id = self.tabs[self.current].focus;
        if self.panes[&id].term.is_some() {
            if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                self.term_input(id, text, true);
            }
            return;
        }
        let p = self.panes.get_mut(&id).unwrap();
        match attachments::paste(cx) {
            Ok(files) if files.is_empty() => {
                p.input.update(cx, |field, cx| field.paste_text(w, cx))
            }
            Ok(mut files) if p.pending.is_none() => p.input.update(cx, |field, cx| {
                for file in &mut files {
                    file.prepare(cx);
                }
                field.attach(files, w, cx);
            }),
            Ok(_) => self.error = Some("Wait for the current upload to finish".into()),
            Err(e) => self.error = Some(e.into()),
        }
    }
    pub(super) fn details(&self, id: usize, width: f32, cx: &mut Context<Self>) -> Div {
        let p = &self.panes[&id];
        let running = p.state == "running";
        let sending = p.pending.is_some();
        let live = running || sending || p.activity == "Queued";
        let compact = width < 320.;
        let reserve = if running {
            if compact { 160. } else { 195. }
        } else if live {
            80.
        } else {
            0.
        };
        let remaining = width - reserve;
        let mut details = div()
            .flex()
            .min_w(unit(reserve))
            .overflow_hidden()
            .gap(unit(if compact { 6. } else { 10. }))
            .items_center()
            .text_color(rgb(DIM));
        if live {
            let activity = if running {
                match p.activity.as_str() {
                    _ if p.thinking() => "",
                    "Running tool" if compact => "Tool",
                    activity => activity,
                }
            } else if sending {
                "Sending…"
            } else {
                "Queued"
            };
            let status = if running && let Some(start) = p.started {
                let now = std::time::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .as_millis() as u64;
                let seconds = now.saturating_sub(start) / 1000;
                let prefix = if activity.is_empty() { "" } else { " " };
                format!("{activity}{prefix}{}:{:02}", seconds / 60, seconds % 60)
            } else {
                activity.to_owned()
            };
            let badge = div()
                .flex_none()
                .flex()
                .items_center()
                .gap(unit(5.))
                .px(unit(5.))
                .rounded(unit(4.))
                .bg(rgb(0x2c2c2c))
                .text_color(rgb(ACCENT))
                .text_size(unit(if compact { 12. } else { 14. }))
                .child(div().size(unit(6.)).rounded_full().bg(rgb(ACCENT)))
                .child(status);
            details = details.child(badge).when(running, |d| {
                d.child(
                    div()
                        .id(("cancel", id))
                        .flex_none()
                        .cursor_pointer()
                        .text_color(rgb(FG))
                        .hover(|d| d.text_color(rgb(0xff9285)))
                        .child("Stop")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |v, _, _, _| {
                            let _ =
                                v.tx.send((id, json!({"op":"stop","args":[v.panes[&id].agent]})));
                        })),
                )
            });
        }
        let label = if p.model.contains('/') {
            p.model.as_str()
        } else {
            self.models.name(&p.model)
        };
        details
            .child(
                div()
                    .id(("model", id))
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(ACCENT)))
                    .child(if remaining < 400. {
                        p.model.clone()
                    } else {
                        format!("{label} · {}", p.effort)
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.tabs[v.current].focus = id;
                        v.show(Page::Model, cx);
                        v.refocus_needed = true;
                        cx.notify();
                    })),
            )
            .when(self.settings.metrics && remaining >= 470., |d| {
                d.child(
                    div()
                        .id(("usage", id))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(ACCENT)))
                        .child(usage(&self.usage, &p.agent, false))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.tabs[v.current].focus = id;
                            v.show(Page::SessionUsage, cx);
                            v.refocus_needed = true;
                        })),
                )
            })
            .when(
                remaining >= 520. && p.blocks.iter().any(|b| !b.pr_links().is_empty()),
                |d| {
                    d.child(
                        div()
                            .id(("prs", id))
                            .cursor_pointer()
                            .text_color(rgb(ACCENT))
                            .child("PRs")
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.tabs[v.current].focus = id;
                                v.show(Page::Pulls, cx);
                                v.refocus(w, cx);
                            })),
                    )
                },
            )
    }
    pub fn focus_existing(&mut self, id: usize) {
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let mut rects = vec![];
            t.tree.arrange(
                Rect {
                    min: [0.; 2],
                    max: [1.; 2],
                },
                &mut rects,
                &mut vec![],
            );
            if rects.iter().any(|p| p.0 == id) {
                t.focus = id;
                self.select(i);
                break;
            }
        }
    }
    pub fn open(&mut self, agent: &str, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((&id, _)) = self.panes.iter().find(|(_, p)| p.agent == agent) {
            self.focus_existing(id);
        } else {
            let focus = self.tabs[self.current].focus;
            let reuse = self.panes[&focus].blank(cx);
            let id = if reuse { focus } else { self.new_pane(cx) };
            self.panes.get_mut(&id).unwrap().agent = agent.into();
            if !reuse {
                self.tabs.push(Tab::new("New session", id));
                self.select(self.tabs.len() - 1);
            }
            let t = &mut self.tabs[self.current];
            if matches!(t.tree, Layout::Pane(_))
                && t.title == "New session"
                && let Some(row) = rows(&self.session_results["rows"])
                    .iter()
                    .chain(rows(&self.sessions))
                    .find(|r| r["id"] == agent)
            {
                t.title = s(&row["title"]).to_owned().into();
            }
            self.poll();
        }
        self.refocus(w, cx);
    }
}
