use super::*;
use std::{fs, io, sync::mpsc::Sender};
#[path = "../../shared/preferences.rs"]
mod wire;

pub const SAVE: usize = usize::MAX - 18;

impl Preferences {
    // Old automatic names can be marked manual. Apply this only to display
    // strings, never to the workspace, search keys or stored session names.
    pub(super) fn chat_title<'a>(&self, title: &'a str) -> std::borrow::Cow<'a, str> {
        if !self.title_case_chats || title.chars().any(char::is_lowercase) {
            return title.into();
        }
        let mut out = String::with_capacity(title.len());
        for part in title.split_inclusive([' ', '-', '_', '/']) {
            let word = part.trim_end_matches([' ', '-', '_', '/']);
            match word {
                "AI" | "API" | "CI" | "CLI" | "CPU" | "CSS" | "DB" | "DNS" | "GPU" | "HTML"
                | "HTTP" | "HTTPS" | "ID" | "JSON" | "MCP" | "PDF" | "PR" | "QR" | "SDK"
                | "SQL" | "SSH" | "UI" | "URL" | "UX" | "VM" => out.push_str(word),
                "GITHUB" => out.push_str("GitHub"),
                "IOS" => out.push_str("iOS"),
                "LINKEDIN" => out.push_str("LinkedIn"),
                "MACOS" => out.push_str("macOS"),
                "WIFI" => out.push_str("WiFi"),
                _ => {
                    let mut chars = word.chars();
                    out.extend(chars.next());
                    out.extend(chars.flat_map(char::to_lowercase));
                }
            }
            out.push_str(&part[word.len()..]);
        }
        out.into()
    }

    pub(super) fn chat_label(&self, title: &SharedString) -> SharedString {
        match self.chat_title(title) {
            std::borrow::Cow::Borrowed(_) => title.clone(),
            std::borrow::Cow::Owned(label) => label.into(),
        }
    }
}

// Map entries are independent: forgetting one project or resetting a shortcut
// must not replace the rest of the catalog on a second desktop.
fn changes(base: &Value, current: &Value) -> Value {
    let mut patch = json!({});
    for (field, value) in current.as_object().unwrap() {
        let old = &base[field];
        if old == value {
            continue;
        }
        if wire::MAPS.contains(&field.as_str()) {
            for k in old
                .as_object()
                .unwrap()
                .keys()
                .chain(value.as_object().unwrap().keys())
            {
                if old[k] != value[k] {
                    patch[field][k] = value[k].clone();
                }
            }
        } else {
            patch[field] = value.clone();
        }
    }
    patch
}

fn legacy(path: &std::path::Path, projects: &Value) -> io::Result<(Preferences, bool)> {
    let (mut prefs, mut migrate) = match fs::read(path) {
        Ok(data) => (serde_json::from_slice::<Preferences>(&data)?, true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Preferences::default(), false),
        Err(e) => return Err(e),
    };
    if prefs.projects.is_empty() && projects.is_object() {
        prefs.projects = serde_json::from_value(projects.clone())?;
    }
    if let Ok(bytes) = fs::read(path.with_file_name("extensions.json"))
        && bytes.len() <= wire::LAYOUT_LIMIT
        && extensions::Extensions::parse(&bytes).is_ok()
    {
        prefs.extensions = serde_json::from_slice(&bytes)?;
        migrate = true;
    }
    Ok((prefs, migrate))
}

pub struct Sync {
    pub(super) appearance: appearance::Changes,
    // Canonical desktop values, not the daemon's raw JSON. Unknown fields in
    // a newer daemon are therefore never removed by an older desktop.
    base: Value,
    sent: Option<Value>,
    ready: bool,
    seeded: bool,
    chat_visibility_patch: bool,
    pub pending: bool,
}

