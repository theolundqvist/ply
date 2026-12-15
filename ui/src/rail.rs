use super::*;
use jiff::{Timestamp, Zoned, tz::TimeZone};
use std::{f32::consts::TAU, time::Duration};

pub(super) const SURFACE: u32 = 0x141414;
pub(super) const HOVER: u32 = 0x1f1f1f;
pub(super) const SELECTED: u32 = 0x262626;
pub(super) const FAINT: u32 = 0x6c6c6c;
const RUNNING: u32 = 0x8a8a8a;
const WARNING: u32 = 0xdb932e;
const DANGER: u32 = 0xf7796d;
const UNREAD: u32 = 0x4c8dff;

#[derive(Clone, PartialEq)]
pub(super) enum Entry {
    Tab(usize),
    Session(String),
}

pub(super) enum Row {
    Day(String),
    Entry(Entry),
}

impl Preview {
    fn tab_panes(&self, tab: &Tab) -> impl Iterator<Item = &Pane> {
        let mut ids = Vec::new();
        tab.tree.order(&mut ids);
        ids.into_iter().map(|id| &self.panes[&id])
    }

    pub(super) fn tab_updated(&self, tab: &Tab) -> i64 {
        self.tab_panes(tab).map(|p| p.updated).max().unwrap_or(0)
    }

    fn sent(&self, entry: &Entry) -> i64 {
        match entry {
            Entry::Tab(i) => self.tab_panes(&self.tabs[*i]).map(|p| p.sent).max().unwrap_or(0),
            Entry::Session(id) => self.session_row(id).map_or(0, sent),
        }
    }

    pub(super) fn session_row(&self, id: &str) -> Option<&Value> {
        live::rows(&self.sessions).iter().find(|r| r["id"] == id)
    }

    pub(super) fn session_indicator(&self, row: &Value) -> Indicator {
        let id = live::s(&row["id"]);
        let info = &self.indicators[id];
        Indicator::session(live::s(&row["state"]), &row["updated"], info).unread(
            self.workspace
                .reads
                .unread(id, info["notice"].as_i64().unwrap_or_default()),
        )
    }

    // Chat history: open tabs plus every other top-level session, ordered by
    // your last message so only sending moves a row. ⌘1… follows this order.
    pub(super) fn sidebar_entries(&self) -> Vec<Entry> {
        let tabs = self.visible_tabs();
        let mut entries: Vec<Entry> = tabs.iter().map(|&i| Entry::Tab(i)).collect();
        if self.filter.is_none() {
            let open: std::collections::HashSet<&str> = self
                .tabs
                .iter()
                .flat_map(|t| self.tab_panes(t).map(|p| p.agent.as_str()))
                .collect();
            entries.extend(
                live::rows(&self.sessions)
                    .iter()
                    .filter(|r| r["parent"].is_null() && !open.contains(live::s(&r["id"])))
                    .map(|r| Entry::Session(live::s(&r["id"]).to_owned())),
            );
        }
        entries.sort_by_cached_key(|e| std::cmp::Reverse(self.sent(e)));
        entries
    }

    pub(super) fn sidebar_rows(&self, entries: Vec<Entry>) -> Vec<Row> {
        let today = Zoned::now().date();
        let mut rows = Vec::with_capacity(entries.len() + 4);
        let mut last = None;
        for entry in entries {
            let label = day(self.sent(&entry), today);
            if last.as_ref() != Some(&label) {
                rows.push(Row::Day(label.clone()));
                last = Some(label);
            }
            rows.push(Row::Entry(entry));
        }
        rows
    }

    pub(super) fn open_entry(&mut self, entry: &Entry, w: &mut Window, cx: &mut Context<Self>) {
        match entry {
            Entry::Tab(i) => {
                self.select(*i);
                self.refocus(w, cx);
            }
            Entry::Session(id) => self.open(id, w, cx),
        }
    }
}

pub(super) fn sent(row: &Value) -> i64 {
    row["sent"]
        .as_i64()
        .or_else(|| row["created"].as_i64())
        .or_else(|| row["updated"].as_i64())
        .unwrap_or(0)
}

