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

    fn block(&self) -> Option<&Block> {
        (!self.text.is_empty()).then(|| {
            self.parsed
                .get_or_init(|| Block::new("assistant", &self.text))
        })
    }
}

pub(super) enum Row {
    Block(usize),
    Work {
        start: usize,
        end: usize,
        tools: usize,
        open: bool,
    },
}

impl Pane {
    pub(super) fn at_bottom(&self) -> bool {
        self.following && self.page.is_none() && !self.history.newer
    }

    pub(super) fn visible_rows(&self) -> impl Iterator<Item = Row> + '_ {
        let mut end = 0;
        let mut hidden = false;
        self.blocks.iter().enumerate().flat_map(move |(i, block)| {
            let mut header = None;
            if block.work && i >= end {
                end = i;
                let mut tools = 0;
                let mut running = false;
                while let Some(b) = self.blocks.get(end).filter(|b| b.work || b.is_media()) {
                    tools += usize::from(b.is_tool());
                    running |= b.running_since(self.started);
                    end += 1;
                }
                let active = !self.history.newer
                    && self.state == "running"
                    && (running || end == self.blocks.len() && self.stream.working);
                let group = block.seq..=self.blocks[end - 1].seq;
                hidden = !active && self.expanded.range(group).next().is_none();
                if !active {
                    header = Some(Row::Work {
                        start: i,
                        end,
                        tools,
                        open: !hidden,
                    });
                }
            }
            header
                .into_iter()
                .chain((!hidden || !block.work).then_some(Row::Block(i)))
        })
    }

    pub(super) fn top_block(&self) -> usize {
        match self.visible_rows().nth(self.scroll.top_item()) {
            Some(Row::Block(i) | Row::Work { start: i, .. }) => i,
            None => self.blocks.len(),
        }
    }

    pub(super) fn inspect(&mut self, index: usize) {
        self.expanded.insert(self.blocks[index].seq);
        self.blocks[index].expand();
    }

    pub(super) fn reveal(&mut self, index: usize) -> usize {
        if self.blocks[index].work {
            self.inspect(index);
        }
        self.visible_rows()
            .position(|row| matches!(row, Row::Block(i) if i == index))
            .unwrap()
    }

    fn progress(&self) -> Option<String> {
        if self.state != "running" {
            return if self.pending.is_some() {
                Some("Sending…".into())
            } else {
                (self.activity == "Queued").then(|| "Queued".into())
            };
        }
        let label = match self.activity.as_str() {
            "Running tool" | "Background tool" => {
                if self
                    .blocks
                    .iter()
                    .rev()
                    .any(|b| b.running_since(self.started))
                {
                    return None;
                }
                "Thinking"
            }
            "" | "Queued" | "Thinking" => "Thinking",
            other => other,
        };
        let Some(start) = self.started else {
            return Some(format!("{label}…"));
        };
        let now = std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_millis() as u64;
        let seconds = now.saturating_sub(start) / 1000;
        Some(format!("{label}…  {}:{:02}", seconds / 60, seconds % 60))
    }

    pub(super) fn transcript<'a>(
        &'a self,
        id: usize,
        cx: &'a mut Context<Preview>,
    ) -> impl Iterator<Item = Div> + 'a {
        let progress = (!self.history.newer).then(|| self.progress()).flatten();
        let stream = (!self.history.newer)
            .then(|| self.stream.block())
            .flatten()
            .map(|b| b.draw(self.blocks.len(), id, None, cx));
        self.visible_rows()
            .map(move |row| match row {
                Row::Block(i) => self.blocks[i]
                    .draw(i, id, self.started, cx)
                    .when(self.page == Some(self.blocks[i].seq), |d| {
                        d.bg(rgb(0x303030))
                    }),
                Row::Work {
                    start,
                    end,
                    tools,
                    open,
                } => {
                    let first = self.blocks[start].seq;
                    let last = self.blocks[end - 1].seq;
                    let label = match tools {
                        0 => "Work".into(),
                        1 => "1 tool call".into(),
                        n => format!("{n} tool calls"),
                    };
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
                            .hover(|d| d.bg(rgb(0x2b2b2b)).text_color(rgb(FG)))
                            .child(if open { "▾" } else { "▸" })
                            .child(label)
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
            })
            .chain(stream)
            .chain(progress.map(|status| {
                div()
                    .px(unit(6.))
                    .py(unit(2.))
                    .text_size(unit(14.))
                    .line_height(unit(22.))
                    .text_color(rgb(DIM))
                    .child(status)
            }))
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
                    p.scroll.scroll_to_bottom();
                    continue;
                }
                let mut offset = p.scroll.offset();
                let bottom = -p.scroll.max_offset().y;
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
                p.scroll.set_offset(offset);
                moved = true;
            }
            if moved {
                cx.notify();
            }
        });
    }
}