impl Sync {
    pub fn new(prefs: &Preferences) -> Self {
        Self {
            appearance: appearance::Changes::new(prefs),
            base: json!(prefs),
            sent: None,
            ready: false,
            seeded: false,
            chat_visibility_patch: false,
            pending: false,
        }
    }
    pub fn ready(&self) -> bool {
        self.ready
    }
    pub fn unsaved(&self) -> bool {
        self.pending && self.sent.is_none()
    }
    pub fn offline(&mut self) {
        self.ready = false;
        // The bridge reports a failed write before Offline. A remaining write
        // is still queued and will run on the next connection.
    }
    // Rebase edits made while disconnected or while a save was in flight.
    fn receive(
        &mut self,
        prefs: &mut Preferences,
        mut remote: Preferences,
        cwd: &str,
    ) -> io::Result<()> {
        // New chats always start in the host's home folder.
        remote.folder = cwd.to_owned();
        // GPUI spells the same platform modifier cmd on Mac and super on Linux.
        for binding in remote.shortcuts.values_mut() {
            if let Ok(keys) = binding
                .split_whitespace()
                .map(|k| {
                    Keystroke::parse_with_os(k, shortcuts::OS).map(|key| key.unparse(shortcuts::OS))
                })
                .collect::<Result<Vec<_>, _>>()
            {
                *binding = keys.join(" ");
            }
        }
        let mut next = json!(remote);
        wire::validate(&next).map_err(io::Error::other)?;
        let base = next.clone();
        if self.pending {
            let patch = changes(self.sent.as_ref().unwrap_or(&self.base), &json!(prefs));
            wire::apply(&mut next, &patch).map_err(io::Error::other)?;
        }
        *prefs = serde_json::from_value(next)?;
        self.appearance.receive(prefs);
        self.base = base;
        self.sent = None;
        Ok(())
    }
    pub fn save(&mut self, prefs: &Preferences, tx: &Sender<remote::Request>) -> io::Result<()> {
        self.appearance.edit(prefs);
        self.pending = true;
        self.flush(prefs, tx, false)
    }
    fn flush(
        &mut self,
        prefs: &Preferences,
        tx: &Sender<remote::Request>,
        migrate: bool,
    ) -> io::Result<()> {
        if !self.ready || self.sent.is_some() {
            return Ok(());
        }
        let current = json!(prefs);
        wire::validate(&current).map_err(io::Error::other)?;
        let mut patch = changes(&self.base, &current);
        // Older daemons replace unknown fields wholesale rather than merging map entries.
        if !self.chat_visibility_patch && patch.get("chat_visibility").is_some() {
            patch["chat_visibility"] = current["chat_visibility"].clone();
        }
        self.pending = migrate || patch != json!({});
        if !self.pending {
            return Ok(());
        }
        let mut request = json!({"op":"desktop-preferences", "changes":patch});
        if !self.seeded {
            request["seed"] = self.base.clone();
        }
        tx.send((SAVE, request))
            .map_err(|_| io::Error::other("Desktop bridge stopped"))?;
        self.sent = Some(current);
        Ok(())
    }
}

impl Preview {
    pub(super) fn apply_tool_view(&mut self) {
        for pane in self.panes.values_mut() {
            let level = self.settings.visibility_for(&pane.agent);
            if pane.is_chat() && pane.tool_view != level {
                pane.set_tool_view(level);
            }
        }
    }

    pub(super) fn load_preferences(&mut self, info: &mut Value) -> io::Result<()> {
        let data = info["preferences"].take();
        self.preferences.chat_visibility_patch = data["chat_visibility_patch"] == true;
        if self.preferences.sent.is_some() {
            self.preferences.ready = data.is_object();
            return Ok(());
        }
        let (prefs, migrate) = if data["saved"].is_null() {
            legacy(&self.target.path(), &data["projects"])?
        } else {
            (serde_json::from_value(data["saved"].clone())?, false)
        };
        self.preferences
            .receive(&mut self.settings, prefs, live::s(&info["cwd"]))?;
        self.preferences.ready = data.is_object();
        self.preferences.seeded = !data["saved"].is_null();
        let layout = if data["extensions"].is_null() {
            &self.settings.extensions
        } else {
            &data["extensions"]
        };
        self.extensions = extensions::Extensions::parse(&serde_json::to_vec(layout)?)
            .unwrap_or_else(|_| extensions::Extensions::default());
        if !self.workspace.loaded {
            for p in self.panes.values_mut().filter(|p| p.agent.is_empty()) {
                p.model = self.settings.model.clone();
                p.effort = self.settings.effort.clone();
            }
            for tab in &mut self.tabs {
                if tab.cwd.is_empty() {
                    tab.cwd = self.settings.folder.clone();
                }
            }
        }
        self.preferences.flush(&self.settings, &self.tx, migrate)
    }

