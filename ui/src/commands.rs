use super::*;
use std::path::PathBuf;

pub use crate::registry::{Action, COMMANDS, Command, Page};
use Action::*;
use Page::*;
impl Page {
    pub fn title(self) -> &'static str {
        use Page::*;
        match self {
            Tools => "Tool output",
            Collapse => "Tool visibility · Default",
            ChatCollapse => "Tool visibility · This chat",
            Terminals => "Running terminals",
            Pulls => "Pull requests",
            Prompts => "Prompts",
            #[cfg(feature = "plugins")]
            Plugins => "Plugins",
            Files => "Remove attachment",
            Grid => "Pane grid",
            Mcp => "MCP servers",
            McpTools => "Tools",
            McpTool => "Arguments",
            Commands => "Commands",
            Slash => "Slash commands",
            Inbox => "Inbox",
            Sessions => "Sessions",
            Subagents => "Subagents",
            Crons => "Crons",
            #[cfg(target_os = "macos")]
            Location => "New chat on…",
            Model => "Session model",
            Effort => "Reasoning effort",
            StatusBar => "Status bar",
            StatusBarScale => "Pane status bar scale",
            ChatWidth => "Chat max width",
            Settings => "Settings",
            DefaultModel => "Default model",
            DefaultEffort => "Default effort",
            Folder => "Working directory",
            Projects => "Projects",
            ProjectPath => "Project directory",
            ProjectName => "Project name",
            ProjectRename => "Rename project",
            ProjectIcon => "Project icon (optional)",
            FontFamily => "Font",
            Font => "Font size",
            LineSpacing => "Line spacing",
            PreferredContext => "Preferred max context",
            HardContext => "Hard context limit",
            #[cfg(target_os = "macos")]
            AppIcon => "App icon",
            Colours => "Colours",
            Colour(i) => colours::NAMES[i],
            FilterTabs => "Filter tabs",
            FilterName => "Save filter as",
            Tabs => "Switch tab",
            MoveTab => "Move pane to tab",
            Panes => "Focus pane",
            Resize => "Resize panes",
            Title => "Rename session",
            Find => "Find in conversation",
            Usage => "Usage",
            Import => "Import",
            SessionUsage => "Session usage",
            Analytics => "Session analytics",
            ConnectPhone => "Connect phone",
            Accounts => "Accounts",
            AddAccount => "Add account",
            EditAccount => "Account name",
        }
    }
    pub fn directory(self) -> bool {
        matches!(self, Self::Subagents | Self::Crons | Self::SessionUsage)
    }
    pub fn editing(self) -> bool {
        matches!(
            self,
            Self::FilterTabs
                | Self::FilterName
                | Self::Folder
                | Self::ProjectPath
                | Self::ProjectRename
                | Self::ProjectName
                | Self::ProjectIcon
                | Self::Title
                | Self::EditAccount
        )
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Preferences {
    #[serde(default)]
    pub shortcuts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extensions: Value,
    #[serde(deserialize_with = "read_model")]
    pub model: String,
    #[serde(default = "default_favorites", deserialize_with = "read_favorites")]
    pub favorites: Vec<SharedString>,
    pub effort: String,
    pub folder: String,
    #[serde(default)]
    pub projects: BTreeMap<PathBuf, palette::projects::Project>,
    #[serde(default)]
    pub filters: BTreeMap<String, String>,
    #[serde(default)]
    pub font_family: SharedString,
    pub font: u16,
    #[serde(default = "default_spacing")]
    pub spacing: u16,
    #[serde(default)]
    pub sidebar_mode: bool,
    #[serde(default)]
    pub title_case_chats: bool,
    #[serde(default = "default_sidebar")]
    pub sidebar: u16,
    #[serde(default = "default_bar_scale")]
    pub status_bar_scale: u16,
    #[serde(default)]
    pub context_ring: bool,
    #[serde(default)]
    pub(super) tool_view: ToolView,
    #[serde(default)]
    pub(super) collapse_updates: bool,
    #[serde(default)]
    pub(super) chat_visibility: BTreeMap<String, ToolView>,
    #[serde(default = "default_on")]
    pub(super) show_live_activity: bool,
    #[serde(default = "default_on")]
    pub(super) show_latest_button: bool,
    #[serde(default)]
    pub(super) mark_read_immediately: bool,
    // Inherit the layout's defaults until the user chooses explicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) show_idle_status: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) show_unread_divider: Option<bool>,
    #[serde(default)]
    pub(super) collapsed_activity: activity::Collapsed,
    #[serde(default)]
    pub emphasize_final_answers: bool,
    // Widest a chat column may grow, in points at default zoom; 0 fills the pane.
    #[serde(default)]
    pub chat_width: u16,
    #[serde(default)]
    pub pr_all_sessions: bool,
    #[serde(default)]
    pub colours: colours::Colours,
    #[serde(default)]
    pub(super) zoom_steps: i8,
    pub reopen: bool,
    #[serde(default)]
    pub notification_minutes: u8,
    #[serde(default)]
    pub automatic_notifications: bool,
    #[serde(default)]
    pub notify: bool,
    pub metrics: bool,
    #[serde(default)]
    pub status_bar: BTreeMap<extensions::Field, bool>,
    #[serde(default)]
    pub session_groups: palette::SessionGroups,
}
pub(super) fn model_id(id: String) -> String {
    let canonical = registry::model_id(&id);
    if canonical == id {
        id
    } else {
        canonical.into_owned()
    }
}
pub(super) fn read_model<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    serde::Deserialize::deserialize(d).map(model_id)
}
fn read_favorites<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<SharedString>, D::Error> {
    let ids: Vec<String> = serde::Deserialize::deserialize(d)?;
    let mut favorites = Vec::with_capacity(ids.len());
    for id in ids {
        let id = SharedString::from(model_id(id));
        if !favorites.contains(&id) {
            favorites.push(id);
        }
    }
    Ok(favorites)
}
fn default_bar_scale() -> u16 {
    100
}
fn default_spacing() -> u16 {
    165
}
fn default_on() -> bool {
    true
}
fn default_sidebar() -> u16 {
    200
}
fn default_favorites() -> Vec<SharedString> {
    ["neon", "astra", "fable", "opus", "sonnet", "sol"]
        .into_iter()
        .map(SharedString::from)
        .collect()
}
impl Preferences {
    pub(super) fn show_idle_status(&self) -> bool {
        self.show_idle_status.unwrap_or(!self.sidebar_mode)
    }

