use super::*;
use jiff::{Timestamp, tz::TimeZone};
use live::{rows, s};

mod chart;

const DAY: i64 = 86_400_000;
const WINDOWS: [(&str, &str); 3] = [("weekly", "Weekly"), ("5h", "5h"), ("fable", "Fable")];
pub(super) const SOFT: u32 = 0xbcbcbc;
pub(super) const GOLD: u32 = 0xe7be82;
const LINE: u32 = 0x383838;
const CODEX: u32 = 0xd4d4d4;

#[derive(Clone, Copy, Default, PartialEq)]
enum Sort {
    Account,
    #[default]
    Remaining,
    Reset,
}

#[derive(Default)]
pub(super) struct Usage {
    pub(super) data: Value,
    pub(super) window: usize,
    sort: Sort,
    descending: bool,
    relative: bool,
}

fn price(usd: &Value, missing: &Value) -> String {
    let amount = usd.as_f64().unwrap_or_default();
    let missing = missing.as_u64().unwrap_or_default();
    if missing == 0 {
        format!("${amount:.6}")
    } else if amount == 0. {
        format!("{missing} unpriced")
    } else {
        format!("${amount:.6} + {missing} unpriced")
    }
}

fn auxiliary(costs: &Value) -> Div {
    let mut section = div().mt(unit(12.)).text_size(unit(13.)).child(rule());
    if costs["error"] == true {
        return section.child(label("Auxiliary costs unavailable", GOLD));
    }
    let week = &costs["7d"];
    section = section.child(row().mt(unit(10.)).child(bold("Auxiliary costs · 7 days")));
    let total = |window: &Value| price(&window["jev_priced_usd"], &window["jev_unpriced_calls"]);
    section = section.child(
        row()
            .mt(unit(6.))
            .flex_wrap()
            .gap(unit(10.))
            .child(bold("Jev API · outside subscription"))
            .child(mono(total(week), GOLD))
            .child(label(format!("Last 24h: {}", total(&costs["24h"])), SOFT)),
    );
    for group in rows(&week["groups"]) {
        let title = match s(&group["purpose"]) {
            "status" => "Status",
            "auto_effort" => "Auto effort",
            "compaction" => "Compaction (API equivalent)",
            other => other,
        };
        let calls = group["calls"].as_u64().unwrap_or_default();
        let unit_name = if calls == 1 { "call" } else { "calls" };
        let mut detail = format!("{calls} {unit_name}");
        if let Some(input) = group["input"].as_u64() {
            detail.push_str(&format!(" · {input} input tokens"));
        }
        section = section.child(
            row()
                .mt(unit(5.))
                .flex_wrap()
                .gap(unit(10.))
                .child(label(title.to_owned(), SOFT))
                .child(label(s(&group["model"]).to_owned(), DIM))
                .child(label(detail, DIM))
                .child(mono(
                    price(&group["priced_usd"], &group["unpriced_calls"]),
                    SOFT,
                )),
        );
    }
    section.child(label("Titles use the main turn · no separate charge", DIM).mt(unit(5.)))
}

fn stamp(ms: i64, format: &str) -> String {
    Timestamp::from_millisecond(ms)
        .map(|t| t.to_zoned(TimeZone::system()).strftime(format).to_string())
        .unwrap_or_else(|_| "—".into())
}

fn reset_time(t: i64, now: i64, relative: bool, format: &str) -> String {
    if !relative {
        return stamp(t, format);
    }
    let sign = if t < now { "−" } else { "+" };
    let minutes = t.abs_diff(now) / 60_000;
    match minutes {
        0 => "Now".into(),
        1..60 => format!("{sign}{minutes}m"),
        60..1440 => format!("{sign}{}h {:02}m", minutes / 60, minutes % 60),
        _ => format!("{sign}{}d {}h", minutes / 1440, minutes / 60 % 24),
    }
}

