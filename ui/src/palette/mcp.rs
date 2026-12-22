use super::*;

#[derive(Default)]
pub(super) struct Browser {
    name: String,
    state: State,
}

#[derive(Default)]
enum State {
    #[default]
    Loading,
    Failed,
    Ready(Value),
}

impl Preview {
    pub(super) fn open_mcp(&mut self, parent: Palette, index: usize, cx: &mut Context<Self>) {
        let State::Ready(data) = &parent.mcp.state else {
            return;
        };
        let page = if parent.page == Mcp {
            McpTools
        } else {
            McpTool
        };
        self.show(page, cx);
        let menu = self.panel.as_mut().unwrap();
        menu.mcp.name = s(&data[index]["name"]).to_owned();
        menu.parent = Some(Box::new(parent));
        self.load_mcp(cx);
    }

    pub(super) fn load_mcp(&mut self, cx: &mut Context<Self>) {
        let menu = self.panel.as_mut().unwrap();
        let request = match menu.page {
            Mcp => json!({"op":"services"}),
            McpTools => json!({"op":"services","args":[menu.mcp.name]}),
            McpTool => json!({"op":"services","args":[menu.server(),menu.mcp.name]}),
            _ => unreachable!(),
        };
        menu.mcp.state = State::Loading;
        let id = menu.input.entity_id();
        let host = self.target;
        menu.search = Some(cx.spawn(async move |view, cx| {
            let data = remote::metadata(host, request).await;
            let _ = view.update(cx, |v, cx| {
                // Reopening even the same service creates a different palette input.
                if let Some(menu) = &mut v.panel
                    && menu.input.entity_id() == id
                {
                    menu.mcp.state = match data {
                        Ok(value) => State::Ready(value),
                        Err(_) => State::Failed,
                    };
                    cx.notify();
                }
            });
        }));
    }
}

impl Palette {
    fn server(&self) -> &str {
        &self.parent.as_ref().unwrap().mcp.name
    }

    pub(super) fn heading(&self) -> SharedString {
        match self.page {
            Sessions | Subagents if self.session_parent.is_some() => "Current subagents".into(),
            Subagents => "All subagents".into(),
            McpTools => format!("{}  /  Tools", self.mcp.name).into(),
            McpTool => format!("{}  /  {}", self.server(), self.mcp.name).into(),
            page => page.title().into(),
        }
    }

    pub(super) fn mcp_ready(&self) -> bool {
        matches!(self.mcp.state, State::Ready(_))
    }

    pub(super) fn mcp_entries(&self, out: &mut Vec<Entry>) {
        let subject = match self.page {
            Mcp => "MCP servers",
            McpTools => "tools",
            McpTool => "tool details",
            _ => unreachable!(),
        };
        match &self.mcp.state {
            State::Loading => out.push(Entry::new(format!("Loading {subject}…"), "", Pick::Info)),
            State::Failed => out.push(Entry::new(
                format!("Could not load {subject}"),
                "Retry",
                Pick::RetryMcp,
            )),
            State::Ready(data) if self.page == McpTool => {
                for arg in rows(&data["arguments"]) {
                    let requirement = if arg["required"] == true {
                        "Required"
                    } else {
                        "Optional"
                    };
                    out.push(
                        Entry::new(
                            s(&arg["name"]),
                            format!("{requirement}  ·  {}", s(&arg["type"])),
                            Pick::Info,
                        )
                        .detail(s(&arg["description"])),
                    );
                }
            }
            State::Ready(data) => {
                for (i, row) in rows(data).iter().enumerate() {
                    let name = s(&row["name"]);
                    let pick = Pick::Mcp(i);
                    out.push(if self.page == Mcp {
                        Entry::new(name, format!("{}  ›", s(&row["source"])), pick)
                    } else {
                        Entry::new(name, "›", pick).detail(s(&row["summary"]))
                    });
                }
            }
        }
    }

    pub(super) fn mcp_description(&self, cx: &App) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let State::Ready(data) = &self.mcp.state else {
            unreachable!();
        };
        let description = s(&data["description"]);
        div()
            .px(unit(12.))
            .py(unit(10.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.mcp.name.clone()),
            )
            .when(!description.is_empty(), |d| {
                d.child(div().mt(unit(6.)).child(description.to_owned()))
            })
            .when(!rows(&data["arguments"]).is_empty(), |d| {
                d.child(
                    div()
                        .mt(unit(15.))
                        .text_size(unit(13.))
                        .text_color(rgb(accent))
                        .child("Arguments"),
                )
            })
    }
}

pub(super) fn argument(entry: Entry) -> Div {
    div()
        .px(unit(12.))
        .py(unit(10.))
        .border_t_1()
        .border_color(rgb(RULE))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(unit(10.))
                .child(div().font_family(chat::MONO).child(entry.title))
                .child(
                    div()
                        .text_size(unit(13.))
                        .text_color(rgb(DIM))
                        .child(entry.hint),
                ),
        )
        .when(!entry.detail.is_empty(), |d| {
            d.child(
                div()
                    .text_size(unit(14.))
                    .text_color(rgb(0xbebebe))
                    .child(entry.detail),
            )
        })
}
