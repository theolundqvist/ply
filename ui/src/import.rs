use super::*;
use live::rows;
use serde::Deserialize;
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

mod panel;

pub(super) const STATUS: usize = usize::MAX - 9;
pub(super) const PREVIEW: usize = usize::MAX - 10;
pub(super) const CONTINUE: usize = usize::MAX - 11;
const MESSAGE: &str = "Moved to Plywake, continue.";

#[derive(Deserialize)]
struct Source {
    id: String,
    name: String,
    detail: String,
    found: usize,
    matched: usize,
}
impl Source {
    fn new_count(&self) -> usize {
        if self.id == "paseo" {
            0
        } else {
            self.found.saturating_sub(self.matched)
        }
    }
}

#[derive(Deserialize)]
struct Session {
    id: String,
    title: String,
    cwd: String,
    source: String,
    model: String,
    steps: usize,
    updated: i64,
    running: bool,
    blocked: Option<String>,
}
#[derive(Deserialize)]
struct Moved {
    agent: String,
    title: String,
    key: String,
}
#[derive(Default, Deserialize)]
struct Status {
    scanning: bool,
    busy: bool,
    progress: String,
    sources: Vec<Source>,
    sessions: Vec<Session>,
    moved: Vec<Moved>,
    errors: Vec<String>,
}

#[derive(Default)]
pub(super) struct Imports {
    status: Status,
    request: Option<&'static str>,
    checked: Option<Instant>,
    error: Option<String>,
    live: bool,
    excluded: BTreeSet<String>,
    selected: BTreeSet<String>,
    visible: Vec<usize>,
    scroll: UniformListScrollHandle,
    focus: Option<usize>,
    sending: VecDeque<(usize, String)>,
    accepted: Vec<String>,
    grouped: bool,
    history: bool,
}

impl Imports {
    fn busy(&self) -> bool {
        self.status.scanning || self.status.busy || !self.sending.is_empty()
    }
    fn editable(&self) -> bool {
        !self.busy() && self.request.is_none() && self.error.is_none()
    }
    fn sources(&self) -> impl Iterator<Item = &Source> {
        self.status
            .sources
            .iter()
            .filter(|s| !self.excluded.contains(&s.id))
    }
    fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.status
            .sessions
            .iter()
            .filter(|s| self.selected.contains(&s.id))
    }
    fn toggle(&mut self, index: usize) {
        if !self.editable() {
            return;
        }
        let (set, id) = if self.live {
            let row = &self.status.sessions[index];
            if row.blocked.is_some() {
                return;
            }
            (&mut self.selected, &row.id)
        } else {
            (&mut self.excluded, &self.status.sources[index].id)
        };
        if !set.remove(id) {
            set.insert(id.clone());
        }
    }
}

pub(super) struct Reading {
    id: String,
    title: String,
    pane: Pane,
    before: Option<i64>,
    more: bool,
    loading: Option<Task<()>>,
    error: Option<String>,
    unmatched: Value,
}
impl Reading {
    fn receive(&mut self, data: &Value) {
        let events = &data["events"];
        let pane = &mut self.pane;
        let old_rows = pane.row_count();
        let newer = std::mem::take(&mut pane.blocks);
        let stream = std::mem::take(&mut pane.stream);
        pane.cursor = 0;
        let mut pending = Vec::new();
        pane.append(events, |e| pending.push(e.clone()));
        // A result can arrive on the page after its call. Only retain unpaired results.
        pane.append(&self.unmatched, |e| pending.push(e.clone()));
        self.unmatched = Value::Array(pending);
        if self.before.is_some() {
            pane.stream = stream;
            let added = pane.blocks.len();
            pane.expanded = pane.expanded.iter().map(|i| i + added).collect();
            pane.page = pane.page.map(|i| i + added);
            pane.blocks.extend(newer);
            let boundary = pane.row_count().saturating_sub(old_rows);
            pane.scroll
                .scroll_to_top_of_item(boundary.saturating_sub(1));
        } else {
            pane.scroll.scroll_to_bottom();
        }
        self.before = rows(events).first().and_then(|e| e["seq"].as_i64());
        self.more = data["more"] == true && self.before.is_some();
    }
}

