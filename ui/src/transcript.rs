use super::*;
use std::{cell::OnceCell, time::Instant};

#[derive(Default)]
struct Fragment {
    seq: i64,
    reply: chat::Reply,
    text: String,
    parsed: OnceCell<Block>,
}

impl Fragment {
    fn visible(&self, automated: bool) -> bool {
        let text = self.text.trim();
        !text.is_empty()
            && !(automated
                && self.reply != chat::Reply::Explicit
                && history::SILENT_REPLIES
                    .iter()
                    .any(|token| token.starts_with(text)))
    }

    fn block(&self) -> &Block {
        self.parsed.get_or_init(|| {
            // The first delta gives selection a stable key, but isn't a published message.
            let mut block = Block::new("delta", &self.text);
            block.seq = self.seq;
            block.reply = self.reply;
            block
        })
    }
}

#[derive(Default)]
pub(super) struct Stream {
    earlier: Vec<Fragment>,
    current: Fragment,
    pub working: bool,
}

impl Stream {
    pub fn push(&mut self, seq: i64, reply: chat::Reply, text: &str) {
        if self.current.reply != reply && !self.current.text.is_empty() {
            self.earlier.push(std::mem::take(&mut self.current));
        }
        if self.current.text.is_empty() {
            self.current.seq = seq;
            self.current.reply = reply;
        }
        self.push_str(text);
    }

    fn push_str(&mut self, text: &str) {
        self.working = false;
        self.current.text.push_str(text);
        self.current.parsed.take();
    }

    pub fn clear(&mut self) {
        self.working = false;
        self.earlier.clear();
        self.current.seq = 0;
        self.current.reply = chat::Reply::Plain;
        self.current.text.clear();
        self.current.parsed.take();
    }

    fn part(&self, i: usize) -> &Fragment {
        self.earlier.get(i).unwrap_or(&self.current)
    }