pub(super) fn row() -> Div {
    div().flex().items_center().w_full().flex_none()
}
pub(super) fn label(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_color(rgb(color))
        .child(text.into())
}
pub(super) fn bold(text: impl Into<SharedString>) -> Div {
    label(text, 0xf5f5f5).font_weight(FontWeight::SEMIBOLD)
}
pub(super) fn mono(text: impl Into<SharedString>, color: u32) -> Div {
    label(text, color)
        .font_family(chat::MONO)
        .text_size(unit(13.))
}
pub(super) fn space() -> Div {
    div().flex_1()
}
pub(super) fn rule() -> Div {
    div().w_full().flex_none().h(px(1.)).bg(rgb(LINE))
}
pub(super) fn card(width: f32, pad: f32) -> Div {
    div()
        .occlude()
        .w(unit(width))
        .px(unit(pad))
        .overflow_hidden()
        .bg(rgb(0x212121))
        .rounded(unit(13.))
        .shadow_xl()
        .border_1()
        .border_color(rgb(0x494949))
        .text_color(rgb(FG))
        .text_size(unit(15.))
        .line_height(unit(20.))
}
fn bubble(text: SharedString) -> Div {
    label(text, FG)
        .font_family(UI)
        .text_size(unit(13.))
        .line_height(unit(19.))
        .px(unit(9.))
        .py(unit(3.))
        .bg(rgb(0x303030))
        .border_1()
        .border_color(rgb(0x535353))
        .rounded(unit(5.))
        .shadow_md()
}
pub(super) struct Tip(pub(super) SharedString);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        bubble(self.0.clone())
    }
}

struct Account<'a> {
    label: &'a str,
    remaining: Option<f64>,
    reset: Option<i64>,
    status: Option<&'static str>,
}

impl Account<'_> {
    fn row(&self, index: usize, pool: &Pool, width: f32) -> impl IntoElement + use<> {
        let reset = self.reset;
        let now = pool.now;
        let relative_time = pool.usage.relative;
        let muted = self.status.is_some() || self.remaining == Some(0.);
        let name = SharedString::from(self.label.to_owned());
        let mut line = row()
            .id(("quota-account", index))
            .h(unit(25.))
            .gap(unit(if width < 360. { 6. } else { 10. }))
            .hover(|d| d.bg(rgb(0x2a2a2a)))
            .child(
                label(name.clone(), if muted { DIM } else { FG })
                    .w(unit((width * 0.18).clamp(74., 115.)))
                    .truncate(),
            )
            .tooltip(move |_, cx| {
                cx.new(|_| {
                    Tip(match reset {
                        Some(t) => format!(
                            "{name}  ·  Reset {}",
                            reset_time(t, now, relative_time, "%a %-d %b %H:%M %Z")
                        )
                        .into(),
                        None => name.clone(),
                    })
                })
                .into()
            });
        if let Some(status) = self.status {
            line = line.child(space()).child(
                label(status, if status == "Stale" { GOLD } else { DIM }).text_size(unit(13.)),
            );
        }
        if let Some(remaining) = self.remaining {
            let ink = if muted {
                DIM
            } else if remaining <= 0.2 {
                GOLD
            } else {
                pool.color
            };
            if self.status.is_none() {
                line = line.child(
                    space()
                        .h(unit(5.))
                        .rounded(unit(2.))
                        .bg(rgb(0x414141))
                        .child(
                            div()
                                .h_full()
                                .rounded(unit(2.))
                                .w(relative(remaining as f32))
                                .bg(rgb(ink)),
                        ),
                );
            }
            line = line.child(
                mono(format!("{:.0}%", remaining * 100.), ink)
                    .w(unit(37.))
                    .text_right(),
            );
        }
        let soon = reset.is_some_and(|t| t > now && t <= now + DAY) && self.status.is_none();
        line.child(
            mono(
                reset.map_or_else(
                    || "—".into(),
                    |t| reset_time(t, now, relative_time, "%a %H:%M"),
                ),
                if soon {
                    GOLD
                } else if reset.is_none() {
                    DIM
                } else {
                    SOFT
                },
            )
            .w(unit(reset_width(width)))
            .text_right(),
        )
    }
}

fn reset_width(width: f32) -> f32 {
    (width * 0.215).clamp(73., 102.)
}

