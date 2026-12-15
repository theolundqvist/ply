use super::*;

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
    json!({"op":"sessions", "query":query(input), "limit":100, "after":after,"parent":parent})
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
            // Don't move Enter to a different session as snippets arrive.
            if self.session_results["partial"] == true
                && let Some(selected) = rows(&self.session_results["rows"]).get(menu.index)
            {
                menu.index = rows(&data["rows"])
                    .iter()
                    .position(|r| r["id"] == selected["id"])
                    .unwrap_or(0);
                menu.session_scroll
                    .scroll_to_item(menu.index, ScrollStrategy::Top);
            }
            self.session_results = data.take();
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
        }
    }

    pub(super) fn session_rows(&self, menu: &Palette, cx: &App) -> &[Value] {
        if self.session_results["parent"].as_str() == menu.session_parent.as_deref()
            && self.session_results["query"] == query(menu.input.read(cx).value())
        {
            rows(&self.session_results["rows"])
        } else {
            &[]
        }
    }

    pub(super) fn session_list(&self, menu: &Palette, max_h: f32, cx: &mut Context<Self>) -> Div {
        let q = query(menu.input.read(cx).value());
        let count = self.session_rows(menu, cx).len();
        let body = div().p(unit(6.));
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
        let active = menu.index.min(count - 1);
        let parent = menu.session_parent.clone();
        body.child(
            uniform_list(
                "session-results",
                count,
                cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
                    // Take the cursor once, even if layout asks for this range repeatedly.
                    if range.end + 30 >= count && v.session_results["next"].is_object() {
                        let after = v.session_results["next"].take();
                        let _ = v.tx.send((
                            live::SESSIONS,
                            session_request(&q, after, parent.as_deref()),
                        ));
                    }
                    v.visible_sessions = range.clone();
                    let current = &v.panes[&v.tabs[v.current].focus].agent;
                    range
                        .map(|i| {
                            let r = &v.session_results["rows"][i];
                            let id = s(&r["id"]).to_owned();
                            let title = s(&r["title"]);
                            let title = if &id == current {
                                format!("Current  ·  {title}")
                            } else {
                                title.to_owned()
                            };
                            let info = &v.indicators[&id];
                            let indicator = if info["updated"].as_i64() >= r["updated"].as_i64() {
                                Indicator::new(s(&info["runtime"]), s(&info["state"]))
                            } else {
                                Indicator::new(s(&r["state"]), "")
                            };
                            let notice = info["notice"]
                                .as_i64()
                                .max(r["notice"].as_i64())
                                .unwrap_or_default();
                            let indicator = indicator.unread(v.workspace.reads.unread(&id, notice));
                            let mut label = div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(highlight(title, &needle)));
                            if let Some(snippet) = r["snippet"].as_str() {
                                let detail =
                                    snippet.split_whitespace().collect::<Vec<_>>().join(" ");
                                label = label.child(
                                    div()
                                        .text_size(unit(13.))
                                        .text_color(rgb(0xb4b4b4))
                                        .truncate()
                                        .child(highlight(detail, &needle)),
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
                                .when(i == active, |d| d.bg(rgb(0x393939)))
                                .hover(|h| h.bg(rgb(0x303030)))
                                .cursor_pointer();
                            v.with_extensions(
                                row,
                                label,
                                extensions::Session {
                                    agent: &id,
                                    index: i,
                                    indicator,
                                    row: Some(r),
                                },
                                cx,
                            )
                            .id(("option", i))
                            .on_click(cx.listener(
                                move |v, _, w, cx| v.pick(Pick::Session(id.clone()), w, cx),
                            ))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&menu.session_scroll)
            .h(unit(
                (max_h / self.settings.scale() - 12.).min(height * count as f32),
            ))
            .w_full(),
        )
    }
}

fn highlight(value: String, needle: &str) -> StyledText {
    if needle.is_empty() {
        return StyledText::new(value);
    }
    let source = value.to_ascii_lowercase();
    StyledText::new(value).with_highlights(source.match_indices(needle).map(|(i, matched)| {
        (
            i..i + matched.len(),
            HighlightStyle {
                color: Some(rgb(ACCENT).into()),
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
        assert_eq!(page["parent"], "parent");
        assert_eq!(page["query"], "title:CI");
        assert_eq!(page["after"], cursor);
        assert_eq!(page["limit"], 100);
    }
}
