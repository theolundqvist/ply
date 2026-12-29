use super::*;
use std::{cell::RefCell, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

// Pane, message, Markdown section, displayed row and column.
pub type Key = [usize; 5];
type PointInText = (Key, usize);

// Pane and message IDs are local to each Preview. List rows are rendered lazily,
// so bind both the rendered text and its mouse handlers to the owning entity.
#[derive(Default)]
pub struct Selection {
    spans: BTreeMap<EntityId, Span>,
    dragging: Option<EntityId>,
}
impl Global for Selection {}

struct Span {
    anchor: PointInText,
    end: PointInText,
    word_anchor: Option<Range<usize>>,
    parts: RefCell<BTreeMap<Key, (SharedString, Range<usize>)>>,
}

impl Selection {
    pub fn clear(cx: &mut Context<Preview>) {
        let owner = cx.entity_id();
        let selection = cx.global_mut::<Self>();
        selection.spans.remove(&owner);
        if selection.dragging == Some(owner) {
            selection.dragging = None;
        }
    }
    pub fn finish(cx: &mut App) {
        // A drag may end over the other half of the split window.
        let selection = cx.global_mut::<Self>();
        if let Some(owner) = selection.dragging.take()
            && let Some(span) = selection.spans.get(&owner)
            && span.anchor != span.end
        {
            cx.stop_propagation();
        }
    }
    pub fn copy(cx: &mut Context<Preview>) -> bool {
        let Some(span) = cx.global::<Self>().spans.get(&cx.entity_id()) else {
            return false;
        };
        let text = span.text();
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }
    pub fn begin_frame(cx: &Context<Preview>) {
        if let Some(span) = cx.global::<Self>().spans.get(&cx.entity_id()) {
            let (a, b) = (span.anchor.0, span.end.0);
            span.parts
                .borrow_mut()
                .retain(|key, _| (a.min(b)..=a.max(b)).contains(key));
        }
    }
    pub fn retain_messages(&self, owner: EntityId, pane: usize, mut keep: impl FnMut(i64) -> bool) {
        if let Some(span) = self.spans.get(&owner)
            && span.anchor.0[0] == pane
        {
            span.parts
                .borrow_mut()
                .retain(|key, _| key[1] == usize::MAX || keep(key[1] as i64));
        }
    }
    fn range(
        &self,
        owner: EntityId,
        key: Key,
        text: &SharedString,
        sources: &[(Range<usize>, SharedString)],
    ) -> Option<Range<usize>> {
        let span = self.spans.get(&owner)?;
        let (a, b) = (span.anchor, span.end);
        let ((first, start), (last, end)) = (a.min(b), a.max(b));
        if key < first || key > last {
            return None;
        }
        let mut start = if key == first { start } else { 0 };
        let mut end = if key == last { end } else { text.len() };
        if start >= end || text.get(start..end).is_none() {
            span.parts.borrow_mut().remove(&key);
            return None;
        }
        // Formulas are selected whole and copied as their source.
        for (drawn, _) in sources {
            if drawn.start < end && drawn.end > start {
                start = start.min(drawn.start);
                end = end.max(drawn.end);
            }
        }
        let part = if sources.is_empty() {
            (text.clone(), start..end)
        } else {
            let copied = chat::math::expand(text, start..end, sources);
            let all = 0..copied.len();
            (copied.into(), all)
        };
        span.parts.borrow_mut().insert(key, part);
        Some(start..end)
    }
}

impl Span {
    fn text(&self) -> String {
        let mut text = String::new();
        let mut previous: Option<Key> = None;
        for (&key, (part, range)) in self.parts.borrow().iter() {
            if let Some(last) = previous {
                text.push(if last[..4] == key[..4] { '\t' } else { '\n' });
            }
            text.push_str(&part[range.clone()]);
            previous = Some(key);
        }
        text
    }
}

pub(super) fn shade(runs: &mut Vec<TextRun>, range: Range<usize>, color: Hsla) {
    let mut offset = 0;
    let mut i = 0;
    while i < runs.len() && offset < range.end {
        let edge = if offset < range.start {
            range.start
        } else {
            range.end
        };
        let n = runs[i].len;
        if offset + n > edge {
            let mut tail = runs[i].clone();
            runs[i].len = edge - offset;
            tail.len -= runs[i].len;
            runs.insert(i + 1, tail);
        }
        if offset >= range.start {
            runs[i].background_color = Some(color);
        }
        offset += runs[i].len;
        i += 1;
    }
}

pub fn styled(
    key: Key,
    text: SharedString,
    mut runs: Vec<TextRun>,
    sources: &[(Range<usize>, SharedString)],
    cx: &Context<Preview>,
) -> StyledText {
    let family = &cx.global::<chat::Typeface>().0;
    if !family.is_empty() {
        for run in &mut runs {
            if run.font.family.as_ref() == UI {
                run.font.family = family.clone();
            }
        }
    }
    if let Some(range) = cx
        .global::<Selection>()
        .range(cx.entity_id(), key, &text, sources)
    {
        shade(&mut runs, range, rgba(0x519bf578).into());
    }
    StyledText::new(text).with_runs(runs)
}

pub fn word_at(text: &str, at: usize) -> Range<usize> {
    text.split_word_bound_indices()
        .find(|(i, s)| at < i + s.len())
        .map_or(text.len()..text.len(), |(i, s)| i..i + s.len())
}

pub fn selectable(
    key: Key,
    text: SharedString,
    layout: TextLayout,
    body: impl IntoElement,
    cx: &Context<Preview>,
) -> Div {
    let owner = cx.entity_id();
    let drag = layout.clone();
    let drag_text = text.clone();
    div()
        .min_w_0()
        .cursor(CursorStyle::IBeam)
        .child(body)
        .on_mouse_down(MouseButton::Left, move |event, w, cx| {
            let at = layout
                .index_for_position(event.position)
                .unwrap_or_else(|i| i)
                .min(text.len());
            let range = match event.click_count {
                1 => at..at,
                2 => word_at(&text, at),
                _ => 0..text.len(),
            };
            let selection = cx.global_mut::<Selection>();
            selection.dragging = (event.click_count <= 2).then_some(owner);
            selection.spans.insert(
                owner,
                Span {
                    anchor: (key, range.start),
                    end: (key, range.end),
                    word_anchor: (event.click_count == 2).then_some(range),
                    parts: RefCell::default(),
                },
            );
            w.refresh();
        })
        .on_mouse_move(move |event, w, cx| {
            if event.pressed_button == Some(MouseButton::Left)
                && cx.global::<Selection>().dragging == Some(owner)
                && let Some(s) = cx.global_mut::<Selection>().spans.get_mut(&owner)
                && s.anchor.0[0] == key[0]
            {
                let (origin, start) = s.anchor;
                let at = drag
                    .index_for_position(event.position)
                    .unwrap_or_else(|i| i);
                let (anchor, end) = if let Some(word) = &s.word_anchor {
                    let target = word_at(&drag_text, at);
                    if (key, at) < (origin, word.start) {
                        (word.end, target.start)
                    } else {
                        (word.start, target.end)
                    }
                } else {
                    (start, at)
                };
                if s.end != (key, end) || start != anchor {
                    s.anchor = (origin, anchor);
                    s.end = (key, end);
                    w.refresh();
                }
            }
        })
}

#[cfg(test)]
mod tests {
    use super::{EntityId, RefCell, Selection, Span};

    #[test]
    fn matching_pane_and_message_ids_do_not_share_selection_or_pruning() {
        let (cloud, mac) = (EntityId::from(1), EntityId::from(2));
        let key = [7, 42, 0, 0, 0];
        let span = || Span {
            anchor: (key, 0),
            end: (key, 3),
            word_anchor: None,
            parts: RefCell::default(),
        };
        let mut selections = Selection::default();
        selections.spans.insert(cloud, span());
        assert_eq!(selections.range(cloud, key, &"one".into(), &[]), Some(0..3));
        assert_eq!(selections.range(mac, key, &"two".into(), &[]), None);
        selections.spans.insert(mac, span());
        assert_eq!(selections.range(mac, key, &"two".into(), &[]), Some(0..3));
        assert_eq!(selections.spans[&cloud].text(), "one");
        assert_eq!(selections.spans[&mac].text(), "two");
        selections.retain_messages(mac, 7, |_| false);
        assert_eq!(selections.spans[&mac].text(), "");
        assert_eq!(selections.spans[&cloud].text(), "one");
    }
}