struct Pool<'a> {
    usage: &'a Usage,
    key: &'static str,
    name: &'static str,
    color: u32,
    now: i64,
    series: &'a Value,
    accounts: Vec<Account<'a>>,
    capacity: f64,
    remaining: Option<f64>,
}

impl Usage {
    fn series(&self, key: &str) -> &Value {
        rows(&self.data["series"])
            .iter()
            .find(|v| v["provider"] == key && v["window"] == WINDOWS[self.window].0)
            .unwrap_or(&Value::Null)
    }

    fn pool(&self, key: &'static str, name: &'static str, color: u32, now: i64) -> Pool<'_> {
        let series = self.series(key);
        let agy = key == "gemini";
        let mut accounts = Vec::new();
        let mut capacity = 0.;
        let mut remaining = Some(0.);
        for profile in rows(&self.data["accounts"]) {
            let provider = s(&profile["provider"]);
            if profile["enabled"] != true
                || !(provider == key || agy && matches!(provider, "agy" | "agy2"))
            {
                continue;
            }
            let bucket = rows(&series["accounts"])
                .iter()
                .find(|b| b["id"] == profile["id"])
                .unwrap_or(&Value::Null);
            if !agy && self.window != 0 && bucket.is_null() {
                continue;
            }
            let disabled = bucket["disabled"] == true;
            let fraction = bucket["left"].as_f64().filter(|_| !disabled);
            let status = if disabled {
                Some("Disabled")
            } else if bucket["stale"] == true {
                Some("Stale")
            } else if fraction.is_none() {
                Some("Not reported")
            } else {
                None
            };
            let weight = bucket["weight"].as_f64().unwrap_or_default();
            if !disabled && weight > 0. {
                capacity += weight;
                remaining = remaining
                    .zip(fraction.filter(|_| status.is_none()))
                    .map(|(sum, f)| sum + f * weight);
            }
            accounts.push(Account {
                label: s(&profile["label"]),
                remaining: fraction,
                reset: bucket["reset"].as_i64().filter(|_| !disabled),
                status,
            });
        }
        accounts.sort_by(|a, b| {
            let order = match self.sort {
                Sort::Account => a
                    .label
                    .chars()
                    .flat_map(char::to_lowercase)
                    .cmp(b.label.chars().flat_map(char::to_lowercase)),
                Sort::Remaining => match (a.remaining, b.remaining) {
                    (Some(a), Some(b)) => a.total_cmp(&b),
                    _ => return b.remaining.is_some().cmp(&a.remaining.is_some()),
                },
                Sort::Reset => match (a.reset, b.reset) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    _ => return b.reset.is_some().cmp(&a.reset.is_some()),
                },
            };
            if self.descending {
                order.reverse()
            } else {
                order
            }
        });
        Pool {
            usage: self,
            key,
            name,
            color,
            now,
            series,
            accounts,
            capacity,
            remaining: remaining.filter(|_| capacity > 0.),
        }
    }
}

