use super::*;
use std::{cell::OnceCell, time::Instant};

#[derive(Default)]
pub(super) struct Stream {
    text: String,
    parsed: OnceCell<Block>,
    pub working: bool,
}

impl Stream {
    pub fn push_str(&mut self, text: &str) {
        self.working = false;
        self.text.push_str(text);
        self.parsed.take();
    }

    pub fn clear(&mut self) {
        self.working = false;
        self.text.clear();
        self.parsed.take();
    }

    fn visible(&self, automated: bool) -> bool {
        let text = self.text.trim();
        !text.is_empty()
            && !(automated
                && history::SILENT_REPLIES
                    .iter()
                    .any(|token| token.starts_with(text)))
    }

    fn block(&self) -> Option<&Block> {
        (!self.text.is_empty()).then(|| {
            self.parsed
                .get_or_init(|| Block::new("assistant", &self.text))
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Row {
    Block(usize),
    Work {
        start: usize,
        end: usize,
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
            while let Some(b) = blocks.get(end) {
                if folded(b) {
                    work = true;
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
            if work {
                header = Some(Row::Work {
                    start: i,
                    end,
                    open: !hidden,
                });
            }
        }
        header
            .into_iter()
            .chain((!hidden || !folded(block) || live_update == Some(i)).then_some(Row::Block(i)))
    })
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
            latest_update(&self.blocks)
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
        )
    }

    pub(super) fn top_block(&self) -> usize {
        match self
            .visible_rows()
            .nth(self.scroll.logical_scroll_top().item_ix)
        {
            Some(Row::Block(i) | Row::Work { start: i, .. }) => i,
            None => self.blocks.len(),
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

    fn progress(&self, status: Indicator) -> Option<(String, bool)> {
        if self.handoff.is_none() && self.state != "running" {
            return if self.pending() {
                Some(("Sending…".into(), false))
            } else if self.activity == "Queued" {
                Some(("Queued".into(), false))
            } else {
                (!self.agent.is_empty() && !self.blocks.is_empty())
                    .then(|| (status.label.into(), false))
            };
        }
        let handoff;
        let label = match (status.state, self.activity.as_str()) {
            _ if self.handoff.is_some() => {
                handoff = format!("{} · Compacting context", self.model);
                &handoff
            }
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
            format!("{label}…  {}:{:02} total", seconds / 60, seconds % 60),
            animate,
        ))
    }

    pub(super) fn transcript(
        &self,
        output: Stateful<Div>,
        id: usize,
        status: Indicator,
        cx: &mut Context<Preview>,
    ) -> impl IntoElement + use<> {
        let rows: Vec<_> = self.visible_rows().collect();
        let latest = !self.history.newer && id != import::PREVIEW;
        let status = if self.handoff.is_some() {
            Indicator::new("running", "working")
        } else {
            status
        };
        let progress = latest.then(|| self.progress(status)).flatten();
        let stream = self.streaming_text();
        let queue_start = rows.len() + usize::from(stream) + usize::from(progress.is_some());
        let count = queue_start + if latest { self.queued.len() } else { 0 };
        let miniature = pane_map::scale(cx);
        let mut scroll = self.scroll.clone();
        let old = scroll.item_count();
        if let Some(scale) = miniature {
            scroll = ListState::new(count, ListAlignment::Top, px(0.));
            if self.at_bottom() {
                scroll.scroll_to_end();
            } else {
                let mut top = self.scroll.logical_scroll_top();
                top.offset_in_item *= scale;
                scroll.scroll_to(top);
            }
        } else if let Some((row, offset)) = self.history.anchor.take() {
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
                self.scroll.scroll_to_end();
            }
        }
        let reflow = if miniature.is_none() {
            self.history.edits.reflow.take()
        } else {
            None
        };
        let output = output.when_some(reflow, |output, old| {
            let adjust = cx.processor(move |view, _: (), w, cx| {
                view.transcript_pane(id).anchor_replacement(id, &old, w, cx);
            });
            output.child(canvas(move |_, w, cx| adjust((), w, cx), |_, _, _, _| {}).absolute())
        });
        let output = output.child(
            list(
                scroll,
                cx.processor(move |view, position: usize, _, cx| {
                    let emphasize = view.settings.emphasize_final_answers;
                    let pane = view.transcript_pane(id);
                    if let Some(&row) = rows.get(position) {
                        return pane.draw_row(row, id, emphasize, cx).into_any_element();
                    }
                    if stream && position == rows.len() {
                        return pane
                            .stream
                            .block()
                            .unwrap()
                            .draw(pane.blocks.len(), id, None, cx)
                            .into_any_element();
                    }
                    if position >= queue_start {
                        let i = position - queue_start;
                        return pane.queued[i].draw(id, i, cx).into_any_element();
                    }
                    let (label, animate) = progress.clone().unwrap();
                    div()
                        .flex()
                        .items_center()
                        .gap(unit(7.))
                        .h(unit(26.))
                        .px(unit(6.))
                        .py(unit(2.))
                        .text_size(unit(16.))
                        .line_height(unit(22.))
                        .text_color(rgb(status.color))
                        .when(animate, |d| d.child(spinner(14., status.color)))
                        .child(div().truncate().child(label))
                        .into_any_element()
                }),
            )
            .size_full(),
        );
        if miniature.is_some() {
            output
        } else {
            viewport::observe(id, output, cx)
        }
    }

    pub(super) fn draw_row(
        &self,
        row: Row,
        id: usize,
        emphasize: bool,
        cx: &mut Context<Preview>,
    ) -> Div {
        match row {
            Row::Block(i) => {
                let block = &self.blocks[i];
                let row = self
                    .revision_row(i, id, cx)
                    .when(self.page == Some(block.seq), |d| d.bg(rgb(0x303030)));
                if !emphasize || self.is_folded(block.seq) {
                    return row;
                }
                match block.reply {
                    chat::Reply::Progress => row.opacity(0.75),
                    chat::Reply::Final if after_work(&self.blocks[..i]) => {
                        div().pt(unit(8.)).child(
                            div()
                                .border_t_1()
                                .border_color(rgb(RULE))
                                .pt(unit(6.))
                                .child(row),
                        )
                    }
                    _ => row,
                }
            }
            Row::Work { start, end, open } => {
                let first = self.blocks[start].seq;
                let last = self.blocks[end - 1].seq;
                let group = &self.blocks[start..end];
                let turn = self
                    .started
                    .filter(|_| self.state == "running" && !self.history.newer);
                let label = Block::activity_label(group, turn);
                div().child(
                    div()
                        .id(("work", start))
                        .flex()
                        .items_center()
                        .gap(unit(8.))
                        .px(unit(6.))
                        .py(unit(2.))
                        .rounded(unit(5.))
                        .text_size(unit(14.))
                        .line_height(unit(22.))
                        .text_color(rgb(DIM))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(FG)))
                        .child(if open { "▾" } else { "▸" })
                        .child(div().min_w_0().truncate().child(label))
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
        let rows =
            |view, expanded| transcript_rows(&blocks, view, &expanded, None).collect::<Vec<_>>();
        let closed = rows(ToolView::Answers, Default::default());
        assert!(matches!(
            closed.as_slice(),
            [
                Row::Block(0),
                Row::Block(1),
                Row::Work {
                    start: 2,
                    end: 8,
                    open: false
                },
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
            transcript_rows(&blocks, ToolView::Answers, &Default::default(), live)
                .collect::<Vec<_>>()
        };
        assert!(matches!(
            rows(latest).as_slice(),
            [Row::Work { .. }, Row::Block(1), Row::Block(4)]
        ));
        let mut stream = super::Stream::default();
        stream.push_str(" ");
        assert!(!stream.visible(false));
        stream.push_str("NO_RE");
        assert!(!stream.visible(true));
        stream.clear();
        stream.push_str("Done");
        assert!(stream.visible(true));
        assert!(matches!(
            rows(None).as_slice(),
            [Row::Work { .. }, Row::Block(4)]
        ));
        blocks.push(Block::new("user", "Next"));
        assert_eq!(super::latest_update(&blocks), None);
    }

    #[test]
    fn divider_skips_notices_but_never_crosses_a_prompt_or_answer() {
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
