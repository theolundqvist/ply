use super::*;
use jiff::{Timestamp, Zoned, tz::TimeZone};
use std::{f32::consts::TAU, rc::Rc, time::Duration};

pub(super) const SURFACE: u32 = 0x141414;
pub(super) const HOVER: u32 = 0x1f1f1f;
pub(super) const SELECTED: u32 = 0x262626;
pub(super) const FAINT: u32 = 0x6c6c6c;
const RUNNING: u32 = 0x8a8a8a;
const DANGER: u32 = 0xf7796d;
const UNREAD: u32 = 0x4c8dff;

// A scoped directory (e.g. the subagents menu) must not replace the rail.
// Keep the daemon's order for timestamp ties, and index it once per refresh
// rather than searching the directory for every row on every animation frame.
#[derive(Default)]
pub(super) struct History {
    rows: Vec<Value>,
    by_id: std::collections::HashMap<String, usize>,
    timeline: Option<(Order, Rc<[Row]>)>,
    pub reveal: Option<usize>,
}

impl History {
    pub fn replace(&mut self, rows: Vec<Value>) {
        self.timeline = None;
        self.by_id.clear();
        self.by_id.extend(
            rows.iter()
                .enumerate()
                .map(|(i, r)| (live::s(&r["id"]).to_owned(), i)),
        );
        self.rows = rows;
    }

    pub fn get(&self, id: &str) -> Option<&Value> {
        self.rows.get(*self.by_id.get(id)?)
    }

    pub fn roots(&self) -> impl Iterator<Item = &Value> {
        self.rows
            .iter()
            .filter(|r| r["parent"].is_null() && r["source"].is_null())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Entry {
    Tab(usize),
    Session(SharedString),
}

// Cache order and day headings, never titles, status, unread state or ages.
#[derive(PartialEq)]
struct Order {
    tabs: Vec<(usize, i64)>,
    // History indices of open panes. None means a filter excludes all history.
    open: Option<Vec<usize>>,
    pinned: Option<(usize, i64)>,
    today: jiff::civil::Date,
    zone: TimeZone,
}

pub(super) enum Row {
    Day(SharedString),
    Entry(Entry),
}

fn shortcuts(rows: &[Row]) -> Vec<Entry> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Entry(entry) => Some(entry.clone()),
            Row::Day(_) => None,
        })
        .collect()
}

impl History {
    fn timeline(&mut self, order: Order) -> Rc<[Row]> {
        if let Some((cached, rows)) = &self.timeline
            && *cached == order
        {
            return rows.clone();
        }
        let mut items: Vec<_> = order
            .tabs
            .iter()
            .map(|&(i, ms)| (ms, Entry::Tab(i)))
            .collect();
        if let Some(open) = &order.open {
            let open: std::collections::HashSet<_> = open.iter().copied().collect();
            for row in self.roots() {
                let id = live::s(&row["id"]);
                if !open.contains(&self.by_id[id]) {
                    items.push((sent(row), Entry::Session(id.to_owned().into())));
                }
            }
        }
        // Stable ties: workspace order first, then the daemon's directory order.
        items.sort_by_key(|(ms, _)| std::cmp::Reverse(*ms));
        if let Some((i, ms)) = order.pinned {
            items.insert(0, (ms, Entry::Tab(i)));
        }
        let mut rows = Vec::with_capacity(items.len() + 4);
        let mut last = None;
        for (ms, entry) in items {
            let label = day(ms, order.today, &order.zone);
            if last.as_ref() != Some(&label) {
                rows.push(Row::Day(label.clone().into()));
                last = Some(label);
            }
            rows.push(Row::Entry(entry));
        }
        let rows: Rc<[Row]> = rows.into();
        self.timeline = Some((order, rows.clone()));
        rows
    }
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

    pub(super) fn session_row(&self, id: &str) -> Option<&Value> {
        self.history_index.get(id)
    }

    pub(super) fn session_indicator(&self, row: &Value) -> Indicator {
        let id = live::s(&row["id"]);
        let info = &self.indicators[id];
        let latest = if info["updated"].as_i64() > row["updated"].as_i64() {
            Indicator::session(live::s(&info["runtime"]), &info["updated"], info)
        } else {
            Indicator::session(live::s(&row["state"]), &row["updated"], info)
        };
        latest.unread(
            self.workspace
                .reads
                .unread(id, notice(row, info).unwrap_or_default()),
        )
    }

    // Chat history: open tabs plus recent top-level sessions, ordered by
    // your last message so only sending moves a row. ⌘1… follows this order.
    pub(super) fn sidebar_entries(&mut self) -> Vec<Entry> {
        shortcuts(&self.sidebar_rows(&self.visible_tabs()))
    }

