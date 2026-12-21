use super::*;
use std::collections::BTreeSet;

#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(super) enum Group {
    Waiting,
    Errored,
    Done,
    Working,
    Idle,
    Other,
}

impl Group {
    const ALL: [Self; 6] = [
        Self::Waiting,
        Self::Errored,
        Self::Done,
        Self::Working,
        Self::Idle,
        Self::Other,
    ];

    fn for_state(state: &str, unread: bool) -> Self {
        match state {
            "waiting_user" => Self::Waiting,
            "erroring" => Self::Errored,
            "working" => Self::Working,
            "waiting_other" => Self::Other,
            _ if unread => Self::Done,
            _ => Self::Idle, // Stopped sessions keep their own dot.
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting on you",
            Self::Errored => "Errored",
            Self::Done => "Done",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Other => "Waiting on someone else",
        }
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct SessionGroups {
    order: Vec<Group>,
    pub(super) closed: BTreeSet<Group>,
}

impl SessionGroups {
    fn order(&self) -> Vec<Group> {
        // Missing or repeated preferences must never hide or duplicate agents.
        let mut order = Vec::new();
        for &group in self.order.iter().chain(&Group::ALL) {
            if !order.contains(&group) {
                order.push(group);
                // Older saved layouts predate Idle. Respect any explicit placement.
                if group == Group::Working && !self.order.contains(&Group::Idle) {
                    order.push(Group::Idle);
                }
            }
        }
        order
    }

    pub(super) fn move_to(&mut self, from: Group, to: Group) {
        let mut order = self.order();
        let pos = |group| order.iter().position(|&g| g == group).unwrap();
        let (source, target) = (pos(from), pos(to));
        order.remove(source);
        order.insert(target, from);
        self.order = order;
    }
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(super) enum Filter {
    #[default]
    All,
    Unread,
    Read,
}

impl Filter {
    pub(super) const TABS: [(Self, &'static str); 3] = [
        (Self::All, "All"),
        (Self::Unread, "Unread"),
        (Self::Read, "Read"),
    ];

    pub(super) fn cycle(self, reverse: bool) -> Self {
        Self::TABS[(self as usize + if reverse { 2 } else { 1 }) % 3].0
    }
}

#[derive(Default)]
pub(in crate::palette) struct SessionState {
    browse: Filter,
    search: Option<(Filter, BTreeSet<Group>)>,
    pub(super) selected: Option<String>,
}

impl SessionState {
    pub(in crate::palette) fn edit(&mut self, searching: bool) {
        self.selected = None;
        self.search = searching.then(Default::default);
    }

    pub(super) fn filter(&self) -> Filter {
        self.search.as_ref().map_or(self.browse, |s| s.0)
    }

    pub(super) fn set_filter(&mut self, filter: Filter) {
        self.selected = None;
        *self.search.as_mut().map_or(&mut self.browse, |s| &mut s.0) = filter;
    }

    pub(super) fn toggle(&mut self, prefs: &mut SessionGroups, group: Group) -> bool {
        let closed = self.search.as_mut().map_or(&mut prefs.closed, |s| &mut s.1);
        if !closed.remove(&group) {
            closed.insert(group);
        }
        self.search.is_none()
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Line {
    Header {
        group: Group,
        count: usize,
        closed: bool,
    },
    Agent(usize, Indicator),
}

impl Line {
    pub(super) fn index(&self) -> Option<usize> {
        match self {
            Self::Agent(i, _) => Some(*i),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct List {
    pub lines: Vec<Line>,
    pub active: Option<usize>,
    pub counts: [usize; 3],
}

impl List {
    pub(super) fn build(
        rows: &[Value],
        reads: &indicator::Reads,
        state: &SessionState,
        prefs: Option<&SessionGroups>,
    ) -> Self {
        let mut list = Self::default();
        let mut buckets: [Vec<Line>; Group::ALL.len()] = Default::default();
        for (i, row) in rows.iter().enumerate() {
            let info = &row["live"];
            let indicator =
                if info["updated"].as_i64() >= row["updated"].as_i64() && info.is_object() {
                    Indicator::new(s(&info["runtime"]), s(&info["state"]))
                } else {
                    Indicator::new(s(&row["state"]), s(&row["inferred"]))
                };
            let notice = info["notice"]
                .as_i64()
                .max(row["notice"].as_i64())
                .unwrap_or_default();
            let unread = reads.unread(s(&row["id"]), notice);
            let line = Line::Agent(i, indicator.unread(unread));
            if prefs.is_none() {
                list.lines.push(line);
                continue;
            }
            let tab = if unread { Filter::Unread } else { Filter::Read };
            list.counts[Filter::All as usize] += 1;
            list.counts[tab as usize] += 1;
            if state.filter() == Filter::All || state.filter() == tab {
                // Exact title hits precede every status group, including Waiting.
                if row["exact"] == true {
                    list.lines.push(line);
                } else {
                    buckets[Group::for_state(indicator.state, unread) as usize].push(line);
                }
            }
        }
        if let Some(prefs) = prefs {
            let closed = state.search.as_ref().map_or(&prefs.closed, |s| &s.1);
            for group in prefs.order() {
                let lines = &mut buckets[group as usize];
                if !lines.is_empty() {
                    let closed = closed.contains(&group);
                    list.lines.push(Line::Header {
                        group,
                        count: lines.len(),
                        closed,
                    });
                    if !closed {
                        list.lines.append(lines);
                    }
                }
            }
        }
        list.active = state
            .selected
            .as_deref()
            .and_then(|id| {
                list.lines
                    .iter()
                    .position(|line| line.index().is_some_and(|i| rows[i]["id"] == id))
            })
            .or_else(|| list.lines.iter().position(|line| line.index().is_some()));
        list
    }

    pub(super) fn step(&self, reverse: bool) -> Option<usize> {
        let active = self.active?;
        let len = self.lines.len();
        (1..=len)
            .map(|d| (active + if reverse { len - d } else { d }) % len)
            .find(|&pos| self.lines[pos].index().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeSet, Filter, Group, Indicator, Line, List, SessionGroups, SessionState, Value,
        indicator, json,
    };

    fn fixture() -> (Vec<Value>, indicator::Reads) {
        let mut reads = indicator::Reads::default();
        reads.baseline = Some(10);
        reads.mark("e", 15);
        let rows = vec![
            json!({"id":"a","state":"idle","notice":11}),
            json!({"id":"b","state":"running","inferred":"waiting_other"}),
            json!({"id":"c","state":"error","notice":13}),
            json!({"id":"d","state":"idle","inferred":"waiting_user","notice":14}),
            json!({"id":"e","state":"interrupted","notice":15}),
            json!({"id":"f","state":"running","updated":40}),
        ];
        (rows, reads)
    }

    fn agents(list: &List) -> Vec<usize> {
        list.lines.iter().filter_map(Line::index).collect()
    }

    #[test]
    fn reading_a_completion_moves_it_to_idle_until_the_next_reply() {
        let (mut rows, mut reads) = fixture();
        let state = SessionState::default();
        let prefs = SessionGroups::default();
        let group = |rows: &[Value], reads: &indicator::Reads| {
            let list = List::build(&rows[..1], reads, &state, Some(&prefs));
            let Line::Header { group, .. } = list.lines[0] else {
                panic!()
            };
            group
        };
        assert_eq!(group(&rows, &reads), Group::Done);
        reads.mark("a", 11);
        assert_eq!(group(&rows, &reads), Group::Idle);
        rows[0]["notice"] = 16.into();
        assert_eq!(group(&rows, &reads), Group::Done);
    }

    #[test]
    fn older_layouts_gain_idle_after_working_and_can_move_it() {
        use Group::*;
        let mut prefs: SessionGroups = serde_json::from_value(json!({
            "order": [Working, Other, Waiting, Done, Errored], "closed": [Done]
        }))
        .unwrap();
        assert_eq!(
            prefs.order(),
            [Working, Idle, Other, Waiting, Done, Errored]
        );
        prefs.move_to(Idle, Errored);
        assert_eq!(
            prefs.order(),
            [Working, Other, Waiting, Done, Errored, Idle]
        );
        assert!(!prefs.closed.contains(&Idle));
    }

    #[test]
    fn exact_title_beats_newer_waiting_sessions_unless_filtered_or_navigated() {
        let (mut rows, reads) = fixture();
        rows[4]["exact"] = true.into();
        let mut state = SessionState::default();
        state.edit(true);
        let prefs = SessionGroups::default();
        let build = |state: &SessionState| List::build(&rows, &reads, state, Some(&prefs));
        let list = build(&state);
        assert_eq!(agents(&list), [4, 3, 2, 0, 5, 1]);
        assert_eq!(list.active, Some(0));
        assert_eq!(list.counts, [6, 3, 3]);
        state.selected = Some("d".into());
        assert_eq!(build(&state).active, list.step(false));
        state.set_filter(Filter::Unread);
        assert_eq!(agents(&build(&state)), [3, 2, 0]);
    }

    #[test]
    fn grouping_preserves_recency_and_arrows_skip_headers() {
        let (rows, reads) = fixture();
        let state = SessionState::default();
        let groups = SessionGroups::default();
        let list = List::build(&rows, &reads, &state, Some(&groups));
        assert_eq!(agents(&list), [3, 2, 0, 5, 4, 1]);
        assert_eq!(list.counts, [6, 3, 3]);
        assert_eq!(list.active, Some(1));
        assert_eq!(list.step(false), Some(3));
        assert_eq!(list.step(true), Some(11));
        assert_eq!(
            agents(&List::build(&rows, &reads, &state, None)),
            [0, 1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn searching_temporarily_opens_all_groups_and_resets_read_filter() {
        let (rows, reads) = fixture();
        let mut state = SessionState::default();
        let mut prefs = SessionGroups::default();
        state.set_filter(Filter::All.cycle(false));
        assert!(state.toggle(&mut prefs, Group::Done));
        prefs.move_to(Group::Errored, Group::Waiting);
        let mut prefs: SessionGroups = serde_json::from_value(json!(prefs)).unwrap();
        let view = |state: &SessionState, prefs: &SessionGroups| {
            agents(&List::build(&rows, &reads, state, Some(prefs)))
        };
        assert_eq!(view(&state, &prefs), [2, 3]);
        state.edit(true);
        assert_eq!(view(&state, &prefs), [2, 3, 0, 5, 4, 1]);
        state.set_filter(Filter::All.cycle(true));
        assert_eq!(view(&state, &prefs), [5, 4, 1]);
        assert!(!state.toggle(&mut prefs, Group::Working));
        state.edit(false);
        assert_eq!(view(&state, &prefs), [2, 3]);
        assert_eq!(prefs.closed, BTreeSet::from([Group::Done]));
        for group in Group::ALL {
            prefs.closed.insert(group);
        }
        let list = List::build(&rows, &reads, &state, Some(&prefs));
        assert_eq!(list.lines.len(), 3);
        assert_eq!(list.step(false), None);
        assert_eq!(list.counts, [6, 3, 3]);
    }

    #[test]
    fn fresh_observations_move_agents_without_changing_keyboard_target() {
        let (mut rows, reads) = fixture();
        let prefs = SessionGroups::default();
        let state = SessionState {
            selected: Some("f".into()),
            ..Default::default()
        };
        rows[5]["live"] = json!({"runtime":"idle","state":"waiting_user","updated":39});
        let build = |rows: &[Value]| List::build(rows, &reads, &state, Some(&prefs));
        assert_eq!(build(&rows).active, Some(7));
        rows[5]["live"] = json!({"runtime":"idle","state":"waiting_user","updated":41,"notice":20});
        let list = build(&rows);
        assert_eq!(list.active, Some(2));
        assert_eq!(list.counts, [6, 4, 2]);
        assert!(matches!(
            list.lines[2],
            Line::Agent(5, Indicator { unread: true, .. })
        ));
    }
}
