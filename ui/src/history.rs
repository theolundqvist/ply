use super::*;
use live::{rows, s};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
use transcript::Row;

pub(super) const SILENT_REPLIES: [&str; 2] = ["NO_REPLY", "NO REPLY"];

fn phase(e: &Value) -> chat::Reply {
    match e["reply_phase"].as_str() {
        Some("reply") => chat::Reply::Explicit,
        Some("progress") => chat::Reply::Progress,
        _ if e["calls"].as_u64().is_some_and(|n| n > 0) => chat::Reply::Progress,
        Some("final") => chat::Reply::Final,
        _ => chat::Reply::Plain,
    }
}

fn visible_reply(body: &str, reply: chat::Reply) -> bool {
    let body = body.trim();
    !body.is_empty() && (reply == chat::Reply::Explicit || !SILENT_REPLIES.contains(&body))
}

const BUFFER_SCREENS: f32 = 10.;
const WINDOW: usize = 10_000;
const WINDOW_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Anchor {
    pub seq: i64,
    part: usize,
    header: bool,
    pub offset: f32,
    #[serde(skip)]
    through: i64,
}

#[derive(Default)]
pub(super) struct History {
    pub edits: revisions::Edits,
    first: i64,
    last: i64,
    pub bytes: usize,
    pub latest: Vec<Block>,
    latest_after: i64,
    latest_automated: bool,
    pub older: bool,
    pub newer: bool,
    pub polled: i64,
    pub received: bool,
    pub opening_fork: bool,
    result_seq: i64,
    pub unread: Unread,
    pub automated: bool,
    pub loading: Option<Task<()>>,
    deepened: bool,
    pub error: Option<(String, Fetch)>,
    pub restore: Option<Anchor>,
    pub anchor: Cell<Option<(usize, Pixels)>>,
    edge_pending: Option<bool>,
    prefill: Cell<Option<bool>>,
    overdraw: Pixels,
}

impl History {
    // Forking replays old replies with new sequence numbers. Wait for this
    // pane's first actual transcript (a pre-fork poll may still be in flight)
    // and don't let copied history anchor the view to the first unread row.
    fn accept_fork(&mut self, agent: &str, head: i64, reads: &mut indicator::Reads) {
        if std::mem::take(&mut self.opening_fork) {
            reads.mark(agent, head);
            self.unread = Unread::default();
        }
    }
}

#[derive(Default)]
pub(super) struct Unread {
    after: Option<i64>,
    pub first: Option<i64>,
    pub acknowledged: Option<i64>,
    seek: Option<i64>,
}

