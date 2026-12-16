use super::*;
use serde::Deserialize;
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

mod panel;

pub(super) const STATUS: usize = usize::MAX - 9;
pub(super) const PREVIEW: usize = usize::MAX - 10;
pub(super) const CONTINUE: usize = usize::MAX - 11;
pub(super) const SPEND: usize = usize::MAX - 17;

#[derive(Deserialize)]
struct Source {
    id: String,
    name: String,
    detail: String,
    found: usize,
    matched: usize,
    #[serde(default)]
    overlap: usize,
    #[serde(default)]
    overlap_imported: usize,
    #[serde(default)]
    missing: usize,
}
impl Source {
    fn new_count(&self) -> usize {
        self.found.saturating_sub(self.matched)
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
    #[serde(default)]
    subagents: usize,
    #[serde(rename = "runningAgents")]
    running_agents: Option<usize>,
    #[serde(default, rename = "paseoHandoff")]
    paseo_handoff: bool,
    blocked: Option<String>,
}
#[derive(Deserialize)]
struct Moved {
    id: Option<String>,
    message: Option<String>,
    #[serde(default)]
    cwd: String,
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
    pub(super) spend: charts::Spend,
    spend_request: bool,
    spend_refresh: bool,
    spend_checked: Option<Instant>,
    request: Option<&'static str>,
    checked: Option<Instant>,
    error: Option<String>,
    live: bool,
    excluded: BTreeSet<String>,
    selected: Vec<String>,
    current_pane: bool,
    moving: bool,
    retry: Option<String>,
    visible: Vec<usize>,
    scroll: UniformListScrollHandle,
    source_scroll: ScrollHandle,
    source_focus: Option<usize>,
    focus: Option<usize>,
    sending: VecDeque<(usize, String)>,
    accepted: Vec<String>,
    history: bool,
    opened: bool,
}

impl Imports {
    fn busy(&self) -> bool {
        self.status.scanning || self.status.busy || !self.sending.is_empty()
    }
    fn editable(&self) -> bool {
        !self.busy() && self.request.is_none() && self.accepted.is_empty() && self.error.is_none()
    }
    fn sources(&self) -> impl Iterator<Item = &Source> {
        self.status
            .sources
            .iter()
            .filter(|s| !self.excluded.contains(&s.id))
    }
    fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.selected
            .iter()
            .filter_map(|id| self.status.sessions.iter().find(|s| &s.id == id))
    }
    fn can_switch(&self) -> bool {
        !self.selected.is_empty() && !self.busy() && !self.moving && self.error.is_none()
    }
    fn toggle_all(&mut self) {
        if !self.editable() {
            return;
        }
        if self.excluded.is_empty() {
            self.excluded
                .extend(self.status.sources.iter().map(|s| s.id.clone()));
        } else {
            self.excluded.clear();
        }
    }
    fn toggle(&mut self, index: usize) {
        if !self.editable() {
            return;
        }
        if self.live {
            let row = &self.status.sessions[index];
            if row.blocked.is_some() {
                return;
            }
            if let Some(pos) = self.selected.iter().position(|id| id == &row.id) {
                self.selected.remove(pos);
                if self.selected.is_empty() {
                    self.current_pane = false;
                }
            } else {
                self.selected.push(row.id.clone());
            }
        } else {
            let id = &self.status.sources[index].id;
            if !self.excluded.remove(id) {
                self.excluded.insert(id.clone());
            }
        }
    }
}

pub(super) struct Reading {
    title: String,
    pub(super) pane: Pane,
}

fn grid(ids: &[usize]) -> Layout {
    Layout::grid(ids, (ids.len() as f32).sqrt().ceil() as usize)
}

