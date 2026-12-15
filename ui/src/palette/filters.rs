use super::*;
use crate::filters::FilterAction::*;

impl Preview {
    pub(super) fn filter_entries(&self, menu: &Palette, input: &str, cx: &App) -> Vec<Entry> {
        if menu.page == FilterName {
            let query = menu.parent.as_ref().unwrap().input.read(cx).value().trim();
            if input.is_empty() {
                return vec![
                    Entry::new("Enter a name, e.g. needs me", "", Pick::Info).detail(query),
                ];
            }
            let verb = if self.settings.filters.contains_key(input) {
                "Replace"
            } else {
                "Save"
            };
            return vec![
                Entry::new(
                    format!("{verb} and apply “{input}”"),
                    "Enter",
                    Pick::Filter(Save(input.into(), query.into())),
                )
                .detail(query),
            ];
        }
        let mut out = Vec::new();
        if !input.is_empty() {
            match self.match_count(input) {
                Ok(count) => {
                    out.push(Entry::new(
                        "Apply filter",
                        format!("{count} of {} tabs", self.tabs.len()),
                        Pick::Filter(Apply(input.into())),
                    ));
                    out.push(Entry::new(
                        "Save filter as…",
                        "Name",
                        Pick::Run(Action::Show(FilterName)),
                    ));
                }
                Err(error) => out.push(Entry::new(error, "", Pick::Info)),
            }
        }
        if self.filter.is_some() {
            out.push(Entry::new(
                "Clear filter",
                "Show all tabs",
                Pick::Filter(Clear),
            ));
        }
        for (name, query) in &self.settings.filters {
            if input.is_empty()
                || name.to_lowercase().contains(&input.to_lowercase())
                || self.filter.as_ref().is_some_and(|f| f.source == input)
            {
                let entry =
                    Entry::new(name, "Apply saved", Pick::Filter(Use(name.clone()))).detail(query);
                if name.eq_ignore_ascii_case(input) {
                    out.insert(0, entry);
                } else {
                    out.push(entry);
                }
            }
        }
        out.push(
            Entry::new("name:   cwd:   project:   status:", "", Pick::Info)
                .detail(r#"(project:"My app" AND -status:idle) name:triage   ·   Spaces mean OR"#),
        );
        out.push(
            Entry::new("Status values", "", Pick::Info)
                .detail("waiting_user · errored · working · unread · waiting_other · idle"),
        );
        out
    }
}