impl Unread {
    fn acknowledge(&mut self) {
        // Keep this row's height when the marker clears under the reader.
        *self = Self {
            acknowledged: self.first,
            ..Self::default()
        };
    }
    fn observe(&mut self, seq: i64) {
        if self.after.is_some_and(|after| seq > after) {
            self.first = Some(self.first.map_or(seq, |first| first.min(seq)));
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Fetch {
    Older,
    Earlier,
    Newer,
    Latest,
    Around(i64),
    UnreadFrom(i64),
    Prompt(bool),
    Restore(Anchor),
}
use Fetch::*;

impl Pane {
    pub(super) fn query(&self, id: usize) -> Value {
        if id == import::PREVIEW {
            json!({"op":"import","action":"preview","windowed":true,"id":self.agent})
        } else {
            json!({"op":"transcript","agent":self.agent,"tool_previews":self.tool_view.previews()})
        }
    }

    pub(super) fn index(&self, seq: i64) -> Option<usize> {
        let i = self.blocks.partition_point(|b| b.seq < seq);
        self.blocks.get(i).filter(|b| b.seq == seq).map(|_| i)
    }

    pub(super) fn anchor(&self) -> Option<Anchor> {
        let (row, offset) = self.history.anchor.get().unwrap_or_else(|| {
            let top = self.scroll.logical_scroll_top();
            (top.item_ix, -top.offset_in_item)
        });
        let mut rows = self.visible_rows();
        let first = rows.nth(row)?;
        let (i, header) = match first {
            Row::Block(i) => (i, false),
            Row::Work { start, .. } => (start, true),
            Row::Stream(_) => return None,
        };
        let seq = self.blocks[i].seq;
        let mut through = seq;
        let bottom = self.scroll.viewport_bounds().bottom();
        for (ix, item) in (row..).zip(std::iter::once(first).chain(rows)) {
            through = self.blocks[match item {
                Row::Block(i) => i,
                Row::Work { end, .. } => end - 1,
                Row::Stream(_) => break,
            }]
            .seq
            .max(through);
            if self
                .scroll
                .bounds_for_item(ix)
                .is_some_and(|b| b.bottom() >= bottom)
            {
                break;
            }
        }
        Some(Anchor {
            through,
            seq,
            part: i - self.index(seq)?,
            header,
            offset: offset.into(),
        })
    }

    pub(super) fn place(&self, a: Anchor) {
        let Some(i) = self.index(a.seq).map(|i| i + a.part) else {
            return;
        };
        let row = self.visible_rows().position(|row| match row {
            Row::Block(j) => i == j,
            Row::Stream(_) => false,
            Row::Work {
                start, end, open, ..
            } => {
                (start..end).contains(&i)
                    && (a.header || !open && self.tool_view.folds(&self.blocks[i]))
            }
        });
        if let Some(row) = row {
            self.history.anchor.set(Some((row, px(a.offset))));
        }
    }

    fn pin_latest(&mut self, from: usize) {
        let h = &mut self.history;
        if !h.newer {
            h.latest_automated = h.automated;
            h.latest = self.blocks.split_off(from);
        } else if h.latest_after == h.last && !h.latest.is_empty() {
            let count = self.blocks.len() - from;
            h.latest.extend(self.blocks.drain(from..));
            h.latest.rotate_right(count);
        } else {
            self.blocks.truncate(from);
            return;
        }
        h.latest_after = self.blocks.last().map_or(0, |b| b.seq);
        self.bound_latest();
    }

    fn bound_latest(&mut self) {
        let h = &mut self.history;
        let mut bytes = 0;
        let mut cut = h.latest.len();
        for b in h.latest.iter().rev().take(WINDOW) {
            if bytes > 0 && bytes + b.bytes > WINDOW_BYTES {
                break;
            }
            bytes += b.bytes;
            cut -= 1;
        }
        if cut > 0 {
            let first = h.latest[cut].seq;
            cut = h.latest.partition_point(|b| b.seq < first);
            if cut > 0 {
                h.latest_after = h.latest[cut - 1].seq;
            }
            h.latest.drain(..cut);
        }
    }

    fn join_latest(&mut self, anchor: Option<Anchor>) {
        let h = &mut self.history;
        if anchor.is_some() && h.latest.len() > WINDOW / 2 {
            let seq = h.latest[WINDOW / 2 - 1].seq;
            let count = h.latest.partition_point(|b| b.seq <= seq);
            self.blocks.extend(h.latest.drain(..count));
            h.latest_after = seq;
            h.last = seq;
        } else {
            self.blocks.append(&mut h.latest);
        }
        if h.latest.is_empty() {
            h.newer = false;
            h.last = self.cursor;
            h.automated = h.latest_automated;
        }
        h.first = self.blocks[0].seq;
        h.bytes = self.blocks.iter().map(|b| b.bytes).sum();
        self.trim(false, anchor);
    }

    fn trim(&mut self, older: bool, anchor: Option<Anchor>) -> bool {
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
        let mut keep = if older { count - 1 } else { n - count };
        if let Some(anchor) = anchor
            && let Some(i) = self.index(anchor.seq)
        {
            keep = if older {
                // A single visible group can span hundreds of underlying calls.
                keep.max(self.index(anchor.through).unwrap_or(i))
            } else {
                keep.min(i)
            };
        }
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
            self.pin_latest(n);
            self.history.last = seq;
            self.history.newer = true;
        } else {
            let n = self.blocks.partition_point(|b| b.seq < seq);
            if n == 0 {
                return false;
            }
            self.blocks.drain(..n);
            if let Some(first) = self.history.unread.first
                && first < seq
            {
                self.history.unread.seek.get_or_insert(first - 1);
            }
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

    pub(super) fn set_tool_view(&mut self, level: ToolView) {
        let anchor = (!self.at_bottom()).then(|| self.anchor()).flatten();
        self.tool_view = level;
        self.reset_tools();
        self.page = None;
        self.smooth = None;
        if let Some(anchor) = anchor {
            self.place(anchor);
        }
        self.history.prefill.set(Some(false));
    }

    pub(super) fn size_history(&mut self, height: Pixels) {
        let buffer = height * BUFFER_SCREENS;
        if height <= px(0.) || (buffer..=buffer + height * 3.).contains(&self.history.overdraw) {
            return;
        }
        // GPUI fixes the measurement margin at construction. Keep the same row through resizes.
        let top = self.scroll.logical_scroll_top();
        self.history.overdraw = buffer + height;
        self.scroll = ListState::new(
            self.scroll.item_count(),
            ListAlignment::Top,
            self.history.overdraw,
        );
        self.scroll.scroll_to(top);
        self.history.prefill.set(Some(false));
    }

    pub(super) fn prefill(&self, id: usize, window: &mut Window, cx: &mut Context<Preview>) {
        let Some(down) = self.history.prefill.take() else {
            return;
        };
        if !(self.history.newer || self.history.older)
            || self.history.bytes >= WINDOW_BYTES
            || self.blocks.len() >= WINDOW
        {
            return;
        }
        cx.on_next_frame(window, move |view, _, cx| {
            if let Some(pane) = view.chat_pane(id)
                && pane.history.edge_pending.is_none()
            {
                // Reach the latest message before filling in older ones. Half the
                // window stays free so neither direction evicts the other.
                if pane.history.newer
                    && pane.blocks.len() < WINDOW / 2
                    && pane.history.bytes < WINDOW_BYTES / 2
                {
                    pane.request(id, Newer, cx);
                    return;
                }
                pane.prefetch(id, down, cx);
                if pane.history.loading.is_none() {
                    pane.prefetch(id, !down, cx);
                }
            }
        });
    }

    fn append(&mut self, events: &[Value], tail: bool) {
        let mut automated = self.history.automated;
        for e in events {
            let start = self.blocks.len();
            let body = s(&e["body"]);
            let kind = s(&e["kind"]);
            // Only an unclassified legacy message can be settled by a later event.
            if let Some(seq) = e["previous_reply"].as_i64()
                && let Some(i) = self.index(seq)
                && self.blocks[i].reply == chat::Reply::Plain
            {
                self.blocks[i].reply = if kind == "end" {
                    chat::Reply::Final
                } else {
                    chat::Reply::Progress
                };
            }
            match kind {
                "delta" if tail => {
                    if self.stream.working && self.tool_view.grouped() {
                        self.reset_tools();
                    }
                    self.stream.push(
                        e["seq"].as_i64().unwrap(),
                        e["time"].as_u64(),
                        phase(e),
                        body,
                    );
                }
                "end" if tail => self.stream.clear(),
                "media" => self
                    .blocks
                    .push(Block::media(self.target, &e["data"], false)),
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
                    self.blocks.extend(
                        rows(&e["data"])
                            .iter()
                            .map(|file| Block::media(self.target, file, sent)),
                    );
                }
                "assistant" | "error" => {
                    let reply = phase(e);
                    let visible = if kind == "assistant" {
                        visible_reply(body, reply)
                    } else {
                        !body.trim().is_empty()
                    };
                    let work = e["calls"].as_u64().is_some_and(|n| n > 0);
                    if tail {
                        if self.stream.working && visible && self.tool_view.grouped() {
                            self.reset_tools();
                        }
                        self.stream.clear();
                        self.stream.working = work;
                    }
                    if visible {
                        let seq = e["seq"].as_i64().unwrap();
                        let mut block = Block::new(kind, body);
                        block.reply = reply;
                        if block.is_update() {
                            self.history.result_seq = self.history.result_seq.max(seq);
                            self.history.unread.observe(seq);
                        }
                        self.history.edits.observe(e);
                        self.blocks.push(block);
                    }
                }
                _ => (),
            }
            for block in &mut self.blocks[start..] {
                block.seq = e["seq"].as_i64().unwrap();
                block.time = e["time"].as_u64();
                block.background = automated && kind == "user";
                self.history.bytes += block.bytes;
            }
        }
        self.history.automated = automated;
    }

    fn remember_reply(&mut self, events: &[Value]) {
        if let Some(e) = events.iter().rev().find(|e| {
            if e["kind"] != "assistant" {
                return false;
            }
            let reply = phase(e);
            reply != chat::Reply::Progress && visible_reply(s(&e["body"]), reply)
        }) {
            self.last_reply = Some(s(&e["body"]).to_owned());
            self.history.edits.last_reply = e["seq"].as_i64();
        }
    }

    pub(super) fn track_unread(&mut self, watching: bool, reads: &indicator::Reads) {
        if self.history.unread.first.is_some() || self.history.loading.is_some() {
            return;
        }
        self.history.unread.after = if watching && self.history.received && self.at_bottom() {
            None
        } else {
            reads.through(&self.agent)
        };
        // Focus may have left during the final smooth scroll, before the receipt.
        if let Some(after) = self.history.unread.after
            && self.history.result_seq > after
        {
            self.history.unread.first = self
                .blocks
                .iter()
                .chain(&self.history.latest)
                .find(|b| b.seq > after && b.is_update())
                .map(|b| b.seq);
        }
    }

    pub(super) fn snapshot(
        &mut self,
        id: usize,
        data: &Value,
        reads: &mut indicator::Reads,
        cx: &mut Context<Preview>,
    ) {
        if self.cursor != self.history.polled {
            return;
        }
        let events = rows(&data["events"][&self.agent]);
        let initial = self.cursor == 0;
        let last = events.last().and_then(|e| e["seq"].as_i64());
        let Some(cursor) = data["head"][&self.agent].as_i64().or(last) else {
            return;
        };
        self.history.accept_fork(&self.agent, cursor, reads);
        self.history.received = true; // An empty transcript can have a zero cursor.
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
                self.append(events, true);
                self.pin_latest(0);
                self.history.bytes = 0;
                self.history.newer = true;
                self.request(id, Restore(a), cx);
                return;
            }
        }
        if self.history.newer {
            if !self.history.latest.is_empty() && !events.is_empty() {
                let bytes = self.history.bytes;
                std::mem::swap(&mut self.blocks, &mut self.history.latest);
                std::mem::swap(
                    &mut self.history.automated,
                    &mut self.history.latest_automated,
                );
                self.append(events, true);
                std::mem::swap(
                    &mut self.history.automated,
                    &mut self.history.latest_automated,
                );
                std::mem::swap(&mut self.blocks, &mut self.history.latest);
                self.history.bytes = bytes;
                self.bound_latest();
            }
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
        if events.is_empty() && !initial {
            return;
        }
        let browsing = !initial && !self.at_bottom();
        let anchor =
            if !initial && (self.blocks.len() > WINDOW || self.history.bytes > WINDOW_BYTES) {
                self.anchor()
            } else {
                None
            };
        let trimmed = self.trim(browsing, anchor);
        if initial {
            // A restored tail can start after the entire first unread turn.
            if let Some(after) = self.history.unread.after
                && self.history.older
                && self.history.first > after
            {
                self.history.unread.seek = Some(after);
            }
            self.history.prefill.set(Some(false));
            let offset = self.restore_offset.take();
            if let Some(a) = self.history.restore.take() {
                self.place(a);
                return;
            }
            if let Some(y) = offset {
                if !self.history.older {
                    self.history.anchor.set(Some((0, px(y))));
                    return;
                }
                self.following = true;
                self.page = None;
            }
        }
        if self.at_bottom() && !events.is_empty() {
            if initial
                || trimmed
                || self.history.unread.first.is_some()
                || self.scroll.viewport_bounds().size.height == px(0.)
                || events.len() == 200
            {
                self.smooth = None;
            } else {
                self.smooth = Some(Instant::now());
            }
        }
    }

    pub(super) fn request(&mut self, id: usize, fetch: Fetch, cx: &mut Context<Preview>) {
        if matches!(fetch, Older | Earlier | Newer) && self.history.loading.is_some() {
            return;
        }
        if matches!(fetch, Newer)
            && !self.history.latest.is_empty()
            && self.history.last == self.history.latest_after
        {
            let anchor = self.anchor();
            self.join_latest(anchor);
            if let Some(a) = anchor {
                self.place(a);
            }
            self.history.prefill.set(Some(true));
            cx.notify();
            return;
        }
        let mut q = self.query(id);
        match fetch {
            Older | Earlier if self.history.older => {
                q["before"] = self.history.first.into();
                q["dense"] = self.tool_view.previews().into();
            }
            Newer if self.history.newer => {
                q["after"] = self.history.last.into();
                q["dense"] = self.tool_view.previews().into();
            }
            Older | Earlier | Newer => return,
            Latest => (),
            Around(seq) => q["around"] = seq.into(),
            UnreadFrom(after) => {
                q["after"] = after.into();
                q["dense"] = self.tool_view.previews().into();
            }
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
        let host = self.target;
        self.history.loading = Some(cx.spawn(async move |view, cx| {
            let page = remote::metadata(host, q).await;
            let _ = view.update(cx, |v, cx| {
                if id != import::PREVIEW
                    && let Some(launch) = &mut v.startup
                {
                    launch.pages += 1;
                    launch.errors += usize::from(page.is_err());
                }
                let Some(p) = v.chat_pane(id) else { return };
                p.history.loading = None;
                if matches!(fetch, UnreadFrom(after) if !p.at_bottom() || p.history.unread.after.is_some_and(|seq| seq > after)) {
                    return;
                }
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
        if let Some(head) = data["edit_head"].as_i64() {
            if self
                .history
                .edits
                .head
                .is_some_and(|current| current > head)
            {
                self.request(id, fetch, cx);
                return;
            }
            self.history.edits.head.get_or_insert(head);
        }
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
        let follow = matches!(fetch, Latest)
            || matches!(fetch, Older) && self.at_bottom()
            || matches!(fetch, UnreadFrom(_)) && data["newer"] != true;
        if !older && !matches!(fetch, Newer) {
            if !self.history.newer && data["newer"] == true {
                self.pin_latest(0);
            } else {
                self.blocks.clear();
            }
            self.history.bytes = 0;
            if !matches!(fetch, Restore(_)) {
                self.expanded.clear();
                self.page = None;
            }
            self.history.restore = None;
            self.restore_offset = None;
            self.scroll.reset(0);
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
            if self.history.newer
                && self.history.last > self.history.latest_after
                && !self.history.latest.is_empty()
            {
                let h = &mut self.history;
                let overlap = h.latest.partition_point(|b| b.seq <= h.last);
                if overlap > 0 {
                    h.latest.drain(..overlap);
                    h.latest_after = h.last;
                }
            }
            if !self.history.newer {
                self.history.latest.clear();
                self.stream.clear();
                if let Some(head) = data["head"].as_i64() {
                    self.cursor = head;
                }
                self.remember_reply(events);
            }
        }
        let start = self.blocks.len();
        let tail = !older && !self.history.newer;
        let previous = self.history.automated;
        if !matches!(fetch, Newer) {
            self.history.automated = false;
        }
        self.append(events, tail);
        if older {
            self.history.automated = previous;
            self.blocks.rotate_left(start);
        }
        if older && follow {
            // Prepending invalidates GPUI's cached heights above the viewport.
            self.scroll.reset(0);
        } else {
            self.trim(older, anchor);
        }
        self.smooth = None;
        self.following = follow;
        self.history
            .prefill
            .set(Some(matches!(fetch, Newer | UnreadFrom(_) | Earlier)));
        match fetch {
            _ if follow => (),
            Earlier => self.history.anchor.set(Some((0, px(0.)))),
            UnreadFrom(_) => {
                let row = self.unread_row(self.visible_rows()).unwrap_or(0);
                let margin = if row == 0 { px(0.) } else { px(BASE_REM) };
                self.history.anchor.set(Some((row, margin)));
            }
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
        self.history.unread = Unread::default();
        self.history.loading = None;
        self.history.restore = None;
        self.history.anchor.set(None);
        self.restore_offset = None;
        self.page = None;
        self.smooth = None;
        self.interrupt_scroll = cfg!(target_os = "macos");
        if self.history.newer {
            if self.history.latest.is_empty() {
                self.request(id, Latest, cx);
                return;
            }
            if self.history.last != self.history.latest_after {
                self.blocks.clear();
                self.history.older = true;
            }
            self.join_latest(None);
        }
        self.following = true;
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
        self.history.anchor.set(Some((row, px(0.))));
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

    fn end_visible(&self) -> bool {
        let viewport = self.scroll.viewport_bounds();
        !self.history.newer
            && viewport.size.height > px(0.)
            && self
                .scroll
                .item_count()
                .checked_sub(1)
                .and_then(|i| self.scroll.bounds_for_item(i))
                .is_some_and(|b| b.bottom() <= viewport.bottom() + px(2.))
    }

    pub(super) fn edge(&mut self, id: usize, down: bool, cx: &mut Context<Preview>) {
        self.following = down && self.end_visible();
        if self.following && self.history.unread.first.is_some() {
            self.history.unread.acknowledge();
            cx.notify();
        }
        self.prefetch(id, down, cx);
    }

    // Hidden tabs have no viewport to measure, so load one dense page ahead.
    pub(super) fn deepen(&mut self, id: usize, cx: &mut Context<Preview>) -> bool {
        let h = &self.history;
        if h.deepened || !h.received || !h.older || h.newer || h.loading.is_some() {
            return false;
        }
        self.history.deepened = true;
        self.request(id, Older, cx);
        true
    }

    fn prefetch(&mut self, id: usize, down: bool, cx: &mut Context<Preview>) {
        let viewport = self.scroll.viewport_bounds();
        let offset = -self.scroll.scroll_px_offset_for_scrollbar().y;
        let distance = if down {
            self.scroll.max_offset_for_scrollbar().y - offset
        } else {
            offset
        };
        if viewport.size.height > px(0.) && distance < viewport.size.height * BUFFER_SCREENS {
            self.request(id, if down { Newer } else { Older }, cx);
        }
    }
}

impl Preview {
    pub(super) fn reading_focus(&self, active: bool) -> Option<usize> {
        let id = self.tabs[self.current].focus;
        (active
            && self.foreground
            && self.panel.is_none()
            && self.viewer.is_none()
            && self.panes[&id].is_chat())
        .then_some(id)
    }

    fn reading_pane(&self, window: &Window) -> Option<usize> {
        let id = self.reading_focus(window.is_window_active() && window.is_visible())?;
        let pane = &self.panes[&id];
        (pane.at_bottom() && pane.history.loading.is_none() && pane.smooth.is_none()).then_some(id)
    }

    pub(super) fn update_reads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.reading_pane(window) else {
            self.reading = None;
            return;
        };
        let pane = self.panes.get_mut(&id).unwrap();
        let unread = &mut pane.history.unread;
        if let Some(seq) = unread.seek.take()
            && (unread.first.is_some()
                || self.indicators[&pane.agent]["notice"]
                    .as_i64()
                    .is_some_and(|notice| notice > seq))
        {
            self.reading = None;
            pane.request(id, UnreadFrom(seq), cx);
            return;
        }
        if unread.first.is_none() {
            unread.after = None;
            self.reading = None;
            // The server head can be ahead of the transcript during backlog replay.
            self.workspace
                .reads
                .mark(&pane.agent, pane.history.result_seq);
            return;
        }
        let through = pane.history.result_seq;
        if self.settings.mark_read_immediately {
            self.reading = None;
            // No timer. Wait only for layout so we check the new transcript's
            // bounds, not the previous frame's, before clearing its dot.
            cx.on_next_frame(window, move |v, w, cx| {
                if v.settings.mark_read_immediately {
                    v.finish_read(id, through, w, cx);
                }
            });
            return;
        }
        if self
            .reading
            .as_ref()
            .is_some_and(|(active, _)| *active == id)
        {
            return;
        }
        cx.on_next_frame(window, move |v, _, cx| {
            let Some(p) = v.panes.get_mut(&id) else {
                return;
            };
            if p.history.unread.first.is_some() && p.at_bottom() && !p.end_visible() {
                p.following = false;
                cx.notify();
            }
        });
        let dwell = cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = view.update_in(cx, |v, w, cx| {
                v.reading = None;
                v.finish_read(id, through, w, cx);
            });
        });
        self.reading = Some((id, dwell));
    }

    fn finish_read(&mut self, id: usize, through: i64, window: &Window, cx: &mut Context<Self>) {
        if self.reading_pane(window) == Some(id) {
            let p = self.panes.get_mut(&id).unwrap();
            if !p.end_visible() {
                p.following = false;
            } else if p.history.result_seq == through {
                self.workspace.reads.mark(&p.agent, through);
                p.history.unread.acknowledge();
                if self.settings.sidebar_mode {
                    self.sync_alerts(cx);
                }
            }
        }
        cx.notify();
    }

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
        if id != import::PREVIEW && id != self.tabs[self.current].focus {
            let pane = self.panes.get_mut(&id).unwrap();
            let history = &mut pane.history;
            let through = if history.newer {
                history.result_seq.min(history.last)
            } else {
                history.result_seq
            };
            if self.workspace.reads.unread(&pane.agent, through) {
                self.workspace.reads.mark(&pane.agent, through);
                if history.unread.first.is_none_or(|seq| seq <= through) {
                    history.unread.acknowledge();
                    history.unread.after = Some(through);
                }
                cx.notify();
            }
        }
        let p = self.transcript_pane(id);
        p.interrupt_scroll = false;
        p.smooth = None;
        p.page = None;
        p.following = false;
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

#[cfg(test)]
mod tests {
    use super::{History, indicator::Reads};

    #[test]
    fn fork_opens_at_tail_without_consuming_parent_or_future_replies() {
        let mut reads = Reads::default();
        reads.baseline = Some(10);
        let mut history = History {
            opening_fork: true,
            ..Default::default()
        };
        history.unread.after = reads.through("fork");
        history.accept_fork("fork", 500, &mut reads);
        history.unread.observe(420);
        history.unread.observe(500);
        assert_eq!(history.unread.first, None);
        assert_eq!(history.unread.after, None); // no seek into older pages
        assert!(!reads.unread("fork", 500));
        assert!(reads.unread("parent", 100));

        history.unread.after = reads.through("fork");
        history.accept_fork("fork", 510, &mut reads);
        history.unread.observe(510);
        assert_eq!(history.unread.first, Some(510));
        assert!(reads.unread("fork", 510));
    }
}