fn replace_with_grid(tree: &mut Layout, target: usize, ids: &[usize]) -> bool {
    match tree {
        Layout::Pane(id) if *id == target => {
            *tree = grid(ids);
            true
        }
        Layout::Pane(_) => false,
        Layout::Split { first, second, .. } => {
            replace_with_grid(first, target, ids) || replace_with_grid(second, target, ids)
        }
    }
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
        if !i.opened && (i.status.scanning || !i.busy()) {
            return None;
        }
        if i.error.is_some() || !i.status.errors.is_empty() {
            Some("Import · Review")
        } else if i.busy()
            || !i.accepted.is_empty()
            || matches!(i.request, Some("move" | "history"))
        {
            Some("Importing…")
        } else {
            None
        }
    }
    pub(super) fn show_import(&mut self, cx: &App) {
        self.imports.opened = true;
        self.filter_import(cx);
        self.poll_import();
    }
    pub(super) fn recover_import(&mut self) {
        self.imports.spend_request = false;
        self.imports.spend_checked = None;
        self.imports.spend.revision = 0;
        self.poll_spend();
        if !self.imports.accepted.is_empty() {
            return;
        }
        self.imports.error = None;
        self.import_request("status");
    }
    fn poll_spend(&mut self) {
        let i = &mut self.imports;
        if self.online
            && !i.spend_request
            && (i.spend_refresh
                || i.spend.busy
                || i.spend_checked
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(300)))
        {
            let refresh = std::mem::take(&mut i.spend_refresh);
            i.spend_request=self.tx.send((SPEND,json!({"op":"import","action":"spend","since":i.spend.revision,"refresh":refresh}))).is_ok();
        }
    }
    pub(super) fn poll_import(&mut self) {
        self.poll_spend();
        let i = &self.imports;
        if self.online
            && self.workspace.loaded
            && i.error.is_none()
            && (i.busy()
                || i.moving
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
    fn import_request(&mut self, action: &'static str) -> bool {
        let i = &mut self.imports;
        if i.request.is_some()
            || !i.sending.is_empty()
            || (action != "ack" && !i.accepted.is_empty())
        {
            return false;
        }
        let mut q = json!({"op":"import","action":action});
        match action {
            "move" if i.editable() && !i.selected.is_empty() => q["ids"] = json!(i.selected),
            "history" if i.editable() && i.sources().next().is_some() => {
                q["sources"] = i.sources().map(|s| Value::from(s.id.as_str())).collect();
            }
            "history" | "move" => return false,
            "scan" if i.busy() => return false,
            "ack" => q["ids"] = json!(i.accepted),
            _ => (),
        }
        if self.tx.send((STATUS, q)).is_err() {
            i.error = Some("Import connection closed. Restart Ply to reconnect.".into());
            return false;
        }
        if action == "scan" {
            i.spend_refresh = true;
        }
        if matches!(action, "scan" | "history" | "move") {
            i.history = action == "history";
            i.status.errors.clear();
        }
        i.request = Some(action);
        true
    }
    fn submit_import(&mut self, action: &'static str, cx: &mut Context<Self>) {
        if !self.import_request(action) || action != "move" {
            return;
        }
        self.panel = None;
        self.apply_name(cx);
        self.imports.moving = true;
        let mut ids = Vec::with_capacity(self.imports.selected.len());
        for session in self.imports.sessions() {
            let id = self.next;
            self.next += 1;
            let mut pane = Pane::new(&self.settings, cx);
            pane.import_source = Some(session.id.clone());
            pane.title = session.title.as_str().into();
            self.panes.insert(id, pane);
            ids.push(id);
        }
        if std::mem::take(&mut self.imports.current_pane) {
            self.place_import(&ids, cx);
        } else {
            let cwd = &self.imports.sessions().next().unwrap().cwd;
            let cwd = if cwd.is_empty() {
                &self.tabs[self.current].cwd
            } else {
                cwd
            };
            self.import_tab_grid(&ids, cwd.clone());
            self.select(self.tabs.len() - 1);
        }
        self.refocus_needed = true;
    }
    fn retry_pane(&mut self, id: usize) {
        if self.imports.request.is_some() || self.imports.busy() {
            return;
        }
        self.imports.error = None;
        if self.import_request("scan") {
            self.imports.retry = self.panes[&id].import_source.clone();
        }
    }
    fn retry_import(&mut self) {
        if self.imports.request.is_some() || !self.imports.sending.is_empty() {
            return;
        }
        if !self.imports.accepted.is_empty() {
            self.imports.error = None;
            return;
        }
        let action = if self.imports.error.is_some() {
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
        if id == SPEND {
            self.imports.spend_request = false;
            self.imports.spend_checked = Some(Instant::now());
            self.imports.spend.receive(reply);
            return;
        }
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
        if !i.busy() {
            let moving = std::mem::take(&mut i.moving);
            let moved = std::mem::take(&mut i.status.moved);
            if !moved.is_empty() {
                i.opened = true;
                self.open_moved(moved, moving, cx);
            }
            if let Some(source) = self.imports.retry.take()
                && self
                    .panes
                    .values()
                    .any(|p| p.import_source.as_ref() == Some(&source))
                && self
                    .imports
                    .status
                    .sessions
                    .iter()
                    .any(|s| s.id == source && s.blocked.is_none())
            {
                self.imports.selected = vec![source];
                self.imports.moving = self.import_request("move");
            }
            if was_busy && let Some(p) = self.panel.as_ref().filter(|m| m.page == Page::Sessions) {
                let query = p.input.read(cx).value().trim();
                let _ = self.tx.send((
                    live::SESSIONS,
                    palette::session_request(query, Value::Null, p.session_parent.as_deref()),
                ));
            }
        }
        self.refresh_filter(cx);
    }
    fn import_tab_grid(&mut self, ids: &[usize], cwd: String) {
        let mut tab = Tab::new("Imported", ids[0], cwd);
        tab.tree = grid(ids);
        self.tabs.push(tab);
    }
    fn place_import(&mut self, ids: &[usize], cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.current];
        let target = tab.focus;
        let previous = &self.panes[&target];
        if matches!(tab.tree, Layout::Pane(_))
            && (tab.title == previous.title
                || matches!(tab.title.as_ref(), "New session" | "New tab"))
        {
            tab.title = if ids.len() == 1 {
                self.panes[&ids[0]].title.clone()
            } else {
                "Imported".into()
            };
        }
        replace_with_grid(&mut tab.tree, target, ids);
        tab.focus = ids[0];
        tab.zoom &= ids.len() == 1;
        if previous.blank(cx) {
            self.panes.remove(&target);
            return;
        }
        let mut displaced = tab.sibling("Draft", target);
        if !previous.agent.is_empty() || !previous.is_chat() {
            displaced.title = previous.title.clone();
        }
        let input = previous.input.read(cx);
        let preserve = !previous.is_chat()
            || previous.pending()
            || !input.value().is_empty()
            || !input.files.is_empty();
        self.tabs.push(displaced);
        if !preserve {
            self.close_pane(target, false, cx);
        }
    }
    fn open_moved(&mut self, moved: Vec<Moved>, moving: bool, cx: &mut Context<Self>) {
        let mut recovered = Vec::new();
        let mut cwd = None;
        for item in moved {
            let target = item.id.as_ref().and_then(|source| {
                self.panes
                    .iter()
                    .find_map(|(&id, p)| (p.import_source.as_ref() == Some(source)).then_some(id))
            });
            let existing = self
                .panes
                .iter()
                .find_map(|(&id, p)| (p.agent == item.agent).then_some(id));
            let id = if let Some(id) = existing {
                if let Some(target) = target {
                    let active = &self.tabs[self.current];
                    if active.focus != id
                        && (active.tree.contains(target) || !active.tree.contains(id))
                    {
                        for tab in &mut self.tabs {
                            tab.tree.swap(target, id);
                            if tab.focus == target {
                                tab.focus = id;
                            } else if tab.focus == id {
                                tab.focus = target;
                            }
                        }
                    }
                    self.close_pane(target, false, cx);
                    if self.tabs[self.current].focus == id {
                        self.refocus_needed = true;
                    }
                }
                id
            } else if let Some(id) = target {
                id
            } else if moving {
                self.imports.error = Some(format!(
                    "The destination for {} closed. Retry to reopen it.",
                    item.title
                ));
                continue;
            } else {
                let id = self.new_pane(cx);
                recovered.push(id);
                cwd.get_or_insert(item.cwd);
                id
            };
            let p = self.panes.get_mut(&id).unwrap();
            p.import_source = None;
            p.agent = item.agent;
            p.title = item.title.into();
            if p.pending() {
                self.imports.error = Some(format!(
                    "{}: wait for the pending message, then retry.",
                    p.title
                ));
                continue;
            }
            let message = item.message.as_deref().unwrap_or("Moved to Ply, continue.");
            let q = json!({"op":"send","key":item.key,"args":[p.agent,"--",message]});
            match remote::send(&self.tx, CONTINUE, q, &[]) {
                Ok(()) => {
                    p.continuing = true;
                    self.imports.sending.push_back((id, item.key));
                }
                Err(error) => self.imports.error = Some(error),
            }
        }
        if let Some(mut cwd) = cwd {
            if cwd.is_empty() {
                cwd.clone_from(&self.tabs[self.current].cwd);
            }
            self.import_tab_grid(&recovered, cwd);
        }
        self.poll();
    }
    fn continued(&mut self, reply: Value, cx: &mut Context<Self>) {
        // The bridge serializes mutations and replays an interrupted send with its original key.
        let (id, key) = self.imports.sending.pop_front().unwrap();
        let data = &reply["ok"];
        if let Some(p) = self.panes.get_mut(&id) {
            p.continuing = false;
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
    pub(super) fn chat_pane(&mut self, id: usize) -> Option<&mut Pane> {
        if id == PREVIEW {
            Some(&mut self.panel.as_mut()?.reading.as_mut()?.pane)
        } else {
            self.panes.get_mut(&id)
        }
    }
    pub(super) fn transcript_pane(&mut self, id: usize) -> &mut Pane {
        self.chat_pane(id).unwrap()
    }
    fn preview_session(&mut self, index: usize, cx: &mut Context<Self>) {
        let row = &self.imports.status.sessions[index];
        let mut pane = Pane::new(&self.settings, cx);
        pane.agent.clone_from(&row.id);
        pane.request(PREVIEW, history::Fetch::Latest, cx);
        self.panel.as_mut().unwrap().reading = Some(Box::new(Reading {
            title: row.title.clone(),
            pane,
        }));
    }
    fn preview_page(&mut self, cx: &mut Context<Self>) {
        let p = self.transcript_pane(PREVIEW);
        let fetch = p
            .history
            .error
            .as_ref()
            .map_or(history::Fetch::Earlier, |e| e.1);
        p.request(PREVIEW, fetch, cx);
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
        if cmd && key == "r" {
            if !self.imports.busy() && self.imports.accepted.is_empty() {
                self.imports.error = None;
                self.import_request("scan");
            }
            cx.notify();
            return true;
        }
        let menu = self.panel.as_mut().unwrap();
        if let Some(reading) = &mut menu.reading {
            let scroll = &reading.pane.scroll;
            match key {
                "escape" | "left" => menu.reading = None,
                "end" => reading.pane.latest(PREVIEW, cx),
                "enter" if reading.pane.history.older || reading.pane.history.error.is_some() => {
                    self.preview_page(cx)
                }
                "up" | "down" | "pageup" | "pagedown" => {
                    let dy = if key.starts_with("page") {
                        f32::from(w.viewport_size().height) * 0.6
                    } else {
                        44. * self.settings.scale()
                    };
                    let down = key.ends_with("down");
                    scroll.scroll_by(px(if down { dy } else { -dy }));
                    reading.pane.edge(PREVIEW, down, cx);
                }
                _ => (),
            }
            return true;
        }
        let i = &mut self.imports;
        match key {
            "escape" => self.panel = None,
            "tab" => self.import_tab(!self.imports.live),
            "s" if cmd => self.show(Page::Sessions, cx),
            "a" if cmd && !i.live => i.toggle_all(),
            "up" | "down" if !i.live && !i.status.sources.is_empty() => {
                let last = i.status.sources.len() - 1;
                let index = match (key, i.source_focus) {
                    ("up", Some(n)) => n.saturating_sub(1).min(last),
                    ("up", None) => last,
                    (_, Some(n)) => (n + 1).min(last),
                    (_, None) => 0,
                };
                i.source_focus = Some(index);
                i.source_scroll.scroll_to_item(index * 2);
            }
            "enter" | "space" if !cmd && !i.live && !i.status.sources.is_empty() => {
                let index = i.source_focus.unwrap_or(0).min(i.status.sources.len() - 1);
                i.source_focus = Some(index);
                i.toggle(index);
            }
            "right" if i.live && i.focus.is_some() => {
                if let Some(&index) = i.visible.get(i.focus.unwrap()) {
                    self.preview_session(index, cx);
                }
            }
            "left" | "p"
                if i.live
                    && i.can_switch()
                    && (if key == "p" {
                        cmd
                    } else {
                        i.focus.is_some() || menu.input.read(cx).value().is_empty()
                    }) =>
            {
                i.current_pane = !i.current_pane;
            }
            "enter" if cmd => {
                self.submit_import(if self.imports.live { "move" } else { "history" }, cx)
            }
            "t" if cmd && (i.error.is_some() || !i.status.errors.is_empty()) => self.retry_import(),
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
