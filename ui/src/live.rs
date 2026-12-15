use super::*;
use remote::Update;
use std::time::Duration;
const SNAPSHOT: usize = usize::MAX;
fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn usage(data: &Value, id: &str, cron: bool) -> String {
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
            .map(|n| n.to_string())
            .unwrap_or_else(|| if last == 0 { "0" } else { "—" }.into())
    )
}
impl Pane {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            agent: String::new(),
            title: "New agent".into(),
            model: "astra".into(),
            effort: "high".into(),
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
                        self.blocks.push(Block::new(kind, body));
                    }
                }
            }
        }
        if follow {
            self.scroll.scroll_to_bottom();
        }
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
            self.page = Some(i);
            self.scroll.scroll_to_top_of_item(i);
        } else if next {
            self.page = None;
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
                        v.update_live(update, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            loop {
                let Ok(delay) = view.update(cx, |v, _| {
                    v.poll();
                    if v.panes
                        .values()
                        .any(|p| p.state == "running" || p.pending.is_some())
                    {
                        160
                    } else {
                        1300
                    }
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
    fn poll(&mut self) {
        if !self.online || self.polling {
            return;
        }
        let mut opened = json!({});
        for p in self.panes.values().filter(|p| !p.agent.is_empty()) {
            opened[&p.agent] = json!(p.cursor);
        }
        let directory = self.initial || self.panel.is_some();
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
                    }
                    return;
                }
                let data = &mut reply["ok"];
                if id != SNAPSHOT {
                    self.error = None;
                    if let Some(p) = self.panes.get_mut(&id) {
                        if data["accepted"] == true {
                            p.agent = s(&data["id"]).into();
                            p.state = "running".into();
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
                    if let Some(row) = rows(&data["sessions"])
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
        if text.trim().is_empty() {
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
            json!({"op":"spawn","key":key,"cwd":"/root/dev","args":["-m",p.model,"-e",p.effort,"--",text]})
        } else {
            json!({"op":"send","key":key,"args":[p.agent,"--",text]})
        };
        if self.tx.send((id, q)).is_ok() {
            p.pending = Some(text.to_owned());
        } else {
            self.error = Some("Bridge stopped".into());
        }
    }
    pub(super) fn toggle(&mut self, what: &'static str) {
        self.panel = if self.panel == Some(what) {
            None
        } else {
            Some(what)
        };
        self.poll();
    }
    pub(super) fn details(&self, id: usize, cx: &mut Context<Self>) -> Div {
        let p = &self.panes[&id];
        let name = s(&self.models["models"][&p.model]);
        let label = if name.is_empty() {
            p.model.clone()
        } else {
            name.to_owned()
        };
        let metrics = usage(&self.usage, &p.agent, false);
        div()
            .flex()
            .gap(px(10.))
            .items_center()
            .text_color(rgb(DIM))
            .child(
                div()
                    .id(("model", id))
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(CYAN)))
                    .child(format!("{label} · {}", p.effort))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.tabs[v.current].focus = id;
                        v.toggle("Model");
                        cx.notify();
                    })),
            )
            .child(metrics)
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
    pub(super) fn menu(
        &self,
        which: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut menu = div()
            .id("directory")
            .absolute()
            .top(px(27.))
            .right(px(5.))
            .max_h(relative(0.76))
            .w(px(480.))
            .max_w_full()
            .p(px(7.))
            .bg(rgb(0x1d2126))
            .border_1()
            .border_color(rgb(RULE))
            .overflow_y_scroll()
            .occlude();
        let focus = self.tabs[self.current].focus;
        let mut count = 0usize;
        if which == "Model" {
            for (i, m) in rows(&self.models["enabled"]).iter().enumerate() {
                let model = s(m).to_owned();
                let label = s(&self.models["models"][&model]).to_owned();
                let mut row = div()
                    .flex()
                    .gap(px(10.))
                    .px(px(6.))
                    .py(px(4.))
                    .child(div().flex_1().child(label));
                for (j, effort) in ["low", "medium", "high", "xhigh"].into_iter().enumerate() {
                    let m = model.clone();
                    row = row.child(
                        div()
                            .id(("choice", i * 4 + j))
                            .cursor_pointer()
                            .text_color(rgb(
                                if self.panes[&focus].model == m
                                    && self.panes[&focus].effort == effort
                                {
                                    CYAN
                                } else {
                                    DIM
                                },
                            ))
                            .hover(|d| d.text_color(rgb(FG)))
                            .child(effort)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                let p = v.panes.get_mut(&focus).unwrap();
                                if p.agent.is_empty() {
                                    p.model = m.clone();
                                    p.effort = effort.into();
                                } else {
                                    let _ = v.tx.send((
                                        focus,
                                        json!({"op":"model","args":[p.agent,"-m",m,"-e",effort]}),
                                    ));
                                }
                                v.panel = None;
                                v.refocus(w, cx);
                            })),
                    );
                }
                menu = menu.child(row);
            }
            return menu;
        }
        let cron = which == "Crons";
        for row in rows(if cron { &self.crons } else { &self.sessions }) {
            if !cron && (which == "Subagents") == row["parent"].is_null() {
                continue;
            }
            let id = s(&row["id"]);
            let metrics = usage(&self.usage, id, cron);
            let label = if cron {
                format!(
                    "{}  ·  {}  ·  {}",
                    if row["enabled"] == true {
                        "Active"
                    } else {
                        "Paused"
                    },
                    s(&row["prompt"]),
                    metrics
                )
            } else {
                format!(
                    "{}  ·  {}  ·  {}  ·  {}",
                    s(&row["title"]),
                    s(&row["model"]),
                    s(&row["state"]),
                    metrics
                )
            };
            let target = if cron {
                row["target"].as_str().or_else(|| {
                    rows(&self.usage)
                        .iter()
                        .filter(|u| u["cron"] == id)
                        .max_by_key(|u| u["last"].as_i64())
                        .map(|u| s(&u["agent"]))
                })
            } else {
                Some(id)
            };
            let mut item = div().id(("session", count)).p(px(6.)).child(label);
            if let Some(target) = target {
                let agent = target.to_owned();
                item = item
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(RULE)))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.panel = None;
                        v.open(&agent, w, cx);
                    }));
            }
            menu = menu.child(item);
            count += 1;
        }
        if count == 0 {
            menu = menu.child(format!("No {}", which.to_lowercase()));
        }
        menu
    }
    fn open(&mut self, agent: &str, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((&id, _)) = self.panes.iter().find(|(_, p)| p.agent == agent) {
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
