use super::*;

struct Choice {
    name: SharedString,
    detail: SharedString,
    search: String,
}

#[derive(Default)]
pub(crate) struct Catalog {
    items: BTreeMap<SharedString, Choice>,
    loading: bool,
    error: Option<SharedString>,
}

impl Catalog {
    pub(crate) fn request(&mut self, tx: &std::sync::mpsc::Sender<remote::Request>) {
        if !self.loading {
            self.loading = tx.send((live::CATALOG, json!({"op":"catalog"}))).is_ok();
            if !self.loading {
                self.error = Some("Bridge stopped".into());
            }
        }
    }

    pub(crate) fn receive(&mut self, mut reply: Value) {
        self.loading = false;
        if let Some(error) = reply["error"].as_str() {
            self.error = Some(error.into());
            return;
        }
        let data = reply["ok"].take();
        let errors = rows(&data["errors"]);
        self.error = (!errors.is_empty())
            .then(|| errors.iter().map(s).collect::<Vec<_>>().join("\n").into());
        self.items.clear();
        self.extend(data);
    }

    pub(crate) fn extend(&mut self, mut data: Value) {
        if let Value::Object(names) = data["models"].take() {
            for (id, name) in names {
                let id = SharedString::from(commands::model_id(id));
                self.items.entry(id.clone()).or_insert_with(|| {
                    let route = data["routes"][id.as_str()].as_str().unwrap_or(&id);
                    let detail = if route == id.as_str() {
                        id.clone()
                    } else {
                        format!("{route}  ·  {id}").into()
                    };
                    Choice {
                        search: format!("{} {detail}", s(&name)).to_lowercase(),
                        name: s(&name).into(),
                        detail,
                    }
                });
            }
        }
    }

    pub(crate) fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.items.get(id).map_or(id, |m| m.name.as_str())
    }
}

#[derive(Default)]
pub(super) struct List {
    pub(super) ids: Vec<SharedString>,
    pub(super) scroll: UniformListScrollHandle,
}

impl Preview {
    pub(crate) fn filter_models(&mut self, cx: &App) {
        let Some(menu) = &mut self.panel else { return };
        let Some(list) = &mut menu.models else { return };
        let active = list.ids.get(menu.index).cloned();
        let current = if menu.page == DefaultModel {
            &self.settings.model
        } else {
            &self.panes[&self.tabs[self.current].focus].model
        };
        let query = menu.input.read(cx).value().trim().to_lowercase();
        let terms: Vec<_> = query
            .split(|c: char| c == '/' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        let matches = |id: &SharedString| {
            if terms.is_empty() {
                return true;
            }
            let search = self.models.items.get(id).map_or_else(
                || Cow::Owned(id.to_lowercase()),
                |m| Cow::Borrowed(m.search.as_str()),
            );
            terms.iter().all(|term| search.contains(*term))
        };
        let favorites = &self.settings.favorites;
        list.ids.clear();
        list.ids
            .extend(favorites.iter().filter(|id| matches(id)).cloned());
        if !self.models.items.contains_key(current.as_str()) && !current.is_empty() {
            let id = SharedString::from(current);
            if !favorites.contains(&id) && matches(&id) {
                list.ids.push(id);
            }
        }
        list.ids.extend(
            self.models
                .items
                .keys()
                .filter(|id| !favorites.contains(id) && matches(id))
                .cloned(),
        );
        menu.index = active
            .and_then(|id| list.ids.iter().position(|k| k == &id))
            .unwrap_or(0);
        list.scroll.scroll_to_item(menu.index, ScrollStrategy::Top);
    }

    pub(super) fn favorite(&mut self, id: SharedString, w: &mut Window, cx: &mut Context<Self>) {
        let favorites = &mut self.settings.favorites;
        if let Some(i) = favorites.iter().position(|m| m == &id) {
            favorites.remove(i);
        } else {
            favorites.push(id);
        }
        if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
            self.error = Some(e.to_string().into());
        }
        self.filter_models(cx);
        self.refocus(w, cx);
    }

