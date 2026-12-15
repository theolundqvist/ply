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

pub(super) enum Row {
    Day(String),
    Tab(usize),
}

impl Preview {
    pub(super) fn tab_updated(&self, tab: &Tab) -> i64 {
        let mut ids = Vec::new();
        tab.tree.order(&mut ids);
        ids.iter().map(|id| self.panes[id].updated).max().unwrap_or(0)
    }

    // Most recent first; ⌘1… follows this order.
    pub(super) fn sidebar_order(&self) -> Vec<usize> {
        let mut order = self.visible_tabs();
        order.sort_by_cached_key(|&i| std::cmp::Reverse(self.tab_updated(&self.tabs[i])));
        order
    }

    pub(super) fn sidebar_rows(&self, order: &[usize]) -> Vec<Row> {
        let today = Zoned::now().date();
        let mut rows = Vec::with_capacity(order.len() + 4);
        let mut last = None;
        for &i in order {
            let label = day(self.tab_updated(&self.tabs[i]), today);
            if last.as_ref() != Some(&label) {
                rows.push(Row::Day(label.clone()));
                last = Some(label);
            }
            rows.push(Row::Tab(i));
        }
        rows
    }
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

pub(super) fn marker(indicator: Indicator, i: usize) -> AnyElement {
    let slot = div()
        .flex_none()
        .size(unit(14.))
        .flex()
        .items_center()
        .justify_center();
    match indicator.state {
        "working" => slot
            .with_animation(
                ("ring", i),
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
