// Adapted from Zed Industries GPUI 0.3.0 examples/input.rs (Apache-2.0, see LICENSE-GPUI).
use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollEvent, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, relative, rgb, rgba, size,
};
use unicode_segmentation::*;

use super::{attachments::Attachment, unit};

const MAX_ROWS: usize = 10;
pub(super) const FIELD_INSET: f32 = 14.;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        Up,
        Down,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
    ]
);

pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, None),
        KeyBinding::new("delete", Delete, None),
        KeyBinding::new("left", Left, None),
        KeyBinding::new("right", Right, None),
        KeyBinding::new("shift-left", SelectLeft, None),
        KeyBinding::new("shift-right", SelectRight, None),
        KeyBinding::new("up", Up, Some("Composer")),
        KeyBinding::new("down", Down, Some("Composer")),
        KeyBinding::new("shift-up", SelectUp, Some("Composer")),
        KeyBinding::new("shift-down", SelectDown, Some("Composer")),
        KeyBinding::new("home", Home, None),
        KeyBinding::new("end", End, None),
        KeyBinding::new("shift-home", SelectHome, None),
        KeyBinding::new("shift-end", SelectEnd, None),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, None),
    ]);
    let [select, paste, copy, cut] = if cfg!(target_os = "macos") {
        ["cmd-a", "cmd-v", "cmd-c", "cmd-x"]
    } else {
        ["ctrl-a", "ctrl-v", "ctrl-c", "ctrl-x"]
    };
    cx.bind_keys([
        KeyBinding::new(select, SelectAll, None),
        KeyBinding::new(paste, Paste, None),
        KeyBinding::new(copy, Copy, None),
        KeyBinding::new(cut, Cut, None),
    ]);
}

type Revision = (SharedString, Range<usize>, bool);
#[derive(Default)]
struct Edits {
    undo: std::collections::VecDeque<Revision>,
    redo: Vec<Revision>,
    typing: Option<(usize, std::time::Instant)>,
}

impl Edits {
    fn record(&mut self, current: Revision, range: &Range<usize>, text: &str) {
        let typed = range.is_empty() && text.chars().count() == 1 && text != "\n";
        let continuation = typed
            && self
                .typing
                .is_some_and(|(at, time)| at == range.start && time.elapsed().as_millis() < 750);
        if !continuation {
            self.undo.push_back(current);
            while self.undo.len() > 1
                && (self.undo.len() > 100
                    || self.undo.iter().map(|r| r.0.len()).sum::<usize>() > 8 * 1024 * 1024)
            {
                self.undo.pop_front();
            }
        }
        self.typing = typed.then(|| (range.start + text.len(), std::time::Instant::now()));
        self.redo.clear();
    }

    fn step(&mut self, current: Revision, redo: bool) -> Option<Revision> {
        self.typing = None;
        if redo {
            let next = self.redo.pop()?;
            self.undo.push_back(current);
            Some(next)
        } else {
            let next = self.undo.pop_back()?;
            self.redo.push(current);
            Some(next)
        }
    }
}

#[test]
fn editor_undo_groups_typing_and_restores_selection() {
    let mut edits = Edits::default();
    let revision = |s: &'static str| (SharedString::from(s), s.len()..s.len(), false);
    edits.record(revision(""), &(0..0), "a");
    edits.record(revision("a"), &(1..1), "é");
    assert_eq!(edits.step(revision("aé"), false), Some(revision("")));
    assert_eq!(edits.step(revision(""), true), Some(revision("aé")));
    let selected = (SharedString::from("aé"), 0..3, true);
    edits.record(selected.clone(), &(0..3), "replacement");
    assert_eq!(
        edits.step(revision("replacement"), false),
        Some(selected.clone())
    );
    edits.record(selected, &(0..3), "other");
    assert!(edits.step(revision("other"), true).is_none());
}

pub struct TextInput {
    edits: Option<Box<Edits>>,
    focus_handle: FocusHandle,
    content: SharedString,
    pub files: Vec<Attachment>,
    multiline: bool,
    // Drawn as asterisks unless revealed. Never leaves through the clipboard.
    secret: bool,
    revealed: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    upstream: bool,
    goal_x: Option<Pixels>,
    last_layout: Option<Layout>,
    offset: Point<Pixels>,
    reveal_cursor: bool,
    is_selecting: bool,
    word_anchor: Option<Range<usize>>,
}

