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

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Scope {
    #[default]
    All,
    Titles,
    Messages,
}

impl Scope {
    fn parse(self, input: &str) -> (Self, &str) {
        let input = input.trim();
        if let Some(term) = input.strip_prefix("title:") {
            (Self::Titles, term.trim())
        } else if let Some(term) = input.strip_prefix("messages:") {
            (Self::Messages, term.trim())
        } else {
            (self, input)
        }
    }

    fn query(self, input: &str) -> String {
        if input.trim().is_empty() {
            return String::new();
        }
        let (scope, term) = self.parse(input);
        match scope {
            Self::All => query(term),
            Self::Titles => format!("title:{term}"),
            Self::Messages => format!("messages:{term}"),
        }
    }
}

impl Palette {
    fn session_query(&self, cx: &App) -> String {
        self.session_scope.query(self.input.read(cx).value())
    }

    pub(super) fn session_hint(&self, cx: &App) -> &'static str {
        match self.session_scope.parse(self.input.read(cx).value()).0 {
            Scope::All => "Search titles and messages…",
            Scope::Titles => "Search chat titles…",
            Scope::Messages => "Search messages (3+ characters)…",
        }
    }

    pub(crate) fn first_session_page(&self, cx: &App) -> Option<Value> {
        let q = self.session_query(cx);
        (!short_message_search(&q))
            .then(|| session_request(&q, Value::Null, self.session_parent.as_deref()))
    }
}

