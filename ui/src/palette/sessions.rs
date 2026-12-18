use super::*;

mod groups;
pub(crate) use groups::SessionGroups;
pub(super) use groups::SessionState;
use groups::{Filter, Group, Line, List};

impl Render for Group {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = crate::Theme::current(cx).accent();
        div()
            .px(unit(10.))
            .py(unit(4.))
            .rounded_sm()
            .bg(rgb(RULE))
            .text_size(unit(13.))
            .text_color(rgb(accent))
            .child(self.label())
    }
}

// Trigram search cannot index shorter strings. Don't queue a scan of every
// message while the user is still typing.
fn query(input: &str) -> String {
    let input = input.trim();
    if !input.is_empty() && input.chars().nth(2).is_none() {
        format!("title:{input}")
    } else {
        input.into()
    }
}

pub(crate) fn session_request(input: &str, after: Value, parent: Option<&str>) -> Value {
    json!({"op":"sessions", "query":query(input), "limit":100, "after":after,"parent":parent,"grouped":parent.is_none()})
}

// Older daemons omit the parent field and return top-level sessions even
// for a scoped request. Never display those rows as children.
fn needs_directory(parent: Option<&str>, data: &Value) -> bool {
    parent.is_some() && data.get("parent").is_none()
}

// Render the last unfiltered first page synchronously on every keystroke.
// A filtered page is never used as the cache: backspace must widen the results.
pub(super) fn recent_matches(recent: &Value, request: &Value) -> Value {
    let q = s(&request["query"]);
    let term = q
        .strip_prefix("title:")
        .unwrap_or(q)
        .trim()
        .to_ascii_lowercase();
    let hits: Vec<_> = rows(&recent["rows"])
        .iter()
        .filter(|r| {
            recent["parent"] == request["parent"]
                && s(&r["title"]).to_ascii_lowercase().contains(&term)
        })
        .collect();
    json!({"query":q,"parent":request["parent"],"rows":hits,"now":recent["now"],"partial":!q.is_empty()})
}

impl Preview {
    pub(crate) fn session_reply(&mut self, data: &mut Value, cx: &App) {
        let Some(menu) = self
            .panel
            .as_mut()
            .filter(|m| m.page == Sessions)
            .or(self.background_search.as_mut())
        else {
            return;
        };
        if needs_directory(menu.session_parent.as_deref(), data) {
            menu.page = Subagents;
            menu.search = None;
            self.poll();
            return;
        }
        if data["parent"].as_str() != menu.session_parent.as_deref() {
            return;
        }
        let q = query(menu.input.read(cx).value());
        if data["query"] == "" && data["after"].is_null() && data["rows"].is_array() {
            self.recent_sessions = data.clone();
            // Typing can beat the initial page back from the host.
            if !q.is_empty()
                && self.session_results["partial"] == true
                && rows(&self.session_results["rows"]).is_empty()
            {
                self.session_results = recent_matches(data, &self.session_results);
            }
        }
        if data["query"] != q
            || (data["partial"] == true
                && (self.session_results["partial"] != true || data["error"].is_string()))
        {
            return;
        }
        if data["error"].is_string() {
            if self.session_results["query"] != q
                || self.session_results["parent"] != data["parent"]
            {
                self.session_results = json!({"query":q,"parent":data["parent"],"rows":[]});
            }
            self.session_results["partial"] = false.into();
            self.session_results["error"] = data["error"].take();
            return;
        }
        if data["after"].is_null() {
            // Keep Enter on the same agent when snippets or groups change.
            let prefs = menu
                .session_parent
                .is_none()
                .then_some(&self.settings.session_groups);
            if self.session_results["partial"] == true && menu.session.selected.is_none() {
                let old = rows(&self.session_results["rows"]);
                let list = List::build(old, &self.workspace.reads, &menu.session, prefs);
                if let Some(i) = list.active.and_then(|pos| list.lines[pos].index()) {
                    menu.session.selected = Some(s(&old[i]["id"]).to_owned());
                }
            }
            self.session_results = data.take();
            if menu.session.selected.is_some() {
                let list = List::build(
                    rows(&self.session_results["rows"]),
                    &self.workspace.reads,
                    &menu.session,
                    prefs,
                );
                menu.session_scroll
                    .scroll_to_item(list.active.unwrap_or(0), ScrollStrategy::Nearest);
            }
        } else if self.session_results["parent"] == data["parent"]
            && self.session_results["query"] == data["query"]
            && rows(&self.session_results["rows"])
                .last()
                .is_some_and(|last| {
                    last["id"] == data["after"]["id"] && last["updated"] == data["after"]["updated"]
                })
        {
            self.session_results["rows"]
                .as_array_mut()
                .unwrap()
                .append(data["rows"].as_array_mut().unwrap());
            self.session_results["next"] = data["next"].take();
        } else {
            return;
        }
        // Drain the Ply directory even if the current filter hides every row.
        // Search and older hosts can return thousands of archived sessions;
        // keep those paged instead.
        if q.is_empty() && self.session_results["grouped"] == true {
            self.more_sessions();
        }
    }