    pub(super) fn preferences_reply(&mut self, mut reply: Value) -> io::Result<()> {
        if let Some(message) = reply["error"].as_str() {
            self.preferences.sent = None;
            return Err(io::Error::other(message.to_owned()));
        }
        let received = serde_json::from_value(reply["ok"].take())
            .map_err(io::Error::from)
            .and_then(|remote| self.preferences.receive(&mut self.settings, remote, ""));
        self.preferences.sent = None;
        received?;
        self.preferences.seeded = true;
        self.preferences.flush(&self.settings, &self.tx, false)
    }
}

#[cfg(test)]
mod tests {
    use super::{Preferences, Sync, fs, json, legacy};

    #[test]
    fn chat_case_is_opt_in_reversible_and_leaves_mixed_case_alone() {
        let mut old = json!(Preferences::default());
        old.as_object_mut().unwrap().remove("title_case_chats");
        let mut prefs: Preferences = serde_json::from_value(old).unwrap();
        let original = super::SharedString::from("PLY UPDATE");
        assert_eq!(prefs.chat_label(&original), original);
        let before = json!(prefs);
        prefs.title_case_chats = true;
        let mut saved = json!(prefs);
        assert_eq!(
            super::changes(&before, &saved),
            json!({"title_case_chats":true})
        );
        super::wire::validate(&saved).unwrap();
        let mut prefs: Preferences = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(prefs.chat_label(&original).as_ref(), "Ply Update");
        for (raw, expected) in [
            ("DEV", "Dev"),
            ("CLAUDE CODE", "Claude Code"),
            ("PR 23571", "PR 23571"),
            ("WIFI QR", "WiFi QR"),
            ("MY-API  FIX", "My-API  Fix"),
            ("My custom UI", "My custom UI"),
            ("lowercase", "lowercase"),
            ("ÜBER TEST", "Über Test"),
            ("", ""),
        ] {
            assert_eq!(prefs.chat_title(raw), expected);
        }
        prefs.title_case_chats = false;
        assert_eq!(prefs.chat_label(&original).as_ref(), "PLY UPDATE");
        saved["title_case_chats"] = json!("yes");
        assert!(super::wire::validate(&saved).is_err());
    }

    #[test]
    fn context_ring_is_opt_in_and_does_not_change_status_fields() {
        let mut before = json!(Preferences::default());
        before.as_object_mut().unwrap().remove("context_ring");
        let mut prefs: Preferences = serde_json::from_value(before).unwrap();
        assert!(!prefs.context_ring);
        let base = json!(prefs);
        prefs.context_ring = true;
        let mut saved = json!(prefs);
        assert_eq!(super::changes(&base, &saved), json!({"context_ring":true}));
        super::wire::validate(&saved).unwrap();
        saved["context_ring"] = json!("yes");
        assert!(super::wire::validate(&saved).is_err());
    }

    #[test]
    fn immediate_reads_are_opt_in_and_independent_of_layout_and_divider() {
        let mut stored = json!(Preferences::default());
        stored
            .as_object_mut()
            .unwrap()
            .remove("mark_read_immediately");
        let mut prefs: Preferences = serde_json::from_value(stored).unwrap();
        assert!(!prefs.mark_read_immediately);
        prefs.sidebar_mode = true;
        assert!(!prefs.mark_read_immediately);
        let before = json!(prefs);
        prefs.mark_read_immediately = true;
        let mut saved = json!(prefs);
        assert_eq!(
            super::changes(&before, &saved),
            json!({"mark_read_immediately":true})
        );
        super::wire::validate(&saved).unwrap();
        let restored: Preferences = serde_json::from_value(saved.clone()).unwrap();
        assert!(restored.mark_read_immediately && !restored.show_unread_divider());
        saved["mark_read_immediately"] = json!(0);
        assert!(super::wire::validate(&saved).is_err());
    }

