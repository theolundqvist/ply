use super::*;
use remote::Update;
use std::time::Duration;
const SNAPSHOT: usize = usize::MAX;
pub const FORK: usize = usize::MAX - 1;
pub const JOBS: usize = usize::MAX - 2;
pub const MCP: usize = usize::MAX - 3;
pub fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
pub fn usage(data: &Value, id: &str, cron: bool) -> String {
    let mut cost = Some(0.);
    let mut last = 0;
    let mut tokens = None;
    for row in rows(data)
        .iter()
        .filter(|r| r[if cron { "cron" } else { "agent" }] == id)
    {
        cost = cost.zip(row["usd"].as_f64()).map(|(a, b)| a + b);
        if let Some(seq) = row["last"].as_i64().filter(|&x| x > last) {
            last = seq;
            tokens = row["tokens"].as_u64();
        }
    }
    let price = cost
        .map(|v| format!("${v:.3}"))
        .unwrap_or_else(|| "cost unavailable".into());
    if cron {
        return price;
    }
    format!(
        "{} context  ·  {price}",
        tokens
            .map(|n| format!("{:.1}K", n as f64 / 1000.))
            .unwrap_or_else(|| if last == 0 { "0K" } else { "—" }.into())
    )
}
impl Pane {
    pub(super) fn new(settings: &Preferences, cx: &mut App) -> Self {
        Self {
            attachments: vec![],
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
            stream: String::new(),
            pending: None,
            scroll: ScrollHandle::new(),
            input: cx.new(|cx| TextInput::new(SharedString::default(), cx)),
            state: "idle".into(),
            page: None,
        }
    }
    fn append(&mut self, events: &Value) {
        let follow =
            self.page.is_none() && self.scroll.max_offset().y + self.scroll.offset().y <= px(2.);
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
                _ => {
                    if matches!(kind, "assistant" | "error") {
                        self.stream.clear();
                    }
                    if !body.trim().is_empty() {
                        if kind == "assistant" {
                            self.last_reply = Some(body.to_owned());
                        }
                        if kind == "output"
                            && let Some(last) = self.blocks.last_mut().filter(|b| b.is_output())
                        {
                            last.append_output(body);
                        } else if kind == "user" && !rows(&e["data"]).is_empty() {
                            let files = rows(&e["data"])
                                .iter()
                                .filter_map(|v| v["name"].as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.blocks
                                .push(Block::new(kind, &format!("{body}\n\nAttachments: {files}")));
                        } else {
                            self.blocks.push(Block::new(kind, body));
                        }
                    }
                }
            }
        }
        if follow {
            self.scroll.scroll_to_bottom();
        }
    }
    pub fn seek(&mut self, index: usize) {
        self.interrupt_scroll = cfg!(target_os = "macos");
        self.page = Some(index);
        self.scroll = ScrollHandle::new();
        self.scroll.scroll_to_top_of_item(index);
    }
    pub(super) fn jump(&mut self, next: bool) {
        let top = self.scroll.top_item();
        let from = self.page.unwrap_or(top);
        let target = if next {
            (from + 1..self.blocks.len()).find(|&i| self.blocks[i].user)
        } else {
            let end = if self.page.is_none()
                && self.scroll.offset().y + self.scroll.max_offset().y <= px(1.)
            {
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
            self.page = None;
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
            loop {
                let Ok(delay) = view.update(cx, |v, _| {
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
        if !self.online || self.polling {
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
            Update::Connected(info) => {
                self.online = true;
                self.error = None;
                self.models = info["models"].clone();
                self.poll();
            }
            Update::Offline(e) => {
                self.online = false;
                self.error = Some(e.into());
            }
            Update::Reply(id, mut reply) => {
                if id == SNAPSHOT {
                    self.polling = false;
                }
                if let Some(err) = reply["error"].as_str() {
                    self.error = Some(err.to_string().into());
                    if let Some(p) = self.panes.get_mut(&id) {
                        p.pending = None;
                        if let Some(t) = &mut p.term {
                            t.failed();
                        }
                    }
                    return;
                }
                let data = &mut reply["ok"];
                if id == MCP {
                    self.mcp = data.take();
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
                        if let Err(err) = t.reply(data, id, &self.tx) {
                            self.error = Some(err.into());
                        }
                        return;
                    }
                    self.error = None;
                    if let Some(p) = self.panes.get_mut(&id) {
                        if data["accepted"] == true {
                            p.agent = s(&data["id"]).into();
                            p.state = "running".into();
                            p.attachments.clear();
                            if p.pending.take().as_deref() == Some(p.input.read(cx).value()) {
                                p.input = cx.new(|cx| TextInput::new(SharedString::default(), cx));
                                self.refocus_needed = true;
                            }
                            p.page = None;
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
                        p.parent = row["parent"].is_string();
                        p.cwd = s(&row["cwd"]).into();
                    }
                    if let Some(events) = data["events"].get(&p.agent) {
                        p.append(events);
                    }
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
        let text = p.input.read(cx).value();
        if text.trim().is_empty() && p.attachments.is_empty() {
            return;
        }
        let names;
        let message = if text.trim().is_empty() {
            names = p
                .attachments
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            &names
        } else {
            text
        };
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
            json!({"op":"send","key":key,"args":[p.agent,"--",message]})
        };
        match remote::send(&self.tx, id, q, &p.attachments) {
            Ok(()) => p.pending = Some(text.to_owned()),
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
            Ok(files) if p.pending.is_none() => p.attachments.extend(files),
            Ok(_) => self.error = Some("Wait for the current upload to finish".into()),
            Err(e) => self.error = Some(e.into()),
        }
    }
    pub(super) fn details(&self, id: usize, width: f32, cx: &mut Context<Self>) -> Div {
        let p = &self.panes[&id];
        let name = s(&self.models["models"][&p.model]);
        let label = if name.is_empty() {
            p.model.clone()
        } else {
            name.to_owned()
        };
        let show_usage = self.settings.metrics && width >= 470.;
        div()
            .flex()
            .min_w_0()
            .overflow_hidden()
            .gap(px(10.))
            .items_center()
            .text_color(rgb(DIM))
            .child(
                div()
                    .id(("model", id))
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(CYAN)))
                    .child(if width < 400. {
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
            .when(show_usage, |d| d.child(usage(&self.usage, &p.agent, false)))
            .when(
                width >= 520. && p.blocks.iter().any(|b| !b.pr_links().is_empty()),
                |d| {
                    d.child(
                        div()
                            .id(("prs", id))
                            .cursor_pointer()
                            .text_color(rgb(0x00b4ff))
                            .child("PRs")
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.tabs[v.current].focus = id;
                                v.show(Page::Pulls, cx);
                                v.refocus(w, cx);
                            })),
                    )
                },
            )
            .when_some(p.started, |d, start| {
                let elapsed = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64)
                    .saturating_sub(start)
                    / 1000;
                d.child(div().text_color(rgb(CYAN)).child(format!(
                    "{}:{:02}",
                    elapsed / 60,
                    elapsed % 60
                )))
            })
            .when(p.state == "running", |d| {
                d.child(
                    div()
                        .id(("cancel", id))
                        .cursor_pointer()
                        .text_color(rgb(CYAN))
                        .child("Stop")
                        .on_click(cx.listener(move |v, _, _, _| {
                            let _ =
                                v.tx.send((id, json!({"op":"stop","args":[v.panes[&id].agent]})));
                        })),
                )
            })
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
            let id = self.new_pane(cx);
            self.panes.get_mut(&id).unwrap().agent = agent.into();
            let mut t = Tab::new("session", id);
            if let Some(row) = rows(&self.sessions).iter().find(|r| r["id"] == agent) {
                t.title = s(&row["title"]).to_owned().into();
            }
            self.tabs.push(t);
            self.select(self.tabs.len() - 1);
            self.poll();
        }
        self.refocus(w, cx);
    }
}
