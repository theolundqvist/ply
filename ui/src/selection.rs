use super::*;
use std::{cell::RefCell, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

// Pane, message, Markdown section, displayed row and column.
pub type Key = [usize; 5];
type PointInText = (Key, usize);

#[derive(Default)]
pub struct Selection {
    anchor: Option<PointInText>,
    end: Option<PointInText>,
    dragging: bool,
    word_anchor: Option<Range<usize>>,
    parts: RefCell<BTreeMap<Key, (SharedString, Range<usize>)>>,
}
impl Global for Selection {}

impl Selection {
    pub fn clear(cx: &mut App) {
        if cx.global::<Self>().anchor.is_some() {
            cx.set_global(Self::default());
        }
    }
    pub fn finish(cx: &mut App) {
        let s = cx.global_mut::<Self>();
        if std::mem::take(&mut s.dragging) && s.anchor != s.end {
            cx.stop_propagation();
        }
    }
    pub fn copy(cx: &mut App) -> bool {
        let mut text = String::new();
        let mut previous: Option<Key> = None;
        for (&key, (part, range)) in cx.global::<Self>().parts.borrow().iter() {
            if let Some(last) = previous {
                text.push(if last[..4] == key[..4] { '\t' } else { '\n' });
            }
            text.push_str(&part[range.clone()]);
            previous = Some(key);
        }
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }
    pub fn begin_frame(&self) {
        if let (Some((a, _)), Some((b, _))) = (self.anchor, self.end) {
            self.parts
                .borrow_mut()
                .retain(|key, _| (a.min(b)..=a.max(b)).contains(key));
        }
    }
    pub fn retain_messages(&self, pane: usize, mut keep: impl FnMut(i64) -> bool) {
        if self.anchor.is_some_and(|(key, _)| key[0] == pane) {
            self.parts
                .borrow_mut()
                .retain(|key, _| key[1] == usize::MAX || keep(key[1] as i64));
        }
    }
    fn range(&self, key: Key, text: &SharedString) -> Option<Range<usize>> {
        let (a, b) = (self.anchor?, self.end?);
        let ((first, start), (last, end)) = (a.min(b), a.max(b));
        if key < first || key > last {
            return None;
        }
        let start = if key == first { start } else { 0 };
        let end = if key == last { end } else { text.len() };
        if start >= end || text.get(start..end).is_none() {
            self.parts.borrow_mut().remove(&key);
            return None;
        }
        self.parts
            .borrow_mut()
            .insert(key, (text.clone(), start..end));
        Some(start..end)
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

pub fn styled(key: Key, text: SharedString, mut runs: Vec<TextRun>, cx: &App) -> StyledText {
    let family = &cx.global::<chat::Typeface>().0;
    if !family.is_empty() {
        for run in &mut runs {
            if run.font.family.as_ref() == UI {
                run.font.family = family.clone();
            }
        }
    }
    if let Some(range) = cx.global::<Selection>().range(key, &text) {
        shade(&mut runs, range, rgba(0x519bf578).into());
    }
    StyledText::new(text).with_runs(runs)
}

pub fn word_at(text: &str, at: usize) -> Range<usize> {
    text.split_word_bound_indices()
        .find(|(i, s)| at < i + s.len())
        .map_or(text.len()..text.len(), |(i, s)| i..i + s.len())
}

pub fn selectable(key: Key, text: SharedString, layout: TextLayout, body: impl IntoElement) -> Div {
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
            let s = cx.global_mut::<Selection>();
            s.parts.get_mut().clear();
            s.anchor = Some((key, range.start));
            s.end = Some((key, range.end));
            s.dragging = event.click_count <= 2;
            s.word_anchor = (event.click_count == 2).then_some(range);
            w.refresh();
        })
        .on_mouse_move(move |event, w, cx| {
            let s = cx.global::<Selection>();
            if event.pressed_button == Some(MouseButton::Left)
                && s.dragging
                && let Some((origin, start)) = s.anchor
                && origin[0] == key[0]
            {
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
                if s.end != Some((key, end)) || start != anchor {
                    let s = cx.global_mut::<Selection>();
                    s.anchor = Some((origin, anchor));
                    s.end = Some((key, end));
                    w.refresh();
                }
            }
        })
}
