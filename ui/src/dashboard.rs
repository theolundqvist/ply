//! Version 1 is a read-only table. The producer owns grouping, order and copy;
//! the desktop owns presentation, disclosure state and all interaction.
use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Document {
    version: u32,
    title: SharedString,
    #[serde(default)]
    summary: SharedString,
    #[serde(default)]
    updated_at: SharedString,
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    title: SharedString,
    #[serde(default)]
    summary: SharedString,
    #[serde(default)]
    collapsed: bool,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    title: SharedString,
    #[serde(default)]
    label: SharedString,
    #[serde(default)]
    summary: SharedString,
    #[serde(default)]
    status: SharedString,
    #[serde(default)]
    tone: SharedString,
    #[serde(default)]
    url: Option<String>,
}

pub(super) fn link(url: &str) -> Option<String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let target = url::Url::parse(url).ok()?;
    if !matches!(target.scheme(), "https" | "http")
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return None;
    }
    // Use the same PR Cockpit routing as a GitHub pull link in chat.
    Some(cockpit::normalize(target.as_str()).unwrap_or_else(|| target.into()))
}

impl Document {
    fn parse(value: Value) -> Result<Self, String> {
        let mut doc: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if doc.version != 1 || doc.title.trim().is_empty() {
            return Err("Expected a version 1 dashboard with a title".into());
        }
        if doc.groups.len() > 64 || doc.groups.iter().map(|g| g.rows.len()).sum::<usize>() > 500 {
            return Err("Dashboard exceeds 64 groups or 500 rows".into());
        }
        for group in &mut doc.groups {
            for row in &mut group.rows {
                row.url = row.url.as_deref().and_then(link);
            }
        }
        Ok(doc)
    }
}

pub(super) struct Dashboard {
    pub path: String,
    loading: bool,
    revision: Option<String>,
    document: Option<Document>,
    error: Option<String>,
    collapsed: BTreeMap<SharedString, bool>,
    entries: Vec<(usize, Option<usize>)>,
    list: ListState,
}

impl Dashboard {
    pub fn waiting_for_content(&self) -> bool {
        self.document.is_none() && self.error.is_none()
    }

    pub fn new(path: String) -> Self {
        Self {
            path,
            loading: false,
            revision: None,
            document: None,
            error: None,
            collapsed: BTreeMap::new(),
            entries: vec![],
            list: ListState::new(0, ListAlignment::Top, px(100.)),
        }
    }

    pub fn request(&mut self, id: usize, tx: &std::sync::mpsc::Sender<remote::Request>) {
        if !self.loading {
            self.loading = tx
                .send((
                    id,
                    json!({"op":"dashboard-read","path":self.path,"revision":self.revision}),
                ))
                .is_ok();
        }
    }

    pub fn offline(&mut self) {
        self.error = Some("Offline".into());
    }

    pub fn receive(&mut self, mut reply: Value) -> SharedString {
        self.loading = false;
        self.error = reply["error"].as_str().map(str::to_owned);
        if reply["ok"].is_object() {
            match Document::parse(reply["ok"]["document"].take()) {
                Ok(doc) => {
                    self.revision = reply["ok"]["revision"].as_str().map(str::to_owned);
                    self.collapsed
                        .retain(|name, _| doc.groups.iter().any(|g| g.title == *name));
                    self.document = Some(doc);
                    self.layout();
                }
                Err(error) => self.error = Some(error),
            }
        }
        self.document
            .as_ref()
            .map_or_else(|| "Dashboard".into(), |doc| doc.title.clone())
    }

    fn layout(&mut self) {
        self.entries.clear();
        for (i, group) in self.document.as_ref().unwrap().groups.iter().enumerate() {
            self.entries.push((i, None));
            if !self
                .collapsed
                .get(&group.title)
                .copied()
                .unwrap_or(group.collapsed)
            {
                self.entries
                    .extend((0..group.rows.len()).map(|j| (i, Some(j))));
            }
        }
        let top = self.list.logical_scroll_top();
        self.list.reset(self.entries.len());
        self.list.scroll_to(top);
    }