    pub(super) fn model_list(&self, list: &List, max_h: f32, cx: &mut Context<Self>) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let scale = self.settings.scale();
        let count = list.ids.len();
        let row_h = 54.;
        let available =
            (max_h / scale - 38. - if self.models.error.is_some() { 40. } else { 0. }).max(row_h);
        let mut body = div().p(unit(6.));
        if count == 0 {
            body = body.child(
                div()
                    .px(unit(12.))
                    .py(unit(12.))
                    .text_color(rgb(DIM))
                    .child(if self.models.loading {
                        "Searching providers…"
                    } else {
                        "No matches"
                    }),
            );
        } else {
            body = body.child(
                uniform_list(
                    "model-results",
                    count,
                    cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
                        let menu = v.panel.as_ref().unwrap();
                        let list = menu.models.as_ref().unwrap();
                        let current = if menu.page == DefaultModel {
                            &v.settings.model
                        } else {
                            &v.panes[&v.tabs[v.current].focus].model
                        };
                        range
                            .map(|i| {
                                let id = &list.ids[i];
                                let favorite = v.settings.favorites.contains(id);
                                let (name, detail) = match v.models.items.get(id) {
                                    Some(m) => (m.name.clone(), m.detail.clone()),
                                    None => (
                                        id.clone(),
                                        if favorite {
                                            "Saved favorite"
                                        } else {
                                            "Current model"
                                        }
                                        .into(),
                                    ),
                                };
                                let choice = id.clone();
                                let toggle = id.clone();
                                div()
                                    .id(("option", i))
                                    .w_full()
                                    .h(unit(row_h))
                                    .flex()
                                    .items_center()
                                    .gap(unit(10.))
                                    .px(unit(12.))
                                    .rounded(unit(7.))
                                    .when(i == menu.index, |d| d.bg(rgb(0x393939)))
                                    .hover(|d| d.bg(rgb(0x303030)))
                                    .cursor_pointer()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().truncate().child(name))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(unit(13.))
                                                    .text_color(rgb(0xb4b4b4))
                                                    .child(detail),
                                            ),
                                    )
                                    .when(id == current, |d| {
                                        d.child(
                                            div()
                                                .text_size(unit(13.))
                                                .text_color(rgb(accent))
                                                .child("Selected"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(("favorite", i))
                                            .flex_none()
                                            .size(unit(32.))
                                            .rounded(unit(5.))
                                            .text_center()
                                            .line_height(unit(32.))
                                            .text_size(unit(20.))
                                            .text_color(rgb(if favorite { accent } else { DIM }))
                                            .hover(|d| d.bg(rgb(0x484848)).text_color(rgb(FG)))
                                            .child(if favorite { "★" } else { "☆" })
                                            .on_click(cx.listener(move |v, _, w, cx| {
                                                cx.stop_propagation();
                                                v.panel.as_mut().unwrap().index = i;
                                                v.favorite(toggle.clone(), w, cx);
                                            })),
                                    )
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.pick(Pick::Choose(choice.to_string()), w, cx);
                                    }))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&list.scroll)
                .h(unit(available.min(row_h * count as f32)))
                .w_full(),
            );
        }
        if let Some(error) = &self.models.error {
            body = body.child(
                div()
                    .id("catalog-errors")
                    .max_h(unit(40.))
                    .overflow_y_scroll()
                    .px(unit(12.))
                    .text_size(unit(13.))
                    .line_height(unit(20.))
                    .text_color(rgb(0xff9285))
                    .child(error.clone()),
            );
        }
        body.child(
            div()
                .flex()
                .justify_between()
                .px(unit(12.))
                .pt(unit(4.))
                .text_color(rgb(DIM))
                .text_size(unit(13.))
                .child(if self.models.loading {
                    "Loading models…".into()
                } else {
                    format!("{count} model{}", if count == 1 { "" } else { "s" })
                })
                .child(if cfg!(target_os = "macos") {
                    "⌘D  Toggle favorite"
                } else {
                    "Ctrl+D  Toggle favorite"
                }),
        )
    }
}