    fn more_sessions(&mut self) {
        if self.session_results["next"].is_object() {
            let after = self.session_results["next"].take();
            let request = session_request(
                s(&self.session_results["query"]),
                after,
                self.session_results["parent"].as_str(),
            );
            let _ = self.tx.send((live::SESSIONS, request));
        }
    }

    fn session_view(&self, menu: &Palette, cx: &App) -> List {
        let rows = if self.session_results["parent"].as_str() == menu.session_parent.as_deref()
            && self.session_results["query"] == query(menu.input.read(cx).value())
        {
            rows(&self.session_results["rows"])
        } else {
            &[]
        };
        List::build(
            rows,
            &self.workspace.reads,
            &menu.session,
            menu.session_parent
                .is_none()
                .then_some(&self.settings.session_groups),
        )
    }

    fn session_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.panel {
            self.visible_sessions.clear();
            menu.session.set_filter(filter);
            menu.session_scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        }
    }

    pub(super) fn session_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let menu = self.panel.as_ref().unwrap();
        if key == "tab" && menu.session_parent.is_none() {
            self.session_filter(menu.session.filter().cycle(w.modifiers().shift), cx);
            return;
        }
        let list = self.session_view(menu, cx);
        let Some(pos) = (if key == "enter" {
            list.active
        } else {
            list.step(key == "up")
        }) else {
            return;
        };
        let i = list.lines[pos].index().unwrap();
        let id = s(&self.session_results["rows"][i]["id"]).to_owned();
        if key == "enter" {
            self.pick(Pick::Session(id), w, cx);
        } else {
            menu.session_scroll
                .scroll_to_item(pos, ScrollStrategy::Nearest);
            self.panel.as_mut().unwrap().session.selected = Some(id);
            cx.notify();
        }
    }

    fn session_tabs(&self, filter: Filter, counts: [usize; 3], cx: &mut Context<Self>) -> Div {
        let accent = crate::Theme::current(cx).accent();
        div()
            .flex()
            .items_center()
            .h(unit(36.))
            .px(unit(6.))
            .gap(unit(4.))
            .text_size(unit(13.))
            .children(Filter::TABS.map(|(tab, name)| {
                div()
                    .id(("session-tab", tab as usize))
                    .cursor_pointer()
                    .rounded(unit(6.))
                    .px(unit(10.))
                    .py(unit(3.))
                    .text_color(rgb(DIM))
                    .when(tab == filter, |d| {
                        d.bg(rgb(0x383838)).text_color(rgb(accent))
                    })
                    .hover(|d| d.bg(rgb(RULE)))
                    .child(format!("{name}  {}", counts[tab as usize]))
                    .on_click(cx.listener(move |v, _, _, cx| v.session_filter(tab, cx)))
            }))
            .child(div().flex_1())
            .when(self.session_results["next"].is_object(), |d| {
                // A filtered or collapsed page may have no scrollable rows.
                d.child(
                    div()
                        .id("more-sessions")
                        .cursor_pointer()
                        .text_color(rgb(accent))
                        .px(unit(8.))
                        .child("Load more")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.more_sessions();
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .text_color(rgb(DIM))
                    .text_size(unit(12.))
                    .pr(unit(6.))
                    .child("Tab  Switch"),
            )
    }

    fn save_groups(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
            self.error = Some(e.to_string().into());
        }
        cx.notify();
    }

    fn session_header(
        group: Group,
        count: usize,
        closed: bool,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(("session-group", group as usize))
            .flex()
            .items_center()
            .w_full()
            .h(unit(height))
            .px(unit(12.))
            .gap(unit(9.))
            .rounded(unit(6.))
            .text_size(unit(13.))
            .text_color(rgb(DIM))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x303030)))
            .child(if closed { "▸" } else { "▾" })
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(FG))
                    .child(group.label()),
            )
            .child(count.to_string())
            .child(div().flex_1().h(px(1.)).bg(rgb(RULE)))
            .child("⠿")
            .on_click(cx.listener(move |v, _, _, cx| {
                if let Some(menu) = &mut v.panel {
                    if menu.session.toggle(&mut v.settings.session_groups, group) {
                        v.save_groups(cx);
                    }
                    cx.notify();
                }
            }))
            .on_drag(group, |group, _, _, cx| cx.new(|_| *group))
            .drag_over::<Group>(|d, _, _, cx| {
                d.bg(rgb(RULE))
                    .text_color(rgb(crate::Theme::current(cx).accent()))
            })
            .on_drop(cx.listener(move |v, from: &Group, _, cx| {
                if *from != group {
                    v.settings.session_groups.move_to(*from, group);
                    v.save_groups(cx);
                }
            }))
            .into_any_element()
    }

    pub(super) fn session_list(&self, menu: &Palette, max_h: f32, cx: &mut Context<Self>) -> Div {
        let q = query(menu.input.read(cx).value());
        let list = self.session_view(menu, cx);
        let count = list.lines.len();
        let grouped = menu.session_parent.is_none();
        let filter = menu.session.filter();
        let body = div().p(unit(6.)).when(grouped, |d| {
            d.child(self.session_tabs(filter, list.counts, cx))
        });
        if count == 0 {
            return body.child(div().py(unit(12.)).px(unit(12.)).child(
                if self.session_results["partial"] == true
                    || self.session_results["parent"].as_str() != menu.session_parent.as_deref()
                    || self.session_results["query"] != q
                {
                    "Searching…"
                } else if q.is_empty() && menu.session_parent.is_some() {
                    "None"
                } else if self.session_results["error"].is_string() {
                    "Search failed. Edit your query to retry."
                } else if self.session_results["next"].is_object() {
                    "No matches in loaded sessions"
                } else if filter == Filter::Unread {
                    "No unread sessions"
                } else if filter == Filter::Read {
                    "No read sessions"
                } else if q.is_empty() {
                    "No sessions"
                } else {
                    "No matches"
                },
            ));
        }
        let height = if q.is_empty() || q.starts_with("title:") {
            30.
        } else {
            50.
        };
        let needle = q
            .strip_prefix("title:")
            .unwrap_or(&q)
            .trim()
            .to_ascii_lowercase();
        body.child(
            uniform_list(
                "session-results",
                count,
                cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
                    if range.end + 30 >= count && (!grouped || count > 30) {
                        v.more_sessions();
                    }
                    v.visible_sessions = list.lines[range.clone()]
                        .iter()
                        .filter_map(Line::index)
                        .collect();
                    let current = &v.panes[&v.tabs[v.current].focus].agent;
                    let accent = crate::Theme::current(cx).accent();
                    range
                        .map(|pos| {
                            let (i, indicator) = match list.lines[pos] {
                                Line::Header {
                                    group,
                                    count,
                                    closed,
                                } => return Self::session_header(group, count, closed, height, cx),
                                Line::Agent(i, indicator) => (i, indicator),
                            };
                            let r = &v.session_results["rows"][i];
                            let id = s(&r["id"]).to_owned();
                            let title = v.settings.chat_title(s(&r["title"]));
                            let title = if &id == current {
                                format!("Current  ·  {title}")
                            } else {
                                title.into_owned()
                            };
                            let mut label = div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(highlight(title, &needle, accent)));
                            if let Some(snippet) = r["snippet"].as_str() {
                                let detail =
                                    snippet.split_whitespace().collect::<Vec<_>>().join(" ");
                                label = label.child(
                                    div()
                                        .text_size(unit(13.))
                                        .text_color(rgb(0xb4b4b4))
                                        .truncate()
                                        .child(highlight(detail, &needle, accent)),
                                );
                            }
                            let row = div()
                                .w_full()
                                .h(unit(height))
                                .flex()
                                .items_center()
                                .gap(unit(12.))
                                .px(unit(12.))
                                .rounded(unit(7.))
                                .when(Some(pos) == list.active, |d| d.bg(rgb(0x393939)))
                                .hover(|h| h.bg(rgb(0x303030)))
                                .cursor_pointer();
                            v.with_extensions(
                                row,
                                Some(label),
                                extensions::Session {
                                    agent: &id,
                                    index: i,
                                    indicator,
                                    row: Some(r),
                                },
                                cx,
                            )
                            .id(("option", i))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.pick(Pick::Session(id.clone()), w, cx)
                            }))
                            .into_any_element()
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&menu.session_scroll)
            .h(unit(
                (max_h / self.settings.scale() - if grouped { 48. } else { 12. })
                    .min(height * count as f32)
                    .max(height),
            ))
            .w_full(),
        )
    }
}