impl TextInput {
    pub fn composing(&self) -> bool {
        self.marked_range.is_some()
    }
    pub fn new(content: SharedString, cx: &mut Context<Self>) -> Self {
        let content = if content.contains(['\n', '\r']) {
            content.replace(['\n', '\r'], " ").into()
        } else {
            content
        };
        Self {
            edits: None,
            focus_handle: cx.focus_handle(),
            selected_range: 0..content.len(),
            content,
            files: Vec::new(),
            multiline: false,
            secret: false,
            revealed: false,
            selection_reversed: false,
            marked_range: None,
            upstream: false,
            goal_x: None,
            last_layout: None,
            offset: Point::default(),
            reveal_cursor: true,
            is_selecting: false,
            word_anchor: None,
        }
    }

    pub fn secret(cx: &mut Context<Self>) -> Self {
        Self {
            secret: true,
            ..Self::new(SharedString::default(), cx)
        }
    }

    pub fn reveal(&mut self, revealed: bool, cx: &mut Context<Self>) {
        self.revealed = revealed;
        self.reset_layout();
        cx.notify();
    }

    // One byte for every byte, so offsets in the drawn text and the value agree.
    fn display(&self) -> SharedString {
        if !self.secret {
            self.content.clone()
        } else if self.revealed {
            self.content.replace(['\n', '\r'], " ").into()
        } else {
            "*".repeat(self.content.len()).into()
        }
    }

    pub fn composer(cx: &mut Context<Self>) -> Self {
        Self {
            multiline: true,
            ..Self::new(SharedString::default(), cx)
        }
    }

    pub fn editor(content: SharedString, cx: &mut Context<Self>) -> Self {
        Self {
            content,
            edits: Some(Default::default()),
            ..Self::composer(cx)
        }
    }

    pub fn snapshot(&self) -> SharedString {
        self.content.clone()
    }

    pub fn undo_edit(&mut self, redo: bool, w: &Window, cx: &mut Context<Self>) {
        let Some(history) = &mut self.edits else {
            return;
        };
        let current = (
            self.content.clone(),
            self.selected_range.clone(),
            self.selection_reversed,
        );
        let Some(next) = history.step(current, redo) else {
            return;
        };
        (self.content, self.selected_range, self.selection_reversed) = next;
        self.text_changed(w, cx);
    }

    pub fn value(&self) -> &str {
        &self.content
    }

    pub fn selection(&self) -> (Range<usize>, bool) {
        (self.selected_range.clone(), self.selection_reversed)
    }

    pub fn restore(
        &mut self,
        text: String,
        selection: Range<usize>,
        reversed: bool,
        mut files: Vec<Attachment>,
        cx: &mut Context<Self>,
    ) {
        for file in &mut files {
            file.prepare(cx);
        }
        self.content = text.into();
        self.selected_range = selection;
        self.selection_reversed = reversed;
        self.files = files;
        self.number_files();
        self.marked_range = None;
        self.offset = Point::default();
        self.is_selecting = false;
        self.reset_layout();
        cx.notify();
    }

