use super::*;
use live::{rows, s};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, time::Instant};
use transcript::Row;

const WINDOW: usize = 240;
const WINDOW_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Anchor {
    seq: i64,
    part: usize,
    header: bool,
    offset: f32,
}

#[derive(Default)]
pub(super) struct History {
    first: i64,
    last: i64,
    bytes: usize,
    pub older: bool,
    pub newer: bool,
    pub polled: i64,
    pub result_seq: i64,
    pub hide_activity: bool,
    pub automated: bool,
    pub loading: Option<Task<()>>,
    pub error: Option<(String, Fetch)>,
    pub restore: Option<Anchor>,
    anchor: Cell<Option<(usize, Pixels)>>,
    pub scrolling: Cell<bool>,
    edge_pending: Option<bool>,
}

#[derive(Clone, Copy)]
pub(super) enum Fetch {
    Older,
    Earlier,
    Newer,
    Latest,
    Around(i64),
    Prompt(bool),
    Restore(Anchor),
}
use Fetch::*;

impl Pane {
    pub(super) fn query(&self, id: usize) -> Value {
        if id == import::PREVIEW {
            json!({"op":"import","action":"preview","windowed":true,"id":self.agent})
        } else {
            json!({"op":"transcript","agent":self.agent})
        }
    }

    pub(super) fn index(&self, seq: i64) -> Option<usize> {
        let i = self.blocks.partition_point(|b| b.seq < seq);
        self.blocks.get(i).filter(|b| b.seq == seq).map(|_| i)
    }

    pub(super) fn anchor(&self) -> Option<Anchor> {
        let (row, offset) = self
            .history
            .anchor
            .get()
            .unwrap_or_else(|| self.scroll.logical_scroll_top());
        let (i, header) = match self.visible_rows().nth(row)? {
            Row::Block(i) => (i, false),
            Row::Work { start, .. } => (start, true),
        };
        let seq = self.blocks[i].seq;
        Some(Anchor {
            seq,
            part: i - self.index(seq)?,
            header,
            offset: offset.into(),
        })
    }

    fn place(&self, a: Anchor) {
        let Some(i) = self.index(a.seq).map(|i| i + a.part) else {
            return;
        };
        let row = self.visible_rows().position(|row| match row {
            Row::Block(j) => i == j,
            Row::Work {
                start, end, open, ..
            } => (a.header || !open) && (start..end).contains(&i),
        });
        if let Some(row) = row {
            self.scroll.scroll_to_top_of_item(row);
            self.history.anchor.set(Some((row, px(a.offset))));
        }
    }

    pub(super) fn restore_anchor(&self, w: &mut Window) -> bool {
        let Some((row, offset)) = self.history.anchor.take() else {
            return false;
        };
        let scroll = self.scroll.clone();
        w.on_next_frame(move |w, _| {
            if let Some(bounds) = scroll.bounds_for_item(row) {
                let y = scroll.bounds().top() + offset - bounds.top();
                scroll.set_offset(point(px(0.), y.clamp(-scroll.max_offset().y, px(0.))));
                w.refresh();
            }
        });
        true
    }

    fn trim(&mut self, older: bool) -> bool {
        let n = self.blocks.len();
        if n <= WINDOW && self.history.bytes <= WINDOW_BYTES {
            return false;
        }
        let mut bytes = 0;
        let mut count = 0;
        while count < n.min(WINDOW) {
            let b = &self.blocks[if older { count } else { n - count - 1 }];
            if count > 0 && bytes + b.bytes > WINDOW_BYTES {
                break;
            }
            bytes += b.bytes;
            count += 1;
        }
        if count == n {
            return false;
        }
        let keep = if older { count - 1 } else { n - count };
        let seq = self.blocks[keep].seq;
        if !self.expanded.is_empty() {
            let open = self.visible_rows().any(|row| {
                matches!(row, Row::Work { start, end, open: true, .. } if (start..end).contains(&keep))
            });
            if open {
                self.expanded.insert(seq);
            }
        }
        if older {
            let n = self.blocks.partition_point(|b| b.seq <= seq);
            if n == self.blocks.len() {
                return false;
            }
            self.blocks.truncate(n);
            self.history.last = seq;
            self.history.newer = true;
            self.stream.clear();
        } else {
            let n = self.blocks.partition_point(|b| b.seq < seq);
            if n == 0 {
                return false;
            }
            self.blocks.drain(..n);
            self.history.first = seq;
            self.history.older = true;
        }
        self.history.bytes = self.blocks.iter().map(|b| b.bytes).sum();
        let range = self.history.first..=self.history.last;
        self.expanded.retain(|seq| range.contains(seq));
        self.page = self.page.filter(|seq| range.contains(seq));
        true
    }

