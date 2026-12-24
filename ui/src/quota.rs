use super::*;
use crate::target::Target;
use jiff::{Timestamp, tz::TimeZone};
use live::{rows, s};
use std::sync::Arc;

mod chart;
#[path = "../../shared/quota.rs"]
mod freshness;
mod jev;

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
    pub(super) data: Arc<Value>,
    loading: bool,
    pub(super) window: usize,
    sort: Sort,
    descending: bool,
    relative: bool,
    cost_day: bool,
    resetting: bool,
    pub(super) awaiting_sample: Option<String>,
    reset_message: Option<String>,
    pub(super) sign_in: Option<String>,
    pub(super) local_login_pending: bool,
    updating_credits: bool,
    credits_error: Option<String>,
}

fn cache(target: Target) -> std::path::PathBuf {
    target.path().with_file_name("usage.json")
}

impl Usage {
    pub(super) fn cached(target: Target) -> Self {
        let mut usage = Self::default();
        if let Some(data) = std::fs::read(cache(target))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        {
            usage.data = Arc::new(data);
        }
        usage
    }

    pub(super) fn needs_sample(&self) -> bool {
        let now = Timestamp::now().as_millisecond();
        self.data["sampled"]
            .as_i64()
            .is_none_or(|t| now - t >= freshness::INTERVAL)
    }

    fn receive(&mut self, target: Target, data: Value, cx: &Context<Preview>) {
        if data["sampled"] != self.data["sampled"] {
            self.awaiting_sample = None;
        }
        self.data = Arc::new(data);
        let data = self.data.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = save(target, &data) {
                    eprintln!("saving usage: {e}");
                }
            })
            .detach();
    }
}

fn save(target: Target, data: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let path = cache(target);
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&serde_json::to_vec(data)?)?;
    tmp.persist(path)?;
    Ok(())
}

