use super::*;
mod query;
use query::{Facts, Query, Status};
include!("../../shared/filters.rs");

pub(super) struct Active {
    pub name: Option<String>,
    pub source: String,
    query: Query,
}

impl Indicator {
    fn priority(self) -> Status {
        match self.state {
            "waiting_user" => Status::WaitingUser,
            "erroring" => Status::Errored,
            "working" => Status::Working,
            "done" if self.unread => Status::Unread,
            "waiting_other" => Status::WaitingOther,
            _ => Status::Idle,
        }
    }
}

impl Preview {
    pub(super) fn pane_indicator(&self, pane: &Pane) -> Indicator {
        let notice = self.indicators[&pane.agent]["notice"]
            .as_i64()
            .unwrap_or_default();
        pane.indicator
            .unread(self.workspace.reads.unread(&pane.agent, notice))
    }

    pub(super) fn tab_indicator(&self, tab: &Tab) -> Indicator {
        let mut ids = Vec::new();
        tab.tree.order(&mut ids);
        ids.into_iter()
            .map(|id| self.pane_indicator(&self.panes[&id]))
            .min_by_key(|i| i.priority())
            .unwrap()
    }

    fn matching(&self, query: &Query) -> Vec<usize> {
        let mut ids = Vec::new();
        let mut directories = Vec::new();
        self.tabs
            .iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                ids.clear();
                tab.tree.order(&mut ids);
                directories.clear();
                directories.push(tab.cwd.as_str());
                directories.extend(
                    ids.iter()
                        .filter_map(|id| self.panes[id].agent_cwd.as_deref()),
                );
                query
                    .matches(&Facts {
                        name: &tab.title,
                        project: tab
                            .project
                            .then(|| (self.settings.project_name(&tab.cwd), tab.cwd.as_str())),
                        directories: &directories,
                        status: self.tab_indicator(tab).priority(),
                    })
                    .then_some(i)
            })
            .collect()
    }

    pub(crate) fn match_count(&self, source: &str) -> Result<usize, String> {
        Ok(self.matching(&Query::parse(source)?).len())
    }

    // Always return real workspace indices; never rewrite or detach hidden tabs.
    pub(crate) fn visible_tabs(&self) -> Vec<usize> {
        match &self.filter {
            None => (0..self.tabs.len()).collect(),
            Some(active) => self.matching(&active.query),
        }
    }

    pub(crate) fn next_visible(&self, prev: bool) -> Option<usize> {
        let tabs = self.visible_tabs();
        if prev {
            tabs.iter()
                .rev()
                .find(|&&i| i < self.current)
                .or(tabs.last())
                .copied()
        } else {
            tabs.iter()
                .find(|&&i| i > self.current)
                .or(tabs.first())
                .copied()
        }
    }

    pub(super) fn reveal_tab(&self, i: usize) {
        if self.settings.sidebar_mode {
            if let Some(pos) = self
                .sidebar_rows(self.sidebar_entries())
                .iter()
                .position(|row| matches!(row, rail::Row::Entry(rail::Entry::Tab(id)) if *id == i))
            {
                self.sidebar.scroll_to_item(pos);
            }
            return;
        }
        if self.filter.is_none() {
            self.strip.scroll_to_item(i);
        } else if let Some(pos) = self.visible_tabs().iter().position(|&id| id == i) {
            self.strip.scroll_to_item(pos);
        }
    }

    pub(crate) fn filter_action(&mut self, action: FilterAction) -> Result<Value, String> {
        let select = matches!(action, FilterAction::Use(_) | FilterAction::Apply(_));
        let mut saved = self.settings.filters.clone();
        let next = update(&mut saved, self.filter.as_ref(), action)?;
        if saved != self.settings.filters {
            let old = std::mem::replace(&mut self.settings.filters, saved);
            if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
                self.settings.filters = old;
                return Err(e.to_string());
            }
        }
        if let Change::Set(active) = next {
            self.filter = active;
            let tabs = self.visible_tabs();
            if select
                && !tabs.contains(&self.current)
                && let Some(&first) = tabs.first()
            {
                self.select(first);
            } else {
                self.reveal_tab(self.current);
            }
        }
        Ok(json!({
            "saved":self.settings.filters,
            "active":self.filter.as_ref().map(|f|json!({"name":f.name,"query":f.source})),
            "matches":self.visible_tabs().len()
        }))
    }
}