impl Pool<'_> {
    fn section(&self, width: f32, cx: &Context<Preview>) -> impl IntoElement + use<> {
        let mut panel = div().id(self.key).w(unit(width)).flex_none();
        let group = || div().flex().flex_none().items_center().gap(unit(8.));
        let mut header = row()
            .min_h(unit(35.))
            .flex_wrap()
            .justify_between()
            .gap_x(unit(6.))
            .child(
                group()
                    .child(bold(self.name).text_size(unit(17.)))
                    .child(label(if self.usage.window == 1 { "5h" } else { "7d" }, DIM)),
            );
        if let Some(remaining) = self.remaining {
            header = header.child(
                group()
                    .child(
                        mono(
                            format!("{remaining:.2} / {} remaining", self.capacity),
                            self.color,
                        )
                        .text_size(unit(if width < 380. { 13. } else { 15. }))
                        .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(label(
                        format!("{:.0}%", 100. * remaining / self.capacity),
                        SOFT,
                    )),
            );
        } else {
            let reported = self.accounts.iter().filter(|a| a.status.is_none()).count();
            let detail = if reported > 0 {
                format!("{reported} reporting")
            } else if self.accounts.iter().any(|a| a.status == Some("Stale")) {
                "Stale".into()
            } else if self.accounts.iter().all(|a| a.status == Some("Disabled")) {
                "Disabled".into()
            } else {
                "Not reported".into()
            };
            header = header.child(label(detail, DIM).text_size(unit(13.)));
        }
        panel = panel.child(header);
        if !self.series.is_null() {
            panel = panel.child(self.chart(width, cx));
        }
        let sort = |key, title: &'static str| {
            let active = self.usage.sort == key;
            let arrow = match (active, self.usage.descending) {
                (false, _) => "↕",
                (true, false) => "↑",
                (true, true) => "↓",
            };
            label(format!("{title} {arrow}"), if active { FG } else { DIM })
                .id(title)
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(ACCENT)))
                .on_click(cx.listener(move |v, _, _, cx| {
                    let usage = &mut v.quota;
                    usage.descending = usage.sort == key && !usage.descending;
                    usage.sort = key;
                    cx.notify();
                }))
        };
        panel = panel.child(rule()).child(
            row()
                .h(unit(34.))
                .text_size(unit(13.))
                .child(sort(Sort::Account, "Account"))
                .child(space())
                .child(sort(Sort::Remaining, "Remaining"))
                .child(
                    sort(Sort::Reset, "Resets")
                        .w(unit(reset_width(width) + 10.))
                        .text_right(),
                ),
        );
        for (index, account) in self.accounts.iter().enumerate() {
            panel = panel.child(account.row(index, self, width));
        }
        panel
    }
}