impl Preview {
    pub(super) fn request_quota(&mut self, request: Value, cx: &mut Context<Self>) {
        let read = request["op"] == "quota";
        if read && std::mem::replace(&mut self.quota.loading, true) {
            return;
        }
        let target = self.target;
        cx.spawn(async move |view, cx| {
            let result = remote::metadata(target, request).await;
            let _ = view.update(cx, |v, cx| {
                if read {
                    v.quota.loading = false;
                }
                match result {
                    Ok(data) if data.is_object() => {
                        if v.quota.data["accounts"].is_array()
                            && rows(&data["accounts"]).len() > rows(&v.quota.data["accounts"]).len()
                        {
                            v.models.request(&v.tx);
                        }
                        v.quota.receive(target, data, cx);
                    }
                    Ok(_) => {}
                    Err(error) => v.error = Some(error.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn credit_amount(amount: f64) -> String {
    if amount > 0. && amount < 0.01 {
        return "<0.01".into();
    }
    let mut text = format!("{amount:.2}");
    for i in (1..text.len() - 3).rev().skip(2).step_by(3) {
        text.insert(i, ',');
    }
    text
}

impl Usage {
    fn credit_panel(&self, cx: &Context<Preview>) -> Div {
        let setting = &self.data["codexCredits"];
        let enabled = setting["enabled"] == true;
        let available = setting["available"] == true;
        let mut balances = div().text_size(unit(13.));
        let mut total = 0.;
        let mut partial = false;
        for profile in rows(&self.data["accounts"])
            .iter()
            .filter(|a| a["provider"] == "codex")
        {
            let balance = profile["creditBalance"].as_f64();
            total += balance.unwrap_or_default();
            partial |= balance.is_none();
            balances = balances.child(
                row()
                    .h(unit(23.))
                    .gap(unit(8.))
                    .child(
                        label(s(&profile["label"]).to_owned(), SOFT)
                            .flex_1()
                            .truncate(),
                    )
                    .child(mono(
                        balance.map(credit_amount).unwrap_or_else(|| "—".into()),
                        FG,
                    )),
            );
        }
        let sum = if !available {
            "Unavailable".into()
        } else {
            format!(
                "{}{}",
                if partial { "≥ " } else { "" },
                credit_amount(total)
            )
        };
        let active = (enabled || available) && !self.updating_credits;
        let toggle = row()
            .id("astra-credits")
            .h(unit(37.))
            .text_size(unit(14.))
            .child(label(
                "Use credits for Astra",
                if active { FG } else { DIM },
            ))
            .child(space())
            .child(
                bold(if self.updating_credits {
                    "…"
                } else if enabled {
                    "On"
                } else {
                    "Off"
                })
                .w(unit(44.))
                .line_height(unit(23.))
                .text_center()
                .rounded(unit(12.))
                .bg(rgb(if enabled { GOLD } else { LINE }))
                .when(enabled, |d| d.text_color(rgb(0x191919))),
            )
            .when(active, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(rgb(0x2a2a2a)))
                    .on_click(cx.listener(move |v, _, w, cx| v.toggle_credits(!enabled, w, cx)))
            });
        div()
            .mt(unit(12.))
            .child(rule())
            .child(
                row()
                    .h(unit(35.))
                    .child(bold("Paid Codex credits"))
                    .child(space())
                    .child(mono(sum, GOLD)),
            )
            .child(balances)
            .child(toggle)
            .child(label("After all Codex plans run out · Host-wide", DIM).text_size(unit(12.)))
            .when_some(self.credits_error.clone(), |d, error| {
                d.child(
                    div()
                        .text_size(unit(13.))
                        .text_color(rgb(GOLD))
                        .child(error),
                )
            })
    }
}

fn price(usd: &Value, missing: &Value) -> String {
    let amount = usd.as_f64().unwrap_or_default();
    let partial = missing.as_u64().unwrap_or_default() > 0;
    if partial && amount == 0. {
        return "—".into();
    }
    let prefix = if partial { "≥" } else { "" };
    if amount == 0. || amount >= 1. {
        format!("{prefix}${amount:.2}")
    } else {
        format!("{prefix}${amount:.6}")
    }
}

fn auxiliary(usage: &Usage, width: f32, cx: &Context<Preview>) -> Div {
    let costs = &usage.data["costs"];
    if costs["error"] == true {
        return label("Auxiliary costs unavailable", GOLD);
    }
    let period = if usage.cost_day { "24h" } else { "7d" };
    let data = &costs[period];
    let groups = rows(&data["groups"]);
    let mut jev: Vec<_> = groups
        .iter()
        .filter(|g| g["billing"] == "jev_api")
        .collect();
    let amount = |g: &Value| g["priced_usd"].as_f64().unwrap_or_default();
    jev.sort_by(|a, b| amount(b).total_cmp(&amount(a)));
    let total = data["jev_priced_usd"].as_f64().unwrap_or_default();
    let mut switch = div()
        .flex()
        .flex_none()
        .rounded(unit(6.))
        .p(unit(2.))
        .bg(rgb(0x191919));
    for key in ["24h", "7d"] {
        let active = key == period;
        switch = switch.child(
            label(key, if active { FG } else { DIM })
                .id(key)
                .w(unit(41.))
                .line_height(unit(23.))
                .text_center()
                .rounded(unit(4.))
                .when(active, |d| d.bg(rgb(0x404040)))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(0xffffff)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.quota.cost_day = key == "24h";
                    cx.notify();
                })),
        );
    }
    let mut panel = div()
        .w_full()
        .p(unit(15.))
        .rounded(unit(10.))
        .border_1()
        .border_color(rgb(0x414141))
        .bg(rgb(0x272727))
        .text_size(unit(13.))
        .child(
            row()
                .gap(unit(9.))
                .child(bold("Jev API").text_size(unit(16.)))
                .when(width >= 335., |r| r.child(label("Billed separately", DIM)))
                .child(space())
                .child(switch),
        );
    let calls: u64 = jev.iter().filter_map(|g| g["calls"].as_u64()).sum();
    let input: u64 = jev.iter().filter_map(|g| g["input"].as_u64()).sum();
    let missing = data["jev_unpriced_calls"].as_u64().unwrap_or_default();
    let mut summary = row()
        .mt(unit(12.))
        .gap_x(unit(12.))
        .flex_wrap()
        .justify_between()
        .child(
            bold(price(&data["jev_priced_usd"], &data["jev_unpriced_calls"]))
                .text_size(unit(25.))
                .line_height(unit(34.)),
        );
    if calls == 0 {
        summary = summary.child(label("No requests", DIM));
    } else if missing > 0 {
        summary = summary.child(label(format!("{missing} unpriced"), GOLD));
    } else {
        summary = summary.child(label(
            format!("{} input tokens", live::tokens_short(input)),
            SOFT,
        ));
    }
    panel = panel.child(summary);
    if let Some(chart) = jev::chart(&data["series"]) {
        panel = panel.child(chart);
    } else if total > 0. {
        // Older daemons only report the aggregate split.
        let mut bar = row()
            .mt(unit(10.))
            .mb(unit(10.))
            .h(unit(7.))
            .rounded(unit(4.))
            .overflow_hidden();
        for group in &jev {
            if amount(group) > 0. {
                bar = bar.child(
                    div()
                        .flex_none()
                        .h_full()
                        .w(relative((amount(group) / total) as f32))
                        .bg(rgb(jev::color(s(&group["purpose"])))),
                );
            }
        }
        panel = panel.child(bar);
    }
    for group in jev {
        let name = match s(&group["purpose"]) {
            "status" => "Status",
            "auto_effort" => "Auto effort",
            other => other,
        };
        let count = group["calls"].as_u64().unwrap_or_default();
        let hint = format!(
            "{}  ·  {} input tokens  ·  {} calls",
            s(&group["model"]),
            group["input"]
                .as_u64()
                .map_or_else(|| "Unknown".into(), |n| n.to_string()),
            count
        );
        panel = panel.child(
            row()
                .h(unit(29.))
                .gap(unit(9.))
                .id(format!("{name}-{}", s(&group["model"])))
                .child(
                    div()
                        .size(unit(8.))
                        .rounded_full()
                        .bg(rgb(jev::color(s(&group["purpose"])))),
                )
                .child(label(name.to_owned(), FG).text_size(unit(14.)))
                .child(space())
                .when(width >= 320., |r| {
                    r.child(label(
                        if count == 1 {
                            "1 call".into()
                        } else {
                            format!("{count} calls")
                        },
                        DIM,
                    ))
                })
                .child(
                    mono(price(&group["priced_usd"], &group["unpriced_calls"]), FG)
                        .w(unit(91.))
                        .text_right(),
                )
                .tooltip(move |_, cx| cx.new(|_| Tip(hint.clone().into())).into()),
        );
    }
    let mut section = div().w_full().child(panel);
    for group in groups
        .iter()
        .filter(|g| g["billing"] == "session_equivalent")
    {
        let hint = format!(
            "{}  ·  {} calls  ·  {} unpriced",
            s(&group["model"]),
            group["calls"],
            group["unpriced_calls"]
        );
        section = section.child(
            row()
                .mt(unit(10.))
                .text_size(unit(13.))
                .flex_wrap()
                .justify_between()
                .id(format!("compaction-{}", s(&group["model"])))
                .child(label(format!("Compaction · {period}"), SOFT))
                .child(label(
                    format!(
                        "{} API equiv.",
                        price(&group["priced_usd"], &group["unpriced_calls"])
                    ),
                    DIM,
                ))
                .tooltip(move |_, cx| cx.new(|_| Tip(hint.clone().into())).into()),
        );
    }
    section
}

pub(super) fn stamp(ms: i64, format: &str) -> String {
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
    id: &'a str,
    label: &'a str,
    provider: &'a str,
    email: Option<&'a str>,
    org: Option<&'a str>,
    remaining: Option<f64>,
    reset: Option<i64>,
    fetched: Option<i64>,
    signed_out: Option<(i64, &'a str)>,
    credits: u32,
    status: Option<&'static str>,
}

impl Account<'_> {
    fn login(&self) -> Option<&'static str> {
        match self.provider {
            "claude" => Some("ply login claude"),
            "codex" => Some("ply login codex"),
            // Antigravity sign-in adds a profile instead of renewing this one.
            p if registry::agy_profile(p) && self.status == Some("Stale") => Some("ply login agy"),
            _ => None,
        }
    }
    fn row(
        &self,
        index: usize,
        pool: &Pool,
        width: f32,
        cx: &Context<Preview>,
    ) -> impl IntoElement + use<> {
        let reset = self.reset;
        let credits = self.credits;
        let clickable = pool.key == "codex"
            && credits > 0
            && !pool.usage.resetting
            && pool.usage.awaiting_sample.is_none();
        let now = pool.now;
        let relative_time = pool.usage.relative;
        let muted = self.status.is_some() || self.remaining == Some(0.);
        let name = SharedString::from(self.label.to_owned());
        let mut about = vec![self.label.to_owned()];
        about.extend(self.email.or(self.org).map(str::to_owned));
        if let Some(t) = self.fetched {
            about.push(format!("Last reading {}", stamp(t, "%a %-d %b %H:%M")));
        }
        if let Some((t, reason)) = self.signed_out {
            about.push(format!(
                "Signed out {}: {reason}",
                stamp(t, "%a %-d %b %H:%M")
            ));
        } else if self.status == Some("Stale") {
            about.push(
                if reset.is_some_and(|t| t <= now && self.fetched.is_some_and(|f| f < t)) {
                    "Stale: the limit has reset since this reading".into()
                } else {
                    "Stale: the latest usage check returned no fresh reading".into()
                },
            );
        }
        let login = self.login().filter(|_| !pool.usage.local_login_pending);
        let action = if self.signed_out.is_some() || registry::agy_profile(self.provider) {
            "Log in"
        } else {
            "Renew"
        };
        if login.is_some() {
            about.push(match self.email {
                Some(email) => format!("{action}: sign in as {email}"),
                None => format!("{action}: sign in to this account again"),
            });
        }
        let about = about.join("\n");
        let mut line = row()
            .id(("quota-account", index))
            .h(unit(25.))
            .gap(unit(if width < 360. { 6. } else { 10. }))
            .hover(|d| d.bg(rgb(0x2a2a2a)))
            .child(
                label(name, if muted { DIM } else { FG })
                    .w(unit((width * 0.18).clamp(74., 115.)))
                    .truncate(),
            )
            .tooltip(move |_, cx| {
                cx.new(|_| {
                    let mut text = about.clone();
                    if credits > 0 {
                        let noun = if credits == 1 { "reset" } else { "resets" };
                        text.push_str(&format!("\n{credits} saved {noun} available"));
                    }
                    if clickable {
                        text.push_str("\nClick to use a saved reset");
                    }
                    if let Some(t) = reset {
                        let time = reset_time(t, now, relative_time, "%a %-d %b %H:%M %Z");
                        text.push_str(&format!("\nScheduled reset {time}"));
                    }
                    Tip(text.into())
                })
                .into()
            });
        if clickable {
            let id = self.id.to_owned();
            let label = self.label.to_owned();
            line = line
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.confirm_reset(&id, &label, w, cx);
                }));
        }
        if let Some(status) = self.status {
            let who = login.and(self.email).unwrap_or_default().to_owned();
            line = line
                .child(
                    space()
                        .min_w_0()
                        .child(label(who, SOFT).text_size(unit(13.)).truncate()),
                )
                .child(
                    label(
                        status,
                        if matches!(status, "Stale" | "Signed out") {
                            GOLD
                        } else {
                            DIM
                        },
                    )
                    .text_size(unit(13.)),
                );
        }
        if let Some(command) = login {
            let account = self.label.to_owned();
            let email = self.email.map(str::to_owned);
            line = line.child(
                label(action, FG)
                    .id(("quota-log-in", index))
                    .text_size(unit(13.))
                    .px(unit(8.))
                    .py(unit(2.))
                    .bg(rgb(0x323232))
                    .rounded(unit(5.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(RULE)))
                    .on_click(cx.listener(move |v, event: &gpui::ClickEvent, w, cx| {
                        // A Codex row with a saved reset is clickable itself.
                        cx.stop_propagation();
                        if event.click_count() < 2 {
                            v.sign_in(command, Some(account.clone()), email.clone(), w, cx);
                        }
                    })),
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
        line = line.child(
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
        );
        if pool.show_credits {
            let mut slot = div().flex_none().w(unit(CREDIT_WIDTH));
            if credits > 0 {
                slot =
                    slot.child(mono(format!("+{credits}"), GOLD).font_weight(FontWeight::SEMIBOLD));
            }
            line = line.child(slot);
        }
        line
    }
}

const CREDIT_WIDTH: f32 = 23.;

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
    show_credits: bool,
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
                || !(provider == key || agy && registry::agy_profile(provider))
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
            let signed_out = profile["signedOut"].as_i64().filter(|_| !agy).map(|t| {
                (
                    t,
                    profile["reason"]
                        .as_str()
                        .unwrap_or("Sign-in stopped working"),
                )
            });
            let fetched = bucket["fetched"].as_i64();
            let reset = bucket["reset"].as_i64().filter(|_| !disabled);
            let status = if disabled {
                Some("Disabled")
            } else if signed_out.is_some() {
                Some("Signed out")
            } else if bucket["stale"] == true
                || fetched.is_some_and(|t| freshness::stale(t, reset, now))
            {
                Some("Stale")
            } else if fraction.is_none() {
                Some("Not reported")
            } else {
                None
            };
            let weight = bucket["weight"].as_f64().unwrap_or_default();
            if !disabled && signed_out.is_none() && weight > 0. {
                capacity += weight;
                remaining = remaining
                    .zip(fraction.filter(|_| status.is_none()))
                    .map(|(sum, f)| sum + f * weight);
            }
            accounts.push(Account {
                id: s(&profile["id"]),
                label: s(&profile["label"]),
                provider,
                email: profile["email"].as_str(),
                org: profile["org"].as_str(),
                fetched,
                signed_out,
                remaining: fraction,
                credits: bucket["resetCredits"]
                    .as_u64()
                    .and_then(|n| n.try_into().ok())
                    .filter(|_| {
                        status.is_none()
                            && self.awaiting_sample.as_deref() != profile["id"].as_str()
                    })
                    .unwrap_or_default(),
                reset,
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
            show_credits: accounts.iter().any(|a| a.credits > 0),
            accounts,
            capacity,
            remaining: remaining.filter(|_| capacity > 0.),
        }
    }
}