    #[test]
    fn latest_button_defaults_on_and_can_be_hidden_independently() {
        let mut stored = json!(Preferences::default());
        stored.as_object_mut().unwrap().remove("show_latest_button");
        let mut prefs: Preferences = serde_json::from_value(stored).unwrap();
        assert!(prefs.show_latest_button);
        prefs.sidebar_mode = true;
        let before = json!(prefs);
        prefs.show_latest_button = false;
        let mut saved = json!(prefs);
        assert_eq!(
            super::changes(&before, &saved),
            json!({"show_latest_button":false})
        );
        super::wire::validate(&saved).unwrap();
        let restored: Preferences = serde_json::from_value(saved.clone()).unwrap();
        assert!(!restored.show_latest_button);
        saved["show_latest_button"] = json!(1);
        assert!(super::wire::validate(&saved).is_err());
    }

    #[test]
    fn transcript_indicators_inherit_layout_until_individually_set() {
        let mut prefs = Preferences::default();
        assert!(prefs.show_idle_status() && prefs.show_unread_divider());
        prefs.sidebar_mode = true;
        assert!(!prefs.show_idle_status() && !prefs.show_unread_divider());
        let before = json!(prefs);
        prefs.show_idle_status = Some(true);
        assert!(prefs.show_idle_status() && !prefs.show_unread_divider());
        prefs.show_unread_divider = Some(false);
        let after = json!(prefs);
        assert_eq!(
            super::changes(&before, &after),
            json!({"show_idle_status":true,"show_unread_divider":false})
        );
        super::wire::validate(&after).unwrap();
        let mut restored: Preferences = serde_json::from_value(after.clone()).unwrap();
        restored.sidebar_mode = false;
        assert!(restored.show_idle_status() && !restored.show_unread_divider());
        for field in ["show_idle_status", "show_unread_divider"] {
            let mut invalid = after.clone();
            invalid[field] = json!(1);
            assert!(super::wire::validate(&invalid).is_err());
        }
    }

    #[test]
    fn live_activity_defaults_on_and_toggling_preserves_group_choices() {
        let mut stored = json!(Preferences::default());
        stored.as_object_mut().unwrap().remove("show_live_activity");
        let mut prefs: Preferences = serde_json::from_value(stored).unwrap();
        assert!(prefs.show_live_activity);
        let before = json!(prefs);
        prefs.show_live_activity = false;
        let after = json!(prefs);
        assert_eq!(
            super::changes(&before, &after),
            json!({"show_live_activity":false})
        );
        super::wire::validate(&after).unwrap();
        let restored: Preferences = serde_json::from_value(after.clone()).unwrap();
        assert!(!restored.show_live_activity);
        let mut invalid = after;
        invalid["show_live_activity"] = json!(1);
        assert!(super::wire::validate(&invalid).is_err());
    }

    #[test]
    fn sidebar_and_unread_notifications_are_independent_opt_ins() {
        let mut stored = json!(Preferences::default());
        for field in ["sidebar_mode", "sidebar", "notify"] {
            stored.as_object_mut().unwrap().remove(field);
        }
        stored["notification_minutes"] = json!(5);
        stored["automatic_notifications"] = json!(true);
        super::wire::validate(&stored).unwrap();
        let mut prefs: Preferences = serde_json::from_value(stored).unwrap();
        assert!(!prefs.sidebar_mode && !prefs.notify);
        assert_eq!(prefs.sidebar, 200);
        let mut sync = Sync::new(&prefs);
        sync.ready = true;
        let (tx, rx) = std::sync::mpsc::channel();
        prefs.sidebar_mode = true;
        sync.save(&prefs, &tx).unwrap();
        assert_eq!(
            rx.try_recv().unwrap().1["changes"],
            json!({"sidebar_mode": true})
        );
        let remote = serde_json::from_value(json!(prefs)).unwrap();
        sync.receive(&mut prefs, remote, "").unwrap();
        prefs.sidebar = 320;
        prefs.notify = true;
        sync.save(&prefs, &tx).unwrap();
        assert_eq!(
            rx.try_recv().unwrap().1["changes"],
            json!({"sidebar": 320, "notify": true})
        );
        assert_eq!(prefs.notification_minutes, 5);
        assert!(prefs.automatic_notifications);
    }