    fn result(&mut self, e: &Value) {
        let body = s(&e["body"]);
        for block in self.blocks.iter_mut().rev() {
            if block.append_result(e, body) {
                break;
            }
        }
    }

    pub(super) fn activity_label(&self) -> &'static str {
        if self.history.hide_activity {
            "Show agent, job and schedule activity"
        } else {
            "Hide agent, job and schedule activity"
        }
    }

    pub(super) fn toggle_activity(&mut self, id: usize, cx: &mut Context<Preview>) {
        let anchor = (!self.at_bottom()).then(|| self.anchor()).flatten();
        self.history.hide_activity = !self.history.hide_activity;
        self.history.scrolling.set(false);
        self.page = None;
        self.smooth = None;
        if let Some(anchor) = anchor {
            self.place(anchor);
        } else {
            self.scroll.scroll_to_bottom();
        }
        self.fill_hidden(id, cx);
    }

    fn fill_hidden(&mut self, id: usize, cx: &mut Context<Preview>) {
        if self.history.hide_activity
            && self.history.older
            && self.history.loading.is_none()
            && self.visible_rows().next().is_none()
        {
            self.request(id, Older, cx);
        }
    }

    fn append(&mut self, events: &[Value], tail: bool) {
        if !events.is_empty() {
            self.history.scrolling.set(false);
        }
        let mut automated = self.history.automated;
        for e in events {
            let start = self.blocks.len();
            let body = s(&e["body"]);
            let kind = s(&e["kind"]);
            match kind {
                "delta" if tail => {
                    if self.stream.working && self.tool_view == ToolView::Grouped {
                        self.reset_tools();
                    }
                    self.stream.push_str(body);
                }
                "end" if tail => self.stream.clear(),
                "media" => self.blocks.push(Block::media(&e["data"], false)),
                "shell" | "tool_call" => {
                    if tail {
                        self.stream.working = true;
                    }
                    let mut block = Block::tool(e, body);
                    block.set_visibility(self.tool_view);
                    self.blocks.push(block);
                }
                "output" | "shell_end" | "tool_result" | "tool" => self.result(e),
                "user" => {
                    let sent = e["sender"].is_null();
                    automated = !sent;
                    if !sent {
                        self.blocks.push(Block::tool(e, body));
                    } else if !body.trim().is_empty() {
                        self.blocks.push(Block::new(kind, body));
                    }
                    self.blocks
                        .extend(rows(&e["data"]).iter().map(|file| Block::media(file, sent)));
                }
                "assistant" | "error" => {
                    let work = e["calls"].as_u64().is_some_and(|n| n > 0);
                    if tail {
                        if self.stream.working
                            && !body.trim().is_empty()
                            && self.tool_view == ToolView::Grouped
                        {
                            self.reset_tools();
                        }
                        self.stream.clear();
                        self.stream.working = work;
                    }
                    if !work && !matches!(body.trim(), "" | "NO_REPLY") {
                        self.history.result_seq = self
                            .history
                            .result_seq
                            .max(e["seq"].as_i64().unwrap_or_default());
                    }
                    if !body.trim().is_empty() {
                        let mut block = Block::new(kind, body);
                        block.work = work;
                        self.blocks.push(block);
                    }
                }
                _ => (),
            }
            for block in &mut self.blocks[start..] {
                block.seq = e["seq"].as_i64().unwrap();
                block.background = automated
                    && (kind == "user"
                        || block.work
                        || (kind == "assistant" && body.trim() == "NO_REPLY"));
                self.history.bytes += block.bytes;
            }
        }
        self.history.automated = automated;
    }

    fn remember_reply(&mut self, events: &[Value]) {
        if let Some(e) = events.iter().rev().find(|e| {
            e["kind"] == "assistant"
                && e["calls"].as_u64().unwrap_or(0) == 0
                && !s(&e["body"]).trim().is_empty()
                && !(self.history.hide_activity && s(&e["body"]).trim() == "NO_REPLY")
        }) {
            self.last_reply = Some(s(&e["body"]).to_owned());
        }
    }

    pub(super) fn snapshot(&mut self, id: usize, data: &Value, cx: &mut Context<Preview>) {
        if self.cursor != self.history.polled {
            return;
        }
        let events = rows(&data["events"][&self.agent]);
        let initial = self.cursor == 0;
        let last = events.last().and_then(|e| e["seq"].as_i64());
        let Some(cursor) = data["head"][&self.agent].as_i64().or(last) else {
            return;
        };
        self.cursor = cursor;
        self.remember_reply(events);
        if !initial
            && events
                .iter()
                .any(|e| e["kind"] == "user" && e["sender"].is_null())
        {
            self.reset_tools();
        }
        if initial {
            self.history.older = data["older"][&self.agent] == true;
            self.history.first = events.first().and_then(|e| e["seq"].as_i64()).unwrap_or(0);
            if let Some(a) = self.history.restore
                && a.seq < self.history.first
            {
                self.history.newer = true;
                self.request(id, Restore(a), cx);
                return;
            }
        }
        if self.history.newer {
            for e in events {
                if matches!(
                    s(&e["kind"]),
                    "output" | "shell_end" | "tool_result" | "tool"
                ) {
                    self.result(e);
                }
            }
            return;
        }
        if let Some(last) = last {
            self.history.last = last;
        }
        self.append(events, true);
        let trimmed = self.trim(!initial && !self.at_bottom());
        self.fill_hidden(id, cx);
        if initial {
            let offset = self.restore_offset.take();
            if let Some(a) = self.history.restore.take() {
                self.place(a);
                return;
            }
            if let Some(y) = offset {
                if !self.history.older {
                    self.scroll.set_offset(point(px(0.), px(y)));
                    return;
                }
                self.following = true;
                self.page = None;
            }
        }
        if self.at_bottom() && !events.is_empty() {
            if initial
                || trimmed
                || self.scroll.bounds().size.height == px(0.)
                || events.len() == 200
            {
                self.smooth = None;
                self.scroll.scroll_to_bottom();
            } else {
                self.smooth = Some(Instant::now());
            }
        }
    }

    pub(super) fn request(&mut self, id: usize, fetch: Fetch, cx: &mut Context<Preview>) {
        if matches!(fetch, Older | Earlier | Newer) && self.history.loading.is_some() {
            return;
        }
        let mut q = self.query(id);
        match fetch {
            Older | Earlier if self.history.older => q["before"] = self.history.first.into(),
            Newer if self.history.newer => q["after"] = self.history.last.into(),
            Older | Earlier | Newer => return,
            Latest => (),
            Around(seq) => q["around"] = seq.into(),
            Restore(a) => q["around"] = a.seq.into(),
            Prompt(next) => {
                q["prompt"] = true.into();
                if next {
                    q["after"] = self.history.last.into();
                } else {
                    q["before"] = self.history.first.into();
                }
            }
        }
        self.history.error = None;
        self.history.loading = Some(cx.spawn(async move |view, cx| {
            let page = remote::metadata(q).await;
            let _ = view.update(cx, |v, cx| {
                let Some(p) = v.chat_pane(id) else { return };
                p.history.loading = None;
                match page {
                    Ok(data) => p.receive(id, fetch, &data, cx),
                    Err(error) if id == import::PREVIEW => p.history.error = Some((error, fetch)),
                    Err(error) => v.error = Some(error.into()),
                }
                cx.notify();
            });
        }));
    }

    fn receive(&mut self, id: usize, fetch: Fetch, data: &Value, cx: &mut Context<Preview>) {
        if let Prompt(next) = fetch
            && data["prompt"].is_null()
        {
            if next {
                self.latest(id, cx);
            }
            return;
        }
        let events = rows(&data["events"]);
        let anchor = match fetch {
            Older | Newer => self.anchor(),
            Restore(a) => Some(a),
            _ => None,
        };
        let older = matches!(fetch, Older | Earlier);
        if !older && !matches!(fetch, Newer) {
            self.blocks.clear();
            self.history.bytes = 0;
            self.stream.clear();
            if !matches!(fetch, Restore(_)) {
                self.expanded.clear();
                self.page = None;
            }
            self.history.restore = None;
            self.restore_offset = None;
            self.scroll = ScrollHandle::new();
        }
        if !matches!(fetch, Newer) {
            self.history.older = data["older"] == true;
            if let Some(e) = events.first() {
                self.history.first = e["seq"].as_i64().unwrap();
            }
        }
        if !older {
            self.history.newer = data["newer"] == true;
            if let Some(e) = events.last() {
                self.history.last = e["seq"].as_i64().unwrap();
            }
            if !self.history.newer {
                if let Some(head) = data["head"].as_i64() {
                    self.cursor = head;
                }
                self.remember_reply(events);
            }
        }
        let start = self.blocks.len();
        let tail = !older && !self.history.newer;
        if tail && events.iter().any(|e| e["kind"] == "delta") {
            self.stream.clear();
        }
        let previous = self.history.automated;
        if !matches!(fetch, Newer) {
            self.history.automated = false;
        }
        self.append(events, tail);
        if older {
            self.history.automated = previous;
            self.blocks.rotate_left(start);
        }
        self.trim(older);
        self.fill_hidden(id, cx);
        self.smooth = None;
        self.following = matches!(fetch, Latest);
        match fetch {
            Latest => self.scroll.scroll_to_bottom(),
            Earlier => self.scroll.set_offset(point(px(0.), px(0.))),
            Around(_) | Prompt(_) => {
                let seq = match fetch {
                    Around(seq) => seq,
                    _ => data["prompt"].as_i64().unwrap(),
                };
                if let Some(i) = self.index(seq) {
                    self.focus_message(id, i, cx);
                }
            }
            _ => {
                if let Some(a) = anchor {
                    self.place(a);
                }
            }
        }
    }

    pub(super) fn latest(&mut self, id: usize, cx: &mut Context<Preview>) {
        self.history.loading = None;
        self.history.restore = None;
        self.history.anchor.set(None);
        self.restore_offset = None;
        self.page = None;
        self.smooth = None;
        self.interrupt_scroll = cfg!(target_os = "macos");
        if self.history.newer {
            self.request(id, Latest, cx);
        } else {
            self.following = true;
            self.scroll.scroll_to_bottom();
        }
    }

    pub(super) fn seek(&mut self, id: usize, seq: i64, cx: &mut Context<Preview>) {
        if let Some(i) = self.index(seq) {
            self.focus_message(id, i, cx);
        } else {
            self.request(id, Around(seq), cx);
        }
    }

    fn focus_message(&mut self, id: usize, i: usize, cx: &mut Context<Preview>) {
        self.history.loading = None;
        self.history.anchor.set(None);
        self.interrupt_scroll = cfg!(target_os = "macos");
        self.smooth = None;
        self.page = Some(self.blocks[i].seq);
        self.following = false;
        let row = self.reveal(i);
        self.load_tool(id, i, cx);
        self.scroll = ScrollHandle::new();
        self.scroll.scroll_to_top_of_item(row);
    }

    pub(super) fn jump(&mut self, id: usize, next: bool, cx: &mut Context<Preview>) {
        if next && self.at_bottom() {
            return;
        }
        let from = self
            .page
            .and_then(|seq| self.index(seq))
            .unwrap_or_else(|| self.top_block());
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
            self.focus_message(id, i, cx);
        } else if next && self.history.newer || !next && self.history.older {
            self.request(id, Prompt(next), cx);
        } else if next {
            self.latest(id, cx);
        }
    }

    pub(super) fn edge(&mut self, id: usize, down: bool, cx: &mut Context<Preview>) {
        let offset = self.scroll.offset().y;
        let gap = if down {
            self.scroll.max_offset().y + offset
        } else {
            -offset
        };
        self.following = down && !self.history.newer && gap <= px(2.);
        if gap <= self.scroll.bounds().size.height.max(px(120.)) {
            self.request(id, if down { Newer } else { Older }, cx);
        }
    }
}

impl Preview {
    pub(super) fn scroll_chat(
        &mut self,
        id: usize,
        event: &ScrollEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dy = event.delta.pixel_delta(w.line_height()).y;
        if dy == px(0.) {
            return;
        }
        let p = self.transcript_pane(id);
        p.interrupt_scroll = false;
        p.smooth = None;
        p.page = None;
        p.following = false;
        p.history.scrolling.set(true);
        if p.history.edge_pending.replace(dy < px(0.)).is_none() {
            cx.on_next_frame(w, move |v, _, cx| {
                if let Some(p) = v.chat_pane(id)
                    && let Some(down) = p.history.edge_pending.take()
                {
                    p.edge(id, down, cx);
                }
            });
        }
    }
}