    pub fn details(&self) -> Div {
        let timestamp = self
            .document
            .as_ref()
            .map(|doc| doc.updated_at.as_str())
            .unwrap_or_default();
        div()
            .min_w_0()
            .truncate()
            .text_color(rgb(DIM))
            .child(if timestamp.is_empty() {
                "Read only".to_owned()
            } else {
                format!("Updated {timestamp}")
            })
    }

    pub fn draw(&self, id: usize, cx: &mut Context<Preview>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .text_size(unit(14.))
            .line_height(unit(19.));
        if let Some(error) = &self.error {
            let state = if self.document.is_some() {
                "Stale"
            } else {
                "Unavailable"
            };
            body = body.child(
                div()
                    .px(unit(12.))
                    .py(unit(6.))
                    .text_color(rgb(0xffbf73))
                    .child(format!("{state} · {error}")),
            );
        }
        let Some(doc) = &self.document else {
            return body.child(div().p(unit(12.)).text_color(rgb(DIM)).child(
                if self.error.is_some() {
                    self.path.clone()
                } else {
                    "Loading dashboard…".into()
                },
            ));
        };
        if !doc.summary.is_empty() {
            body = body.child(div().px(unit(12.)).py(unit(8.)).child(doc.summary.clone()));
        }
        if doc.groups.is_empty() {
            return body.child(div().p(unit(12.)).text_color(rgb(DIM)).child("No items"));
        }
        body.child(
            list(
                self.list.clone(),
                cx.processor(move |view, index: usize, _, cx| {
                    let Some(views::View::Dashboard(dashboard)) = &view.panes[&id].view else {
                        return div().into_any_element();
                    };
                    let (i, row) = dashboard.entries[index];
                    let group = &dashboard.document.as_ref().unwrap().groups[i];
                    if let Some(j) = row {
                        return group.rows[j].draw(index, cx);
                    }
                    let name = group.title.clone();
                    let collapsed = dashboard
                        .collapsed
                        .get(&name)
                        .copied()
                        .unwrap_or(group.collapsed);
                    let mut item = div()
                        .id(("dashboard-group", i))
                        .py(unit(6.))
                        .px(unit(12.))
                        .bg(rgba(0xffffff0e))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgba(0xffffff1a)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(unit(7.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(
                                    div().w(unit(10.)).text_color(rgb(DIM)).child(if collapsed {
                                        "▸"
                                    } else {
                                        "▾"
                                    }),
                                )
                                .child(group.title.clone())
                                .child(
                                    div()
                                        .text_size(unit(12.))
                                        .text_color(rgb(DIM))
                                        .child(group.rows.len().to_string()),
                                ),
                        );
                    if !group.summary.is_empty() {
                        item = item.child(summary(&group.summary).ml(unit(17.)));
                    }
                    item.on_click(cx.listener(move |view, _, _, cx| {
                        let Some(dashboard) = view.panes.get_mut(&id).and_then(Pane::dashboard_mut)
                        else {
                            return;
                        };
                        dashboard.collapsed.insert(name.clone(), !collapsed);
                        dashboard.layout();
                        cx.notify();
                    }))
                    .into_any_element()
                }),
            )
            .flex_1()
            .min_h_0()
            .w_full(),
        )
    }
}

fn summary(text: &SharedString) -> Div {
    div()
        .text_size(unit(13.))
        .line_height(unit(17.))
        .text_color(rgb(0xb3b3b3))
        .child(text.clone())
}

impl Row {
    fn draw(&self, index: usize, cx: &App) -> AnyElement {
        let ink = match self.tone.as_str() {
            "success" => 0x7bdb9b,
            "warning" => 0xf3c375,
            "danger" => 0xff8a85,
            "info" => 0x82bdff,
            _ => 0xbbbbbb,
        };
        let mut line = div().flex().items_start().gap(unit(8.));
        let link = Theme::current(cx).0[4];
        if !self.label.is_empty() {
            line = line.child(
                div()
                    .flex_none()
                    .w(unit(60.))
                    .truncate()
                    .text_size(unit(13.))
                    .text_color(rgb(if self.url.is_some() { link } else { DIM }))
                    .child(self.label.clone()),
            );
        }
        line = line.child(
            div()
                .min_w_0()
                .flex_1()
                .font_weight(FontWeight::MEDIUM)
                .when(self.url.is_some() && self.label.is_empty(), |d| {
                    d.text_color(rgb(link))
                })
                .child(self.title.clone()),
        );
        if !self.status.is_empty() {
            line = line.child(
                div()
                    .flex_none()
                    .max_w(relative(0.35))
                    .truncate()
                    .text_size(unit(12.))
                    .text_color(rgb(ink))
                    .bg(rgba((ink << 8) | 0x19))
                    .px(unit(6.))
                    .rounded(unit(4.))
                    .child(self.status.clone()),
            );
        }
        let mut row = div()
            .id(("dashboard-row", index))
            .py(unit(6.))
            .px(unit(12.))
            .border_b_1()
            .border_color(rgba(0xffffff12))
            .child(line);
        if !self.summary.is_empty() {
            row = row.child(summary(&self.summary).mt(unit(2.)));
        }
        if let Some(url) = self.url.clone() {
            row = row
                .cursor_pointer()
                .hover(|d| d.bg(rgba(0xffffff09)))
                .on_click(move |_, _, cx| cx.open_url(&url));
        }
        row.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Dashboard, json, link};

