//! Files an agent asked the user to fill in. What is typed here goes straight to
//! the host: never into a draft, the saved workspace, the outbox or the chat.
use super::*;
use attachments::Attachment;
use live::{rows, s};

// Laying out a long paste on every frame is slow, and nobody edits one here.
const EDITABLE: usize = 32 * 1024;

#[derive(Clone)]
pub(super) struct FileRequest {
    id: String,
    path: SharedString,
    names: Vec<SharedString>,
    note: SharedString,
    from: Option<SharedString>,
    replace: bool,
}

impl FileRequest {
    pub fn list(data: &Value) -> Vec<Self> {
        let text = |v: &Value| SharedString::from(s(v).to_owned());
        rows(data)
            .iter()
            .map(|r| Self {
                id: s(&r["id"]).into(),
                path: text(&r["path"]),
                names: rows(&r["env"]).iter().map(text).collect(),
                note: text(&r["note"]),
                from: r["title"].as_str().map(|name| name.to_owned().into()),
                replace: r["replace"] == true,
            })
            .collect()
    }

    fn file(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or_default()
    }

    fn summary(&self) -> String {
        let from = self
            .from
            .as_ref()
            .map_or(String::new(), |name| format!("{name} · "));
        match self.names.as_slice() {
            [] => format!("{from}Needs {} from you", self.file()),
            [one] => format!("{from}Needs {one} in {}", self.file()),
            [one, rest @ ..] => {
                format!(
                    "{from}Needs {one} and {} more in {}",
                    rest.len(),
                    self.file()
                )
            }
        }
    }
}

pub(super) struct Form {
    request: FileRequest,
    fields: Vec<Entity<TextInput>>,
    active: usize,
    revealed: bool,
    file: Option<Attachment>,
    sending: bool,
    error: Option<SharedString>,
}

impl Form {
    fn new(request: FileRequest, cx: &mut App) -> Self {
        let fields = if request.names.is_empty() {
            vec![cx.new(|cx| TextInput::editor(SharedString::default(), cx))]
        } else {
            request
                .names
                .iter()
                .map(|_| cx.new(TextInput::secret))
                .collect()
        };
        Self {
            request,
            fields,
            active: 0,
            revealed: false,
            file: None,
            sending: false,
            error: None,
        }
    }

    pub fn input(&self) -> &Entity<TextInput> {
        &self.fields[self.active]
    }

    fn whole_file(&self) -> bool {
        self.request.names.is_empty()
    }

    fn ready(&self, cx: &App) -> bool {
        self.file.is_some()
            || self.fields.iter().any(|field| {
                let text = field.read(cx).value();
                if self.whole_file() {
                    !text.is_empty()
                } else {
                    !text.trim().is_empty()
                }
            })
    }

    fn answer(&self, cx: &App) -> Value {
        let mut q = json!({"op":"file-fill","id":self.request.id});
        if self.whole_file() {
            if self.file.is_none() {
                q["text"] = self.fields[0].read(cx).value().into();
            }
            return q;
        }
        for (name, field) in self.request.names.iter().zip(&self.fields) {
            q["env"][&name[..]] = field.read(cx).value().into();
        }
        q
    }
}

fn plain_button(id: &'static str, label: &'static str, ink: u32) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .px(unit(12.))
        .py(unit(5.))
        .rounded(unit(7.))
        .text_color(rgb(ink))
        .child(label)
}

fn button(id: &'static str, label: &'static str, ink: u32) -> Stateful<Div> {
    plain_button(id, label, ink).hover(|d| d.bg(rgb(RULE)))
}

impl Pane {
    pub(super) fn requests(&self, id: usize, inset: f32, cx: &mut Context<Preview>) -> Option<Div> {
        if self.file_requests.is_empty() {
            return None;
        }
        let accent = Theme::current(cx).accent();
        let bars = self.file_requests.iter().enumerate().map(|(i, request)| {
            let open = request.clone();
            div()
                .id(("file-request", id << 8 | i))
                .flex()
                .items_center()
                .gap(unit(10.))
                .px(unit(12.))
                .py(unit(6.))
                .rounded(unit(9.))
                .border_1()
                .border_color(rgb(RULE))
                .bg(rgb(0x242424))
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(accent)))
                .child(
                    div()
                        .flex_none()
                        .size(unit(8.))
                        .rounded_full()
                        .bg(rgb(0xffa64d)),
                )
                .child(div().flex_1().min_w_0().truncate().child(request.summary()))
                .child(div().flex_none().text_color(rgb(accent)).child("Fill in"))
                // The pane would move focus back to its composer.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.tabs[v.current].focus = id;
                    v.panel = None;
                    v.file_form = Some(Form::new(open.clone(), cx));
                    v.refocus(w, cx);
                }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(unit(4.))
                .mx(px(inset))
                .mt(unit(4.))
                .text_size(unit(14.))
                .line_height(unit(20.))
                .children(bars),
        )
    }
}