impl Preview {
    fn quota_header(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let link = |page, name: &'static str| {
            label(name, SOFT)
                .id(name)
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(FG)))
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.show(page, cx);
                    v.refocus(w, cx);
                }))
        };
        let mut title = row()
            .h(unit(52.))
            .gap(unit(14.))
            .child(bold("Usage").text_size(unit(19.)))
            .child(space());
        if narrow {
            title = title.child(link(Page::SessionUsage, "Session usage  ↗"));
        } else if let Some(t) = self.quota.data["sampled"].as_i64().filter(|t| *t > 0) {
            title = title.child(label(stamp(t, "%-d %b  ·  %H:%M %Z"), DIM).text_size(unit(13.)));
        }
        title = title.child(
            label("Esc", FG)
                .id("close-usage")
                .text_size(unit(13.))
                .px(unit(8.))
                .py(unit(2.))
                .bg(rgb(0x323232))
                .rounded(unit(5.))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(RULE)))
                .on_click(cx.listener(|v, _, w, cx| {
                    v.panel = None;
                    v.refocus(w, cx);
                })),
        );
        let mut tabs = row().h(unit(37.)).gap(unit(if narrow { 14. } else { 22. }));
        for (index, (_, text)) in WINDOWS.into_iter().enumerate() {
            let active = self.quota.window == index;
            tabs = tabs.child(
                label(text, if active { ACCENT } else { SOFT })
                    .id(("usage-window", index))
                    .line_height(unit(34.))
                    .cursor_pointer()
                    .when(active, |d| d.border_b_1().border_color(rgb(ACCENT)))
                    .hover(|d| d.text_color(rgb(ACCENT)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.quota.window = index;
                        cx.notify();
                    })),
            );
        }
        tabs = tabs.child(space());
        if !narrow {
            tabs = tabs.child(link(Page::SessionUsage, "Session usage  ↗"));
        }
        div()
            .child(title)
            .child(rule())
            .child(tabs.child(link(Page::Accounts, "Accounts  ↗")))
            .child(rule())
    }

    fn quota_body(&self, width: f32, cx: &Context<Self>) -> Div {
        let usage = &self.quota;
        let mut content = div().pt(unit(6.)).pb(unit(12.));
        let now = Timestamp::now()
            .as_millisecond()
            .max(usage.data["now"].as_i64().unwrap_or_default());
        let claude = usage.pool("claude", "Claude", ACCENT, now);
        let codex = usage.pool("codex", "Codex", CODEX, now);
        let gemini = (usage.window != 2)
            .then(|| usage.pool("gemini", "Gemini", ACCENT, now))
            .filter(|pool| !pool.accounts.is_empty());
        let primary = [&claude, &codex]
            .into_iter()
            .filter(|p| !p.accounts.is_empty());
        let count = primary.clone().count() + usize::from(gemini.is_some());
        const MIN_COLUMN: f32 = 330.;
        const GAP: f32 = 26.;
        let fit = ((width + GAP) / (MIN_COLUMN + GAP)) as usize;
        let columns = count.min(fit).max(1);
        let column = ((width + GAP) / columns as f32 - GAP).floor();
        let mut overview = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(unit(GAP))
            .gap_y(unit(14.));
        for pool in primary {
            overview = overview.child(pool.section(column, cx));
        }
        if let Some(gemini) = gemini {
            let width = if count > columns { width } else { column };
            overview = overview.child(gemini.section(width, cx));
        }
        if count == 0 {
            overview = overview.child(
                label(
                    if usage.data.is_null() || usage.data["sampled"] == 0 {
                        "Loading usage…"
                    } else if usage.window == 2 {
                        "No Fable limits reported"
                    } else if usage.window == 1 {
                        "No five-hour limits reported"
                    } else {
                        "No accounts selected"
                    },
                    DIM,
                )
                .py(unit(20.)),
            );
        }
        content = content.child(overview);
        if usage.data["costs"].is_object() {
            content = content.child(auxiliary(&usage.data["costs"]));
        }
        for error in rows(&usage.data["errors"]) {
            content = content.child(
                div()
                    .mt(unit(6.))
                    .text_color(rgb(GOLD))
                    .text_size(unit(13.))
                    .child(s(error).to_owned()),
            );
        }
        content
    }

    pub(super) fn quota_panel(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        let scale = self.settings.scale();
        let viewport = w.viewport_size();
        let width = (f32::from(viewport.width) / scale - 24.)
            .clamp(1., if self.quota.window == 2 { 650. } else { 1440. });
        let height = (f32::from(viewport.height) / scale - 24. - 2. / scale).max(1.);
        let pad = if width < 540. { 12. } else { 22. };
        let inner = width - 2. * pad - 2. / scale;
        let narrow = inner < 455.;
        let header = self.quota_header(narrow, cx);
        let body = self.quota_body(inner.max(280.), cx);
        let mode = if self.quota.relative {
            "┆ Resets: relative"
        } else {
            "┆ Resets: absolute"
        };
        let mut legend = row()
            .h(unit(39.))
            .text_size(unit(13.))
            .gap(unit(8.))
            .child(
                label(mode, GOLD)
                    .id("usage-reset-time")
                    .px(unit(8.))
                    .py(unit(2.))
                    .bg(rgb(0x323232))
                    .rounded(unit(5.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(RULE)))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.quota.relative = !v.quota.relative;
                        cx.notify();
                    })),
            )
            .child(label("·   Gaps = no sample", DIM))
            .child(space());
        if inner >= 590. {
            legend = legend.child(label(
                if self.quota.window == 0 {
                    "Claude in 10× equivalents   ·   Codex in accounts"
                } else {
                    "Remaining accounts   ·   7d history"
                },
                DIM,
            ));
        } else if let Some(t) = self.quota.data["sampled"]
            .as_i64()
            .filter(|t| *t > 0 && narrow && inner >= 355.)
        {
            legend = legend.child(label(stamp(t, "%H:%M %Z"), DIM));
        }
        let card = card(width, pad);
        let scroll = div().id(("usage-scroll", self.quota.window));
        if height < 220. || inner < 280. {
            card.child(
                scroll.max_h(unit(height)).overflow_scroll().child(
                    div()
                        .w(unit(inner.max(280.)))
                        .child(header)
                        .child(body)
                        .child(rule())
                        .child(legend),
                ),
            )
        } else {
            card.child(header)
                .child(
                    scroll
                        .max_h(unit(height - 128. - 3. / scale))
                        .overflow_y_scroll()
                        .child(body),
                )
                .child(rule())
                .child(legend)
        }
    }
}
