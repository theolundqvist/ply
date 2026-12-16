use super::*;

struct Document {
    path: String,
    saved: Option<String>,
    input: Entity<TextInput>,
    _watch: Subscription,
}
impl Document {
    fn dirty(&self, cx: &App) -> bool {
        self.input.read(cx).value() != self.saved.as_deref().unwrap_or_default()
    }
}

#[derive(Default)]
pub(super) struct Editor {
    pub id: usize,
    request: Value,
    header: SharedString,
    tail: SharedString,
    files: Vec<Document>,
    expanded: Option<usize>,
    scroll: ScrollHandle,
    debounce: Option<Task<()>>,
    saving: Option<(usize, String)>,
    error: Option<String>,
    close: bool,
    quit: bool,
}
impl Editor {
    fn focused(&self, w: &Window, cx: &App) -> Option<&Document> {
        self.files
            .iter()
            .find(|doc| doc.input.focus_handle(cx).is_focused(w))
    }
    pub fn focus(&self, w: &mut Window, cx: &mut App) {
        if self.focused(w, cx).is_none()
            && let Some(doc) = self.files.get(self.expanded.unwrap_or(0))
        {
            w.focus(&doc.input.focus_handle(cx), cx);
        }
    }
    pub fn offline(&mut self) {
        self.saving = None;
        self.error = Some("Disconnected · retry after reconnecting".into());
        self.close = false;
        self.quit = false;
    }
    fn overview(&self, cx: &mut Context<Preview>) -> impl IntoElement + use<> {
        let mut content = div()
            .id("instructions-scroll")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(unit(28.))
            .py(unit(20.));
        if !self.header.is_empty() {
            content = content
                .child(
                    div()
                        .text_color(rgb(ACCENT))
                        .mb(unit(8.))
                        .child("System prompt"),
                )
                .child(div().text_color(rgb(0xbdbdbd)).child(self.header.clone()));
        }
        for (index, doc) in self.files.iter().enumerate() {
            let label = if doc.saved.is_none() {
                format!("{}  ·  Type to create", doc.path)
            } else {
                doc.path.clone()
            };
            content = content
                .child(
                    div()
                        .mt(unit(20.))
                        .mb(unit(8.))
                        .flex()
                        .items_center()
                        .gap(unit(12.))
                        .child(div().flex_1().text_color(rgb(ACCENT)).child(label))
                        .child(
                            div()
                                .id(("expand-instructions", index))
                                .cursor_pointer()
                                .text_color(rgb(DIM))
                                .hover(|d| d.text_color(rgb(FG)))
                                .child("Full screen")
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.expand_instructions(Some(index), w, cx)
                                })),
                        ),
                )
                .child(div().font_family(chat::MONO).child(doc.input.clone()));
        }
        if !self.tail.is_empty() {
            content = content.child(
                div()
                    .mt(unit(20.))
                    .text_color(rgb(DIM))
                    .child(self.tail.clone()),
            );
        }
        content
    }

    pub fn draw(&self, cx: &mut Context<Preview>) -> impl IntoElement + use<> {
        let dirty = self.files.iter().any(|doc| doc.dirty(cx));
        let status = if self.files.is_empty() {
            "Loading…"
        } else if self.saving.is_some() || dirty {
            "Saving…"
        } else {
            "Saved"
        };
        let expanded = self.expanded.map(|index| &self.files[index]);
        let content = if let Some(doc) = expanded {
            div()
                .flex_1()
                .min_h_0()
                .font_family(chat::MONO)
                .child(doc.input.clone())
                .into_any_element()
        } else {
            self.overview(cx).into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(FG))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(unit(16.))
                    .px(unit(28.))
                    .py(unit(12.))
                    .border_b_1()
                    .border_color(rgb(RULE))
                    .child(div().min_w_0().truncate().child(
                        expanded.map_or_else(|| "AGENTS.md".to_owned(), |doc| doc.path.clone()),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_color(rgb(if self.error.is_some() { 0xff9988 } else { DIM }))
                            .child(self.error.clone().unwrap_or_else(|| status.into())),
                    )
                    .when(self.error.is_some() && dirty, |d| {
                        d.child(
                            div()
                                .id("retry-instructions")
                                .cursor_pointer()
                                .child("Retry")
                                .on_click(cx.listener(|v, _, _, cx| v.retry_instructions(cx))),
                        )
                        .child(
                            div()
                                .id("discard-instructions")
                                .cursor_pointer()
                                .child("Discard edits")
                                .on_click(cx.listener(|v, _, w, cx| {
                                    v.instructions = None;
                                    v.refocus(w, cx);
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("close-instructions")
                            .cursor_pointer()
                            .text_color(rgb(DIM))
                            .child(if expanded.is_some() {
                                "Exit full screen  ·  Esc"
                            } else {
                                "Esc  ×"
                            })
                            .on_click(cx.listener(|v, _, w, cx| v.escape_instructions(w, cx))),
                    ),
            )
            .child(content)
    }
}

impl Preview {
    fn expand_instructions(
        &mut self,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.instructions else {
            return;
        };
        let Some(target) = index.or(editor.expanded) else {
            return;
        };
        let input = &editor.files[target].input;
        editor.expanded = index;
        input.update(cx, |field, cx| field.expand_editor(index.is_some(), cx));
        w.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }

    fn escape_instructions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .instructions
            .as_ref()
            .is_some_and(|e| e.expanded.is_some())
        {
            self.expand_instructions(None, w, cx);
        } else {
            self.close_instructions(false, cx);
        }
    }

    pub fn open_instructions(&mut self, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.current];
        let pane = &self.panes[&tab.focus];
        let request = json!({"op":"desktop-instructions","agent":pane.agent,"model":pane.model,"cwd":pane.working_directory(tab)});
        // A delayed load from a dismissed editor must never populate its replacement.
        let id = self.next;
        self.next += 1;
        let _ = self.tx.send((id, request.clone()));
        self.instructions = Some(Editor {
            id,
            request,
            ..Default::default()
        });
        cx.notify();
    }
    pub fn instruction_reply(&mut self, reply: Value, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.instructions else {
            return;
        };
        if let Some(message) = reply["error"].as_str() {
            editor.saving = None;
            editor.close = false;
            editor.quit = false;
            editor.error = Some(message.to_owned());
        } else if let Some((index, text)) = editor.saving.take() {
            editor.files[index].saved = Some(text);
            self.flush_instructions(cx);
        } else {
            let data = &reply["ok"];
            editor.header = live::s(&data["header"]).trim_end().to_owned().into();
            editor.tail = live::s(&data["tail"]).trim().to_owned().into();
            for file in live::rows(&data["files"]) {
                let saved = file["text"].as_str().map(str::to_owned);
                let mut last = saved.clone().unwrap_or_default();
                let input = cx.new(|cx| TextInput::editor(last.clone().into(), cx));
                let watch = cx.observe(&input, move |v, input, cx| {
                    let field = input.read(cx);
                    if field.composing() || field.value() == last {
                        return;
                    }
                    last = field.value().to_owned();
                    let Some(editor) = &mut v.instructions else {
                        return;
                    };
                    let timer = cx
                        .background_executor()
                        .timer(std::time::Duration::from_millis(350));
                    editor.debounce = Some(cx.spawn(async move |view, cx| {
                        timer.await;
                        let _ = view.update(cx, |v, cx| v.flush_instructions(cx));
                    }));
                    cx.notify();
                });
                editor.files.push(Document {
                    path: live::s(&file["path"]).into(),
                    saved,
                    input,
                    _watch: watch,
                });
            }
            self.refocus_needed = true;
        }
    }
    fn retry_instructions(&mut self, cx: &mut Context<Self>) {
        if self.online
            && let Some(editor) = &mut self.instructions
        {
            editor.error = None;
            self.flush_instructions(cx);
            cx.notify();
        }
    }
    pub fn close_instructions(&mut self, quit: bool, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.instructions {
            editor.close = true;
            editor.quit = quit;
            self.flush_instructions(cx);
        }
    }
    fn flush_instructions(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.instructions else {
            return;
        };
        if editor.saving.is_some() {
            return;
        }
        if let Some((index, doc)) = editor.files.iter().enumerate().find(|(_, d)| d.dirty(cx)) {
            if editor.error.is_some() || doc.input.read(cx).composing() {
                editor.close = false;
                return;
            }
            let text = doc.input.read(cx).value().to_owned();
            let mut request = editor.request.clone();
            request["edit"] = json!({"path":doc.path,"before":doc.saved,"text":text});
            editor.saving = Some((index, text));
            let _ = self.tx.send((editor.id, request));
        } else if editor.close {
            let quit = editor.quit;
            self.instructions = None;
            self.refocus_needed = true;
            if quit {
                self.quit(cx);
            }
        }
        cx.notify();
    }
    pub fn instruction_key(
        &mut self,
        stroke: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = stroke.modifiers;
        let cmd = shortcuts::primary(m);
        let key = stroke.key.as_str();
        if key == "escape" {
            self.escape_instructions(w, cx);
            return true;
        }
        if cmd && matches!(key, "w" | "q") {
            self.close_instructions(key == "q", cx);
            return true;
        }
        if cmd && key == "s" {
            self.retry_instructions(cx);
            return true;
        }
        let Some(doc) = self.instructions.as_ref().and_then(|e| e.focused(w, cx)) else {
            return true;
        };
        doc.input.update(cx, |field, cx| {
            if field.composing() {
                return false;
            }
            if cmd && key == "z" {
                field.undo_edit(m.shift, w, cx);
                return true;
            }
            if key == "enter" {
                field.insert("\n", w, cx);
                return true;
            }
            if (m.alt || m.platform)
                && matches!(
                    key,
                    "left" | "right" | "up" | "down" | "backspace" | "delete"
                )
            {
                return field.modified_key(stroke, w, cx);
            }
            false
        })
    }
}
