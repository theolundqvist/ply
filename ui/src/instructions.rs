use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Source {
    agent: String,
    model: String,
    cwd: String,
}

impl Source {
    fn request(&self) -> Value {
        json!({"op":"desktop-instructions","agent":self.agent,"model":self.model,"cwd":self.cwd})
    }
}

#[derive(Clone, Serialize, Deserialize)]
enum Part {
    Discover,
    Prompt,
    File(String),
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Target {
    source: Source,
    part: Part,
}

impl Target {
    pub fn open(self) -> views::View {
        self.view(Content::Unloaded)
    }

    fn view(self, content: Content) -> views::View {
        views::View::Instructions(Box::new(Editor {
            target: self,
            content,
            error: None,
        }))
    }
}

struct Document {
    input: Entity<TextInput>,
    _watch: Subscription,
    saved: Option<SharedString>,
    saving: Option<SharedString>,
    debounce: Option<Task<()>>,
    closing: bool,
}

impl Document {
    fn new(id: usize, file: &Value, cx: &mut Context<Preview>) -> Self {
        let saved = file["text"]
            .as_str()
            .map(|s| SharedString::from(s.to_owned()));
        let initial = saved.clone().unwrap_or_default();
        let input = cx.new(|cx| TextInput::editor(initial.clone(), cx));
        let mut last = Some(initial);
        let watch = cx.observe(&input, move |v, input, cx| {
            let field = input.read(cx);
            if field.composing() {
                last = None;
                return;
            }
            if last.as_deref() == Some(field.value()) {
                return;
            }
            last = Some(field.snapshot());
            let Some(editor) = v.panes.get_mut(&id).and_then(Pane::instructions_mut) else {
                return;
            };
            let Content::File(doc) = &mut editor.content else {
                return;
            };
            let timer = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(350));
            doc.debounce = Some(cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |v, cx| v.flush_instruction(id, cx));
            }));
            cx.notify();
        });
        Self {
            input,
            _watch: watch,
            saved,
            saving: None,
            debounce: None,
            closing: false,
        }
    }

    fn dirty(&self, cx: &App) -> bool {
        self.input.read(cx).value() != self.saved.as_deref().unwrap_or_default()
    }

    fn pending(&self, cx: &App) -> bool {
        self.saving.is_some() || self.input.read(cx).composing() || self.dirty(cx)
    }
}

enum Content {
    Unloaded,
    Loading(usize),
    Prompt(Block, ScrollHandle),
    File(Document),
}

pub(super) struct Editor {
    pub target: Target,
    content: Content,
    error: Option<SharedString>,
}

impl Editor {
    pub fn needs_load(&self) -> bool {
        matches!(self.content, Content::Unloaded) && self.error.is_none()
    }

    pub fn waiting_for_content(&self) -> bool {
        self.needs_load() || matches!(self.content, Content::Loading(_))
    }

    pub fn title(&self) -> &'static str {
        match self.target.part {
            Part::File(_) => "AGENTS.md",
            _ => "System prompt",
        }
    }

    pub fn details(&self, cx: &App) -> Div {
        let status = match &self.content {
            _ if self.error.is_some() => "Error",
            Content::Prompt(..) => "Generated · Read only",
            Content::File(d) if d.pending(cx) => "Saving…",
            Content::File(d) if d.saved.is_none() => "Type to create",
            Content::File(_) => "Saved",
            _ => "Loading…",
        };
        div()
            .min_w_0()
            .truncate()
            .text_color(rgb(DIM))
            .child(status)
    }

    pub fn draw(&self, id: usize, cx: &mut Context<Preview>) -> Div {
        let mut body = div().flex_1().min_h_0().flex().flex_col();
        if let Part::File(path) = &self.target.part {
            body = body.child(
                div()
                    .flex_none()
                    .px(unit(14.))
                    .py(unit(6.))
                    .text_size(unit(13.))
                    .text_color(rgb(DIM))
                    .child(path.clone()),
            );
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .px(unit(14.))
                    .py(unit(8.))
                    .text_color(rgb(0xff9988))
                    .child(error.clone())
                    .child(
                        div()
                            .flex()
                            .gap(unit(16.))
                            .text_color(rgb(FG))
                            .child(
                                div()
                                    .id(("retry-instructions", id))
                                    .cursor_pointer()
                                    .child("Retry")
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.retry_instruction(id, cx);
                                    })),
                            )
                            .when(
                                matches!(&self.content, Content::File(d) if d.dirty(cx)),
                                |d| {
                                    d.child(
                                        div()
                                            .id(("discard-instructions", id))
                                            .cursor_pointer()
                                            .child("Discard edits")
                                            .on_click(cx.listener(move |v, _, _, cx| {
                                                v.discard_instruction(id, cx);
                                            })),
                                    )
                                },
                            ),
                    ),
            );
        }
        match &self.content {
            Content::Prompt(prompt, scroll) => body.child(
                div()
                    .id(("system-prompt", id))
                    .when(super::pane_map::scale(cx).is_none(), |d| {
                        d.track_scroll(scroll)
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(unit(14.))
                    .py(unit(6.))
                    .child(prompt.draw(0, id, None, cx)),
            ),
            Content::File(doc) if super::pane_map::scale(cx).is_some() => {
                let text = doc.input.read(cx).value();
                body.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .font_family(chat::MONO)
                        .child(text[..text.floor_char_boundary(4096)].to_owned()),
                )
            }
            Content::File(doc) => body.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family(chat::MONO)
                    .child(doc.input.clone()),
            ),
            _ => body,
        }
    }
}