    #[test]
    fn wire_rejects_invalid_layout_and_notification_preferences() {
        for (field, invalid) in [
            ("sidebar_mode", json!(1)),
            ("notify", json!("on")),
            ("sidebar", json!(139)),
            ("sidebar", json!(481)),
            ("chat_width", json!(399)),
            ("chat_width", json!(4001)),
        ] {
            let mut stored = json!(Preferences::default());
            stored[field] = invalid;
            assert!(super::wire::validate(&stored).is_err(), "{field}");
        }
    }

    #[test]
    fn chat_width_is_off_by_default_and_centres_wider_panes() {
        let mut stored = json!(Preferences::default());
        stored.as_object_mut().unwrap().remove("chat_width");
        stored["center_zoomed_chat"] = json!(true); // Ignored on older profiles.
        let prefs: Preferences = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(prefs.chat_inset(prefs.chat_width, 3000.), 0.);
        super::wire::apply(&mut stored, &json!({"chat_width": 1000})).unwrap();
        super::wire::validate(&stored).unwrap();
        let prefs: Preferences = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(
            prefs.chat_inset(prefs.chat_width, 1000. * prefs.scale() + 400.),
            200.
        );
        assert_eq!(prefs.chat_inset(prefs.chat_width, 800. * prefs.scale()), 0.);
        // Previewing a tighter limit wins without changing the saved setting.
        assert_eq!(prefs.chat_inset(600, 1000.), 200.);
        assert_eq!(prefs.chat_width, 1000);
    }

    #[test]
    fn pr_scope_defaults_to_this_session_and_syncs_independently() {
        let mut stored = json!(Preferences::default());
        stored.as_object_mut().unwrap().remove("pr_all_sessions");
        let mut prefs: Preferences = serde_json::from_value(stored.clone()).unwrap();
        assert!(!prefs.pr_all_sessions);
        let mut sync = Sync::new(&prefs);
        sync.ready = true;
        let (tx, rx) = std::sync::mpsc::channel();
        prefs.pr_all_sessions = true;
        sync.save(&prefs, &tx).unwrap();
        let changes = rx.try_recv().unwrap().1["changes"].take();
        assert_eq!(changes, json!({"pr_all_sessions": true}));
        super::wire::apply(&mut stored, &changes).unwrap();
        let restored: Preferences = serde_json::from_value(stored.clone()).unwrap();
        assert!(restored.pr_all_sessions);
        stored["pr_all_sessions"] = json!("all");
        assert!(super::wire::validate(&stored).is_err());
    }

    #[test]
    fn chat_visibility_is_pinned_until_removed_and_syncs_independently() {
        use super::ToolView;
        let mut prefs = Preferences::default();
        prefs.choose_tool_view(ToolView::Answers);
        let mut sync = Sync::new(&prefs);
        sync.ready = true;
        sync.chat_visibility_patch = true;
        let (tx, rx) = std::sync::mpsc::channel();
        prefs.chat_visibility.insert("a".into(), ToolView::Quiet);
        assert!(prefs.visibility_for("a") == ToolView::Quiet);
        assert!(prefs.visibility_for("b") == ToolView::Answers);
        sync.save(&prefs, &tx).unwrap();
        assert_eq!(
            rx.recv().unwrap().1["changes"],
            json!({"chat_visibility":{"a":"Quiet"}})
        );
        let remote = serde_json::from_value(json!(prefs)).unwrap();
        sync.receive(&mut prefs, remote, "/home").unwrap();
        prefs.choose_tool_view(ToolView::Full);
        assert!(prefs.visibility_for("a") == ToolView::Quiet);
        prefs.chat_visibility.remove("a");
        assert!(prefs.visibility_for("a") == ToolView::Full);
        sync.save(&prefs, &tx).unwrap();
        assert_eq!(
            rx.recv().unwrap().1["changes"]["chat_visibility"],
            json!({"a":null})
        );
    }

    #[test]
    fn answer_visibility_round_trips_as_a_compatible_quiet_preference() {
        use super::ToolView;
        let prefs = Preferences::default();
        assert!(prefs.tool_view() == ToolView::Answers);
        let data = json!(prefs);
        super::wire::validate(&data).unwrap();
        assert_eq!(data["tool_view"], "Quiet");
        let mut restored: Preferences = serde_json::from_value(data).unwrap();
        assert!(restored.tool_view() == ToolView::Answers);
        restored.choose_tool_view(ToolView::Quiet);
        assert!(restored.tool_view() == ToolView::Quiet);
    }