fn grid(ids: &[usize]) -> Layout {
    Layout::grid(ids, (ids.len() as f32).sqrt().ceil() as usize)
}

impl Preview {
    fn importing(&self) -> bool {
        self.panel.as_ref().is_some_and(|p| p.page == Page::Import)
    }
    pub(super) fn import_status(&self) -> Option<&'static str> {
        if self.importing() {
            return None;
        }
        let i = &self.imports;
        if i.error.is_some() || !i.status.errors.is_empty() {
            Some("Import · Review")
        } else if i.busy() || matches!(i.request, Some("move" | "history" | "ack")) {
            Some("Importing…")
        } else {
            None
        }
    }
    pub(super) fn show_import(&mut self, cx: &App) {
        self.filter_import(cx);
        if self.imports.error.is_none() {
            self.import_request("status");
        }
    }
    pub(super) fn recover_import(&mut self) {
        if !self.imports.accepted.is_empty() {
            return;
        }
        if !self.imports.grouped {
            self.imports.error = None;
        }
        if self.importing() || self.imports.busy() {
            self.import_request("status");
        } else {
            self.import_request("recover");
        }
    }
    pub(super) fn poll_import(&mut self) {
        let i = &self.imports;
        if self.online
            && self.workspace.loaded
            && i.error.is_none()
            && (i.busy()
                || (self.importing()
                    && i.checked
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))))
        {
            self.import_request("status");
        }
    }
    pub(super) fn acknowledge_moves(&mut self) {
        if !self.imports.accepted.is_empty() && self.imports.error.is_none() {
            self.import_request("ack");
        }
    }
    fn import_request(&mut self, action: &'static str) {
        let i = &mut self.imports;
        if i.request.is_some()
            || !i.sending.is_empty()
            || (action != "ack" && !i.accepted.is_empty())
        {
            return;
        }
        let mut q = json!({"op":"import","action":action});
        match action {
            "recover" => {
                q["action"] = "status".into();
                q["recover"] = true.into();
            }
            "move" if i.editable() && !i.selected.is_empty() => {
                q["ids"] = i.sessions().map(|s| Value::from(s.id.as_str())).collect();
            }
            "history" if i.editable() && i.sources().next().is_some() => {
                q["sources"] = i.sources().map(|s| Value::from(s.id.as_str())).collect();
            }
            "history" | "move" => return,
            "scan" if i.busy() => return,
            "ack" => q["ids"] = json!(i.accepted),
            _ => (),
        }
        if self.tx.send((STATUS, q)).is_ok() {
            if matches!(action, "scan" | "history" | "move") {
                i.history = action == "history";
            }
            i.request = Some(action);
        } else {
            i.error = Some("Import connection closed. Restart Plywake to reconnect.".into());
        }
    }
    fn retry_import(&mut self) {
        if self.imports.request.is_some() || !self.imports.sending.is_empty() {
            return;
        }
        let action = if !self.imports.accepted.is_empty() {
            "ack"
        } else if self.imports.grouped || self.imports.error.is_some() {
            "status"
        } else if self.imports.history {
            "history"
        } else {
            "scan"
        };
        self.imports.error = None;
        self.import_request(action);
    }
    pub(super) fn filter_import(&mut self, cx: &App) {
        self.imports.focus = None;
        self.imports.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.refresh_filter(cx);
    }
    fn refresh_filter(&mut self, cx: &App) {
        let Some(menu) = self.panel.as_ref().filter(|p| p.page == Page::Import) else {
            return;
        };
        let query = menu.input.read(cx).value().trim().to_lowercase();
        let i = &mut self.imports;
        i.visible.clear();
        for (index, row) in i.status.sessions.iter().enumerate() {
            if !query.is_empty() {
                let search = format!("{} {} {} {}", row.title, row.cwd, row.source, row.model)
                    .to_lowercase();
                if !query.split_whitespace().all(|word| search.contains(word)) {
                    continue;
                }
            }
            i.visible.push(index);
        }
        i.focus = i.focus.filter(|&n| n < i.visible.len());
    }
    pub(super) fn import_reply(&mut self, id: usize, mut reply: Value, cx: &mut Context<Self>) {
        if id == CONTINUE {
            self.continued(reply, cx);
            return;
        }
        let action = self.imports.request.take().unwrap();
        let status: Status = match serde_json::from_value(reply["ok"].take()) {
            Ok(value) => value,
            Err(e) => {
                self.imports.error = Some(match reply["error"].as_str() {
                    Some(error) => format!("Import failed: {error}"),
                    None => format!("Invalid import status: {e}"),
                });
                return;
            }
        };
        let i = &mut self.imports;
        if action == "ack" {
            i.accepted.clear();
        }
        let was_busy = i.status.busy || action == "history";
        i.status = status;
        i.checked = Some(Instant::now());
        i.selected.retain(|id| {
            i.status
                .sessions
                .iter()
                .any(|r| &r.id == id && r.blocked.is_none())
        });
        if !i.busy() && !i.status.moved.is_empty() && i.error.is_none() {
            let moved = std::mem::take(&mut i.status.moved);
            self.open_moved(moved, cx);
        } else if !i.busy() && i.status.moved.is_empty() {
            i.grouped = false;
            if was_busy && let Some(p) = self.panel.as_ref().filter(|m| m.page == Page::Sessions) {
                let query = p.input.read(cx).value().trim();
                let _ = self
                    .tx
                    .send((live::SESSIONS, json!({"op":"sessions","query":query})));
            }
        }
        self.refresh_filter(cx);
        if action == "recover" && self.importing() {
            self.import_request("status");
        }
    }
    fn open_moved(&mut self, moved: Vec<Moved>, cx: &mut Context<Self>) {
        self.apply_name(cx);
        let mut ids = Vec::with_capacity(moved.len());
        let mut group = !self.imports.grouped;
        for item in &moved {
            let id = match self.panes.iter().find(|(_, p)| p.agent == item.agent) {
                Some((&id, _)) => id,
                None => {
                    group = true;
                    let id = self.new_pane(cx);
                    let pane = self.panes.get_mut(&id).unwrap();
                    pane.agent.clone_from(&item.agent);
                    pane.title = item.title.as_str().into();
                    id
                }
            };
            ids.push(id);
        }
        if group {
            // Reparent only the chosen agents, retaining their unsent drafts and scroll state.
            let mut members = Vec::new();
            for index in (0..self.tabs.len()).rev() {
                members.clear();
                self.tabs[index].tree.order(&mut members);
                for &id in &ids {
                    if members.contains(&id) {
                        self.remove_from_tab(index, id, &members);
                        members.retain(|&other| other != id);
                    }
                }
            }
            let mut tab = Tab::new("Imported", ids[0]);
            tab.tree = grid(&ids);
            self.tabs.push(tab);
            self.select(self.tabs.len() - 1);
            self.imports.grouped = true;
            self.refocus_needed = true;
        }
        if self.importing() && self.imports.status.errors.is_empty() {
            self.panel = None;
            self.refocus_needed = true;
        }
        for (item, id) in moved.into_iter().zip(ids) {
            let p = self.panes.get_mut(&id).unwrap();
            if p.pending.is_some() {
                self.imports.error = Some(format!(
                    "{}: wait for the pending message, then retry.",
                    p.title
                ));
                continue;
            }
            let q = json!({"op":"send","key":item.key,"args":[item.agent,"--",MESSAGE]});
            match remote::send(&self.tx, CONTINUE, q, &[]) {
                Ok(()) => {
                    p.pending = Some(MESSAGE.into());
                    self.imports.sending.push_back((id, item.key));
                }
                Err(error) => self.imports.error = Some(error),
            }
        }
        self.poll();
    }
    fn continued(&mut self, reply: Value, cx: &mut Context<Self>) {
        // The bridge serializes mutations and replays an interrupted send with its original key.
        let (id, key) = self.imports.sending.pop_front().unwrap();
        let data = &reply["ok"];
        if let Some(p) = self.panes.get_mut(&id) {
            p.pending = None;
            if data["accepted"] == true && data["key"] == key && data["id"] == p.agent {
                p.state = "running".into();
                self.imports.accepted.push(key);
            } else {
                let reason = reply["error"]
                    .as_str()
                    .unwrap_or("missing delivery receipt");
                self.imports.error = Some(format!("Could not continue {}: {reason}", p.title));
            }
        } else {
            self.imports.error = Some("The destination pane closed. Retry to reopen it.".into());
        }
        if self.imports.sending.is_empty() {
            self.save_workspace(cx);
            self.poll();
        }
    }
    pub(super) fn transcript_pane(&mut self, id: usize) -> &mut Pane {
        if id == PREVIEW {
            &mut self.panel.as_mut().unwrap().reading.as_mut().unwrap().pane
        } else {
            self.panes.get_mut(&id).unwrap()
        }
    }
    fn preview_session(&mut self, index: usize, cx: &mut Context<Self>) {
        let row = &self.imports.status.sessions[index];
        let mut pane = Pane::new(&self.settings, cx);
        pane.following = false;
        self.panel.as_mut().unwrap().reading = Some(Box::new(Reading {
            id: row.id.clone(),
            title: row.title.clone(),
            pane,
            before: None,
            more: true,
            loading: None,
            error: None,
            unmatched: Value::Null,
        }));
        self.preview_page(cx);
    }
    fn preview_page(&mut self, cx: &mut Context<Self>) {
        let reading = self.panel.as_mut().unwrap().reading.as_mut().unwrap();
        if reading.loading.is_some() || !reading.more {
            return;
        }
        let mut q = json!({"op":"import","action":"preview","id":reading.id});
        if let Some(before) = reading.before {
            q["before"] = before.into();
        }
        reading.error = None;
        let target = reading.pane.input.entity_id();
        reading.loading = Some(cx.spawn(async move |view, cx| {
            let page = remote::metadata(q).await;
            let _ = view.update(cx, |v, cx| {
                if let Some(reading) = v.panel.as_mut().and_then(|m| m.reading.as_mut())
                    && reading.pane.input.entity_id() == target
                {
                    reading.loading = None;
                    match page {
                        Ok(data) => reading.receive(&data),
                        Err(error) => reading.error = Some(error),
                    }
                    cx.notify();
                }
            });
        }));
    }
    fn import_tab(&mut self, live: bool) {
        self.panel.as_mut().unwrap().reading = None;
        self.imports.live = live;
    }
    pub(super) fn import_key(
        &mut self,
        key: &str,
        cmd: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let menu = self.panel.as_mut().unwrap();
        if let Some(reading) = &menu.reading {
            let scroll = &reading.pane.scroll;
            match key {
                "escape" => menu.reading = None,
                "enter" => self.preview_page(cx),
                "up" | "down" | "pageup" | "pagedown" => {
                    let dy = if key.starts_with("page") {
                        f32::from(w.viewport_size().height) * 0.6
                    } else {
                        44. * self.settings.scale()
                    };
                    let mut offset = scroll.offset();
                    offset.y += px(if key.ends_with("up") { dy } else { -dy });
                    scroll.set_offset(offset);
                }
                _ => (),
            }
            return true;
        }
        let i = &mut self.imports;
        match key {
            "escape" => self.panel = None,
            "tab" => i.live = !i.live,
            "enter" if cmd => {
                self.import_request(if self.imports.live { "move" } else { "history" })
            }
            "r" if cmd && i.error.is_some() => self.retry_import(),
            "r" if cmd => self.import_request("scan"),
            "1" | "2" if !i.live || cmd => i.live = key == "2",
            "up" | "down" if i.live && !i.visible.is_empty() => {
                let last = i.visible.len() - 1;
                let index = if key == "up" {
                    i.focus.map_or(last, |n| n.saturating_sub(1))
                } else {
                    i.focus.map_or(0, |n| (n + 1).min(last))
                };
                i.focus = Some(index);
                i.scroll.scroll_to_item(index, ScrollStrategy::Top);
            }
            "enter" if i.live => {
                if let Some(&index) = i.visible.get(i.focus.unwrap_or(0)) {
                    i.toggle(index);
                }
            }
            _ if i.live => return false,
            _ => (),
        }
        cx.notify();
        true
    }
}