fn short_message_search(q: &str) -> bool {
    q.strip_prefix("messages:")
        .is_some_and(|term| term.chars().nth(2).is_none())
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

// Desktop and daemon update separately. On older hosts the title can
// still be pinned within loaded pages, and only message hits have snippets.
fn normalize_hits(data: &mut Value, q: &str) {
    let (scope, term) = Scope::All.parse(q);
    if term.is_empty() {
        return;
    }
    let subagents = !data["parent"].is_null();
    let Some(hits) = data["rows"].as_array_mut() else {
        return;
    };
    if scope == Scope::Messages {
        hits.retain(|row| row["snippet"].is_string());
    } else {
        for row in hits.iter_mut() {
            if s(&row["title"]).eq_ignore_ascii_case(term) {
                row["exact"] = true.into();
            }
        }
        // Subagent results have no status groups to promote exact hits.
        if subagents {
            hits.sort_by_key(|row| row["exact"] != true);
        }
    }
}

// Render the last unfiltered first page synchronously on every keystroke.
// A filtered page is never used as the cache: backspace must widen the results.
pub(super) fn recent_matches(recent: &Value, request: &Value) -> Value {
    let q = s(&request["query"]);
    let (scope, term) = Scope::All.parse(q);
    let term = term.to_ascii_lowercase();
    let hits: Vec<_> = rows(&recent["rows"])
        .iter()
        .filter(|r| {
            scope != Scope::Messages
                && recent["parent"] == request["parent"]
                && s(&r["title"]).to_ascii_lowercase().contains(&term)
        })
        .collect();
    let mut result = json!({"query":q,"parent":request["parent"],"rows":hits,"now":recent["now"],"partial":!q.is_empty()});
    normalize_hits(&mut result, q);
    result
}

impl Preview {
    pub(super) fn search_sessions(&mut self, cx: &mut Context<Self>) {
        let menu = self.panel.as_mut().unwrap();
        menu.session
            .edit(!menu.input.read(cx).value().trim().is_empty());
        menu.session_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.visible_sessions.clear();
        cx.notify();
        let Some(request) = menu.first_session_page(cx) else {
            menu.search = None;
            self.session_results = Value::Null;
            return;
        };
        self.session_results = recent_matches(&self.recent_sessions, &request);
        let tx = self.tx.clone();
        let executor = cx.background_executor().clone();
        menu.search = Some(cx.background_executor().spawn(async move {
            executor.timer(std::time::Duration::from_millis(100)).await;
            let q = s(&request["query"]);
            if !q.is_empty() && Scope::All.parse(q).0 == Scope::All {
                let mut preview = request.clone();
                preview["query"] = format!("title:{q}").into();
                preview["preview_for"] = q.into();
                let _ = tx.send((live::SESSIONS, preview));
                executor.timer(std::time::Duration::from_millis(250)).await;
            }
            let _ = tx.send((live::SESSIONS, request));
        }));
    }

    pub(super) fn session_scopes(&self, menu: &Palette, cx: &mut Context<Self>) -> Div {
        let selected = menu.session_scope.parse(menu.input.read(cx).value()).0;
        let accent = crate::Theme::current(cx).accent();
        div()
            .flex()
            .flex_none()
            .items_center()
            .p(unit(2.))
            .rounded(unit(7.))
            .bg(rgb(RULE))
            .text_size(unit(12.))
            .children(
                [
                    (Scope::All, "All"),
                    (Scope::Titles, "Titles"),
                    (Scope::Messages, "Messages"),
                ]
                .map(|(scope, name)| {
                    div()
                        .id(("session-scope", scope as usize))
                        .px(unit(9.))
                        .py(unit(3.))
                        .rounded(unit(5.))
                        .cursor_pointer()
                        .text_color(rgb(DIM))
                        .when(scope == selected, |d| {
                            d.bg(rgb(0x414141)).text_color(rgb(accent))
                        })
                        .when(scope != selected, |d| d.hover(|d| d.text_color(rgb(FG))))
                        .child(name)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            let menu = v.panel.as_mut().unwrap();
                            menu.session_scope = scope;
                            let input = menu.input.read(cx).value();
                            let (_, term) = scope.parse(input);
                            if term != input.trim() {
                                // Strip a manually typed prefix when switching via the buttons.
                                // The input observer will issue the new search.
                                let term = term.to_owned();
                                let len = input.len();
                                menu.input
                                    .update(cx, |field, cx| field.complete(0..len, &term, w, cx));
                            } else {
                                v.search_sessions(cx);
                            }
                            v.refocus(w, cx);
                        }))
                }),
            )
    }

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
        let q = menu.session_query(cx);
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
        normalize_hits(data, &q);
        if data["after"].is_null() {
            // Keep Enter on the same agent when snippets or groups change.
            let prefs = menu
                .session_parent
                .is_none()
                .then_some(&self.settings.session_groups);
            if self.session_results["partial"] == true
                && menu.session.selected.is_none()
                && !rows(&data["rows"]).iter().any(|r| r["exact"] == true)
            {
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
            && self.session_results["loading_after"] == data["after"]
        {
            self.session_results["rows"]
                .as_array_mut()
                .unwrap()
                .append(data["rows"].as_array_mut().unwrap());
            self.session_results["loading_after"] = Value::Null;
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
            self.session_results["loading_after"] = after.clone();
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
            && self.session_results["query"] == menu.session_query(cx)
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
        let q = menu.session_query(cx);
        let list = self.session_view(menu, cx);
        let count = list.lines.len();
        let grouped = menu.session_parent.is_none();
        let filter = menu.session.filter();
        let body = div().p(unit(6.)).when(grouped, |d| {
            d.child(self.session_tabs(filter, list.counts, cx))
        });
        if count == 0 {
            return body.child(div().py(unit(12.)).px(unit(12.)).child(
                if short_message_search(&q) {
                    "Type at least 3 characters to search messages"
                } else if self.session_results["partial"] == true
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
        let needle = Scope::All.parse(&q).1.to_ascii_lowercase();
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
                            let copy_id = id.clone();
                            let row = div()
                                .group("session-row")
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
                            .child(
                                div()
                                    .id(("copy-chat-link", i))
                                    .text_size(unit(12.))
                                    .text_color(rgb(accent))
                                    .invisible()
                                    .group_hover("session-row", |d| d.visible())
                                    .px(unit(5.))
                                    .py(unit(2.))
                                    .rounded(unit(4.))
                                    .hover(|d| d.bg(rgb(RULE)))
                                    .child("Copy link")
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        chat::copy_link(&copy_id, cx);
                                    }),
                            )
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
    fn scope_keeps_terms_and_honors_typed_prefixes() {
        use super::{Scope::*, short_message_search};
        assert_eq!(All.query(" ply icon "), "ply icon");
        assert_eq!(Titles.query(" ply icon "), "title:ply icon");
        assert_eq!(Messages.query(" ply icon "), "messages:ply icon");
        assert_eq!(Messages.query(" title:  icon "), "title:icon");
        assert_eq!(Titles.query("messages: icon"), "messages:icon");
        assert_eq!(Titles.query(""), "");
        assert_eq!(All.query("title:"), "title:");
        assert_eq!(All.query("CI"), "title:CI");
        assert!(short_message_search(&Messages.query("åä")));
        assert!(!short_message_search(&Messages.query("åäö")));
    }

    #[test]
    fn cached_titles_and_legacy_pages_respect_scope_and_exact_rank() {
        let mut page = json!({"rows":[{"title":"PLY ICON FORK"},{"title":"PLY ICON"},{"title":"Other","snippet":"ply icon"}]});
        let recent =
            |q| super::recent_matches(&page, &session_request(q, serde_json::Value::Null, None));
        assert_eq!(recent("title:ply icon")["rows"][1]["exact"], true);
        assert_eq!(recent("messages:ply icon")["rows"], json!([]));
        super::normalize_hits(&mut page, "messages:ply icon");
        assert_eq!(
            page["rows"],
            json!([{"title":"Other","snippet":"ply icon"}])
        );
    }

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
