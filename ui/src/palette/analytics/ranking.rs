use super::*;

fn n(v: &Value) -> f64 {
    v.as_f64().unwrap_or_default()
}
fn usd(v: &Value) -> String {
    let missing = n(&v["unpriced"]);
    if missing > 0. && missing == n(&v["calls"]) {
        return "—".into();
    }
    format!(
        "{}{}",
        if missing > 0. { "≥" } else { "" },
        amount(n(&v["priced_usd"]), true)
    )
}
fn name(agent: &Value) -> String {
    let title = s(&agent["title"]).trim();
    if title.is_empty() {
        s(&agent["id"]).to_owned()
    } else {
        title.to_owned()
    }
}
fn cell(text: impl Into<SharedString>, width: f32, color: u32) -> Div {
    small(text, color).w(unit(width)).text_right()
}
fn columns(t: &Value) -> Div {
    let mut line = div().flex().gap(unit(10.)).items_center();
    for (heading, key, width, ink) in [
        ("Calls", "calls", 58., FG),
        ("Cached", "cached_usd", 78., USAGE[0].1),
        ("Uncached", "uncached_usd", 78., USAGE[1].1),
        ("Output", "output_usd", 78., USAGE[2].1),
        ("Total", "priced_usd", 86., FG),
    ] {
        let text = if t.is_null() {
            heading.into()
        } else if key == "calls" {
            t[key].to_string()
        } else if key == "priced_usd" {
            usd(t)
        } else if (n(&t["unsplit_usd"]) > 0. || n(&t["unpriced"]) > 0.) && n(&t[key]) == 0. {
            "—".into()
        } else {
            amount(n(&t[key]), true)
        };
        line = line.child(cell(text, width, if t.is_null() { DIM } else { ink }));
    }
    line
}
fn breakdown(t: &Value) -> Div {
    let mut line = row().gap(unit(14.)).flex_wrap();
    for (i, key) in ["cached", "uncached", "output", "unsplit"]
        .iter()
        .enumerate()
    {
        let cost = n(&t[format!("{key}_usd")]);
        if i == 3 && cost == 0. {
            continue;
        }
        let mut label = format!("{} {}", USAGE[i].0, amount(cost, true));
        if i != 3 {
            let count = n(&t[key]);
            let formatted = if count >= 1e9 {
                format!("{:.2}B", count / 1e9)
            } else {
                tokens(&t[key])
            };
            label.push_str(&format!(" · {formatted} tokens"));
        }
        line = line.child(small(label, USAGE[i].1));
    }
    line
}

