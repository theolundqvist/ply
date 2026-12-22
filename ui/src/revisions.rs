use super::*;
use live::{rows, s};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Edits {
    pub head: Option<i64>,
    pub last_reply: Option<i64>,
    entries: BTreeMap<i64, Edit>,
    pub reflow: std::cell::Cell<Option<Block>>,
}

struct Edit {
    revision: i64,
    folded: bool,
    expanded: bool,
    versions: Option<Vec<SharedString>>,
}

impl Edits {
    pub fn observe(&mut self, event: &Value) {
        let Some(revision) = event["revision"].as_i64().filter(|&n| n > 0) else {
            return;
        };
        let seq = event["seq"].as_i64().unwrap();
        if self
            .entries
            .get(&seq)
            .is_some_and(|e| e.revision >= revision)
        {
            return;
        }
        self.entries.insert(
            seq,
            Edit {
                revision,
                folded: event["folded"] == true,
                expanded: false,
                versions: None,
            },
        );
    }
}

impl Pane {
    pub(super) fn is_folded(&self, seq: i64) -> bool {
        self.history
            .edits
            .entries
            .get(&seq)
            .is_some_and(|e| e.folded && !e.expanded)
    }

    pub(super) fn apply_revisions(&mut self, data: &Value, cx: &mut Context<Preview>) {
        let Some(head) = data["edit_head"][&self.agent].as_i64() else {
            return;
        };
        let edits = &mut self.history.edits;
        if edits.head.is_some_and(|h| h >= head) {
            return;
        }
        edits.head = Some(head);
        let updates = rows(&data["edits"][&self.agent]);
        if updates.is_empty() {
            return;
        }
        let mut anchor = (!self.at_bottom()).then(|| self.anchor()).flatten();
        let now = Instant::now();
        let mut changed = false;
        let mut flash = false;
        for update in updates {
            let seq = update["seq"].as_i64().unwrap();
            let body = s(&update["body"]);
            if self
                .history
                .edits
                .entries
                .get(&seq)
                .is_some_and(|e| e.revision >= update["revision"].as_i64().unwrap())
            {
                continue;
            }
            if self.history.edits.last_reply == Some(seq) {
                self.last_reply = Some(body.to_owned());
            }
            let visible = self.index(seq);
            let previous = if let Some(i) = visible {
                changed = true;
                self.history.bytes =
                    self.history.bytes.saturating_sub(self.blocks[i].bytes) + body.len();
                &mut self.blocks[i]
            } else if let Some(block) = self.history.latest.iter_mut().find(|b| b.seq == seq) {
                block
            } else {
                continue;
            };
            let mut next = Block::new("assistant", body);
            next.seq = seq;
            next.time = previous.time;
            next.reply = previous.reply;
            if visible.is_some() && update["folded"] != true {
                next.flash_changes(previous, now);
                flash = true;
            }
            let previous = std::mem::replace(previous, next);
            if let Some(a) = &mut anchor
                && a.seq == seq
                && a.offset < 0.
            {
                if update["folded"] == true {
                    a.offset = 0.;
                } else {
                    self.history.edits.reflow.set(Some(previous));
                }
            }
            self.history.edits.observe(update);
        }
        if !changed {
            return;
        }
        self.scroll.remeasure();
        if let Some(a) = anchor {
            self.place(a);
        }
        if !flash {
            return;
        }
        cx.spawn(async move |view, cx| {
            while now.elapsed() < Duration::from_millis(1500) {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn revision_row(&self, i: usize, id: usize, cx: &mut Context<Preview>) -> Div {
        let block = &self.blocks[i];
        let seq = block.seq;
        let Some(edit) = self.history.edits.entries.get(&seq) else {
            return block.draw(i, id, self.started, cx);
        };
        let folded = self.is_folded(seq);
        let content = (!folded).then(|| block.draw(i, id, self.started, cx));
        let toggle = |label: &'static str, history: bool| {
            div()
                .id((label, seq as usize))
                .child(label)
                .text_size(unit(13.))
                .line_height(unit(21.))
                .text_color(rgb(DIM))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(FG)))
                .on_click(cx.listener(move |v, _, _, cx| v.toggle_edit(id, seq, history, cx)))
        };
        let mut row = div().flex().flex_col().min_w_0().w_full();
        if edit.folded {
            row = row.child(toggle(
                if folded {
                    "▸ Earlier update"
                } else {
                    "▾ Earlier update"
                },
                false,
            ));
        }
        let Some(content) = content else {
            return row;
        };
        row = row.child(content);
        let Some(versions) = &edit.versions else {
            return row.child(toggle("Show edits", true));
        };
        row.child(toggle("Hide edits", true)).child(
            div()
                .pl(unit(12.))
                .border_l_1()
                .border_color(rgb(RULE))
                .children(versions.iter().cloned().map(|text| {
                    div()
                        .text_color(rgb(DIM))
                        .text_size(unit(14.))
                        .py(unit(4.))
                        .child(text)
                })),
        )
    }
}

#[derive(Default)]
pub(super) struct Measure(std::cell::RefCell<Vec<(SharedString, TextLayout)>>);
impl Global for Measure {}
impl Measure {
    pub fn push(&self, text: &SharedString, layout: &TextLayout) {
        self.0.borrow_mut().push((text.clone(), layout.clone()));
    }
}

impl Pane {
    // Match the top visible line against the unchanged suffix before GPUI lays out the list.
    pub(super) fn anchor_replacement(
        &self,
        id: usize,
        old: &Block,
        inset: Pixels,
        w: &mut Window,
        cx: &mut Context<Preview>,
    ) {
        let Some(i) = self.index(old.seq) else {
            return;
        };
        let mut top = self.scroll.logical_scroll_top();
        if !matches!(self.visible_rows().nth(top.item_ix),Some(transcript::Row::Block(j)) if j==i) {
            return;
        }
        let width = self.transcript_bounds(inset).size.width;
        if width <= px(0.) {
            return;
        }
        let mut measure = |block: &Block| {
            cx.set_global(Measure::default());
            let mut element = block.draw(i, id, None, cx).into_any_element();
            let _ = w.transact(|w| -> Result<(), ()> {
                element.layout_as_root(
                    size(AvailableSpace::Definite(width), AvailableSpace::MinContent),
                    w,
                    cx,
                );
                element.prepaint_at(point(px(0.), px(0.)), w, cx);
                Err(())
            });
            cx.remove_global::<Measure>().0.into_inner()
        };
        let before = measure(old);
        let after = measure(&self.blocks[i]);
        for ((prev, layout), (next, updated)) in before.iter().rev().zip(after.iter().rev()) {
            let bounds = layout.bounds();
            let y = top.offset_in_item;
            if bounds.bottom() <= y {
                break;
            }
            let point = point(bounds.left(), y.max(bounds.top()) + px(1.));
            let offset = layout.index_for_position(point).unwrap_or_else(|i| i);
            let Some(suffix) = prev.get(offset..) else {
                continue;
            };
            if !next.ends_with(suffix) {
                break;
            }
            let (Some(a), Some(b)) = (
                layout.position_for_index(offset),
                updated.position_for_index(next.len() - suffix.len()),
            ) else {
                continue;
            };
            top.offset_in_item = (y + b.y - a.y).max(px(0.));
            if bounds.top() <= y {
                break;
            }
            top.offset_in_item = y;
        }
        self.scroll.scroll_to(top);
    }
}

impl Preview {
    fn toggle_edit(&mut self, id: usize, seq: i64, history: bool, cx: &mut Context<Self>) {
        let Some(pane) = self.chat_pane(id) else {
            return;
        };
        let Some(edit) = pane.history.edits.entries.get_mut(&seq) else {
            return;
        };
        if !history {
            edit.expanded = !edit.expanded;
        } else if edit.versions.take().is_none() {
            let agent = pane.agent.clone();
            let revision = edit.revision;
            let host = pane.target;
            cx.spawn(async move |view, cx| {
                let result = remote::metadata(
                    host,
                    json!({"op":"revision-history","agent":agent,"seq":seq}),
                )
                .await;
                let _ = view.update(cx, |v, cx| {
                    let Some(pane) = v.chat_pane(id).filter(|p| p.agent == agent) else {
                        return;
                    };
                    let Some(edit) = pane
                        .history
                        .edits
                        .entries
                        .get_mut(&seq)
                        .filter(|e| e.revision == revision)
                    else {
                        return;
                    };
                    match result {
                        Ok(data) => {
                            edit.versions = Some(
                                rows(&data["versions"])
                                    .iter()
                                    .enumerate()
                                    .map(|(i, e)| {
                                        let label = if i == 0 {
                                            "Original".to_string()
                                        } else {
                                            format!("Version {}", i + 1)
                                        };
                                        let state = if e["folded"] == true {
                                            " · folded"
                                        } else {
                                            ""
                                        };
                                        format!("{label}{state}\n{}", s(&e["body"])).into()
                                    })
                                    .collect(),
                            );
                            pane.scroll.remeasure();
                        }
                        Err(e) => v.error = Some(e.into()),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        pane.scroll.remeasure();
        cx.notify();
    }
}
