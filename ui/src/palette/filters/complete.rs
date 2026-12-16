use super::{Entry, Pick, Preview};
use crate::Indicator;
use std::{collections::BTreeMap, ops::Range};

// Unlike the query parser, the editor needs to accept unfinished groups and
// quotes. Use the prefix up to the caret to search, but replace the whole word.
struct Word<'a> {
    range: Range<usize>,
    prefix: &'a str,
    after_term: bool,
}

fn word(text: &str, caret: usize) -> Word<'_> {
    let mut start = 0;
    let mut end = text.len();
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if quoted && c == '\\' {
            escaped = true;
            continue;
        }
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && (c.is_whitespace() || matches!(c, '(' | ')')) {
            if i >= caret {
                end = i;
                break;
            }
            start = i + c.len_utf8();
        }
    }
    let before = text[..start].trim_end();
    let last = before
        .rsplit(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or_default();
    let after_term =
        !last.is_empty() && !last.eq_ignore_ascii_case("and") && !last.eq_ignore_ascii_case("or");
    Word {
        range: start..end,
        prefix: &text[start..caret],
        after_term,
    }
}

fn quote(value: &str) -> String {
    if value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '"' | '\\'))
    {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.into()
    }
}

impl Preview {
    pub(super) fn completions(&self, text: &str, caret: usize) -> Vec<Entry> {
        complete(text, caret, |field, paths| match field {
            "project" => self
                .settings
                .projects
                .keys()
                .filter_map(|p| p.to_str())
                .chain(
                    self.tabs
                        .iter()
                        .filter(|t| t.project)
                        .map(|t| t.cwd.as_str()),
                )
                .map(|path| {
                    if paths {
                        path
                    } else {
                        self.settings.project_name(path)
                    }
                })
                .collect(),
            "cwd" => self
                .tabs
                .iter()
                .map(|t| t.cwd.as_str())
                .chain(self.panes.values().filter_map(|p| p.agent_cwd.as_deref()))
                .collect(),
            "name" => self.tabs.iter().map(|t| t.title.as_str()).collect(),
            _ => Vec::new(),
        })
    }
}

fn complete<'a>(
    text: &str,
    caret: usize,
    candidates: impl FnOnce(&str, bool) -> Vec<&'a str>,
) -> Vec<Entry> {
    if text.len() > 4096 {
        return Vec::new();
    }
    let Word {
        range,
        prefix,
        after_term,
    } = word(text, caret);
    let (minus, term) = prefix.strip_prefix('-').map_or(("", prefix), |s| ("-", s));
    let mut out = Vec::new();
    let mut suggest = |replacement: String, hint: &str, dot: Option<Indicator>| {
        if replacement == text[range.clone()] || text.len() - range.len() + replacement.len() > 4096
        {
            return;
        }
        let pick = Pick::CompleteFilter(range.clone(), replacement.clone(), dot);
        out.push(Entry::new(replacement, hint, pick));
    };
    let Some((field, typed)) = term.split_once(':') else {
        let partial = term.to_ascii_lowercase();
        if after_term && minus.is_empty() {
            for (op, label) in [("AND", "Match both"), ("OR", "Match either")] {
                if op.to_ascii_lowercase().starts_with(&partial) {
                    suggest(format!("{op} "), label, None);
                }
            }
        }
        for (field, label) in [
            ("project:", "Project"),
            ("status:", "Agent status"),
            ("name:", "Tab name"),
            ("cwd:", "Working directory"),
        ] {
            if field.starts_with(&partial) {
                suggest(format!("{minus}{field}"), label, None);
            }
        }
        return out;
    };
    let needle = typed
        .trim_matches('"')
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
        .to_lowercase();
    let (source, hint) = match field.to_ascii_lowercase().as_str() {
        "status" => {
            let needle = needle.replace('-', "_");
            let statuses = [
                ("waiting_user", "Waiting for you", "waiting_user"),
                ("errored", "Errored", "erroring"),
                ("working", "Working", "working"),
                ("unread", "Done · unread", "done"),
                (
                    "waiting_other",
                    "Waiting on something else",
                    "waiting_other",
                ),
                ("idle", "Done · read", "done"),
                ("done", "Done · read or unread", "done"),
            ];
            if statuses.iter().any(|(value, _, _)| *value == needle) && !typed.starts_with('"') {
                return out;
            }
            for (value, label, state) in statuses {
                if value.contains(&needle) || label.to_lowercase().contains(&needle) {
                    let dot = (value != "done")
                        .then(|| Indicator::new("idle", state).unread(value == "unread"));
                    suggest(format!("{minus}status:{value}"), label, dot);
                }
            }
            return out;
        }
        "project" => ("project", "Project"),
        "cwd" | "dir" | "directory" | "path" => ("cwd", "Working directory"),
        "name" | "tab" | "title" => ("name", "Tab name"),
        _ => return out,
    };
    let mut values = BTreeMap::new();
    for value in candidates(source, needle.starts_with('/')) {
        let key = value.to_lowercase();
        if key.contains(&needle) && !value.trim().is_empty() && !value.chars().any(char::is_control)
        {
            values
                .entry((!key.starts_with(&needle), key))
                .or_insert(value);
        }
    }
    for value in values.into_values().take(10) {
        suggest(format!("{minus}{field}:{}", quote(value)), hint, None);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Pick, complete, quote, word};

    #[test]
    fn suggestions_follow_the_current_term() {
        let titles = |text: &str| {
            complete(text, text.len(), |_, _| vec![])
                .into_iter()
                .map(|e| e.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(titles("(-pr"), ["-project:"]);
        assert_eq!(titles("name:tests a"), ["AND "]);
        assert_eq!(titles("project:Games AND -status:wo"), ["-status:working"]);
        assert!(titles("status:unread").is_empty());
        let query = "-project:ap";
        let rows = complete(query, query.len(), |field, paths| {
            assert_eq!(field, "project");
            assert!(!paths);
            vec!["My App", "Apple", "apple", "Work"]
        });
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "-project:Apple");
        assert_eq!(rows[1].title, r#"-project:"My App""#);
    }
    #[test]
    fn complete_inside_groups_without_changing_the_rest() {
        let mut text = String::from(r#"(name:"på (UI)" AND -project:"My old app") status:idle"#);
        let w = word(&text, text.find(" old").unwrap());
        assert_eq!(w.prefix, r#"-project:"My"#);
        assert!(!w.after_term);
        let mut suggestions = complete(&text, text.find(" old").unwrap(), |_, _| {
            vec![r#"My "new" app"#]
        });
        let Pick::CompleteFilter(range, value, _) = suggestions.remove(0).pick else {
            panic!()
        };
        text.replace_range(range, &value);
        assert_eq!(
            text,
            r#"(name:"på (UI)" AND -project:"My \"new\" app") status:idle"#
        );
    }
    #[test]
    fn incomplete_terms_and_operator_positions() {
        for (text, prefix, op) in [
            ("", "", false),
            ("name:hi ", "", true),
            ("(status:idle) a", "a", true),
            ("(status:idle AND ", "", false),
            ("(-st", "-st", false),
            (r#"project:"a b"#, r#"project:"a b"#, false),
        ] {
            let w = word(text, text.len());
            assert_eq!((w.prefix, w.after_term), (prefix, op));
        }
        assert_eq!(quote("work"), "work");
        assert_eq!(quote("a (b)"), r#""a (b)""#);
    }
}