    pub(super) fn show_unread_divider(&self) -> bool {
        self.show_unread_divider.unwrap_or(!self.sidebar_mode)
    }

    // Keep the stored level readable by older desktops and daemons.
    pub(super) fn tool_view(&self) -> ToolView {
        if self.tool_view == ToolView::Quiet && self.collapse_updates {
            ToolView::Answers
        } else {
            self.tool_view
        }
    }

    pub(super) fn visibility_for(&self, agent: &str) -> ToolView {
        self.chat_visibility
            .get(agent)
            .copied()
            .unwrap_or_else(|| self.tool_view())
    }

    pub(super) fn choose_tool_view(&mut self, level: ToolView) {
        self.collapse_updates = level == ToolView::Answers;
        self.tool_view = if self.collapse_updates {
            ToolView::Quiet
        } else {
            level
        };
    }

    // `limit` is passed in so the slider can preview a width before saving it.
    pub fn chat_inset(&self, limit: u16, width: f32) -> f32 {
        if limit == 0 {
            return 0.;
        }
        ((width - f32::from(limit) * self.scale()) / 2.).max(0.)
    }

    pub fn scale(&self) -> f32 {
        1. + f32::from(self.zoom_steps.clamp(-4, 10)) / 10.
    }
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            extensions: Value::Null,
            shortcuts: Default::default(),
            model: "astra".into(),
            favorites: default_favorites(),
            effort: "high".into(),
            folder: String::new(),
            projects: BTreeMap::new(),
            filters: Default::default(),
            font_family: SharedString::default(),
            font: 18,
            spacing: default_spacing(),
            sidebar_mode: false,
            title_case_chats: false,
            sidebar: default_sidebar(),
            status_bar_scale: default_bar_scale(),
            context_ring: false,
            tool_view: ToolView::Quiet,
            collapse_updates: true,
            chat_visibility: BTreeMap::new(),
            show_live_activity: default_on(),
            show_latest_button: default_on(),
            mark_read_immediately: false,
            show_idle_status: None,
            show_unread_divider: None,
            collapsed_activity: Default::default(),
            emphasize_final_answers: false,
            chat_width: 0,
            pr_all_sessions: false,
            colours: Default::default(),
            zoom_steps: 0,
            reopen: true,
            notification_minutes: 0,
            automatic_notifications: false,
            notify: false,
            metrics: true,
            status_bar: BTreeMap::new(),
            session_groups: Default::default(),
        }
    }
}
impl Preview {
    pub fn available(&self, a: Action, cx: &App) -> bool {
        let t = &self.tabs[self.current];
        let p = &self.panes[&t.focus];
        let split = matches!(t.tree, Layout::Split { .. });
        match a {
            Instructions => self.workspace.loaded && self.online && p.is_chat(),
            ToggleNotify => cfg!(target_os = "macos") && self.settings.sidebar_mode,
            #[cfg(feature = "plugins")]
            Show(Plugins) => self.workspace.loaded && self.online,
            Show(Files) => !p.input.read(cx).files.is_empty(),
            Show(Tools) => {
                p.history.older || p.history.newer || p.blocks.iter().any(Block::is_tool)
            }
            Show(Collapse) => p.is_chat(),
            Show(Prompts) => self.online && p.is_chat(),
            Show(ChatCollapse) => p.is_chat() && !p.agent.is_empty(),
            Paste if p.is_view() => p.instruction_input().is_some(),
            Show(Model | Effort | SessionUsage) if !p.is_chat() => false,
            Show(Title | Analytics) | Fork | CurrentSubagents => !p.agent.is_empty(),
            Compact(_) => !p.agent.is_empty() && !p.pending() && p.state != "killed",
            Show(Model | Effort) => !p.pending(),
            Detach => p.parent.is_some(),
            Kill => !p.agent.is_empty() && !matches!(p.state.as_str(), "killing" | "killed"),
            Stop => p.state == "running",
            Resume => matches!(p.state.as_str(), "killed" | "error" | "interrupted"),
            Copy => p.last_reply.is_some(),
            CopyChatLink => p.is_chat() && !p.agent.is_empty(),
            Send => p.is_chat() && !p.input.read(cx).value().trim().is_empty(),
            Balance | Stack | Columns | Swap(_) | Zoom | Show(Panes) => split,
            Show(MoveTab) => split || self.tabs.len() > 1,
            Show(Resize) => split && !t.zoom,
            Direction(key, _) => split && has_neighbor(&t.tree, t.focus, &self.rects, key),
            Close => {
                (self.has_peer && self.sole_blank(cx))
                    || !p.agent.is_empty()
                    || split
                    || self.tabs.len() > 1
                    || !p.is_chat()
            }
            Clear => p.is_chat() && !p.blank(cx) && !p.pending(),
            DetachTerminal => p.term.as_ref().is_some_and(|t| !t.closing && t.active()),
            UndoClose => !self.closed.is_empty(),
            CheckUpdates => cx.global::<workspace::Updates>().running.is_some(),
            #[cfg(target_os = "macos")]
            Show(Location) => self.host_tabs,
            Show(ConnectPhone) => !self.target.is_mac(),
            UpdateDaemon => !self.target.is_mac() && self.online && self.daemon_status.is_none(),
            Switch(_) => self.has_peer || self.visible_tabs().iter().any(|&i| i != self.current),
            Jump(_) | Bottom | Show(Find) => {
                !p.blocks.is_empty() || p.history.older || p.history.newer
            }
            _ => true,
        }
    }
    pub(super) fn new_chat(&mut self, cx: &mut App) {
        let id = self.new_pane(cx);
        let tab = &self.tabs[self.current];
        let title = "New session";
        let tab = if tab.project {
            tab.sibling(title, id)
        } else {
            Tab::new(title, id, self.settings.folder.clone())
        };
        self.tabs.push(tab);
        self.select(self.tabs.len() - 1);
    }
    pub fn run_action(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) {
        let focus = self.tabs[self.current].focus;
        match a {
            Instructions => self.open_instructions(cx),
            Show(page) => self.show(page, cx),
            CurrentSubagents => {
                self.show_scoped(Sessions, Some(self.panes[&focus].agent.clone()), cx)
            }
            Quit => self.quit(cx),
            ToggleJevStatus => {
                let _ = self.tx.send((
                    live::JEV_STATUS,
                    serde_json::json!({"op":"jev-status","enabled":!self.jev_status}),
                ));
            }
            ToggleReopen | ToggleMetrics | ToggleSidebar | ToggleNotify | ToggleLiveActivity => {
                if a == ToggleReopen {
                    self.settings.reopen = !self.settings.reopen;
                } else if a == ToggleSidebar {
                    self.settings.sidebar_mode = !self.settings.sidebar_mode;
                    self.sync_alerts(cx);
                } else if a == ToggleLiveActivity {
                    self.settings.show_live_activity = !self.settings.show_live_activity;
                    if !self.settings.show_live_activity {
                        for pane in self.panes.values_mut() {
                            pane.live = Default::default();
                        }
                    }
                } else if a == ToggleNotify {
                    self.toggle_notify(cx);
                } else {
                    use extensions::Field::{Context, Spend};
                    self.settings.metrics = !(self.shown(Context) && self.shown(Spend));
                    self.settings.status_bar.remove(&Context);
                    self.settings.status_bar.remove(&Spend);
                }
                if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
                    self.error = Some(e.to_string().into());
                }
            }
            CheckUpdates => self.check_updates(cx),
            UpdateDaemon => self.update_daemon(cx),
            Restart => self.restart(cx),
            UndoClose => self.undo_close(cx),
            Clear => self.clear_session(focus, cx),
            Close | DetachTerminal => {
                let last = self.has_peer
                    && self.tabs.len() == 1
                    && matches!(self.tabs[0].tree, Layout::Pane(_));
                self.close_pane(focus, matches!(a, DetachTerminal), cx);
                if last && self.sole_blank(cx) {
                    self.park_tab(w, cx);
                }
            }
            Send => self.submit(cx),
            Terminal => self.terminal(None, cx),
            Balance => {
                let tab = &mut self.tabs[self.current];
                tab.zoom = false;
                tab.tree.balance();
            }
            Stack => {
                let mut ids = vec![];
                self.tabs[self.current].tree.order(&mut ids);
                let tab = &mut self.tabs[self.current];
                tab.tree = Layout::grid(&ids, 1);
                tab.zoom = false;
            }
            Paste => {
                self.paste(w, cx);
            }
            New => self.new_chat(cx),
            Switch(prev) => self.cycle_tabs(prev, w, cx),
            Recent(back) => self.cycle_recent(back, w, cx),
            Rename => self.rename(cx),
            Split(right) => {
                self.split_pane(right, cx);
            }
            ZoomIn | ZoomOut | ResetZoom => {
                let steps = match a {
                    ZoomIn => self.settings.zoom_steps.saturating_add(1),
                    ZoomOut => self.settings.zoom_steps.saturating_sub(1),
                    _ => 0,
                }
                .clamp(-4, 10);
                if steps != self.settings.zoom_steps {
                    self.settings.zoom_steps = steps;
                    if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
                        self.error = Some(e.to_string().into());
                    }
                    for p in self.panes.values() {
                        p.scroll.remeasure();
                    }
                    w.refresh();
                }
            }
            Zoom => {
                let t = &mut self.tabs[self.current];
                t.zoom = !t.zoom;
            }
            Jump(next) => self.panes.get_mut(&focus).unwrap().jump(focus, next, cx),
            Bottom => self.panes.get_mut(&focus).unwrap().latest(focus, cx),
            CopyChatLink => chat::copy_link(&self.panes[&focus].agent, cx),
            Copy => {
                if let Some(text) = &self.panes[&focus].last_reply {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
            }
            Compact(method) => {
                let p = self.panes.get_mut(&focus).unwrap();
                let result = remote::key().map_err(|e| e.to_string()).and_then(|key| {
                    remote::send(
                        self.target,
                        &self.tx,
                        focus,
                        json!({"op":"compact","key":key,"args":[p.agent,method]}),
                        &[],
                    )
                });
                if let Err(e) = result {
                    self.error = Some(e.into());
                }
            }
            Stop | Kill | Resume | Detach | Fork => {
                let op = match a {
                    Stop => "stop",
                    Kill => "kill",
                    Resume => "resume",
                    Detach => "detach",
                    _ => "fork",
                };
                let mut q = json!({"op":op,"args":[self.panes[&focus].agent]});
                if matches!(a, Fork | Kill) {
                    match remote::key() {
                        Ok(key) => q["key"] = key.into(),
                        Err(e) => {
                            self.error = Some(e.to_string().into());
                            return;
                        }
                    }
                }
                if self
                    .tx
                    .send((if a == Fork { live::FORK } else { focus }, q))
                    .is_err()
                {
                    self.error = Some("Bridge stopped".into());
                }
            }
            Columns | Swap(_) | Direction(_, _) => {
                let area = self.area(w);
                let t = &mut self.tabs[self.current];
                self.rects.clear();
                self.handles.clear();
                t.tree.arrange(area, &mut self.rects, &mut self.handles);
                let pos = self.rects.iter().position(|p| p.0 == focus).unwrap();
                let count = self.rects.len();
                match a {
                    Columns => {
                        t.tree = Layout::columns(&self.rects);
                        t.zoom = false;
                    }
                    Swap(prev) => t.tree.swap(
                        focus,
                        self.rects[(pos + if prev { count - 1 } else { 1 }) % count].0,
                    ),
                    Direction(key, swap) => {
                        if let Some(other) = neighbor(&self.rects, focus, key) {
                            if swap {
                                t.tree.swap(focus, other)
                            } else {
                                t.focus = other;
                            }
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
}

impl Preview {
    pub(super) fn remote_action(&mut self, request: Value, w: &mut Window, cx: &mut Context<Self>) {
        let project = request["project"].is_string();
        let filter = request.get("filter");
        if request["view"] == true {
            let tx = self.tx.clone();
            let id = request["id"].clone();
            viewport::request(self, live::s(&request["target"]), w, cx, move |result| {
                let _ = tx.send((
                    live::COMMAND_RESULT,
                    json!({"op":"command-result","id":id,"result":result}),
                ));
            });
            return;
        }
        let result = if let Some(value) = filter {
            serde_json::from_value(value.clone())
                .map_err(|e| e.to_string())
                .and_then(|action| {
                    if matches!(action, filters::FilterAction::List) {
                        return self.filter_action(action);
                    }
                    self.check_remote_ready()?;
                    let result = self.filter_action(action)?;
                    self.refocus(w, cx);
                    Ok(result)
                })
        } else if project {
            self.remote_project(&request)
        } else {
            self.dispatch_remote(&request, w, cx)
                .map(Value::from)
                .map_err(String::from)
        };
        let mut reply = json!({"op":"command-result", "id":request["id"]});
        match result {
            Ok(value) => {
                reply[if project || filter.is_some() {
                    "result"
                } else {
                    "status"
                }] = value
            }
            Err(error) => reply["error"] = error.into(),
        }
        let _ = self.tx.send((live::COMMAND_RESULT, reply));
    }

    pub(crate) fn check_remote_ready(&self) -> Result<(), &'static str> {
        if !self.foreground {
            return Err("that host is not focused in Ply");
        }
        if self.panel.is_some()
            || self.rename.is_some()
            || self.viewer.is_some()
            || self.file_form.is_some()
            || self.moving.is_some()
            || self.drag.is_some()
            || self.confirming
        {
            return Err("desktop is busy; finish the current interaction first");
        }
        Ok(())
    }

    fn dispatch_remote(
        &mut self,
        request: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<&'static str, &'static str> {
        let name = live::s(&request["command"]);
        if matches!(name, "close-chat" | "undo-close-chat") {
            self.check_remote_ready()?;
            let agent = request["target"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("missing session")?;
            let token = request["token"].as_str().ok_or("missing close token")?;
            self.mobile_close(agent, token, name == "undo-close-chat", cx)?;
            self.refocus(w, cx);
            return Ok("done");
        }
        let command = Command::find(name);
        if name != "focus" && command.is_none() {
            return Err("update the desktop to use this command");
        }
        self.check_remote_ready()?;
        let previous = self.tabs[self.current].focus;
        let target = if let Some(agent) = request["target"].as_str() {
            self.panes
                .iter()
                .find_map(|(&id, p)| (p.agent == agent).then_some(id))
                .ok_or("agent has no open pane; open it with ply ui open ID first")?
        } else {
            previous
        };
        self.focus_existing(target);
        let Some(command) = command else {
            self.refocus(w, cx);
            return Ok("focused");
        };
        // Directional actions use the target tab's geometry, not the last rendered tab.
        self.rects.clear();
        self.handles.clear();
        self.tabs[self.current]
            .tree
            .arrange(self.area(w), &mut self.rects, &mut self.handles);
        if !self.available(command.action, cx) {
            self.focus_existing(previous);
            return Err("command unavailable in this pane");
        }
        self.refocus(w, cx);
        if let Action::Switch(prev) = command.action {
            if let Some(i) = self.next_visible(prev).filter(|i| *i != self.current) {
                self.select(i);
                self.refocus(w, cx);
                return Ok("done");
            }
            self.focus_existing(previous);
            return Err("no other tab on this host");
        }
        // Desktop navigation is for the user. CLI requests must never
        // redirect focus (and the next user's keystroke) to another host.
        if command.action == Action::Close && !command.confirm_remote() {
            self.close_pane(target, false, cx);
            self.refocus(w, cx);
            return Ok("dispatched");
        }
        if command.confirm_remote() {
            self.confirming = true;
            let pane = &self.panes[&target];
            let agent = pane.agent.clone();
            let prompt = w.prompt(
                PromptLevel::Warning,
                &format!("Allow a CLI request to run “{}”?", command.label),
                Some(&format!("Target: {}", pane.title)),
                &["Cancel", "Allow"],
                cx,
            );
            cx.spawn_in(w, async move |view, cx| {
                let approved = prompt.await == Ok(1);
                let _ = view.update_in(cx, |v, w, cx| {
                    v.confirming = false;
                    if approved
                        && v.foreground
                        && v.tabs[v.current].focus == target
                        && v.panes[&target].agent == agent
                        && v.panel.is_none()
                        && v.rename.is_none()
                        && v.available(command.action, cx)
                    {
                        v.run_action(command.action, w, cx);
                        v.refocus(w, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return Ok("awaiting desktop confirmation");
        }
        self.run_action(command.action, w, cx);
        self.refocus(w, cx);
        Ok(if self.panel.is_some() || self.rename.is_some() {
            "opened picker"
        } else {
            "dispatched"
        })
    }
}

fn has_neighbor(tree: &Layout, focus: usize, rects: &[(usize, Rect)], key: &str) -> bool {
    let area = rects
        .iter()
        .map(|&(_, r)| r)
        .reduce(Rect::union)
        .unwrap_or(Rect {
            min: [0., 0.],
            max: [1000., 1000.],
        });
    tree.neighbor(area, focus, key).is_some()
}

#[cfg(test)]
mod tests {
    use super::{Layout, Rect, has_neighbor};

    #[test]
    fn direction_finds_neighbor_while_zoomed() {
        let mut tree = Layout::Pane(1);
        tree.split(1, 2, true);
        let zoomed_rects = vec![(
            2,
            Rect {
                min: [0., 0.],
                max: [1200., 800.],
            },
        )];
        assert!(has_neighbor(&tree, 2, &zoomed_rects, "h"));
        assert!(!has_neighbor(&tree, 2, &zoomed_rects, "l"));
        assert!(has_neighbor(&tree, 1, &zoomed_rects, "l"));
        assert!(!has_neighbor(&tree, 1, &zoomed_rects, "h"));
    }
}