impl Preview {
    pub(super) fn form_key(
        &mut self,
        stroke: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = &mut self.file_form else {
            return false;
        };
        // A click can move the focus without going through the form.
        if let Some(i) = form
            .fields
            .iter()
            .position(|f| f.focus_handle(cx).is_focused(w))
        {
            form.active = i;
        }
        let input = form.input().clone();
        if input.read(cx).composing() {
            return false;
        }
        let key = stroke.key.as_str();
        let m = stroke.modifiers;
        let cmd = shortcuts::primary(m);
        let count = form.fields.len();
        match key {
            "escape" => self.file_form = None,
            "w" if cmd => self.file_form = None,
            "tab" => {
                form.active = (form.active + if m.shift { count - 1 } else { 1 }) % count;
            }
            "enter" if cmd => self.submit_form(cx),
            "enter" if form.whole_file() => {
                input.update(cx, |field, cx| field.insert("\n", w, cx));
            }
            "enter" if form.active + 1 < count => form.active += 1,
            "enter" => self.submit_form(cx),
            "v" if cmd => self.paste_form(w, cx),
            "z" if cmd => input.update(cx, |field, cx| field.undo_edit(m.shift, w, cx)),
            "left" | "right" | "up" | "down" | "backspace" | "delete" if m.alt || m.platform => {
                return input.update(cx, |field, cx| field.modified_key(stroke, w, cx));
            }
            "a" | "c" | "x" if cmd => return false,
            _ => return cmd,
        }
        cx.notify();
        true
    }