impl Pool<'_> {
    fn section(&self, width: f32, cx: &Context<Preview>) -> impl IntoElement + use<> {
        let accent = crate::Theme::current(cx).accent();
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
                .hover(|d| d.text_color(rgb(accent)))
                .on_click(cx.listener(move |v, _, _, cx| {
                    let usage = &mut v.quota;
                    usage.descending = usage.sort == key && !usage.descending;
                    usage.sort = key;
                    cx.notify();
                }))
        };
        let credit_width = if self.show_credits {
            CREDIT_WIDTH + if width < 360. { 6. } else { 10. }
        } else {
            0.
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
                        .w(unit(reset_width(width) + credit_width + 10.))
                        .text_right(),
                ),
        );
        for (index, account) in self.accounts.iter().enumerate() {
            panel = panel.child(account.row(index, self, width, cx));
        }
        panel
    }
}

impl Preview {
    fn toggle_credits(&mut self, enabled: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || self.quota.updating_credits {
            return;
        }
        self.confirming = enabled;
        self.quota.updating_credits = true;
        self.quota.credits_error = None;
        cx.notify();
        let prompt = enabled.then(|| {
            w.prompt(
                PromptLevel::Warning,
                "Let all Astra sessions spend paid Codex credits after all plans run out?",
                Some(&format!(
                    "{} · All accounts · Until turned off",
                    self.target.label()
                )),
                &["Cancel", "Use credits"],
                cx,
            )
        });
        let target = self.target;
        cx.spawn_in(w, async move |view, cx| {
            if let Some(prompt) = prompt {
                let approved = prompt.await == Ok(1);
                if view
                    .update_in(cx, |v, _, cx| {
                        v.confirming = false;
                        v.quota.updating_credits = approved;
                        cx.notify();
                    })
                    .is_err()
                    || !approved
                {
                    return;
                }
            }
            let request = json!({"op":"codex-credits","enabled":enabled,"confirm":true});
            let result = remote::metadata(target, request).await;
            let _ = view.update_in(cx, |v, _, cx| {
                v.quota.updating_credits = false;
                match result {
                    Ok(data) if data["codexCredits"]["enabled"] == enabled => {
                        v.quota.receive(target, data, cx)
                    }
                    Ok(_) => {
                        v.quota.credits_error =
                            Some("Refresh Usage to check the credit setting.".into())
                    }
                    Err(e) => v.quota.credits_error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_reset(&mut self, id: &str, label: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.confirming || self.quota.resetting {
            return;
        }
        self.confirming = true;
        let id = id.to_owned();
        let label = label.to_owned();
        let request = json!({"op":"quota-reset","confirm":true,"id":id,"label":label});
        let prompt = w.prompt(
            PromptLevel::Warning,
            &format!("Use a reset for {label}?"),
            Some(&format!(
                "{} · This spends one saved reset.",
                self.target.label()
            )),
            &["Cancel", "Use reset"],
            cx,
        );
        let target = self.target;
        cx.spawn_in(w, async move |view, cx| {
            let approved = prompt.await == Ok(1);
            if view
                .update_in(cx, |v, _, cx| {
                    v.confirming = false;
                    if approved {
                        v.quota.resetting = true;
                        v.quota.reset_message = Some(format!("Resetting {label}…"));
                    }
                    cx.notify();
                })
                .is_err()
                || !approved
            {
                return;
            }
            // A dedicated bridge sends this mutation once, never on reconnect.
            let result = remote::metadata(target, request).await;
            let _ = view.update_in(cx, |v, _, cx| {
                v.quota.resetting = false;
                v.quota.reset_message = Some(match result {
                    Ok(data) if data["spent"] == 1 => {
                        v.quota.awaiting_sample = Some(id);
                        format!("Reset applied to {label}.")
                    }
                    Err(e) if e == "unknown operation: quota-reset" => {
                        "Update the daemon to use saved resets.".to_owned()
                    }
                    Err(e) => format!("{label}: {e}"),
                    _ => format!("Check {label}’s usage before retrying."),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn quota_header(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let accent = crate::Theme::current(cx).accent();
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
                label(text, if active { accent } else { SOFT })
                    .id(("usage-window", index))
                    .line_height(unit(34.))
                    .cursor_pointer()
                    .when(active, |d| d.border_b_1().border_color(rgb(accent)))
                    .hover(|d| d.text_color(rgb(accent)))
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
        for message in usage.sign_in.iter().chain(&usage.reset_message) {
            content = content.child(label(message.clone(), GOLD).py(unit(6.)));
        }
        let now = Timestamp::now()
            .as_millisecond()
            .max(usage.data["now"].as_i64().unwrap_or_default());
        let claude = usage.pool("claude", "Claude", ACCENT, now);
        let codex = usage.pool("codex", "Codex", CODEX, now);
        let gemini = (usage.window != 2)
            .then(|| usage.pool("gemini", "Antigravity", ACCENT, now))
            .filter(|pool| !pool.accounts.is_empty());
        let pools: Vec<_> = [&claude, &codex]
            .into_iter()
            .filter(|p| !p.accounts.is_empty())
            .chain(gemini.as_ref())
            .collect();
        let count = pools.len();
        const GAP: f32 = 26.;
        let columns = count.min(((width + GAP) / (330. + GAP)) as usize).max(1);
        let column = ((width + GAP) / columns as f32 - GAP).floor();
        // Explicit tracks: fractional rem rounding must never wrap the last provider.
        let mut tracks: Vec<_> = (0..columns).map(|_| (Vec::new(), 0usize)).collect();
        let shortest = |tracks: &[(Vec<Div>, usize)]| {
            tracks
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, height))| *height)
                .unwrap()
                .0
        };
        for pool in pools {
            let index = shortest(&tracks);
            let (track, height) = &mut tracks[index];
            track.push(div().mb(unit(16.)).child(pool.section(column, cx)));
            *height += 255 + pool.accounts.len() * 25;
            if pool.key == "codex" && usage.data["codexCredits"].is_object() {
                track.push(div().mb(unit(16.)).child(usage.credit_panel(cx)));
                *height += 120 + pool.accounts.len() * 23;
            }
        }
        if usage.data["costs"].is_object() && count > 0 {
            let index = shortest(&tracks);
            let track = &mut tracks[index].0;
            track.push(auxiliary(usage, column, cx));
        }
        let mut overview = div().flex().items_start().gap(unit(GAP));
        if count > 0 {
            overview = overview.children(
                tracks
                    .into_iter()
                    .map(|(track, _)| div().w(unit(column)).flex_none().children(track)),
            );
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
        if count == 0 && usage.data["costs"].is_object() {
            content = content.child(auxiliary(usage, width, cx));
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

#[cfg(test)]
mod tests {
    use super::{Target, cache, credit_amount};

    #[test]
    fn quota_caches_follow_their_own_workspace_settings() {
        let cloud = cache(Target::Cloud);
        let local = cache(Target::ThisMac);
        assert_ne!(cloud, local);
        assert_eq!(cloud.with_file_name("settings.json"), Target::Cloud.path());
        assert_eq!(
            local.with_file_name("settings.json"),
            Target::ThisMac.path()
        );
    }

    #[test]
    fn credit_balances_are_not_dollars_or_reset_counts() {
        assert_eq!(credit_amount(131122.059), "131,122.06");
        assert_eq!(credit_amount(0.), "0.00");
        assert_eq!(credit_amount(0.001), "<0.01");
    }
}