    pub(super) fn sidebar_rows(&mut self, visible: &[usize]) -> Rc<[Row]> {
        let history = &mut self.history_index;
        let mut open = self.filter.is_none().then(Vec::new);
        let mut ids = Vec::new();
        let mut tab = |i: usize| {
            ids.clear();
            self.tabs[i].tree.order(&mut ids);
            let sent = ids
                .iter()
                .map(|id| {
                    let pane = &self.panes[id];
                    if let Some(open) = &mut open
                        && let Some(&ix) = history.by_id.get(&pane.agent)
                    {
                        open.push(ix);
                    }
                    pane.sent
                })
                .max()
                .unwrap_or(0);
            (i, sent)
        };
        let tabs = visible.iter().copied().map(&mut tab).collect();
        // Keep the text editor mounted even if a live status change hides its tab.
        let pinned =
            (self.rename.is_some() && !visible.contains(&self.current)).then(|| tab(self.current));
        let now = Zoned::now();
        history.timeline(Order {
            tabs,
            open,
            pinned,
            today: now.date(),
            zone: now.time_zone().clone(),
        })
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

pub(super) fn notice(row: &Value, info: &Value) -> Option<i64> {
    // The observer runs asynchronously: it may be behind the directory, or
    // it may already have seen a reply that arrived since the last refresh.
    row["notice"].as_i64().max(info["notice"].as_i64())
}

pub(super) fn sent(row: &Value) -> i64 {
    row["sent"]
        .as_i64()
        .or_else(|| row["created"].as_i64())
        .or_else(|| row["updated"].as_i64())
        .unwrap_or(0)
}

fn day(ms: i64, today: jiff::civil::Date, zone: &TimeZone) -> String {
    let Ok(date) = Timestamp::from_millisecond(ms).map(|t| t.to_zoned(zone.clone()).date()) else {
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
    let seconds = now.saturating_sub(ms).max(0) / 1000;
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

pub(super) fn now() -> i64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_millis() as i64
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
                |d, delta| {
                    d.child(canvas(|_, _, _| (), move |b, _, w, _| ring(b, delta, w)).size_full())
                },
            )
            .into_any_element(),
        "erroring" => slot.child(dot(6., rgb(DANGER).into())).into_any_element(),
        _ if indicator.unread => slot.child(dot(8., rgb(UNREAD).into())).into_any_element(),
        _ => slot
            .child(dot(6., rgba(FAINT << 8 | 0x4d).into()))
            .into_any_element(),
    }
}

fn dot(size: f32, color: Hsla) -> Div {
    div().size(unit(size)).rounded_full().bg(color)
}

pub(super) fn arc(path: &mut PathBuilder, c: Point<Pixels>, r: f32, from: f32, sweep: f32) {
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

#[cfg(test)]
mod tests {
    use super::{
        Entry::{Session, Tab},
        History, Order, Rc, Row, TimeZone, Value, json, notice, sent, shortcuts,
    };
    use jiff::civil::date;

    fn order() -> Order {
        Order {
            tabs: vec![(3, 5)],
            open: Some(vec![0]),
            pinned: None,
            today: date(1970, 1, 1),
            zone: TimeZone::UTC,
        }
    }

    #[test]
    fn shortcuts_follow_cached_rows_across_sends_and_history_refreshes() {
        let mut history = History::default();
        history.replace(vec![
            json!({"id":"open", "sent":9}),
            json!({"id":"a", "sent":6}),
            json!({"id":"b", "sent":5}),
            json!({"id":"c", "sent":5}),
        ]);
        let rows = history.timeline(order());
        assert!(Rc::ptr_eq(&rows, &history.timeline(order())));
        assert_eq!(
            shortcuts(&rows),
            [
                Session("a".into()),
                Tab(3),
                Session("b".into()),
                Session("c".into())
            ]
        );
        let sent = history.timeline(Order {
            tabs: vec![(3, 7)],
            ..order()
        });
        assert!(matches!(sent[1], Row::Entry(Tab(3))));
        history.replace(vec![]);
        assert_eq!(
            shortcuts(&history.timeline(Order {
                tabs: vec![(3, 7)],
                ..order()
            })),
            [Tab(3)]
        );
    }

    #[test]
    fn local_midnight_and_filtered_rename_refresh_the_timeline() {
        let mut history = History::default();
        history.replace(vec![json!({"id":"a"}), json!({"id":"b"})]);
        let rows = history.timeline(order());
        assert!(matches!(&rows[0], Row::Day(s) if s.as_ref() == "Today"));
        let tomorrow = history.timeline(Order {
            today: date(1970, 1, 2),
            ..order()
        });
        assert!(matches!(&tomorrow[0], Row::Day(s) if s.as_ref() == "Yesterday"));
        let filtered = history.timeline(Order {
            open: None,
            pinned: Some((1, 0)),
            ..order()
        });
        assert_eq!(shortcuts(&filtered), [Tab(1), Tab(3)]);
    }

    #[test]
    fn history_excludes_open_children_and_imports_and_rebuilds_its_index() {
        let mut history = History::default();
        history.replace(vec![
            json!({"id":"a", "sent":5, "updated":30, "created":1}),
            json!({"id":"b", "created":9, "updated":10}),
            json!({"id":"c", "parent":"a"}),
            json!({"id":"d", "source":"import"}),
        ]);
        let mut roots: Vec<_> = history.roots().collect();
        roots.sort_by_cached_key(|row| std::cmp::Reverse(sent(row)));
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0]["id"], "b");
        assert_eq!(sent(history.get("a").unwrap()), 5);
        assert!(history.get("c").is_some());
        history.replace(vec![json!({"id":"b", "updated":20})]);
        assert!(history.get("a").is_none());
        assert_eq!(sent(history.get("b").unwrap()), 20);
    }

    #[test]
    fn directory_and_async_observer_can_each_lead() {
        let row = json!({"notice":12});
        assert_eq!(notice(&row, &Value::Null), Some(12));
        assert_eq!(notice(&row, &json!({"notice":8})), Some(12));
        assert_eq!(notice(&row, &json!({"notice":13})), Some(13));
    }
}