    fn paste_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.file_form else {
            return;
        };
        let input = form.input().clone();
        if form.whole_file() {
            match attachments::paste(cx) {
                Ok(files) if !files.is_empty() => return self.attach_form(files, cx),
                Ok(_) => (),
                Err(e) => {
                    form.error = Some(e.into());
                    return;
                }
            }
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            if let Some(text) = text.filter(|text| text.len() > EDITABLE) {
                form.file = Some(Attachment::text(text));
                return;
            }
        }
        input.update(cx, |field, cx| field.paste_text(w, cx));
    }

    fn attach_form(&mut self, mut files: Vec<Attachment>, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.file_form {
            if files.len() == 1 {
                form.file = files.pop();
                form.error = None;
            } else {
                form.error = Some("Choose one file".into());
            }
            cx.notify();
        }
    }

    fn choose_form_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) => {
                    attachments::dropped(&ExternalPaths(paths.into_iter().collect()))
                }
                Ok(Err(e)) => Err(format!("Could not open the file picker: {e}")),
                _ => return,
            };
            let _ = view.update(cx, |v, cx| match result {
                Ok(files) => v.attach_form(files, cx),
                Err(e) => {
                    if let Some(form) = &mut v.file_form {
                        form.error = Some(e.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn submit_form(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &self.file_form
            && form.ready(cx)
        {
            let (q, file) = (form.answer(cx), form.file.clone());
            self.send_form(q, file, cx);
        }
    }

    fn send_form(&mut self, q: Value, file: Option<Attachment>, cx: &mut Context<Self>) {
        let Some(form) = self.file_form.as_mut().filter(|form| !form.sending) else {
            return;
        };
        form.sending = true;
        form.error = None;
        cx.notify();
        let id = form.request.id.clone();
        let target = self.target;
        cx.spawn(async move |view, cx| {
            let result = remote::answer(target, q, file).await;
            let _ = view.update(cx, |v, cx| {
                let form = v.file_form.as_mut().filter(|form| form.request.id == id);
                match (result, form) {
                    (Ok(()), form) => {
                        if form.is_some() {
                            v.file_form = None;
                            v.refocus_needed = true;
                        }
                        for pane in v.panes.values_mut() {
                            pane.file_requests.retain(|r| r.id != id);
                        }
                        v.poll();
                    }
                    (Err(e), Some(form)) => {
                        form.sending = false;
                        form.error = Some(e.into());
                    }
                    (Err(e), None) => v.error = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn form_panel(&self, form: &Form, w: &Window, cx: &mut Context<Self>) -> Div {
        let accent = Theme::current(cx).accent();
        let request = &form.request;
        let scale = self.settings.scale();
        let width = (f32::from(w.viewport_size().width) / scale - 24.).min(560.);
        let height = f32::from(w.viewport_size().height) / scale;
        let small = |text: SharedString| {
            div()
                .text_size(unit(13.))
                .line_height(unit(19.))
                .text_color(rgb(DIM))
                .child(text)
        };
        let boxed = || {
            div()
                .rounded(unit(7.))
                .border_1()
                .border_color(rgb(RULE))
                .bg(rgb(0x1f1f1f))
                .overflow_hidden()
        };
        let title = match &request.from {
            Some(name) => format!("{name} needs {}", request.file()),
            None => format!("Fill in {}", request.file()),
        };
        let mut card = div()
            .id("file-form")
            .occlude()
            .flex()
            .flex_col()
            .gap(unit(12.))
            .w(unit(width))
            .max_h(unit(height - 28.))
            .overflow_y_scroll()
            .p(unit(18.))
            .rounded(unit(12.))
            .border_1()
            .border_color(rgb(RULE))
            .bg(rgb(0x262626))
            .text_size(unit(15.))
            .line_height(unit(22.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(small(request.path.clone())),
            );
        if !request.note.is_empty() {
            card = card.child(div().child(request.note.clone()));
        }
        if form.whole_file() {
            let content = if let Some(file) = &form.file {
                boxed()
                    .flex()
                    .items_center()
                    .gap(unit(10.))
                    .px(unit(12.))
                    .py(unit(10.))
                    .child(div().flex_1().min_w_0().truncate().child(file.name.clone()))
                    .child(button("form-remove", "Remove", DIM).on_click(cx.listener(
                        |v, _, w, cx| {
                            if let Some(form) = &mut v.file_form {
                                form.file = None;
                            }
                            v.refocus(w, cx);
                        },
                    )))
            } else {
                boxed()
                    .h(unit((height * 0.4).clamp(96., 220.)))
                    .font_family(chat::MONO)
                    .text_size(unit(13.))
                    .line_height(unit(19.))
                    .child(form.fields[0].clone())
            };
            card = card.child(content).child(
                div()
                    .flex()
                    .items_center()
                    .gap(unit(10.))
                    .child(
                        button("form-choose", "Choose file…", accent)
                            .on_click(cx.listener(|v, _, _, cx| v.choose_form_file(cx))),
                    )
                    .child(small("or paste text, or drop a file here".into())),
            );
            card = card.on_drop(cx.listener(|v, paths: &ExternalPaths, _, cx| {
                match attachments::dropped(paths) {
                    Ok(files) => v.attach_form(files, cx),
                    Err(e) => v.error = Some(e.into()),
                }
            }));
            if request.replace {
                card = card.child(small("An existing file will be replaced.".into()));
            }
        } else {
            for (name, field) in request.names.iter().zip(&form.fields) {
                card = card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(unit(4.))
                        .child(
                            div()
                                .font_family(chat::MONO)
                                .text_size(unit(13.))
                                .child(name.clone()),
                        )
                        .child(
                            boxed()
                                .px(unit(10.))
                                .py(unit(7.))
                                .font_family(chat::MONO)
                                .child(field.clone()),
                        ),
                );
            }
            card = card.child(small("Blank values are left unchanged.".into()));
        }
        let private = "Saved on the host. The contents stay out of the chat, but programs on the host, including agents, can read the file.";
        card = card.child(small(private.into()));
        if let Some(error) = &form.error {
            card = card.child(div().text_color(rgb(0xff9285)).child(error.clone()));
        }
        let mut actions = div().flex().items_center().gap(unit(6.));
        if !form.whole_file() {
            let label = if form.revealed { "Hide" } else { "Show" };
            actions = actions.child(button("form-reveal", label, DIM).on_click(cx.listener(
                |v, _, w, cx| {
                    if let Some(form) = &mut v.file_form {
                        form.revealed = !form.revealed;
                        for field in &form.fields {
                            field.update(cx, |field, cx| field.reveal(form.revealed, cx));
                        }
                    }
                    v.refocus(w, cx);
                },
            )));
        }
        actions = actions
            .child(
                button("form-decline", "Decline", DIM).on_click(cx.listener(|v, _, _, cx| {
                    if let Some(form) = &v.file_form {
                        let q = json!({"op":"file-decline","id":form.request.id});
                        v.send_form(q, None, cx);
                    }
                })),
            )
            .child(div().flex_1())
            .child(
                button("form-cancel", "Later", DIM).on_click(cx.listener(|v, _, w, cx| {
                    v.file_form = None;
                    v.refocus(w, cx);
                })),
            );
        actions = if form.sending {
            actions.child(div().px(unit(12.)).child("Saving…"))
        } else if form.ready(cx) {
            actions.child(
                plain_button("form-save", "Save", 0x1c1c1c)
                    .bg(rgb(accent))
                    .hover(|d| d.opacity(0.85))
                    .on_click(cx.listener(|v, _, _, cx| v.submit_form(cx))),
            )
        } else {
            actions.child(
                div()
                    .px(unit(12.))
                    .py(unit(5.))
                    .text_color(rgb(0x6c6c6c))
                    .child("Save"),
            )
        };
        // A click beside the form must not discard what was typed.
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .bg(rgba(0x00000080))
            .child(card.child(actions))
    }
}

#[cfg(test)]
mod tests {
    use super::FileRequest;
    use serde_json::json;

    #[test]
    fn summaries_name_what_is_needed_and_who_asks() {
        let requests = FileRequest::list(&json!([
            {"id":"1","path":"/a/.env","env":["KEY"],"note":"","title":null,"replace":false},
            {"id":"2","path":"/a/.env","env":["KEY","B","C"],"note":"","title":"Worker","replace":false},
            {"id":"3","path":"/a/data.csv","env":[],"note":"","title":null,"replace":true}
        ]));
        let summaries: Vec<_> = requests.iter().map(FileRequest::summary).collect();
        assert_eq!(
            summaries,
            [
                "Needs KEY in .env",
                "Worker · Needs KEY and 2 more in .env",
                "Needs data.csv from you"
            ]
        );
        assert!(FileRequest::list(&serde_json::Value::Null).is_empty());
    }
}
