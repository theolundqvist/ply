use super::*;
use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Commands,
    Slash,
    Sessions,
    Subagents,
    Crons,
    Model,
    Effort,
    Settings,
    DefaultModel,
    DefaultEffort,
    Folder,
    Projects,
    ProjectPath,
    ProjectName,
    ProjectRename,
    ProjectIcon,
    Font,
    LineSpacing,
    PreferredContext,
    Colours,
    Colour(usize),
    Tabs,
    MoveTab,
    Panes,
    Resize,
    Title,
    Find,
    Usage,
    Import,
    SessionUsage,
    Accounts,
    AddAccount,
    EditAccount,
    Tools,
    Collapse,
    Terminals,
    Pulls,
    Files,
    Grid,
    Mcp,
    McpTools,
    McpTool,
}
impl Page {
    pub fn title(self) -> &'static str {
        use Page::*;
        match self {
            Tools => "Tool output",
            Collapse => "Tool visibility",
            Terminals => "Running terminals",
            Pulls => "Pull requests",
            Files => "Remove attachment",
            Grid => "Pane grid",
            Mcp => "MCP servers",
            McpTools => "Tools",
            McpTool => "Arguments",
            Commands => "Commands",
            Slash => "Slash commands",
            Sessions => "Sessions",
            Subagents => "Subagents",
            Crons => "Crons",
            Model => "Session model",
            Effort => "Reasoning effort",
            Settings => "Settings",
            DefaultModel => "Default model",
            DefaultEffort => "Default effort",
            Folder => "Working directory",
            Projects => "Projects",
            ProjectPath => "Project directory",
            ProjectName => "Project name",
            ProjectRename => "Rename project",
            ProjectIcon => "Project icon (optional)",
            Font => "Font size",
            LineSpacing => "Line spacing",
            PreferredContext => "Preferred max context",
            Colours => "Colours",
            Colour(i) => colours::NAMES[i],
            Tabs => "Switch tab",
            MoveTab => "Move pane to tab",
            Panes => "Focus pane",
            Resize => "Resize panes",
            Title => "Rename session",
            Find => "Find in conversation",
            Usage => "Usage",
            Import => "Import",
            SessionUsage => "Session usage",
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
            Self::Folder
                | Self::ProjectPath
                | Self::ProjectRename
                | Self::ProjectName
                | Self::ProjectIcon
                | Self::Title
                | Self::EditAccount
        )
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Show(Page),
    New,
    Split(bool),
    Zoom,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    ToggleReopen,
    ToggleMetrics,
    Columns,
    Swap(bool),
    Direction(&'static str, bool),
    Close,
    UndoClose,
    DetachTerminal,
    CheckUpdates,
    UpdateDaemon,
    Restart,
    Switch(bool),
    Rename,
    Jump(bool),
    Bottom,
    Stop,
    Resume,
    Fork,
    Compact(&'static str),
    Detach,
    Copy,
    Send,
    Quit,
    Terminal,
    Paste,
    Balance,
    Stack,
}
use Action::*;
use Page::*;
pub struct Command {
    pub id: &'static str,
    pub action: Action,
    pub label: &'static str,
    pub slash: &'static str,
    pub keys: &'static str,
}
macro_rules! commands {
    ($(($action:expr,$label:literal,$slash:literal,$keys:literal)),*$(,)?) => {
        pub const COMMANDS: &[Command] = &[$(Command {
            id: stringify!($action), action: $action, label: $label, slash: $slash, keys: $keys,
        }),*];
    };
}
commands![
    (New, "New session in a tab", "new", "⌘T"),
    (Show(Projects), "Change project", "project", ""),
    (Show(Sessions), "Open session", "sessions", ""),
    (Terminal, "Open terminal", "terminal", "⌘⇧T"),
    (DetachTerminal, "Detach terminal", "detach-terminal", ""),
    (Show(Terminals), "Reattach terminal", "terminals", ""),
    (Show(Pulls), "Open PR Cockpit link", "prs", ""),
    (Show(Tools), "Inspect tool output", "tools", ""),
    (Show(Collapse), "Choose tool visibility", "collapse", ""),
    (Paste, "Paste from clipboard", "paste", "⌘V"),
    (Show(Files), "Remove attachment", "files", ""),
    (Show(Model), "Change model", "model", ""),
    (Show(Effort), "Change reasoning effort", "effort", ""),
    (Show(Find), "Find in conversation", "find", "⌘F"),
    (Show(Subagents), "Open subagents", "subagents", ""),
    (Show(Crons), "View scheduled runs", "crons", ""),
    (Show(Usage), "Account usage", "usage", ""),
    (Show(Import), "Import", "import", ""),
    (
        Show(SessionUsage),
        "Session context and cost",
        "session-usage",
        ""
    ),
    (Show(Accounts), "Manage accounts", "accounts", ""),
    (Show(AddAccount), "Add account", "", ""),
    (Show(Settings), "Settings", "settings", "⌘,"),
    (Show(Mcp), "MCP servers", "mcp", ""),
    (Show(Grid), "Arrange pane grid", "grid", ""),
    (Balance, "Balance panes", "balance", ""),
    (Stack, "Stack panes vertically", "stack", ""),
    (Show(Title), "Rename session", "title", ""),
    (Fork, "Fork session in a new tab", "fork", ""),
    (Compact("manual"), "Compact context manually", "compact", ""),
    (Compact("soft"), "Summarize older turns", "compact soft", ""),
    (Copy, "Copy last reply", "copy", ""),
    (Stop, "Stop current turn", "stop", "Ctrl C"),
    (Resume, "Resume stopped session", "resume", ""),
    (Detach, "Detach from parent", "detach", ""),
    (Show(Tabs), "Switch tab", "tabs", "⌘1–9"),
    (Show(MoveTab), "Move pane to tab", "move-tab", ""),
    (Rename, "Rename tab", "rename", "Ctrl B  ,"),
    (Switch(true), "Previous tab", "", "Ctrl ⇧ H"),
    (Switch(false), "Next tab", "", "Ctrl ⇧ L"),
    (Split(true), "Split right", "split", "⌘N"),
    (Split(false), "Split down", "down", "⌘⇧N"),
    (Show(Panes), "Focus pane", "panes", ""),
    (Zoom, "Toggle pane zoom", "zoom", "Ctrl B  Z"),
    (ZoomIn, "Zoom in", "", "⌘+"),
    (ZoomOut, "Zoom out", "", "⌘−"),
    (ResetZoom, "Reset interface zoom", "", "⌘0"),
    (Show(Resize), "Resize panes", "resize", ""),
    (
        Columns,
        "Arrange horizontally in columns",
        "columns",
        "Ctrl B  Space"
    ),
    (Swap(true), "Move pane backward", "", "Ctrl B  {"),
    (Swap(false), "Move pane forward", "", "Ctrl B  }"),
    (Direction("h", false), "Focus left", "", "Ctrl H"),
    (Direction("j", false), "Focus below", "", "Ctrl J"),
    (Direction("k", false), "Focus above", "", "Ctrl K"),
    (Direction("l", false), "Focus right", "", "Ctrl L"),
    (Direction("h", true), "Move pane left", "", "⌘⇧H"),
    (Direction("j", true), "Move pane down", "", "⌘⇧J"),
    (Direction("k", true), "Move pane up", "", "⌘⇧K"),
    (Direction("l", true), "Move pane right", "", "⌘⇧L"),
    (Jump(false), "Previous user message", "prev", "Ctrl U"),
    (Jump(true), "Next user message", "next", "Ctrl D"),
    (Bottom, "Jump to latest message", "bottom", ""),
    (Close, "Close pane or tab", "close", "⌘W"),
    (UndoClose, "Reopen closed pane", "reopen", "⌘Z"),
    (CheckUpdates, "Check for updates", "", "Update now"),
    (
        UpdateDaemon,
        "Update daemon",
        "",
        "Restart and resume agents"
    ),
    (Restart, "Restart Ply", "", ""),
    (Send, "Send draft", "", "Enter"),
    (Show(Commands), "Browse all commands", "help", "⌘K"),
    (Quit, "Quit Ply", "", "⌘Q"),
    (Show(DefaultModel), "Default model", "", "Settings"),
    (Show(DefaultEffort), "Default effort", "", "Settings"),
    (
        Show(PreferredContext),
        "Preferred max context",
        "",
        "Settings"
    ),
    (Show(Folder), "Working directory", "", "Settings"),
    (Show(Font), "Font size", "", "Settings"),
    (Show(LineSpacing), "Line spacing", "", "Settings"),
    (Show(Colours), "Colours", "", "Settings"),
    (ToggleReopen, "Reopen workspace", "", "Settings"),
    (ToggleMetrics, "Show context and cost", "", "Settings"),
];

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Preferences {
    #[serde(default)]
    pub shortcuts: BTreeMap<String, String>,
    pub model: String,
    #[serde(default = "default_favorites")]
    pub favorites: Vec<SharedString>,
    pub effort: String,
    pub folder: String,
    #[serde(default)]
    pub projects: BTreeMap<PathBuf, palette::projects::Project>,
    pub font: u16,
    #[serde(default = "default_spacing")]
    pub spacing: u16,
    #[serde(default)]
    pub colours: colours::Colours,
    #[serde(default)]
    zoom_steps: i8,
    pub reopen: bool,
    pub metrics: bool,
}
fn default_spacing() -> u16 {
    165
}
fn default_favorites() -> Vec<SharedString> {
    ["neon", "astra", "fable", "opus", "sol"]
        .into_iter()
        .map(SharedString::from)
        .collect()
}
impl Preferences {
    pub fn scale(&self) -> f32 {
        1. + f32::from(self.zoom_steps.clamp(-4, 10)) / 10.
    }
    pub(super) fn path() -> PathBuf {
        PathBuf::from(std::env::var_os("HOME").expect("HOME"))
            .join(if cfg!(target_os = "macos") {
                "Library/Application Support/Plywake"
            } else {
                ".config/plywake"
            })
            .join("settings.json")
    }
    pub fn load() -> io::Result<Self> {
        match fs::read(Self::path()) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self {
                shortcuts: Default::default(),
                model: "astra".into(),
                favorites: default_favorites(),
                effort: "high".into(),
                folder: "/root/dev".into(),
                projects: BTreeMap::new(),
                font: 18,
                spacing: default_spacing(),
                colours: Default::default(),
                zoom_steps: 0,
                reopen: true,
                metrics: true,
            }),
            Err(e) => Err(e),
        }
    }
    pub fn save(&self) -> io::Result<()> {
        let path = Self::path();
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, path)
    }
}
impl Preview {
    pub fn available(&self, a: Action, cx: &App) -> bool {
        let t = &self.tabs[self.current];
        let p = &self.panes[&t.focus];
        let split = matches!(t.tree, Layout::Split { .. });
        match a {
            Show(Files) => !p.input.read(cx).files.is_empty(),
            Show(Tools) => {
                p.history.older || p.history.newer || p.blocks.iter().any(Block::is_tool)
            }
            Show(Collapse) => p.is_chat(),
            Paste if p.dashboard.is_some() => false,
            Show(Model | Effort | SessionUsage) if !p.is_chat() => false,
            Show(Title) | Fork => !p.agent.is_empty(),
            Compact(_) => !p.agent.is_empty() && !p.pending() && p.state != "killed",
            Show(Model) => p.state != "running" && !p.pending(),
            Show(Effort) => !p.pending(),
            Detach => p.parent,
            Stop => p.state == "running",
            Resume => matches!(p.state.as_str(), "killed" | "error" | "interrupted"),
            Copy => p.last_reply.is_some(),
            Send => !p.input.read(cx).value().trim().is_empty(),
            Balance | Stack | Columns | Swap(_) | Zoom | Show(Panes) => split,
            Show(MoveTab) => split || self.tabs.len() > 1,
            Show(Resize) => split && !t.zoom,
            Direction(key, _) => neighbor(&self.rects, t.focus, key).is_some(),
            Close => split || self.tabs.len() > 1 || !p.is_chat(),
            DetachTerminal => p.term.as_ref().is_some_and(|t| !t.closing && t.active()),
            UndoClose => !self.closed.is_empty(),
            CheckUpdates => self.running_revision.is_some(),
            UpdateDaemon => self.online && self.daemon_status.is_none(),
            Switch(_) => self.tabs.len() > 1,
            Jump(_) | Bottom | Show(Find) => {
                !p.blocks.is_empty() || p.history.older || p.history.newer
            }
            _ => true,
        }
    }
    pub fn run_action(&mut self, a: Action, w: &mut Window, cx: &mut Context<Self>) {
        let focus = self.tabs[self.current].focus;
        match a {
            Show(page) => self.show(page, cx),
            Quit => self.quit(cx),
            ToggleReopen | ToggleMetrics => {
                let setting = if a == ToggleReopen {
                    &mut self.settings.reopen
                } else {
                    &mut self.settings.metrics
                };
                *setting = !*setting;
                if let Err(e) = self.settings.save() {
                    self.error = Some(e.to_string().into());
                }
            }
            CheckUpdates => self.check_updates(cx),
            UpdateDaemon => self.update_daemon(cx),
            Restart => self.restart(cx),
            UndoClose => self.undo_close(cx),
            Close | DetachTerminal => self.close_pane(focus, matches!(a, DetachTerminal), cx),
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
            New => {
                let id = self.new_pane(cx);
                self.tabs
                    .push(self.tabs[self.current].sibling("New session", id));
                self.select(self.tabs.len() - 1);
            }
            Switch(prev) => {
                let n = self.tabs.len();
                self.select((self.current + if prev { n - 1 } else { 1 }) % n);
            }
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
                    if let Err(e) = self.settings.save() {
                        self.error = Some(e.to_string().into());
                    }
                    for p in self.panes.values_mut() {
                        if p.at_bottom() {
                            p.scroll.scroll_to_bottom();
                        }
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
            Copy => {
                if let Some(text) = &self.panes[&focus].last_reply {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
            }
            Compact(method) => {
                let p = self.panes.get_mut(&focus).unwrap();
                let result = remote::key().map_err(|e| e.to_string()).and_then(|key| {
                    remote::send(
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
            Stop | Resume | Detach | Fork => {
                let op = match a {
                    Stop => "stop",
                    Resume => "resume",
                    Detach => "detach",
                    _ => "fork",
                };
                let mut q = json!({"op":op,"args":[self.panes[&focus].agent]});
                if a == Fork {
                    match remote::key() {
                        Ok(key) => q["key"] = key.into(),
                        Err(e) => {
                            self.error = Some(e.to_string().into());
                            return;
                        }
                    }
                }
                let _ = self
                    .tx
                    .send((if a == Fork { live::FORK } else { focus }, q));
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