    #[test]
    fn mac_and_linux_platform_keys_follow_the_desktop() {
        let mut prefs = Preferences::default();
        let mut sync = Sync::new(&prefs);
        let mut remote = Preferences::default();
        remote.shortcuts.insert("New".into(), "cmd-u".into());
        remote.shortcuts.insert("Fork".into(), "super-y b".into());
        sync.receive(&mut prefs, remote, "/home").unwrap();
        let platform = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "super"
        };
        assert_eq!(prefs.shortcuts["New"], format!("{platform}-u"));
        assert_eq!(prefs.shortcuts["Fork"], format!("{platform}-y b"));
    }

    #[test]
    fn legacy_import_includes_projects_layout_and_bindings_but_new_laptops_do_not_seed_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let projects = json!({"/repo":{"name":"Code","icon":"C"}});
        let (fresh, migrate) = legacy(&path, &projects).unwrap();
        assert!(!migrate);
        assert_eq!(json!(fresh.projects), projects);
        assert!(!path.exists());
        fs::write(&path, br#"{"model":"opus","effort":"high","folder":"/repo","font":22,"reopen":false,"metrics":true,"shortcuts":{"New":"ctrl-b b"},"filters":{"Work":"repo"}}"#).unwrap();
        fs::write(
            dir.path().join("extensions.json"),
            br##"{"colors":{"done":"#abcdef"}}"##,
        )
        .unwrap();
        let (old, migrate) = legacy(&path, &projects).unwrap();
        assert!(migrate);
        assert!(!old.emphasize_final_answers);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut prefs = Preferences::default();
        let mut sync = Sync::new(&prefs);
        sync.receive(&mut prefs, old, "/home").unwrap();
        sync.ready = true;
        sync.flush(&prefs, &tx, migrate).unwrap();
        let (_, request) = rx.recv().unwrap();
        assert_eq!(request["changes"], json!({}));
        let saved = &request["seed"];
        assert_eq!(saved["projects"], projects);
        assert_eq!(saved["filters"]["Work"], "repo");
        assert_eq!(saved["extensions"]["colors"]["done"], "#abcdef");
        assert_eq!(saved["reopen"], false);
        assert_eq!(saved["shortcuts"]["New"], "ctrl-b b");
        assert_eq!(saved["folder"], "/home");
    }

    #[test]
    fn coalesces_inflight_edits_and_rebases_offline_edits_without_resurrecting_deletions() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut prefs = Preferences::default();
        prefs.shortcuts.insert("New".into(), "f7".into());
        let mut sync = Sync::new(&prefs);
        sync.ready = true;
        sync.seeded = true;
        prefs.font = 20;
        sync.save(&prefs, &tx).unwrap();
        assert_eq!(
            rx.recv().unwrap().1,
            json!({"op":"desktop-preferences","changes":{"font":20}})
        );
        let mut remote = json!(prefs);
        remote["shortcuts"]["Fork"] = json!("f8");
        prefs.shortcuts.clear();
        sync.save(&prefs, &tx).unwrap();
        assert!(rx.try_recv().is_err());
        sync.receive(&mut prefs, serde_json::from_value(remote).unwrap(), "")
            .unwrap();
        sync.flush(&prefs, &tx, false).unwrap();
        assert_eq!(
            rx.recv().unwrap().1["changes"],
            json!({"shortcuts":{"New":null}})
        );
        assert_eq!(json!(prefs.shortcuts), json!({"Fork":"f8"}));
        sync.sent = None; // write failed before the bridge went offline
        sync.offline();
        prefs.spacing = 185;
        sync.save(&prefs, &tx).unwrap();
        let mut updated = Preferences::default();
        updated.font = 23;
        sync.receive(&mut prefs, updated, "/home").unwrap();
        sync.ready = true;
        sync.flush(&prefs, &tx, false).unwrap();
        assert_eq!(rx.recv().unwrap().1["changes"], json!({"spacing":185}));
        assert_eq!(prefs.font, 23);
        assert!(prefs.shortcuts.is_empty());
    }
}