    pub fn complete(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.content.get(range.clone()).is_some() && !self.composing() {
            self.replace(range, text);
            self.text_changed(window, cx);
        }
    }

    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace(self.selected_range.clone(), text);
        self.text_changed(window, cx);
    }

    pub fn remove(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let shift = |i: usize| i - i.min(range.end).saturating_sub(range.start);
        let selection = shift(self.selected_range.start)..shift(self.selected_range.end);
        let reversed = self.selection_reversed;
        self.replace_with_selection(range, "", selection);
        self.selection_reversed = reversed && !self.selected_range.is_empty();
        self.text_changed(window, cx);
    }

    pub fn attach(
        &mut self,
        mut files: Vec<Attachment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        let range = self.selected_range.clone();
        let index = self.files.partition_point(|f| f.span.end <= range.start);
        let mut text = String::with_capacity(files.len() * 10);
        if self.content[..range.start].ends_with(|c: char| !c.is_whitespace()) {
            text.push(' ');
        }
        for (i, file) in files.iter_mut().enumerate() {
            file.prepare(cx);
            let start = range.start + text.len();
            text.push_str(&file.marker(index + i));
            file.span = start..range.start + text.len();
            text.push(' ');
        }
        self.replace(range, &text);
        self.files.splice(index..index, files);
        self.number_files();
        self.text_changed(window, cx);
    }

    fn number_files(&mut self) {
        let mut changed = None;
        let mut shift = 0isize;
        for (i, file) in self.files.iter_mut().enumerate() {
            let marker = file.marker(i);
            let old = file.span.clone();
            let start = old.start.checked_add_signed(shift).unwrap();
            file.span = start..start + marker.len();
            if self.content[old.clone()] == marker {
                continue;
            }
            let content = changed.get_or_insert_with(|| self.content.to_string());
            let end = start + old.len();
            content.replace_range(start..end, &marker);
            let delta = marker.len() as isize - old.len() as isize;
            shift += delta;
            for index in [&mut self.selected_range.start, &mut self.selected_range.end] {
                if *index >= end {
                    *index = index.checked_add_signed(delta).unwrap();
                } else if *index > start {
                    *index = file.span.end;
                }
            }
        }
        if let Some(text) = changed {
            self.content = text.into();
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        let end = range.start + text.len();
        self.replace_with_selection(range, text, end..end);
    }

    fn replace_with_selection(&mut self, range: Range<usize>, text: &str, selection: Range<usize>) {
        let old_count = self.files.len();
        if !range.is_empty() || !text.is_empty() {
            if let Some(history) = &mut self.edits
                && self.marked_range.is_none()
            {
                history.record(
                    (
                        self.content.clone(),
                        self.selected_range.clone(),
                        self.selection_reversed,
                    ),
                    &range,
                    text,
                );
            }
            self.files.retain_mut(|file| {
                if file.span.end <= range.start {
                    return true;
                }
                if file.span.start < range.end {
                    return false;
                }
                let shift = |i| i - range.len() + text.len();
                file.span = shift(file.span.start)..shift(file.span.end);
                true
            });
            let mut content = String::with_capacity(self.content.len() - range.len() + text.len());
            content.push_str(&self.content[..range.start]);
            if !self.multiline && !self.secret && text.contains(['\n', '\r']) {
                content.push_str(&text.replace(['\n', '\r'], " "));
            } else {
                content.push_str(text);
            }
            content.push_str(&self.content[range.end..]);
            self.content = content.into();
        }
        self.selected_range = selection;
        self.selection_reversed = false;
        self.marked_range = None;
        if old_count != self.files.len() {
            self.number_files();
        }
    }

    fn reset_layout(&mut self) {
        self.last_layout = None;
        self.goal_x = None;
        self.upstream = false;
        self.reveal_cursor = true;
    }

    fn text_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.reset_layout();
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn line_edge(&mut self, end: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let offset = if let Some(layout) = &self.last_layout {
            let row = &layout.rows[layout.row_for(cursor, self.upstream)];
            if end { row.range.end } else { row.range.start }
        } else if end {
            self.content[cursor..]
                .find('\n')
                .map_or(self.content.len(), |n| cursor + n)
        } else {
            self.content[..cursor].rfind('\n').map_or(0, |n| n + 1)
        };
        self.set_caret(offset, end, extend, window, cx);
    }

    pub fn modified_key(
        &mut self,
        stroke: &gpui::Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composing() {
            return false;
        }
        let m = stroke.modifiers;
        let key = stroke.key.as_str();
        let forward = matches!(key, "right" | "down" | "delete");
        let delete = matches!(key, "backspace" | "delete");
        let cursor = self.cursor_offset();
        if !delete || self.selected_range.is_empty() {
            if matches!(key, "up" | "down") {
                let at = if m.platform {
                    if forward { self.content.len() } else { 0 }
                } else if forward {
                    self.content[cursor..]
                        .find('\n')
                        .map_or(self.content.len(), |i| cursor + i + 1)
                } else {
                    self.content[..cursor]
                        .strip_suffix('\n')
                        .unwrap_or(&self.content[..cursor])
                        .rfind('\n')
                        .map_or(0, |i| i + 1)
                };
                self.set_caret(at, false, m.shift, w, cx);
            } else if m.platform {
                self.line_edge(forward, delete || m.shift, w, cx);
            } else {
                let at = if forward {
                    self.content[cursor..]
                        .unicode_word_indices()
                        .next()
                        .map_or(self.content.len(), |(i, word)| cursor + i + word.len())
                } else {
                    self.content[..cursor]
                        .unicode_word_indices()
                        .next_back()
                        .map_or(0, |(i, _)| i)
                };
                self.set_caret(at, false, delete || m.shift, w, cx);
            }
        }
        if delete && !self.selected_range.is_empty() {
            self.replace_text_in_range(None, "", w, cx);
        }
        true
    }

    fn vertical(&mut self, down: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(layout) = &self.last_layout else {
            return;
        };
        let cursor = self.cursor_offset();
        let row = layout.row_for(cursor, self.upstream);
        let x = self.goal_x.unwrap_or_else(|| layout.x_for(row, cursor));
        let (offset, upstream) = if down && row + 1 == layout.rows.len() {
            (self.content.len(), false)
        } else if !down && row == 0 {
            (0, false)
        } else {
            layout.hit_row(if down { row + 1 } else { row - 1 }, x)
        };
        self.set_caret(offset, upstream, extend, window, cx);
        self.goal_x = Some(x);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self
                .files
                .iter()
                .find(|f| f.span.end == self.cursor_offset())
                .map_or_else(
                    || self.previous_boundary(self.cursor_offset()),
                    |f| f.span.start,
                );
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self
                .files
                .iter()
                .find(|f| f.span.start == self.cursor_offset())
                .map_or_else(|| self.next_boundary(self.cursor_offset()), |f| f.span.end);
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        self.word_anchor = None;
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();

        if let Some(layout) = &self.last_layout {
            let (index, upstream) = layout.hit(event.position);
            if event.click_count == 2 && !event.modifiers.shift {
                let word = self.word_at(index);
                self.word_anchor = Some(word.clone());
                self.selected_range = word.start..word.start;
                self.selection_reversed = false;
                self.select_to(word.end, window, cx);
            } else {
                self.set_caret(index, upstream, event.modifiers.shift, window, cx);
            }
        }
    }

    fn word_at(&self, index: usize) -> Range<usize> {
        if self.secret {
            return 0..self.content.len();
        }
        self.files
            .iter()
            .find(|f| f.span.contains(&index))
            .map_or_else(
                || super::selection::word_at(&self.content, index),
                |f| f.span.clone(),
            )
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting
            && let Some(layout) = &self.last_layout
        {
            let (index, upstream) = layout.hit(event.position);
            if let Some(anchor) = &self.word_anchor {
                let target = self.word_at(index);
                self.selected_range = anchor.clone();
                self.selection_reversed = index < anchor.start;
                self.select_to(
                    if self.selection_reversed {
                        target.start
                    } else {
                        target.end
                    },
                    window,
                    cx,
                );
            } else {
                self.set_caret(index, upstream, true, window, cx);
            }
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = &self.last_layout else {
            return;
        };
        let delta = event.delta.pixel_delta(layout.line_height).y;
        let y = (self.offset.y - delta).clamp(px(0.), layout.max_scroll());
        if y != self.offset.y {
            self.offset.y = y;
            self.reveal_cursor = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_text(window, cx);
    }
    pub fn paste_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            if text.contains('\r') {
                self.replace_text_in_range(
                    None,
                    &text.replace("\r\n", "\n").replace('\r', "\n"),
                    window,
                    cx,
                );
            } else {
                self.replace_text_in_range(None, &text, window, cx);
            }
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.secret && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.secret && !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.set_caret(offset, false, false, window, cx);
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.set_caret(offset, false, true, window, cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn set_caret(
        &mut self,
        offset: usize,
        upstream: bool,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // A click can land inside a character drawn as several asterisks.
        let offset = self.content.floor_char_boundary(offset);
        let offset = self
            .files
            .iter()
            .find(|f| f.span.start < offset && offset < f.span.end)
            .map_or(offset, |f| {
                if offset > self.cursor_offset() {
                    f.span.end
                } else {
                    f.span.start
                }
            });
        let anchor = if !extend {
            offset
        } else if self.selection_reversed {
            self.selected_range.end
        } else {
            self.selected_range.start
        };
        self.selected_range = anchor.min(offset)..anchor.max(offset);
        self.selection_reversed = offset < anchor;
        self.upstream = upstream;
        self.goal_x = None;
        self.reveal_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.secret {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_from_utf16(&range_utf16);
        self.selected_range = range.start..range.start;
        self.selection_reversed = false;
        self.select_to(range.end, window, cx);
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.replace(range, new_text);
        self.text_changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let start = range.start;
        self.replace(range, new_text);
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        }
        if let Some(selected) = new_selected_range_utf16 {
            let base = self.offset_to_utf16(start);
            let len = new_text.encode_utf16().count();
            self.selected_range = self
                .range_from_utf16(&(base + selected.start.min(len)..base + selected.end.min(len)));
        }
        self.text_changed(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        self.last_layout
            .as_ref()?
            .rects(range, self.upstream)
            .next()
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let Some(layout) = &self.last_layout else {
            return Vec::new();
        };
        layout
            .rects(self.range_from_utf16(&range_utf16), self.upstream)
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.last_layout.as_ref()?;
        layout
            .bounds
            .contains(&point)
            .then(|| self.offset_to_utf16(layout.hit(point).0))
    }
}

// One row per visual line. Soft wraps share a byte offset; upstream keeps an
// end-of-row click on that row instead of moving it to the next row's start.
struct Row {
    line: usize,
    base: usize,
    range: Range<usize>,
    left: Pixels,
    width: Pixels,
}

struct Layout {
    lines: Vec<WrappedLine>,
    rows: Vec<Row>,
    line_height: Pixels,
    bounds: Bounds<Pixels>,
    origin: Point<Pixels>,
}

impl Layout {
    fn new(lines: Vec<WrappedLine>, line_height: Pixels, bounds: Bounds<Pixels>) -> Self {
        let mut rows = Vec::with_capacity(lines.len());
        let mut base = 0;
        for (i, line) in lines.iter().enumerate() {
            let mut start = base;
            let mut left = px(0.);
            let breaks = line.wrap_boundaries().iter().map(|b| {
                let glyph = &line.runs()[b.run_ix].glyphs[b.glyph_ix];
                (base + glyph.index, glyph.position.x)
            });
            for (end, right) in breaks.chain([(base + line.len(), line.unwrapped_layout.width)]) {
                rows.push(Row {
                    line: i,
                    base,
                    range: start..end,
                    left,
                    width: right - left,
                });
                start = end;
                left = right;
            }
            base += line.len() + 1;
        }
        Self {
            lines,
            rows,
            line_height,
            bounds,
            origin: bounds.origin,
        }
    }

    fn max_scroll(&self) -> Pixels {
        (self.line_height * self.rows.len() - self.bounds.size.height).max(px(0.))
    }

    fn row_for(&self, offset: usize, upstream: bool) -> usize {
        let i = self.rows.partition_point(|r| r.range.start <= offset) - 1;
        if upstream && i > 0 && self.rows[i - 1].range.end == offset {
            i - 1
        } else {
            i
        }
    }

    fn x_for(&self, index: usize, offset: usize) -> Pixels {
        let row = &self.rows[index];
        if offset <= row.range.start {
            px(0.)
        } else if offset >= row.range.end {
            row.width
        } else {
            self.lines[row.line]
                .unwrapped_layout
                .x_for_index(offset - row.base)
                - row.left
        }
    }

    fn hit_row(&self, index: usize, x: Pixels) -> (usize, bool) {
        let row = &self.rows[index];
        let line = &self.lines[row.line].unwrapped_layout;
        let byte = row.base + line.closest_index_for_x(row.left + x);
        let byte = byte.clamp(row.range.start, row.range.end);
        (byte, byte == row.range.end)
    }

    fn hit(&self, position: Point<Pixels>) -> (usize, bool) {
        let local = position - self.origin;
        let row = (local.y / self.line_height) as usize;
        self.hit_row(row.min(self.rows.len() - 1), local.x)
    }

    fn rects(&self, range: Range<usize>, upstream: bool) -> impl Iterator<Item = Bounds<Pixels>> {
        let first = self.row_for(range.start, range.is_empty() && upstream);
        let last = if range.is_empty() {
            first
        } else {
            self.row_for(range.end - 1, false)
        };
        (first..=last).map(move |i| {
            let row = &self.rows[i];
            let left = self.x_for(i, range.start);
            let mut right = self.x_for(i, range.end);
            if range.end > row.range.end && row.range.end == row.base + self.lines[row.line].len() {
                right += self.line_height / 3.;
            }
            Bounds::new(
                self.origin + point(left, self.line_height * i),
                size(right - left, self.line_height),
            )
        })
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

impl TextInput {
    fn runs(&self, window: &Window) -> Vec<TextRun> {
        let run = window.text_style().to_run(self.content.len());
        let Some(mark) = &self.marked_range else {
            if self.files.is_empty() {
                return vec![run];
            }
            let mut runs = Vec::with_capacity(self.files.len() * 2 + 1);
            let mut start = 0;
            for file in &self.files {
                if start < file.span.start {
                    runs.push(TextRun {
                        len: file.span.start - start,
                        ..run.clone()
                    });
                }
                let mut marker = run.clone();
                marker.len = file.span.len();
                marker.font.weight = gpui::FontWeight::BOLD;
                marker.color = rgb(0xf5b66d).into();
                runs.push(marker);
                start = file.span.end;
            }
            if start < self.content.len() {
                runs.push(TextRun {
                    len: self.content.len() - start,
                    ..run
                });
            }
            return runs;
        };
        vec![
            TextRun {
                len: mark.start,
                ..run.clone()
            },
            TextRun {
                len: mark.len(),
                underline: Some(UnderlineStyle {
                    color: Some(run.color),
                    thickness: unit(1.).to_pixels(window.rem_size()),
                    wavy: false,
                }),
                ..run.clone()
            },
            TextRun {
                len: self.content.len() - mark.end,
                ..run
            },
        ]
    }
}

impl Element for TextElement {
    type RequestLayoutState = Rc<RefCell<Vec<WrappedLine>>>;
    type PrepaintState = Option<Layout>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let cache = Rc::new(RefCell::new(Vec::<WrappedLine>::new()));
        let input = self.input.read(cx);
        let height = window.line_height();
        if input.edits.is_some() {
            style.size.height = relative(1.).into();
            return (window.request_layout(style, [], cx), cache);
        }
        if !input.multiline {
            style.size.height = height.into();
            return (window.request_layout(style, [], cx), cache);
        }
        let content = input.content.clone();
        let runs = input.runs(window);
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let caret = unit(2.).to_pixels(window.rem_size());
        let measured = cache.clone();
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let wrap = width.map(|w| (w - caret).max(px(0.)));
            let mut lines = measured.borrow_mut();
            if lines.first().is_none_or(|line| line.wrap_width != wrap) {
                *lines = window
                    .text_system()
                    .shape_text(content.clone(), font_size, &runs, wrap, None)
                    .unwrap()
                    .into_vec();
            }
            let rows = lines
                .iter()
                .map(|l| l.wrap_boundaries().len() + 1)
                .sum::<usize>();
            let width = width.unwrap_or_else(|| {
                lines.iter().map(|l| l.width()).fold(px(0.), Pixels::max) + caret
            });
            size(width, height * rows.min(MAX_ROWS))
        });
        (id, cache)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        cache: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let height = window.line_height();
        let visible = (bounds.size.width - unit(2.).to_pixels(window.rem_size())).max(px(0.));
        let wrap = input.multiline.then_some(visible);
        let mut lines = cache.take();
        if lines.first().is_none_or(|line| line.wrap_width != wrap) {
            let font_size = window.text_style().font_size.to_pixels(window.rem_size());
            lines = window
                .text_system()
                .shape_text(input.display(), font_size, &input.runs(window), wrap, None)
                .unwrap()
                .into_vec();
        }
        let mut layout = Layout::new(lines, height, bounds);
        let mut offset = input.offset;
        let cursor = input.cursor_offset();
        let row = layout.row_for(cursor, input.upstream);
        if input.multiline {
            if input.reveal_cursor
                || input.last_layout.as_ref().is_none_or(|last| {
                    last.bounds.size != bounds.size || last.line_height != height
                })
            {
                let top = height * row;
                offset.y = offset.y.min(top).max(top + height - bounds.size.height);
            }
            offset.y = offset.y.clamp(px(0.), layout.max_scroll());
        } else {
            let x = layout.x_for(row, cursor);
            offset.x = offset
                .x
                .clamp((x - visible).max(px(0.)), x)
                .min((layout.rows[row].width - visible).max(px(0.)));
        }
        layout.origin = bounds.origin - offset;
        Some(layout)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let accent = crate::Theme::current(cx).accent();
        let layout = prepaint.take().unwrap();
        let input = self.input.read(cx);
        let focus = input.focus_handle.clone();
        let selected = input.selected_range.clone();
        let upstream = input.upstream;
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if !selected.is_empty() {
            for rect in layout.rects(selected.clone(), upstream) {
                if rect.intersects(&bounds) {
                    window.paint_quad(fill(rect, rgba((accent << 8) | 0x44)));
                }
            }
        }

        let mut origin = layout.origin;
        for line in &layout.lines {
            if origin.y >= bounds.bottom() {
                break;
            }
            let bottom = origin.y + line.size(layout.line_height).height;
            if bottom > bounds.top() {
                line.paint(
                    origin,
                    layout.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .unwrap();
            }
            origin.y = bottom;
        }
        if selected.is_empty() && focus.is_focused(window) {
            let mut caret = layout.rects(selected, upstream).next().unwrap();
            caret.size.width = unit(2.).to_pixels(window.rem_size());
            window.paint_quad(fill(caret, rgb(accent)));
        }

        self.input.update(cx, |input, _| {
            input.offset = bounds.origin - layout.origin;
            input.reveal_cursor = false;
            input.last_layout = Some(layout);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = div()
            .flex()
            .key_context(if self.multiline {
                "TextInput Composer"
            } else {
                "TextInput"
            })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(|s, _: &Up, w, cx| s.vertical(false, false, w, cx)))
            .on_action(cx.listener(|s, _: &Down, w, cx| s.vertical(true, false, w, cx)))
            .on_action(cx.listener(|s, _: &SelectUp, w, cx| s.vertical(false, true, w, cx)))
            .on_action(cx.listener(|s, _: &SelectDown, w, cx| s.vertical(true, true, w, cx)))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(|s, _: &Home, w, cx| s.line_edge(false, false, w, cx)))
            .on_action(cx.listener(|s, _: &End, w, cx| s.line_edge(true, false, w, cx)))
            .on_action(cx.listener(|s, _: &SelectHome, w, cx| s.line_edge(false, true, w, cx)))
            .on_action(cx.listener(|s, _: &SelectEnd, w, cx| s.line_edge(true, true, w, cx)))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_scroll(cx.listener(Self::scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .overflow_hidden()
            .when(self.edits.is_some(), |d| d.h_full())
            .when(
                self.multiline
                    && self.edits.is_none()
                    && self.content.is_empty()
                    && self.focus_handle.is_focused(window),
                |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(unit(3.))
                            .text_color(rgb(0x929292))
                            .child("Reply…"),
                    )
                },
            )
            .child(TextElement { input: cx.entity() });
        let field = div()
            .min_w_0()
            .w_full()
            .when(self.multiline, |d| {
                let compact = self.edits.is_none() && crate::sidebar_mode(cx);
                d.px(unit(FIELD_INSET))
                    .pt(unit(if compact { 10. } else { 8. }))
                    .pb(unit(if compact { 2. } else { 8. }))
                    .when(self.edits.is_some(), |d| {
                        d.bg(rgb(0x252525))
                            .border_t_1()
                            .border_color(rgb(super::RULE))
                    })
            })
            .child(field);
        if self.edits.is_some() {
            return field.h_full();
        }
        self.with_previews(field, cx)
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