impl Panel {
    pub(super) fn ranking_view(&self, report: &Value, inner: f32, cx: &Context<Preview>) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let total = &report["total"];
        let sessions = rows(&report["sessions"]);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(unit(7.))
            .w(unit(inner.max(790.)));
        if sessions.is_empty() {
            return body.child(small("No recorded requests in this window.", DIM));
        }
        let mut share = usd(&report["subagents"]);
        let sum = n(&total["priced_usd"]);
        if sum > 0. {
            share.push_str(&format!(
                " ({:.0}%)",
                100. * n(&report["subagents"]["priced_usd"]) / sum
            ));
        }
        body = body
            .child(
                row()
                    .gap(unit(10.))
                    .child(
                        bold(usd(total))
                            .text_color(rgb(accent))
                            .text_size(unit(24.)),
                    )
                    .child(small(
                        format!(
                            "API equivalent  ·  {} calls  ·  {} sessions",
                            total["calls"], report["session_count"]
                        ),
                        FG,
                    ))
                    .child(space())
                    .child(small(format!("From subagents  {share}"), FG)),
            )
            .child(breakdown(total));
        if let Some(models) = report["models"].as_object() {
            let mut ranked: Vec<_> = models.iter().collect();
            ranked.sort_by(|(_, a), (_, b)| n(&b["priced_usd"]).total_cmp(&n(&a["priced_usd"])));
            let mut line = row()
                .gap(unit(14.))
                .flex_wrap()
                .child(small("Top models", DIM));
            for (route, usage) in ranked.into_iter().take(3) {
                let model = route.split_once('/').map_or(route.as_str(), |(_, m)| m);
                line = line.child(small(format!("{model}  {}", usd(usage)), FG));
            }
            body = body.child(line);
        }
        let mut note = format!(
            "Top {} by cost, including nested subagents  ·  Not a quota reading",
            sessions.len()
        );
        if n(&total["unpriced"]) > 0. || n(&total["incomplete_tokens"]) > 0. {
            append(
                &mut note,
                &format!(
                    "{} unpriced · {} missing token counts",
                    total["unpriced"], total["incomplete_tokens"]
                ),
            );
        }
        body = body.child(small(note, DIM)).child(rule()).child(
            row()
                .gap(unit(10.))
                .px(unit(9.))
                .child(small("Session  ·  Click to expand", DIM))
                .child(space())
                .child(cell("Root", 73., DIM))
                .child(cell("Subagents", 110., DIM))
                .child(columns(&Value::Null)),
        );
        let peak = n(&sessions[0]["total"]["priced_usd"]);
        for (i, session) in sessions.iter().enumerate() {
            let root = &session["root"];
            let total = &session["total"];
            let root_id = s(&root["id"]).to_owned();
            let expanded = self.expanded.as_ref() == Some(&root_id);
            let mut bar = div()
                .flex()
                .h(unit(3.))
                .w_full()
                .rounded(unit(2.))
                .overflow_hidden();
            if peak > 0. {
                for (j, key) in ["cached_usd", "uncached_usd", "output_usd", "unsplit_usd"]
                    .iter()
                    .enumerate()
                {
                    bar = bar.child(
                        div()
                            .h_full()
                            .w(gpui::relative((n(&total[*key]) / peak) as f32))
                            .bg(rgb(USAGE[j].1)),
                    );
                }
            }
            let count = n(&session["subagent_count"]) as usize;
            let children = if count == 0 {
                "—".into()
            } else {
                format!("{count} · {}", usd(&session["subagents"]))
            };
            let header = row()
                .gap(unit(10.))
                .px(unit(9.))
                .h(unit(40.))
                .rounded(unit(5.))
                .id(("rank", i))
                .cursor_pointer()
                .when(expanded, |d| d.bg(rgb(0x303b32)))
                .hover(|d| d.bg(rgb(RULE)))
                .child(small(if expanded { "▾" } else { "▸" }, accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(unit(5.))
                        .child(small(name(root), FG).truncate())
                        .child(bar),
                )
                .child(cell(usd(root), 73., FG))
                .child(cell(children, 110., DIM))
                .child(columns(total))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.panel.as_mut().unwrap().analytics.expanded =
                        (!expanded).then(|| root_id.clone());
                    cx.notify();
                }));
            body = body.child(header);
            if !expanded {
                continue;
            }
            let agents = rows(&session["top_subagents"]);
            let mut detail=div().flex().flex_col().px(unit(9.)).gap(unit(5.)).pb(unit(9.))
                .child(breakdown(total))
                .child(small(format!("Root and {} of {count} subagents by direct cost  ·  Click for full timeline",agents.len()),DIM));
            for (j, agent) in std::iter::once(root).chain(agents).enumerate() {
                let title = name(agent);
                let id = s(&agent["id"]).to_owned();
                let label = if j == 0 {
                    "Root".to_owned()
                } else {
                    format!("#{j}")
                };
                detail = detail.child(
                    row()
                        .gap(unit(10.))
                        .h(unit(27.))
                        .rounded(unit(4.))
                        .id(("contributor", j))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(RULE)))
                        .child(cell(label, 40., DIM))
                        .child(small(title.clone(), FG).flex_1().min_w_0().truncate())
                        .child(small(id.chars().take(8).collect::<String>(), DIM))
                        .child(columns(agent))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.panel.as_mut().unwrap().analytics.detail =
                                Some((id.clone(), title.clone()));
                            v.load_analytics(cx);
                            cx.notify();
                        })),
                );
            }
            body = body.child(detail).child(rule());
        }
        body
    }
}