fn highlight(value: String, needle: &str, accent: u32) -> StyledText {
    if needle.is_empty() {
        return StyledText::new(value);
    }
    let source = value.to_ascii_lowercase();
    StyledText::new(value).with_highlights(source.match_indices(needle).map(|(i, matched)| {
        (
            i..i + matched.len(),
            HighlightStyle {
                color: Some(rgb(accent).into()),
                ..Default::default()
            },
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::{json, needs_directory, query, session_request};

    #[test]
    fn only_legacy_scoped_replies_need_the_directory() {
        let old = json!({"query":"", "rows":[{"id":"root"}]});
        assert!(needs_directory(Some("root"), &old));
        assert!(!needs_directory(None, &old));
        for parent in [json!(null), json!("other"), json!("root")] {
            assert!(!needs_directory(
                Some("root"),
                &json!({"parent":parent,"rows":[]})
            ));
        }
    }

    #[test]
    fn recent_titles_are_immediate_scoped_and_never_page_the_unfiltered_list() {
        let page = json!({"now":123,"rows":[{"title":"Open tracking"},{"title":"Open mail"}],"next":{"id":"b"}});
        let find = |q, parent| {
            super::recent_matches(&page, &session_request(q, serde_json::Value::Null, parent))
        };
        let hits = find("open TRACK", None);
        assert_eq!(hits["rows"], json!([{"title":"Open tracking"}]));
        assert_eq!(hits["partial"], true);
        assert!(hits["next"].is_null());
        assert_eq!(find("title:op", None)["rows"], page["rows"]);
        assert_eq!(find("open", Some("parent"))["rows"], json!([]));
    }

    #[test]
    fn short_queries_use_titles_and_paging_preserves_the_search() {
        assert_eq!(query("  "), "");
        assert_eq!(query(" CI "), "title:CI");
        assert_eq!(query("åä"), "title:åä");
        assert_eq!(query("åäö"), "åäö");
        let cursor = json!({"updated":123,"id":"a"});
        let page = session_request(&query("CI"), cursor.clone(), Some("parent"));
        assert_eq!(
            session_request("", serde_json::Value::Null, None)["grouped"],
            true
        );
        assert_eq!(page["grouped"], false);
        assert_eq!(page["parent"], "parent");
        assert_eq!(page["query"], "title:CI");
        assert_eq!(page["after"], cursor);
        assert_eq!(page["limit"], 100);
    }
}