impl Pane {
    pub(super) fn instructions(&self) -> Option<&Editor> {
        match self.view.as_ref()? {
            views::View::Instructions(editor) => Some(editor),
            _ => None,
        }
    }

    fn instructions_mut(&mut self) -> Option<&mut Editor> {
        match self.view.as_mut()? {
            views::View::Instructions(editor) => Some(editor),
            _ => None,
        }
    }

    pub(super) fn instruction_input(&self) -> Option<&Entity<TextInput>> {
        match &self.instructions()?.content {
            Content::File(doc) => Some(&doc.input),
            _ => None,
        }
    }
}

impl Preview {
    pub(super) fn open_instructions(&mut self, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.current];
        let pane = &self.panes[&tab.focus];
        let source = Source {
            agent: pane.agent.clone(),
            model: pane.model.clone(),
            cwd: pane.working_directory(tab).to_owned(),
        };
        let id = self.new_pane(cx);
        self.panes.get_mut(&id).unwrap().open_view(
            Target {
                source,
                part: Part::Discover,
            }
            .open(),
        );
        self.tabs
            .push(self.tabs[self.current].sibling("System prompt and AGENTS.md", id));
        self.select(self.tabs.len() - 1);
        self.load_instructions(id, cx);
    }

    pub(super) fn load_instructions(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(editor) = self.panes[&id].instructions().filter(|e| e.needs_load()) else {
            return;
        };
        let source = editor.target.source.clone();
        let ticket = self.next;
        self.next += 1;
        for editor in self.panes.values_mut().filter_map(Pane::instructions_mut) {
            if editor.needs_load() && editor.target.source == source {
                editor.content = Content::Loading(ticket);
            }
        }
        cx.spawn(async move |view, cx| {
            let result = remote::metadata(source.request()).await;
            let _ = view.update(cx, |v, cx| {
                v.instructions_loaded(ticket, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn instructions_loaded(
        &mut self,
        ticket: usize,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let mut discover = Vec::new();
        for (&id, pane) in &mut self.panes {
            let Some(editor) = pane.instructions_mut() else {
                continue;
            };
            if !matches!(editor.content, Content::Loading(t) if t == ticket) {
                continue;
            }
            let data = match &result {
                Ok(data) => data,
                Err(error) => {
                    editor.content = Content::Unloaded;
                    editor.error = Some(error.clone().into());
                    continue;
                }
            };
            match &editor.target.part {
                Part::File(path) => {
                    let Some(file) = live::rows(&data["files"])
                        .iter()
                        .find(|f| f["path"] == *path)
                    else {
                        editor.content = Content::Unloaded;
                        editor.error = Some("Instructions changed. Reopen AGENTS.md.".into());
                        continue;
                    };
                    editor.content = Content::File(Document::new(id, file, cx));
                    if self.tabs[self.current].focus == id {
                        self.refocus_needed = true;
                    }
                }
                Part::Discover | Part::Prompt => {
                    if matches!(editor.target.part, Part::Discover) {
                        discover.push((id, editor.target.source.clone()));
                        editor.target.part = Part::Prompt;
                    }
                    let text = format!("{}{}", live::s(&data["header"]), live::s(&data["tail"]));
                    editor.content =
                        Content::Prompt(Block::new("text-file", &text), ScrollHandle::new());
                }
            }
        }
        if let Ok(data) = result {
            for (id, source) in discover {
                self.place_instruction_files(id, source, live::rows(&data["files"]), cx);
            }
        }
    }

    fn place_instruction_files(
        &mut self,
        prompt: usize,
        source: Source,
        files: &[Value],
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        let mut ids = Vec::with_capacity(files.len());
        for file in files {
            let id = self.new_pane(cx);
            ids.push(id);
            let target = Target {
                source: source.clone(),
                part: Part::File(live::s(&file["path"]).into()),
            };
            let pane = self.panes.get_mut(&id).unwrap();
            pane.open_view(target.view(Content::File(Document::new(id, file, cx))));
        }
        let cols = ids.len().div_ceil(3);
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if tab.tree.replace_pane(prompt, &|| {
                Layout::pair(
                    Layout::Pane(prompt),
                    Layout::grid(&ids, cols),
                    true,
                    1. / (cols + 1) as f32,
                )
            }) {
                if index == self.current {
                    self.moving = None;
                    self.drag = None;
                }
                break;
            }
        }
    }

    pub(super) fn retry_instruction(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.online {
            return;
        }
        let editor = self.panes.get_mut(&id).unwrap().instructions_mut().unwrap();
        editor.error = None;
        if editor.needs_load() {
            self.load_instructions(id, cx);
        } else {
            self.flush_instruction(id, cx);
        }
        cx.notify();
    }

    fn discard_instruction(&mut self, id: usize, cx: &mut Context<Self>) {
        let editor = self.panes.get_mut(&id).unwrap().instructions_mut().unwrap();
        if editor.error.is_some() {
            editor.content = Content::Unloaded;
            self.close_pane(id, false, cx);
            self.refocus_needed = true;
            cx.notify();
        }
    }

    pub(super) fn defer_instruction_close(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        if let Some(editor) = self.panes.get_mut(&id).and_then(Pane::instructions_mut)
            && let Content::File(doc) = &mut editor.content
            && doc.pending(cx)
        {
            doc.closing = true;
            self.flush_instruction(id, cx);
            return true;
        }
        false
    }

    pub(super) fn defer_instruction_quit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((&id, _)) = self.panes.iter().find(|(_, p)| {
            matches!(p.instructions().map(|e| &e.content), Some(Content::File(d)) if d.pending(cx))
        }) else {
            return false;
        };
        self.workspace.quitting = true;
        self.flush_instruction(id, cx);
        true
    }

    fn flush_instruction(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(editor) = self.panes.get_mut(&id).and_then(Pane::instructions_mut) else {
            return;
        };
        let (Content::File(doc), Part::File(path)) = (&mut editor.content, &editor.target.part)
        else {
            return;
        };
        doc.debounce = None;
        if doc.saving.is_some() {
            return;
        }
        if !doc.pending(cx) {
            editor.error = None;
            if doc.closing {
                self.refocus_needed |= self.tabs[self.current].focus == id;
                self.close_pane(id, false, cx);
            }
            cx.notify();
            return;
        }
        if !self.online && editor.error.is_none() {
            editor.error = Some("Disconnected · retry after reconnecting".into());
        }
        let field = doc.input.read(cx);
        if editor.error.is_none() && !field.composing() {
            let text = field.snapshot();
            let mut request = editor.target.source.request();
            request["edit"] =
                json!({"path":path,"before":doc.saved.as_deref(),"text":text.as_str()});
            if self.tx.send((id, request)).is_ok() {
                doc.saving = Some(text);
                cx.notify();
                return;
            }
            editor.error = Some("Bridge stopped".into());
        }
        doc.closing = false;
        if std::mem::take(&mut self.workspace.quitting) {
            self.workspace.restarting = false;
            self.apply_name(cx);
            self.panel = None;
            self.viewer = None;
            self.focus_existing(id);
            self.refocus_needed = true;
        }
        cx.notify();
    }

    pub(super) fn instruction_reply(&mut self, id: usize, reply: Value, cx: &mut Context<Self>) {
        let editor = self.panes.get_mut(&id).unwrap().instructions_mut().unwrap();
        let Content::File(doc) = &mut editor.content else {
            return;
        };
        let Some(sent) = doc.saving.take() else {
            return;
        };
        if let Some(error) = reply["error"].as_str() {
            editor.error = Some(error.to_owned().into());
        } else {
            doc.saved = Some(sent);
        }
        self.flush_instruction(id, cx);
        if std::mem::take(&mut self.workspace.quitting) {
            self.quit(cx);
        }
    }
}