    fn fragments(&self, automated: bool) -> impl DoubleEndedIterator<Item = usize> + '_ {
        (0..=self.earlier.len()).filter(move |&i| self.part(i).visible(automated))
    }

    fn visible(&self, automated: bool) -> bool {
        self.fragments(automated).next_back().is_some()
    }

    fn rows(
        &self,
        automated: bool,
        view: ToolView,
        running: bool,
    ) -> impl Iterator<Item = Row> + '_ {
        let latest = if view == ToolView::Answers && running {
            self.fragments(automated).next_back()
        } else {
            None
        };
        self.fragments(automated).filter_map(move |i| {
            (view != ToolView::Answers
                || self.part(i).reply != chat::Reply::Progress
                || Some(i) == latest)
                .then_some(Row::Stream(i))
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct RowStyle {
    emphasize: bool,
    relaxed: bool,
    headerless: bool,
}

impl RowStyle {
    // Put the opening space on the first row, not the viewport. It scrolls
    // away with the message and never appears at a history page boundary.
    fn opening_inset(self, position: usize, older: bool) -> f32 {
        if self.headerless && position == 0 && !older {
            20.
        } else {
            0.
        }
    }

    fn message(self, row: Div, reply: chat::Reply, after_work: impl FnOnce() -> bool) -> Div {
        if reply == chat::Reply::Progress {
            row.opacity(0.75)
        } else if self.emphasize
            && matches!(reply, chat::Reply::Final | chat::Reply::Explicit)
            && after_work()
        {
            div().pt(unit(8.)).child(row)
        } else {
            row
        }
    }
}

impl Preview {
    pub(super) fn row_style(&self, id: usize) -> RowStyle {
        let tab = &self.tabs[self.current];
        RowStyle {
            emphasize: self.settings.emphasize_final_answers,
            headerless: self.settings.sidebar_mode && id != import::PREVIEW,
            relaxed: self.settings.center_zoomed_chat && tab.zoom && tab.focus == id,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Row {
    Block(usize),
    Stream(usize),
    Work {
        start: usize,
        end: usize,
        calls: usize,
        open: bool,
    },
}

// A notice or displayed artifact doesn't separate work from its answer.
fn after_work(before: &[Block]) -> bool {
    before
        .iter()
        .rev()
        .find(|b| !b.background && !b.is_media())
        .is_some_and(|b| b.work || b.reply == chat::Reply::Progress)
}

// Measure delivery to final reply, not the last tool's runtime. A partial page,
// an interrupted turn or an older host may not have both boundaries.
fn work_duration(blocks: &[Block], start: usize, end: usize) -> Option<String> {
    let answer = blocks.get(end)?;
    if answer.reply != chat::Reply::Final {
        return None;
    }
    let prompt = blocks[..start]
        .iter()
        .rev()
        .find(|b| !b.is_media())
        .filter(|b| b.user)
        .or_else(|| blocks.get(start).filter(|b| b.background))?;
    let ms = answer.time?.checked_sub(prompt.time?)?;
    let seconds = ms / 1000;
    Some(if seconds == 0 {
        "Worked for <1s".into()
    } else {
        format!("Worked for {}", activity::elapsed(seconds))
    })
}

impl ToolView {
    pub(super) fn folds(self, block: &Block) -> bool {
        block.work
            || block.background
                && (self == Self::Quiet || self == Self::Answers && !block.is_output())
            || self == Self::Answers && block.reply == chat::Reply::Progress
    }
}

// Only look through tools and outputs, never past a prompt, answer or error.
fn latest_update(blocks: &[Block]) -> Option<usize> {
    blocks
        .iter()
        .rposition(|b| !b.work && !b.background && !b.is_output())
        .filter(|&i| blocks[i].reply == chat::Reply::Progress)
}

fn transcript_rows<'a>(
    blocks: &'a [Block],
    view: ToolView,
    expanded: &'a std::collections::BTreeSet<i64>,
    live_update: Option<usize>,
    started: Option<u64>,
) -> impl Iterator<Item = Row> + 'a {
    let mut end = 0;
    let mut hidden = false;
    blocks.iter().enumerate().flat_map(move |(i, block)| {
        let mut header = None;
        let folded = |b: &Block| view.folds(b);
        let output = |b: &Block| match view {
            ToolView::Grouped => b.is_media(),
            ToolView::Answers => b.is_output(),
            _ => false,
        };
        // Keep output rows in order even when their surrounding work is hidden.
        if view.grouped()
            && i >= end
            && (folded(block) || view == ToolView::Answers && output(block))
        {
            end = i;
            let mut work = false;
            let mut calls = 0;
            let mut active = false;
            while let Some(b) = blocks.get(end) {
                if folded(b) {
                    work = true;
                    if b.is_tool() {
                        calls += 1;
                        active |= started.is_some_and(|t| b.time.is_some_and(|time| time >= t));
                    }
                } else if !output(b) {
                    break;
                }
                end += 1;
            }
            hidden = work
                && expanded
                    .range(block.seq..=blocks[end - 1].seq)
                    .next()
                    .is_none();
            if work && (!hidden || view == ToolView::Grouped || active && end == blocks.len()) {
                header = Some(Row::Work {
                    start: i,
                    end,
                    calls,
                    open: !hidden,
                });
            }
        }
        header
            .into_iter()
            .chain((!hidden || !folded(block) || live_update == Some(i)).then_some(Row::Block(i)))
    })
}

impl Block {
    pub(super) fn is_update(&self) -> bool {
        self.reply != chat::Reply::Progress
            && !self.user
            && !self.work
            && !self.background
            && !self.is_media()
            && !self.is_output()
    }
}

fn new_divider() -> Div {
    const RED: u32 = 0xff4848;
    div()
        .flex()
        .items_center()
        .w_full()
        .h(unit(26.))
        .gap(unit(14.))
        .font_family(UI)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(unit(12.))
        .line_height(unit(14.))
        .text_color(rgb(RED))
        .child(div().flex_1().h(px(2.)).border_t_1().border_color(rgb(RED)))
        .child(div().flex_none().child("New"))
}

impl Pane {
    pub(super) fn at_bottom(&self) -> bool {
        self.following && self.page.is_none() && !self.history.newer
    }

    fn streaming_text(&self) -> bool {
        !self.history.newer && self.stream.visible(self.history.automated)
    }

    pub(super) fn live_update(&self) -> Option<usize> {
        if self.tool_view == ToolView::Answers
            && self.state == "running"
            && !self.history.newer
            && !self.streaming_text()
        {
            latest_update(&self.blocks).filter(|&i| {
                self.started
                    .zip(self.blocks[i].time)
                    .is_none_or(|(start, time)| time >= start)
            })
        } else {
            None
        }
    }

    pub(super) fn visible_rows(&self) -> impl Iterator<Item = Row> + '_ {
        transcript_rows(
            &self.blocks,
            self.tool_view,
            &self.expanded,
            self.live_update(),
            self.started
                .filter(|_| self.state == "running" && !self.history.newer),
        )
        .chain(
            (!self.history.newer)
                .then(|| {
                    self.stream.rows(
                        self.history.automated,
                        self.tool_view,
                        self.state == "running",
                    )
                })
                .into_iter()
                .flatten(),
        )
    }

    pub(super) fn unread_row(&self, mut rows: impl Iterator<Item = Row>) -> Option<usize> {
        let start = self.index(self.history.unread.first?)?;
        rows.position(
            |row| matches!(row, Row::Block(i) if i >= start && self.blocks[i].is_update()),
        )
    }

    pub(super) fn top_block(&self) -> usize {
        match self
            .visible_rows()
            .nth(self.scroll.logical_scroll_top().item_ix)
        {
            Some(Row::Block(i) | Row::Work { start: i, .. }) => i,
            Some(Row::Stream(_)) | None => self.blocks.len(),
        }
    }

    pub(super) fn reset_tools(&mut self) {
        self.expanded.clear();
        if self.page.is_some_and(|seq| {
            self.blocks
                .iter()
                .any(|b| b.seq == seq && self.tool_view.folds(b))
        }) {
            self.page = None;
        }
        for b in self.blocks.iter_mut().chain(&mut self.history.latest) {
            b.set_visibility(self.tool_view);
        }
    }

    pub(super) fn inspect(&mut self, index: usize) {
        self.expanded.insert(self.blocks[index].seq);
        self.blocks[index].expand();
    }

    pub(super) fn reveal(&mut self, index: usize) -> usize {
        if self.tool_view.folds(&self.blocks[index]) {
            self.inspect(index);
        }
        self.visible_rows()
            .position(|row| matches!(row, Row::Block(i) if i == index))
            .unwrap()
    }

    fn progress(&self, status: Indicator, show_idle: bool) -> Option<(String, bool)> {
        if self.handoff.is_none() && self.state != "running" {
            return if self.pending() {
                Some(("Sending…".into(), false))
            } else if self.activity == "Queued" {
                Some(("Queued".into(), false))
            } else if !show_idle
                && self.state == "idle"
                && status.state == "done"
                && self.next_check.unwrap_or(0) == 0
            {
                None
            } else if self.state == "idle"
                && status.state == "done"
                && !self.blocks.is_empty()
                && let Some(next) = self.next_check
            {
                let text = if next == 0 {
                    "Idle · no scheduled follow-up".into()
                } else {
                    let now = jiff::Timestamp::now().as_millisecond();
                    let format = if quota::stamp(next, "%F") == quota::stamp(now, "%F") {
                        "%H:%M"
                    } else {
                        "%-d %b %H:%M"
                    };
                    format!("Idle · next check {}", quota::stamp(next, format))
                };
                Some((text, false))
            } else {
                (!self.agent.is_empty() && !self.blocks.is_empty())
                    .then(|| (status.label.into(), false))
            };
        }
        if self.handoff.is_none()
            && let Some(waiting) = &self.live.waiting
        {
            return Some((waiting.clone(), false));
        }
        let label = match (status.state, self.activity.as_str()) {
            _ if self.handoff.is_some() => "Working",
            ("waiting_user" | "waiting_other", _) => status.label,
            (_, "Running tool" | "Background tool") => "Working",
            (_, "" | "Queued" | "Thinking")
                if self.stream.working
                    || self.blocks.last().is_some_and(|b| b.work || b.background) =>
            {
                "Working"
            }
            (_, "" | "Queued" | "Thinking") => "Thinking",
            (_, other) => other,
        };
        let animate = status.state == "working";
        let Some(start) = self.started else {
            return Some((format!("{label}…"), animate));
        };
        let now = std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_millis() as u64;
        let seconds = now.saturating_sub(start) / 1000;
        Some((
            format!("{label}…  {} total", activity::elapsed(seconds)),
            animate,
        ))
    }

    // GPUI reports the full scroll hitbox, but offscreen text must wrap at the row width.
    pub(super) fn transcript_bounds(&self, inset: Pixels) -> Bounds<Pixels> {
        let mut bounds = self.scroll.viewport_bounds();
        bounds.origin.x += inset;
        bounds.size.width = (bounds.size.width - inset * 2.).max(px(0.));
        bounds
    }

    pub(super) fn transcript(
        &self,
        output: Stateful<Div>,
        id: usize,
        status: Indicator,
        inset: Pixels,
        settings: &Preferences,
        cx: &mut Context<Preview>,
    ) -> impl IntoElement + use<> {
        let rows: Vec<_> = self.visible_rows().collect();
        let mut messages = rows
            .iter()
            .filter_map(|&row| match row {
                Row::Block(i) => {
                    let seq = self.blocks[i].seq;
                    (!self.is_folded(seq)).then_some(seq)
                }
                Row::Stream(i) => Some(self.stream.part(i).seq),
                Row::Work { .. } => None,
            })
            .peekable();
        cx.global::<Selection>().retain_messages(id, |seq| {
            // Keep selections on other pages, but not hidden progress or superseded deltas.
            if self.history.older && self.blocks.first().is_some_and(|b| seq < b.seq)
                || self.history.newer && self.blocks.last().is_some_and(|b| seq > b.seq)
            {
                return true;
            }
            while messages.next_if(|&n| n < seq).is_some() {}
            messages.peek() == Some(&seq)
        });
        let unread = self.unread_row(rows.iter().copied());
        // The unread cursor still anchors scrolling when the divider is hidden.
        let gap = if !settings.show_unread_divider() {
            None
        } else {
            unread.or_else(|| {
                let seq = self.history.unread.acknowledged?;
                rows.iter().position(|row| {
                    matches!(row, Row::Block(i) if self.blocks[*i].seq == seq && self.blocks[*i].is_update())
                })
            })
        };
        let latest = !self.history.newer && id != import::PREVIEW;
        let status = if self.handoff.is_some() {
            Indicator::new("running", "working")
        } else {
            status
        };
        let progress = latest
            .then(|| self.progress(status, settings.show_idle_status()))
            .flatten();
        let queue_start = rows.len() + usize::from(progress.is_some());
        let count = queue_start + if latest { self.queued.len() } else { 0 };
        let old = self.scroll.item_count();
        if let Some((row, offset)) = self.history.anchor.take() {
            self.scroll.reset(count);
            self.scroll.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: -offset,
            });
        } else {
            if count != old {
                self.scroll
                    .splice(old.min(count)..old, count.saturating_sub(old));
            }
            if self.at_bottom() && self.smooth.is_none() {
                if let Some(row) = unread {
                    self.scroll.scroll_to(ListOffset {
                        item_ix: row,
                        offset_in_item: if row == 0 { px(0.) } else { -px(BASE_REM) },
                    });
                } else {
                    self.scroll.scroll_to_end();
                }
            }
        }
        let output = output.when_some(self.history.edits.reflow.take(), |output, old| {
            let adjust = cx.processor(move |view, _: (), w, cx| {
                view.transcript_pane(id)
                    .anchor_replacement(id, &old, inset, w, cx);
            });
            output.child(canvas(move |_, w, cx| adjust((), w, cx), |_, _, _, _| {}).absolute())
        });
        let output = output.child(
            list(
                self.scroll.clone(),
                cx.processor(move |view, position: usize, _, cx| {
                    let style = view.row_style(id);
                    let pane = view.transcript_pane(id);
                    if let Some(&row) = rows.get(position) {
                        let mut item = pane.draw_row(position, row, id, style, cx);
                        if gap == Some(position) {
                            item = div()
                                .pt(unit(26.))
                                .relative()
                                .child(item)
                                .when(unread.is_some(), |d| {
                                    d.child(new_divider().absolute().left_0().top_0())
                                });
                        }
                        return item.into_any_element();
                    }
                    if position >= queue_start {
                        let i = position - queue_start;
                        return pane.queued[i].draw(id, i, cx).into_any_element();
                    }
                    let (label, animate) = progress.clone().unwrap();
                    let (font_size, line_height) = view.chat_type(cx);
                    div()
                        .flex()
                        .items_center()
                        .gap(unit(7.))
                        .min_h(unit(30.))
                        .text_size(unit(font_size))
                        .line_height(unit(line_height))
                        .text_color(rgb(status.color))
                        .when(animate, |d| d.child(spinner(font_size, status.color)))
                        .child(div().truncate().child(label))
                        .into_any_element()
                }),
            )
            // The list itself handles wheel and trackpad input, including in its padding.
            .size_full()
            .px(inset),
        );
        viewport::observe(id, output, inset, cx)
    }

    pub(super) fn draw_row(
        &self,
        position: usize,
        row: Row,
        id: usize,
        style: RowStyle,
        cx: &mut Context<Preview>,
    ) -> Div {
        let item = match row {
            Row::Block(i) => {
                let block = &self.blocks[i];
                let row = self
                    .revision_row(i, id, cx)
                    .when(self.page == Some(block.seq), |d| d.bg(rgb(0x303030)));
                if block.user && i > 0 {
                    div()
                        .pt(unit(if style.relaxed { 32. } else { 14. }))
                        .child(row)
                } else {
                    style.message(row, block.reply, || {
                        !self.is_folded(block.seq) && after_work(&self.blocks[..i])
                    })
                }
            }
            Row::Stream(i) => {
                let block = self.stream.part(i).block();
                let row = block.draw(self.blocks.len() + i, id, None, cx);
                style.message(row, block.reply, || {
                    if i == 0 {
                        after_work(&self.blocks)
                    } else {
                        self.stream.part(i - 1).reply == chat::Reply::Progress
                    }
                })
            }
            Row::Work {
                start,
                end,
                calls,
                open,
            } => {
                let first = self.blocks[start].seq;
                let last = self.blocks[end - 1].seq;
                let group = &self.blocks[start..end];
                let turn = self
                    .started
                    .filter(|_| self.state == "running" && !self.history.newer);
                let label = if open {
                    Block::activity_label(group, turn)
                } else {
                    let duration = work_duration(&self.blocks, start, end);
                    if calls == 0 {
                        duration.unwrap_or_else(|| "Activity".into())
                    } else {
                        let count =
                            format!("{calls} tool call{}", if calls == 1 { "" } else { "s" });
                        match duration {
                            Some(time) => format!("{time} · {count}"),
                            None => count,
                        }
                    }
                };
                div().pt(unit(if style.relaxed { 16. } else { 6. })).child(
                    div()
                        .id(("work", start))
                        .flex()
                        .items_center()
                        .gap(unit(8.))
                        .py(unit(3.))
                        .rounded(unit(5.))
                        .text_color(rgb(DIM))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(FG)))
                        .child(div().min_w_0().truncate().child(label))
                        .child(if open { "⌄" } else { "›" })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let p = v.transcript_pane(id);
                            p.smooth = None;
                            p.page = (!open).then_some(first);
                            if open {
                                p.expanded.retain(|seq| !(first..=last).contains(seq));
                            } else {
                                p.expanded.insert(first);
                            }
                            cx.notify();
                        })),
                )
            }
        };
        let inset = style.opening_inset(position, self.history.older);
        if inset > 0. {
            div().pt(unit(inset)).child(item)
        } else {
            item
        }
    }
}