enum Change {
    Keep,
    Set(Option<Active>),
}

// Stage a preference edit and a corresponding live predicate together. Commit
// neither if validation or writing settings fails.
fn update(
    saved: &mut BTreeMap<String, String>,
    active: Option<&Active>,
    action: FilterAction,
) -> Result<Change, String> {
    use FilterAction::*;
    let current = active.and_then(|a| a.name.as_ref());
    let lookup = |name: &str| {
        saved
            .get(name)
            .cloned()
            .ok_or_else(|| format!("Unknown filter: {name}"))
    };
    let (source, name) = match action {
        List => return Ok(Change::Keep),
        Apply(source) => (source, None),
        Use(name) => (lookup(&name)?, Some(name)),
        Clear => return Ok(Change::Set(None)),
        Save(name, source) => {
            validate_name(&name)?;
            let query = Query::parse(&source)?;
            saved.insert(name.clone(), source.clone());
            return Ok(if current == Some(&name) {
                Change::Set(Some(Active {
                    name: Some(name),
                    source,
                    query,
                }))
            } else {
                Change::Keep
            });
        }
        Rename(name, new) => {
            validate_name(&new)?;
            let source = lookup(&name)?;
            if saved.contains_key(&new) {
                return Err("Filter already exists".into());
            }
            saved.remove(&name);
            saved.insert(new.clone(), source.clone());
            if current != Some(&name) {
                return Ok(Change::Keep);
            }
            (source, Some(new))
        }
        Delete(name) => {
            lookup(&name)?;
            saved.remove(&name);
            return Ok(if current == Some(&name) {
                Change::Set(None)
            } else {
                Change::Keep
            });
        }
    };
    let query = Query::parse(&source)?;
    Ok(Change::Set(Some(Active {
        name,
        source,
        query,
    })))
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.trim() != name
        || name.len() > 128
        || name.chars().any(char::is_control)
    {
        return Err("Use a nonempty filter name of at most 128 bytes".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Change, FilterAction::*, Indicator, update};
    #[test]
    fn edits_validate_before_replacing_and_follow_the_active_name() {
        let mut saved = Default::default();
        let name = String::from("needs me");
        update(
            &mut saved,
            None,
            Save(name.clone(), "status:waiting_user".into()),
        )
        .unwrap();
        assert!(update(&mut saved, None, Save(name.clone(), "status:oops".into())).is_err());
        let Change::Set(Some(active)) = update(&mut saved, None, Use(name.clone())).unwrap() else {
            panic!()
        };
        assert_eq!(active.source, "status:waiting_user");
        let Change::Set(Some(active)) =
            update(&mut saved, Some(&active), Rename(name, "work".into())).unwrap()
        else {
            panic!()
        };
        assert_eq!(active.name.as_deref(), Some("work"));
        assert!(matches!(
            update(&mut saved, Some(&active), Delete("work".into())),
            Ok(Change::Set(None))
        ));
        assert!(saved.is_empty());
    }

    #[test]
    fn highest_priority_wins_even_in_the_last_pane() {
        let ordered = [
            "waiting_user",
            "erroring",
            "working",
            "done",
            "waiting_other",
            "done",
        ];
        let dots: Vec<_> = ordered
            .iter()
            .enumerate()
            .map(|(i, s)| Indicator::new("idle", s).unread(i == 3))
            .collect();
        for (i, dot) in dots.iter().enumerate() {
            assert_eq!(
                dots[i..].iter().rev().min_by_key(|d| d.priority()),
                Some(dot)
            );
        }
        assert_eq!(dots[3].color, 0x64dc91);
    }
}