    #[test]
    fn links_follow_chat_routing_without_accepting_arbitrary_handlers() {
        assert_eq!(
            link("https://github.com/example/project/pull/42").as_deref(),
            Some("prcockpit://pr/example/project/42")
        );
        assert_eq!(
            link("https://example.org/report").as_deref(),
            Some("https://example.org/report")
        );
        for bad in [
            "javascript:alert(1)",
            "file:///etc/hosts",
            "app://action",
            "https://bad\n.url",
            "https://name:pw@example.com",
        ] {
            assert!(link(bad).is_none());
        }
    }

    #[test]
    fn disclosure_and_last_good_data_survive_refresh_and_errors() {
        let mut board = Dashboard::new("/tmp/test.json".into());
        let (send, recv) = std::sync::mpsc::channel();
        board.request(1, &send);
        board.request(1, &send);
        assert_eq!(recv.try_iter().count(), 1);
        let mut reply = json!({"ok":{"revision":"a","document":{"version":1,"title":"Queue","groups":[
            {"title":"Now","rows":[{"title":"A"},{"title":"B"}]},
            {"title":"Later","collapsed":true,"rows":[{"title":"C"}]}
        ]}}});
        assert_eq!(board.receive(reply.clone()), "Queue");
        assert_eq!(
            board.entries,
            [(0, None), (0, Some(0)), (0, Some(1)), (1, None)]
        );
        board.collapsed.insert("Now".into(), true);
        reply["ok"]["revision"] = "b".into();
        reply["ok"]["document"]["title"] = "Updated".into();
        assert_eq!(board.receive(reply.clone()), "Updated");
        assert_eq!(board.entries, [(0, None), (1, None)]);
        reply["ok"]["revision"] = "c".into();
        reply["ok"]["document"]["groups"][0]["rows"] = json!([{}]);
        assert_eq!(board.receive(reply), "Updated");
        assert!(board.error.is_some());
        board.request(1, &send);
        assert_eq!(recv.try_recv().unwrap().1["revision"], "b");
        assert_eq!(board.receive(json!({"error":"missing file"})), "Updated");
        assert_eq!(board.error.as_deref(), Some("missing file"));
        assert_eq!(board.receive(json!({"ok":null})), "Updated");
        assert!(board.error.is_none());
    }
}
