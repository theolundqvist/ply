//! Declarative contributions around a session title. Loaded once, not during
//! rendering; no scripts, disk reads or daemon calls in the extension path.
use super::*;
use serde::Deserialize;

const DEFAULTS: &str = include_str!("extensions.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Extensions {
    pub status_bar: Layout,
    pub session_list: Layout,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    pub subagents: Subagents,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layout {
    before_title: Vec<Item>,
    after_title: Vec<Item>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Field {
    State,
    Subagents,
    Model,
    Effort,
    Context,
    Spend,
    Pulls,
}

impl Field {
    pub const ALL: [(Self, &'static str); 7] = [
        (Self::State, "State"),
        (Self::Subagents, "Subagents"),
        (Self::Model, "Model"),
        (Self::Effort, "Effort"),
        (Self::Context, "Context"),
        (Self::Spend, "Spend"),
        (Self::Pulls, "Pull requests"),
    ];
}

impl Preview {
    pub(super) fn shown(&self, field: Field) -> bool {
        self.extensions.status_bar.visible(&self.settings, field)
    }
}

impl Item {
    fn is_state(&self) -> bool {
        match self {
            Item::StateDot | Item::StateHint => true,
            Item::Text(t) => {
                t.state.is_some()
                    || t.unread.is_some()
                    || t.color.as_deref() == Some("state")
                    || t.text.contains("{label}")
                    || t.text.contains("{state}")
            }
            _ => false,
        }
    }
}

impl Layout {
    fn visible(&self, settings: &Preferences, field: Field) -> bool {
        settings
            .status_bar
            .get(&field)
            .copied()
            .unwrap_or_else(|| match field {
                Field::State => self.has_state(),
                Field::Subagents => self.has_subagents(),
                Field::Context | Field::Spend => settings.metrics,
                _ => true,
            })
    }

    pub fn toggle(&self, settings: &mut Preferences, field: Field) {
        // Toggling back releases the override so later layout edits still apply.
        let next = !self.visible(settings, field);
        settings.status_bar.remove(&field);
        if next != self.visible(settings, field) {
            settings.status_bar.insert(field, next);
        }
    }

    fn has_state(&self) -> bool {
        self.before_title
            .iter()
            .chain(&self.after_title)
            .any(Item::is_state)
    }

    pub fn has_subagents(&self) -> bool {
        self.before_title
            .iter()
            .chain(&self.after_title)
            .any(|i| matches!(i, Item::Subagents))
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Subagents {
    pub show_working: bool,
    pub label: Option<String>,
}

impl Default for Subagents {
    fn default() -> Self {
        Self {
            show_working: true,
            label: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Item {
    StateDot,
    StateHint,
    ModelEffort,
    Subagents,
    Steps,
    Age,
    #[serde(untagged)]
    Text(Text),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    text: String,
    state: Option<String>,
    unread: Option<bool>,
    color: Option<String>,
}

impl Text {
    fn expand(&self, agent: &str, indicator: Indicator) -> Option<String> {
        if self.state.as_deref().is_some_and(|s| s != indicator.state)
            || self.unread.is_some_and(|u| u != indicator.unread)
        {
            return None;
        }
        Some(
            self.text
                .replace("{state}", indicator.state)
                .replace("{label}", indicator.label)
                .replace("{id}", agent),
        )
    }
}

pub(super) fn color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

impl Extensions {
    fn parse(bytes: &[u8]) -> serde_json::Result<Self> {
        let mut config: Value = serde_json::from_slice(bytes)?;
        let defaults: Value = serde_json::from_str(DEFAULTS)?;
        for surface in ["status_bar", "session_list"] {
            if let Some(fields) = config.as_object_mut() {
                let layout = fields.entry(surface).or_insert_with(|| json!({}));
                if let Some(slots) = layout.as_object_mut() {
                    for slot in ["before_title", "after_title"] {
                        slots
                            .entry(slot)
                            .or_insert_with(|| defaults[surface][slot].clone());
                    }
                }
            }
        }
        let result: Self = serde_json::from_value(config)?;
        for layout in [&result.status_bar, &result.session_list] {
            let mut ids = std::collections::HashSet::new();
            for item in layout.before_title.iter().chain(&layout.after_title) {
                if matches!(item, Item::StateDot | Item::Subagents)
                    && !ids.insert(std::mem::discriminant(item))
                {
                    return Err(serde::de::Error::custom(
                        "state_dot and subagents may appear only once per surface",
                    ));
                }
            }
        }
        Ok(result)
    }

    pub fn load() -> Self {
        let path = Preferences::path().with_file_name("extensions.json");
        match std::fs::read(&path) {
            Ok(bytes) => match Self::parse(&bytes) {
                Ok(config) => return config,
                Err(e) => eprintln!("{}: {e}; using defaults", path.display()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => eprintln!("{}: {e}", path.display()),
        }
        serde_json::from_str(DEFAULTS).expect("bundled extension layout")
    }

    pub fn styled(&self, mut i: Indicator) -> Indicator {
        let key = if i.state == "done" && i.unread {
            "done_unread"
        } else {
            i.state
        };
        if let Some(rgb) = self.colors.get(key).and_then(|s| color(s)) {
            i.color = rgb;
        }
        i
    }
}

pub(super) struct Session<'a> {
    pub agent: &'a str,
    pub index: usize,
    pub indicator: Indicator,
    pub row: Option<&'a Value>,
}

impl Preview {
    pub(super) fn model_effort(&self, row: &Value) -> String {
        let name = self.models.name(live::s(&row["model"]));
        match (live::s(&row["effort"]), row["resolved_effort"].as_str()) {
            ("auto", Some(level)) => format!("{name} · {level} (auto)"),
            ("", _) => name.to_owned(),
            (level, _) => format!("{name} · {level}"),
        }
    }

    pub(super) fn with_extensions(
        &self,
        container: Div,
        title: Div,
        session: Session<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let Session {
            agent,
            index,
            indicator,
            row,
        } = session;
        if agent.is_empty() {
            return container.child(title);
        }
        let (layout, dot, children) = if row.is_some() {
            (
                &self.extensions.session_list,
                "session-state",
                "session-subagents",
            )
        } else {
            (&self.extensions.status_bar, "pane-state", "pane-subagents")
        };
        let indicator = self.extensions.styled(indicator);
        // Visibility overrides never rewrite the custom layout or affect Sessions.
        let pane = row.is_none();
        let state = !pane || self.shown(Field::State);
        let subagents = !pane || self.shown(Field::Subagents);
        let parent = if pane && subagents {
            self.parent_link(index, cx)
        } else {
            None
        };
        let mut render = |item: &Item| -> Option<AnyElement> {
            if (!state && item.is_state()) || (!subagents && matches!(item, Item::Subagents)) {
                return None;
            }
            let mut ink = if row.is_some() { 0xbebebe } else { DIM };
            let text = match item {
                Item::StateDot => return Some(indicator.dot((dot, index)).into_any_element()),
                Item::Subagents => return self.subagents(agent, (children, index), cx),
                Item::StateHint => indicator.hint().to_owned(),
                Item::ModelEffort => {
                    let mut r = row?;
                    if !r["model"].is_string() {
                        r = live::rows(&self.sessions)
                            .iter()
                            .find(|r| r["id"] == agent)?;
                    }
                    self.model_effort(r)
                }
                Item::Steps => {
                    let n = row?["steps"].as_i64().unwrap_or_default();
                    let unit = if n == 1 { "step" } else { "steps" };
                    format!("{n:>5} {unit:<5}")
                }
                Item::Age => {
                    let now = self.session_results["now"].as_i64().unwrap_or_default();
                    format!(
                        "{:>7}",
                        palette::age(now - row?["updated"].as_i64().unwrap_or(now))
                    )
                }
                Item::Text(t) => {
                    if let Some(c) = t.color.as_deref() {
                        ink = if c == "state" {
                            indicator.color
                        } else {
                            color(c).unwrap_or(ink)
                        };
                    }
                    t.expand(agent, indicator)?
                }
            };
            (!text.is_empty()).then(|| {
                div()
                    .font_family(chat::MONO)
                    .whitespace_nowrap()
                    .text_size(unit(13.))
                    .text_color(rgb(ink))
                    .max_w(relative(0.55))
                    .truncate()
                    .child(text)
                    .into_any_element()
            })
        };
        let before = (pane && state && !layout.has_state()).then_some(&Item::StateDot);
        let after = (pane && subagents && !layout.has_subagents()).then_some(&Item::Subagents);
        container
            .children(
                before
                    .into_iter()
                    .chain(&layout.before_title)
                    .filter_map(&mut render),
            )
            .children(parent)
            .child(title)
            .children(layout.after_title.iter().chain(after).filter_map(render))
    }
}

#[cfg(test)]
mod tests {
    use super::{Extensions, Indicator, Item};

    #[test]
    fn default_layout_and_per_slot_overrides() {
        let defaults = Extensions::parse(b"{}").unwrap();
        assert!(defaults.status_bar.has_subagents());
        assert!(!defaults.session_list.has_subagents());
        assert!(matches!(
            defaults.session_list.before_title[..],
            [Item::StateDot]
        ));
        assert!(matches!(
            defaults.session_list.after_title[..],
            [Item::ModelEffort, Item::StateHint, Item::Steps, Item::Age]
        ));
        let custom = Extensions::parse(br##"{
            "status_bar":{"before_title":[],"after_title":[]},
            "session_list":{"after_title":["subagents",{"text":"Ask {id}","state":"waiting_user","unread":true}]},
            "colors":{"done_unread":"#112233"}, "subagents":{"show_working":false}
        }"##).unwrap();
        assert!(!custom.status_bar.has_subagents());
        assert!(custom.status_bar.before_title.is_empty());
        assert!(custom.session_list.has_subagents());
        assert!(!custom.subagents.show_working);
        assert!(matches!(
            custom.session_list.before_title[..],
            [Item::StateDot]
        ));
        let Item::Text(t) = &custom.session_list.after_title[1] else {
            panic!()
        };
        let waiting = Indicator::new("idle", "waiting_user");
        assert_eq!(t.expand("a", waiting), None);
        assert_eq!(
            t.expand("a", waiting.unread(true)).as_deref(),
            Some("Ask a")
        );
        let done = Indicator::new("idle", "done").unread(true);
        assert_eq!(t.expand("a", done), None);
        assert_eq!(custom.styled(done).color, 0x112233);
        assert_ne!(defaults.styled(done).color, 0x112233);
    }

    #[test]
    fn toggles_follow_layout_and_legacy_metrics_until_overridden() {
        use super::{Field, Preferences};
        let layout = Extensions::parse(
            br#"{"status_bar":{"before_title":[{"text":"{label}"}],"after_title":[]}}"#,
        )
        .unwrap()
        .status_bar;
        let mut settings:Preferences = serde_json::from_str(r#"{"model":"astra","effort":"high","folder":"/","font":18,"reopen":true,"metrics":false}"#).unwrap();
        let snapshot =
            |prefs: &Preferences| Field::ALL.map(|(field, _)| layout.visible(prefs, field));
        assert_eq!(
            snapshot(&settings),
            [true, false, true, true, false, false, true]
        );
        for field in [Field::State, Field::Subagents, Field::Spend, Field::Model] {
            layout.toggle(&mut settings, field);
        }
        let mut loaded = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(
            snapshot(&loaded),
            [false, true, false, true, false, true, true]
        );
        layout.toggle(&mut loaded, Field::State);
        assert!(!loaded.status_bar.contains_key(&Field::State));
    }

    #[test]
    fn reject_unknown_items_and_duplicate_element_ids() {
        assert!(Extensions::parse(br#"{"status_bar":{"after_title":["state_dot"]}}"#).is_err());
        assert!(Extensions::parse(br#"{"session_list":{"before_title":["unknown"]}}"#).is_err());
    }
}