fn day(ms: i64, today: jiff::civil::Date) -> String {
    let Ok(date) = Timestamp::from_millisecond(ms).map(|t| t.to_zoned(TimeZone::system()).date())
    else {
        return "Today".into();
    };
    match date.until(today).map(|span| span.get_days()) {
        Ok(..=0) => "Today".into(),
        Ok(1) => "Yesterday".into(),
        Ok(2..=6) => date.strftime("%A").to_string(),
        _ => date.strftime("%b %-d").to_string(),
    }
}

pub(super) fn age(ms: i64, now: i64) -> String {
    let seconds = (now - ms).max(0) / 1000;
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

pub(super) fn now() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as i64
}

pub(super) fn marker(indicator: Indicator, id: impl Into<ElementId>) -> AnyElement {
    let slot = div()
        .flex_none()
        .size(unit(14.))
        .flex()
        .items_center()
        .justify_center();
    match indicator.state {
        "working" => slot
            .with_animation(
                id,
                Animation::new(Duration::from_millis(900)).repeat(),
                |d, delta| d.child(canvas(|_, _, _| (), move |b, _, w, _| ring(b, delta, w)).size_full()),
            )
            .into_any_element(),
        "waiting_user" => slot
            .child(canvas(|_, _, _| (), |b, _, w, _| alert(b, w)).size(unit(12.)))
            .into_any_element(),
        "erroring" => slot.child(dot(6., rgb(DANGER).into())).into_any_element(),
        "done" if indicator.unread => slot.child(dot(8., rgb(UNREAD).into())).into_any_element(),
        _ => slot.child(dot(6., rgba(FAINT << 8 | 0x4d).into())).into_any_element(),
    }
}

fn dot(size: f32, color: Hsla) -> Div {
    div().size(unit(size)).rounded_full().bg(color)
}

fn arc(path: &mut PathBuilder, c: Point<Pixels>, r: f32, from: f32, sweep: f32) {
    let steps = (sweep / TAU * 48.).ceil().max(2.) as usize;
    for step in 0..=steps {
        let a = from + sweep * step as f32 / steps as f32;
        let p = c + point(px(r * a.cos()), px(r * a.sin()));
        if step == 0 {
            path.move_to(p);
        } else {
            path.line_to(p);
        }
    }
}

fn disc(w: &mut Window, c: Point<Pixels>, r: f32, color: impl Into<Background>) {
    let mut path = PathBuilder::fill();
    arc(&mut path, c, r, 0., TAU);
    path.close();
    if let Ok(path) = path.build() {
        w.paint_path(path, color);
    }
}

fn ring(b: Bounds<Pixels>, delta: f32, w: &mut Window) {
    let s = f32::from(b.size.width) / 14.;
    let c = b.center();
    let r = 5.25 * s;
    let mut track = PathBuilder::stroke(px(1.5 * s));
    arc(&mut track, c, r, 0., TAU);
    if let Ok(path) = track.build() {
        w.paint_path(path, rgba(RUNNING << 8 | 0x4d));
    }
    let mut head = PathBuilder::stroke(px(1.5 * s));
    arc(&mut head, c, r, delta * TAU - TAU / 4., TAU / 4.);
    if let Ok(path) = head.build() {
        w.paint_path(path, rgba(RUNNING << 8 | 0xe6));
    }
    disc(w, c, 3. * s, rgb(RUNNING));
}

fn alert(b: Bounds<Pixels>, w: &mut Window) {
    let s = f32::from(b.size.width) / 24.;
    let xy = |x: f32, y: f32| b.origin + point(px(x * s), px(y * s));
    let mut path = PathBuilder::stroke(px(2.2 * s));
    arc(&mut path, xy(12., 12.), 10. * s, 0., TAU);
    path.move_to(xy(12., 7.5));
    path.line_to(xy(12., 12.5));
    if let Ok(p) = path.build() {
        w.paint_path(p, rgb(WARNING));
    }
    disc(w, xy(12., 16.5), 1.3 * s, rgb(WARNING));
}