impl Preview {
    pub(super) fn follow_stream(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panes.values().any(|p| p.smooth.is_some()) {
            return;
        }
        // The scroll extent includes this batch only after GPUI has laid it out.
        let frame = Instant::now();
        cx.on_next_frame(window, move |v, _, cx| {
            let now = Instant::now();
            let mut moved = false;
            for (id, p) in &mut v.panes {
                let Some(last) = p.smooth else { continue };
                if last > frame {
                    continue;
                }
                if !v.rects.iter().any(|(visible, _)| visible == id) {
                    p.smooth = None;
                    p.scroll.scroll_to_end();
                    continue;
                }
                let mut offset = p.scroll.scroll_px_offset_for_scrollbar();
                let bottom = -p.scroll.max_offset_for_scrollbar().y;
                let gap = offset.y - bottom;
                if gap <= px(0.) {
                    p.smooth = None;
                    continue;
                }
                let remaining = gap * (-16. * now.duration_since(last).as_secs_f32()).exp();
                if remaining < px(0.5) || cx.reduce_motion() {
                    offset.y = bottom;
                    p.smooth = None;
                } else {
                    offset.y = bottom + remaining;
                    p.smooth = Some(now);
                }
                p.scroll.set_offset_from_scrollbar(offset);
                moved = true;
            }
            if moved {
                cx.notify();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Block, Row, ToolView, after_work, chat::Reply, transcript_rows};
    use serde_json::json;

    #[test]
    fn opening_space_belongs_only_to_the_start_of_a_headerless_chat() {
        let mut style = super::RowStyle {
            emphasize: false,
            relaxed: false,
            headerless: true,
        };
        assert_eq!(style.opening_inset(0, false), 20.);
        assert_eq!(style.opening_inset(1, false), 0.);
        assert_eq!(style.opening_inset(0, true), 0.);
        style.headerless = false;
        assert_eq!(style.opening_inset(0, false), 0.);
    }

    #[test]
    fn duration_uses_delivered_prompt_and_final_answer_not_last_tool() {
        use super::work_duration;
        let mut blocks = [
            Block::new("user", "Check this"),
            Block::media(&json!({"name":"input.png"}), true),
            Block::tool(&json!({"kind":"shell", "tool_ms":250}), "check"),
            Block::new("assistant", "Done"),
        ];
        blocks[0].time = Some(2_000);
        blocks[3].time = Some(714_000);
        assert_eq!(work_duration(&blocks, 2, 3), None);
        blocks[3].reply = Reply::Final;
        assert_eq!(
            work_duration(&blocks, 2, 3).as_deref(),
            Some("Worked for 11m 52s")
        );
        assert_eq!(work_duration(&blocks[2..], 0, 1), None);
        blocks[3].time = Some(1_000);
        assert_eq!(work_duration(&blocks, 2, 3), None);
        blocks[3].time = None;
        assert_eq!(work_duration(&blocks, 2, 3), None);
    }

    #[test]
    fn duration_of_an_automated_turn_excludes_idle_time() {
        let mut blocks = [
            Block::new("assistant", "Waiting"),
            Block::tool(&json!({"sender":"Job"}), "done"),
            Block::new("assistant", "Finished"),
        ];
        blocks[0].time = Some(0);
        blocks[1].background = true;
        blocks[1].time = Some(10_000_000);
        blocks[2].time = Some(10_008_000);
        blocks[2].reply = Reply::Final;
        assert_eq!(
            super::work_duration(&blocks, 1, 2).as_deref(),
            Some("Worked for 8s")
        );
    }

    #[test]
    fn answers_group_updates_across_outputs_but_keep_attachments_and_replies() {
        let mut blocks = vec![
            Block::new("user", "Check this"),
            Block::media(&json!({"name":"input.png"}), true),
            Block::tool(&json!({"kind":"tool_call"}), "check"),
            Block::media(&json!({"name":"chart.png"}), false),
            Block::new("assistant", "Checking"),
            Block::tool(&json!({"sender":"Job"}), "done"),
            Block::media(&json!({"table":[["result"]]}), false),
            Block::tool(&json!({"kind":"shell"}), "report"),
            Block::new("assistant", "Done"),
            Block::new("user", "Next"),
            Block::new("error", "Failed"),
        ];
        for (i, b) in blocks.iter_mut().enumerate() {
            b.seq = i as i64 + 1;
        }
        blocks[4].reply = Reply::Progress;
        blocks[5].background = true;
        blocks[8].reply = Reply::Final;
        let rows = |view, expanded| {
            transcript_rows(&blocks, view, &expanded, None, None).collect::<Vec<_>>()
        };
        let closed = rows(ToolView::Answers, Default::default());
        assert!(matches!(
            closed.as_slice(),
            [
                Row::Block(0),
                Row::Block(1),
                Row::Block(3),
                Row::Block(6),
                Row::Block(8),
                Row::Block(9),
                Row::Block(10)
            ]
        ));
        let open = rows(ToolView::Answers, [blocks[4].seq].into());
        assert_eq!(open.len(), blocks.len() + 1);
        assert!(matches!(open[2], Row::Work { open: true, .. }));
        assert!(
            rows(ToolView::Quiet, Default::default())
                .iter()
                .any(|r| matches!(r, Row::Block(4)))
        );
    }

    #[test]
    fn latest_update_survives_tools_and_wakes_until_visible_text_starts() {
        let mut blocks = vec![
            Block::new("assistant", "First"),
            Block::new("assistant", "Second"),
            Block::tool(&json!({"kind":"tool_call"}), "check"),
            Block::tool(&json!({"sender":"Job"}), "done"),
            Block::media(&json!({"name":"chart.png"}), false),
        ];
        blocks[0].reply = Reply::Progress;
        blocks[1].reply = Reply::Progress;
        blocks[3].background = true;
        let latest = super::latest_update(&blocks);
        assert_eq!(latest, Some(1));
        let rows = |live| {
            transcript_rows(&blocks, ToolView::Answers, &Default::default(), live, None)
                .collect::<Vec<_>>()
        };
        assert!(matches!(
            rows(latest).as_slice(),
            [Row::Block(1), Row::Block(4)]
        ));
        let mut stream = super::Stream::default();
        stream.push_str(" ");
        assert!(!stream.visible(false));
        stream.push_str("NO_RE");
        assert!(!stream.visible(true));
        stream.clear();
        stream.push_str("Done");
        assert!(stream.visible(true));
        assert!(matches!(rows(None).as_slice(), [Row::Block(4)]));
        blocks.push(Block::new("user", "Next"));
        assert_eq!(super::latest_update(&blocks), None);
    }

    #[test]
    fn live_count_excludes_notices_and_disappears_when_quiet() {
        let mut blocks = [
            Block::tool(&json!({"kind":"shell"}), "build"),
            Block::tool(&json!({"sender":"Job"}), "finished"),
            Block::tool(&json!({"kind":"tool_call"}), "read"),
        ];
        blocks[1].background = true;
        for (i, b) in blocks.iter_mut().enumerate() {
            b.seq = i as i64 + 1;
            b.time = Some(20 + i as u64);
        }
        let expanded = Default::default();
        for view in [ToolView::Quiet, ToolView::Answers] {
            let rows =
                |start| transcript_rows(&blocks, view, &expanded, None, start).collect::<Vec<_>>();
            assert!(matches!(
                rows(Some(20)).as_slice(),
                [Row::Work {
                    calls: 2,
                    open: false,
                    ..
                }]
            ));
            assert!(rows(None).is_empty());
            assert!(rows(Some(23)).is_empty());
        }
    }

    #[test]
    fn emphasis_skips_notices_but_never_crosses_a_prompt_or_answer() {
        let mut blocks = vec![Block::new("user", "Please check")];
        assert!(!after_work(&blocks));
        blocks.push(Block::tool(&json!({"kind":"tool_call"}), "check"));
        let mut notice = Block::tool(&json!({"sender":"Job"}), "done");
        notice.background = true;
        blocks.push(notice);
        assert!(after_work(&blocks));
        blocks.push(Block::new("assistant", "All good"));
        assert!(!after_work(&blocks));
        blocks.push(Block::tool(&json!({"kind":"shell"}), "check"));
        blocks.push(Block::new("user", "Something else"));
        assert!(!after_work(&blocks));
    }
}
