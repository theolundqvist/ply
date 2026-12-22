use super::*;
use commands::Page::*;
use live::{rows, s, usage};

pub(crate) mod accounts;
pub(super) mod analytics;
mod filters;
mod mcp;
pub(super) mod models;
#[cfg(feature = "plugins")]
mod plugins;
#[cfg(feature = "plugins")]
pub(super) use plugins::PluginCatalog;
pub(super) mod projects;
mod sessions;
mod typography;
pub(crate) use sessions::{SessionGroups, session_request};

const PR_MODIFIER: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};
const PR_FILTERS: [&str; 6] = ["All", "Open", "Ready", "Merging", "Merged", "Closed"];
const GRID_COLS: usize = 6;
const INITIAL_GRID_ROWS: usize = 4;

fn grid_size(index: usize) -> (usize, usize) {
    (index % GRID_COLS + 1, index / GRID_COLS + 1)
}

fn grid_move(i: usize, rows: &mut usize, key: &str) -> usize {
    match key {
        "left" => i.saturating_sub(1),
        "right" | "tab" => (i + 1) % (GRID_COLS * *rows),
        "up" if i >= GRID_COLS => i - GRID_COLS,
        "down" => {
            let next = i + GRID_COLS;
            *rows = (*rows).max(grid_size(next).1);
            next
        }
        _ => i,
    }
}

#[::core::prelude::v1::test]
fn grid_expands_down_and_keeps_the_selected_column() {
    let mut rows = INITIAL_GRID_ROWS;
    let mut i = 2;
    for row in 2..=6 {
        i = grid_move(i, &mut rows, "down");
        assert_eq!(grid_size(i), (3, row));
        assert_eq!(rows, row.max(4));
    }
    assert_eq!(grid_size(grid_move(i, &mut rows, "up")), (3, 5));
    assert_eq!(grid_move(2, &mut rows, "up"), 2);
    assert_eq!(grid_move(23, &mut rows, "tab"), 24);
    assert_eq!(grid_move(35, &mut rows, "right"), 0);
}

pub struct Palette {
    parent: Option<Box<Palette>>,
    pub page: Page,
    pub input: Entity<TextInput>,
    recalled: Option<usize>,
    index: usize,
    grid_rows: usize,
    scroll: ScrollHandle,
    session_scroll: UniformListScrollHandle,
    session: sessions::SessionState,
    session_scope: sessions::Scope,
    pub(super) session_parent: Option<String>,
    models: Option<models::List>,
    fonts: Vec<String>,
    #[cfg(target_os = "macos")]
    icons: Vec<app_icon::Icon>,
    pub(super) backdrop: Option<Entity<AnalyticsBackdrop>>,
    mcp: mcp::Browser,
    pub(super) reading: Option<Box<import::Reading>>,
    _watch: Subscription,
    search: Option<Task<()>>,
    hits: Option<(usize, Value)>,
    slider: Option<typography::Slider>,
    logo: Option<Result<projects::Logo, String>>,
    account: String,
    pub(super) pulls: Vec<cockpit::Pull>,
    pr_filter: usize,
    breakdown: bool,
    analytics: analytics::Panel,
    pub(crate) phone: Option<phone::Pairing>,
    capture: Option<Capture>,
}
impl Palette {
    fn is_plugins(&self) -> bool {
        #[cfg(feature = "plugins")]
        {
            self.page == Plugins
        }
        #[cfg(not(feature = "plugins"))]
        {
            false
        }
    }
}
struct Capture {
    command: &'static commands::Command,
    chord: bool,
    prefix: Option<Keystroke>,
    error: Option<String>,
}
impl Capture {
    fn new(action: Action) -> Self {
        Self {
            command: shortcuts::command(action),
            chord: false,
            prefix: None,
            error: None,
        }
    }
}
#[derive(Clone)]
enum Pick {
    Host(&'static registry::HostCommand, Vec<String>),
    #[cfg(feature = "plugins")]
    Install(std::sync::Arc<plugins::Listing>),
    Run(Action),
    #[cfg(target_os = "macos")]
    StartOn(target::Target),
    #[cfg(target_os = "macos")]
    ToggleHosts,
    #[cfg(target_os = "macos")]
    ToggleHostTabs,
    #[cfg(target_os = "macos")]
    ToggleCloudBash,
    Visibility(ToolView),
    InheritVisibility,
    ToggleFinalAnswers,
    ToggleTitleCase,
    ToggleLatestButton,
    ToggleImmediateRead,
    ToggleIdleStatus,
    ToggleUnreadDivider,
    SetActivity(activity::Group, bool),
    Filter(crate::filters::FilterAction),
    CompleteFilter(std::ops::Range<usize>, String, Option<Indicator>),
    ToggleField(extensions::Field),
    ToggleContextRing,
    Notifications,
    AutomaticNotifications,
    SystemNotifications,
    TestNotification,
    Project(projects::ProjectAction),
    Ping(i64, String),
    Session(String),
    Tab(usize),
    Pane(usize),
    Choose(String),
    Account(String),
    AccountUpdate(Value),
    RefreshAccounts,
    Mcp(usize),
    RetryMcp,
    SignIn(&'static str),
    #[cfg(target_os = "macos")]
    ShowAppIcons,
    #[cfg(target_os = "macos")]
    SetAppIcon(usize),
    ResetColours,
    Go(usize, i64),
    Search(Option<i64>),
    Link(String),
    Prompt(usize),
    Attach(String),
    Remove(usize),
    Size(usize, f32),
    Info,
    Breakdown,
}
struct Entry {
    title: String,
    detail: String,
    hint: String,
    pick: Pick,
}
impl Entry {
    fn new(title: impl Into<String>, hint: impl Into<String>, pick: Pick) -> Self {
        Self {
            title: title.into(),
            hint: hint.into(),
            detail: String::new(),
            pick,
        }
    }
    fn command(c: &commands::Command, pref: &Preferences) -> Self {
        let mut row = Self::new(c.label, c.hint(pref), Pick::Run(c.action));
        if !c.slash.is_empty() {
            row.detail = format!("/{}", c.slash);
        }
        row
    }
    fn detail(mut self, value: impl Into<String>) -> Self {
        self.detail = value.into();
        self
    }
}
fn completion_index(rows: &[Entry], selected: usize) -> Option<usize> {
    let complete = |row: &Entry| matches!(row.pick, Pick::CompleteFilter(..));
    if rows.get(selected).is_some_and(complete) {
        Some(selected)
    } else {
        rows.iter().position(complete)
    }
}
fn host_entry(input: &str) -> Option<Entry> {
    let cmd = registry::HOST
        .iter()
        .filter(|c| {
            input
                .strip_prefix(c.name)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
        })
        .max_by_key(|c| c.name.len())?;
    let Some(argv) = shlex::split(input) else {
        return Some(Entry::new(
            "Finish quoting the arguments",
            "CLI",
            Pick::Info,
        ));
    };
    Some(Entry::new(input, "Run on host", Pick::Host(cmd, argv)).detail(cmd.usage))
}

pub(super) fn age(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}
impl Preview {
    pub fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.show_scoped(page, None, cx);
    }
    pub(super) fn show_scoped(
        &mut self,
        page: Page,
        session_parent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if page == Inbox && self.ping_inbox.items.is_empty() {
            return;
        }
        if page == Settings {
            self.authorization.check(false, cx);
        }
        self.apply_name(cx);
        self.leader = None;
        self.drag = None;
        if page == Sessions
            && let Some(saved) = self.background_search.take()
            && (session_parent.is_none() || saved.session_parent == session_parent)
        {
            self.panel = Some(saved);
            return;
        }
        let p = &self.panes[&self.tabs[self.current].focus];
        let initial = match page {
            Folder => p
                .working_directory(&self.tabs[self.current])
                .to_owned()
                .into(),
            Font => self.settings.font.to_string().into(),
            StatusBarScale => self.settings.status_bar_scale.to_string().into(),
            ChatWidth => self.settings.chat_width.to_string().into(),
            PreferredContext => format!("{}000", self.preferred_context).into(),
            HardContext => format!("{}000", self.hard_context).into(),
            Colour(i) => format!("#{:06X}", self.settings.colours.0[i]).into(),
            LineSpacing => format!("{:.2}", self.settings.spacing as f32 / 100.).into(),
            FilterTabs => self
                .filter
                .as_ref()
                .map(|f| SharedString::from(f.source.clone()))
                .unwrap_or_default(),
            Title => self.settings.chat_label(&p.title),
            _ => SharedString::default(),
        };
        let input = cx.new(|cx| TextInput::new(initial, cx));
        let mut last_session_query = String::new();
        let watch = cx.observe(&input, move |v, field, cx| {
            if let Some(menu) = &mut v.panel
                && menu.input == field
            {
                // Selection changes also notify observers. Don't discard pages or
                // repeat a search just because the caret moved.
                if menu.page == Sessions {
                    let query = menu.input.read(cx).value().trim();
                    if query == last_session_query {
                        return;
                    }
                    last_session_query = query.to_owned();
                    v.search_sessions(cx);
                    return;
                }
                menu.index = 0;
                if let Some(list) = &mut menu.models {
                    list.ids.clear();
                    v.filter_models(cx);
                } else if menu.page == Import {
                    v.filter_import(cx);
                } else if matches!(menu.page, Find | Tools) {
                    v.find_page(None, cx);
                } else {
                    menu.scroll.scroll_to_item(0);
                }
                cx.notify();
            }
        });
        self.panel = Some(Palette {
            parent: None,
            page,
            input,
            recalled: None,
            index: 0,
            grid_rows: INITIAL_GRID_ROWS,
            scroll: ScrollHandle::new(),
            session_scroll: Default::default(),
            session: Default::default(),
            session_scope: Default::default(),
            session_parent: session_parent.clone(),
            models: matches!(page, Model | DefaultModel).then(models::List::default),
            #[cfg(target_os = "macos")]
            icons: Vec::new(),
            fonts: if page == FontFamily {
                let mut fonts = cx.text_system().all_font_names();
                fonts.sort_by_key(|s| match s.as_str() {
                    "0xProto Nerd Font Mono" => 0,
                    chat::MONO => 1,
                    _ => 2,
                });
                fonts
            } else {
                Vec::new()
            },
            mcp: Default::default(),
            reading: None,
            _watch: watch,
            search: None,
            hits: None,
            slider: typography::Slider::new(page),
            logo: None,
            account: String::new(),
            pulls: Vec::new(),
            pr_filter: 0,
            breakdown: false,
            analytics: Default::default(),
            backdrop: (page == Analytics).then(|| {
                let owner = cx.weak_entity();
                cx.new(|_| AnalyticsBackdrop(owner))
            }),
            phone: None,
            capture: None,
        });
        if matches!(page, Model | DefaultModel) {
            self.models.request(&self.tx);
            self.filter_models(cx);
        }
        if matches!(page, Usage | Accounts | AddAccount) {
            self.request_quota(json!({"op":"quota"}), cx);
        }
        if page == Sessions {
            self.visible_sessions.clear();
            let request = session_request("", Value::Null, session_parent.as_deref());
            self.session_results = if self.recent_sessions["parent"] == request["parent"] {
                self.recent_sessions.clone()
            } else {
                Value::Null
            };
            let _ = self.tx.send((live::SESSIONS, request));
        }
        if matches!(page, Find | Tools) {
            self.find_page(None, cx);
        }
        if page == Import {
            self.show_import(cx);
        }
        if page == ConnectPhone {
            self.begin_pairing(cx);
        }
        if page == Analytics {
            self.load_analytics(cx);
        }
        if page.directory() {
            self.poll();
        }
        if page == Terminals {
            let _ = self
                .tx
                .send((live::JOBS, json!({"op":"job","args":["list","--all"]})));
        }
        if page == Mcp {
            self.load_mcp(cx);
        }
        if page == Prompts {
            let id = self.tabs[self.current].focus;
            let menu = self.panel.as_mut().unwrap();
            let target = menu.input.entity_id();
            let host = self.target;
            menu.search = Some(cx.spawn(async move |view, cx| {
                let result = remote::metadata(host, json!({"op":"prompts"})).await;
                let _ = view.update(cx, |v, cx| {
                    if let Some(menu) = &mut v.panel
                        && menu.input.entity_id() == target
                    {
                        menu.search = None;
                        match result {
                            Ok(list) => menu.hits = Some((id, list)),
                            Err(error) => v.error = Some(error.into()),
                        }
                        cx.notify();
                    }
                });
            }));
        }
        if page == Pulls {
            let focused = self.panes[&self.tabs[self.current].focus].agent.clone();
            let pulls = self.pr_links(&Value::Null);
            let menu = self.panel.as_mut().unwrap();
            menu.pulls = pulls;
            let target = menu.input.entity_id();
            let host = self.target;
            menu.search = Some(cx.spawn(async move |view, cx| {
                let saved = remote::metadata(host, json!({"op":"session-prs", "focused": focused}))
                    .await
                    .unwrap_or_default();
                let _ = view.update(cx, |v, cx| {
                    if v.panel
                        .as_ref()
                        .is_some_and(|menu| menu.input.entity_id() == target)
                    {
                        let pulls = v.pr_links(&saved);
                        let menu = v.panel.as_mut().unwrap();
                        menu.pulls = pulls;
                        menu.search = None;
                        v.refresh_prs(cx);
                        cx.notify();
                    }
                });
            }));
        }
        #[cfg(feature = "plugins")]
        if page == Plugins {
            self.load_plugins(cx);
        }
    }
    fn find_page(&mut self, before: Option<i64>, cx: &mut Context<Self>) {
        let id = self.tabs[self.current].focus;
        let pane = &self.panes[&id];
        let menu = self.panel.as_mut().unwrap();
        if pane.agent.is_empty() {
            return;
        }
        let query = menu.input.read(cx).value().trim();
        let mut q = pane.query(id);
        q["query"] = query.into();
        q["tools"] = (menu.page == Tools).into();
        if let Some(seq) = before {
            q["before"] = seq.into();
        }
        let target = menu.input.entity_id();
        let wait = (!query.is_empty() && before.is_none()).then(|| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
        });
        menu.hits = None;
        menu.index = 0;
        menu.scroll.scroll_to_item(0);
        let host = self.target;
        menu.search = Some(cx.spawn(async move |view, cx| {
            if let Some(wait) = wait {
                wait.await;
            }
            let result = remote::metadata(host, q).await;
            let _ = view.update(cx, |v, cx| {
                if let Some(menu) = &mut v.panel
                    && menu.input.entity_id() == target
                    && v.tabs[v.current].focus == id
                {
                    menu.search = None;
                    match result {
                        Ok(hits) => menu.hits = Some((id, hits)),
                        Err(error) => v.error = Some(error.into()),
                    }
                    cx.notify();
                }
            });
        }));
    }
    #[cfg(target_os = "macos")]
    fn mac_settings(&self, out: &mut Vec<Entry>, cx: &App) {
        out.push(
            Entry::new(
                "Cloud & Local tabs",
                if self.host_tabs { "On" } else { "Off" },
                Pick::ToggleHostTabs,
            )
            .detail("Show the host picker and /host for new chats on this Mac."),
        );
        let (status, detail) = cx.global::<cloud_bash::Access>().row();
        out.push(
            Entry::new(
                "Allow Cloud to run Bash on this Mac",
                status,
                Pick::ToggleCloudBash,
            )
            .detail(detail),
        );
    }
    fn entries(&self, menu: &Palette, cx: &App) -> Vec<Entry> {
        let mut out = vec![];
        let page = menu.page;
        let t = &self.tabs[self.current];
        let p = &self.panes[&t.focus];
        let input = menu.input.read(cx).value().trim();
        let q = input.trim_start_matches('/').to_lowercase();
        let q = if matches!(page, Commands | Settings) && q.contains("color") {
            q.replace("color", "colour")
        } else {
            q
        };
        let pref = &self.settings;
        #[cfg(target_os = "macos")]
        if !self.workspace.loaded
            && self.settings.reopen
            && matches!(page, Commands | Slash | Settings)
        {
            // Let the user opt in during an outage without exposing actions
            // that require a restored workspace or a connected daemon.
            if page == Settings {
                self.mac_settings(&mut out, cx);
            } else {
                if self.host_tabs {
                    out.push(Entry::command(
                        shortcuts::command(Action::Show(Location)),
                        pref,
                    ));
                }
                if page == Commands {
                    out.push(Entry::command(
                        shortcuts::command(Action::Show(Settings)),
                        pref,
                    ));
                }
            }
            out.retain(|e| {
                e.title.to_lowercase().contains(&q)
                    || e.detail.trim_start_matches('/').to_lowercase().contains(&q)
            });
            return out;
        }
        if page == Commands
            && let Some(entry) = host_entry(input)
        {
            if input == "mcp" {
                return vec![
                    Entry::command(shortcuts::command(Action::Show(Mcp)), pref),
                    entry,
                ];
            }
            return vec![entry];
        }
        if page == Commands
            && let Some((prefix, stroke)) = shortcuts::query(input)
        {
            let Some(action) = pref.binding(prefix.as_ref(), &stroke) else {
                return vec![Entry::new(
                    if prefix.is_some() {
                        "No command assigned".into()
                    } else if pref.is_prefix(&stroke) {
                        "Chord prefix".into()
                    } else {
                        shortcuts::shortcut_info(&stroke, pref.sidebar_mode)
                    },
                    input,
                    Pick::Info,
                )];
            };
            #[cfg(target_os = "macos")]
            if action == Action::Show(Location) && !self.host_tabs {
                return vec![];
            }
            return vec![Entry::command(shortcuts::command(action), pref)];
        }
        let model_name = |id: &str| self.models.name(id).to_owned();
        match page {
            #[cfg(target_os = "macos")]
            Location => {
                if !self.host_tabs {
                    return out;
                }
                use target::Target::*;
                for (host, detail) in [
                    (Cloud, "Linux server · keeps working when this Mac sleeps"),
                    (
                        ThisMac,
                        "Local files and Bash · works without the cloud server",
                    ),
                ] {
                    if host == self.target && !self.online {
                        continue;
                    }
                    let hint = if host == self.target {
                        "Current host"
                    } else {
                        "New tab"
                    };
                    out.push(Entry::new(host.label(), hint, Pick::StartOn(host)).detail(detail));
                }
                let (title, hint) = if self.split_hosts {
                    ("Show only this tab", "End split")
                } else {
                    ("Show Cloud and Local side by side", "Split")
                };
                out.push(Entry::new(title, hint, Pick::ToggleHosts));
            }
            #[cfg(feature = "plugins")]
            Plugins => match &self.plugin_catalog.entries {
                None => return vec![Entry::new("Loading plugins…", "", Pick::Info)],
                Some(Err(error)) => return vec![Entry::new(error, "", Pick::Info)],
                Some(Ok(list)) => {
                    for plugin in list {
                        out.push(
                            Entry::new(
                                &plugin.title,
                                if plugin.installed {
                                    "Customize with agent"
                                } else {
                                    "Install with agent"
                                },
                                Pick::Install(plugin.clone()),
                            )
                            .detail(&plugin.byline),
                        );
                    }
                }
            },
            Commands | Slash => {
                // Host commands are exact-input only, never fuzzy search results.
                for c in commands::COMMANDS {
                    #[cfg(target_os = "macos")]
                    if c.action == Action::Show(Location) && !self.host_tabs {
                        continue;
                    }
                    if (matches!(c.action, Action::Show(Inbox)) && self.ping_inbox.items.is_empty())
                        || (c.action == Action::ToggleNotify && !self.available(c.action, cx))
                        || (page == Slash && c.slash.is_empty())
                        || (!self.available(c.action, cx) && (page == Slash || q.is_empty()))
                    {
                        continue;
                    }
                    out.push(Entry::command(c, pref));
                }
            }
            FilterTabs | FilterName => return self.filter_entries(menu, input, cx),
            Projects | ProjectPath | ProjectName | ProjectRename | ProjectIcon => {
                out = menu.project_entries(self, cx);
            }
            Settings => {
                for (label, value, sub) in [
                    ("Default model", model_name(&pref.model), DefaultModel),
                    (
                        "Default reasoning effort",
                        pref.effort.clone(),
                        DefaultEffort,
                    ),
                    (
                        "Projects",
                        if t.project {
                            pref.project_name(&t.cwd).to_owned()
                        } else {
                            "None".into()
                        },
                        Projects,
                    ),
                    (
                        "Working directory",
                        p.working_directory(t).to_owned(),
                        Folder,
                    ),
                    (
                        PreferredContext.title(),
                        format!("{}k tokens", self.preferred_context),
                        PreferredContext,
                    ),
                    (
                        HardContext.title(),
                        format!("{}k tokens", self.hard_context),
                        HardContext,
                    ),
                    (
                        FontFamily.title(),
                        if pref.font_family.is_empty() {
                            "Default".into()
                        } else {
                            pref.font_family.to_string()
                        },
                        FontFamily,
                    ),
                    (Font.title(), format!("{} px", pref.font), Font),
                    (
                        ChatWidth.title(),
                        if pref.chat_width == 0 {
                            "Full width".into()
                        } else {
                            format!("{} px", pref.chat_width)
                        },
                        ChatWidth,
                    ),
                    (StatusBar.title(), "Customise".into(), StatusBar),
                    (Colours.title(), "Customise".into(), Colours),
                    (
                        LineSpacing.title(),
                        format!("{:.2}×", pref.spacing as f32 / 100.),
                        LineSpacing,
                    ),
                    ("Accounts", "Usage and sign-in".into(), Accounts),
                    ("MCP servers", "Browse tools".into(), Mcp),
                ] {
                    out.push(Entry::new(label, value, Pick::Run(Action::Show(sub))));
                }
                out.push(Entry::command(
                    shortcuts::command(Action::Show(Collapse)),
                    pref,
                ));
                for (title, enabled, pick) in [
                    (
                        "Show idle status",
                        pref.show_idle_status(),
                        Pick::ToggleIdleStatus,
                    ),
                    (
                        "Show Latest ↓ button",
                        pref.show_latest_button,
                        Pick::ToggleLatestButton,
                    ),
                    (
                        "Mark chats read immediately",
                        pref.mark_read_immediately,
                        Pick::ToggleImmediateRead,
                    ),
                    (
                        "Show unread divider",
                        pref.show_unread_divider(),
                        Pick::ToggleUnreadDivider,
                    ),
                    (
                        "Show live activity",
                        pref.show_live_activity,
                        Pick::Run(Action::ToggleLiveActivity),
                    ),
                ] {
                    out.push(Entry::new(title, if enabled { "On" } else { "Off" }, pick));
                }
                if pref.show_live_activity {
                    for group in [activity::Group::Subagents, activity::Group::Tools] {
                        let default = group.folded(pref.collapsed_activity);
                        for folded in [true, false] {
                            if folded == default
                                && self
                                    .panes
                                    .values()
                                    .all(|p| group.folded(p.collapsed_activity) == folded)
                            {
                                continue;
                            }
                            let action = if folded { "Collapse" } else { "Expand" };
                            out.push(Entry::new(
                                format!("{action} {} in all panes", group.label().to_lowercase()),
                                "",
                                Pick::SetActivity(group, folded),
                            ));
                        }
                    }
                }
                #[cfg(target_os = "macos")]
                self.mac_settings(&mut out, cx);
                out.push(Entry::new(
                    "Sidebar mode",
                    if pref.sidebar_mode { "On" } else { "Off" },
                    Pick::Run(Action::ToggleSidebar),
                ));
                out.push(Entry::new(
                    "Title case for all-caps chats",
                    if pref.title_case_chats { "On" } else { "Off" },
                    Pick::ToggleTitleCase,
                ));
                out.push(Entry::new(
                    "Emphasize final answers",
                    if pref.emphasize_final_answers {
                        "On"
                    } else {
                        "Off"
                    },
                    Pick::ToggleFinalAnswers,
                ));
                out.push(Entry::new(
                    "Waiting for you (Jev)",
                    if self.jev_status { "On" } else { "Off" },
                    Pick::Run(Action::ToggleJevStatus),
                ));
                if self.available(Action::ToggleNotify, cx) {
                    out.push(Entry::new(
                        "Notify on unread chats",
                        if pref.notify { "On" } else { "Off" },
                        Pick::Run(Action::ToggleNotify),
                    ));
                }
                if cfg!(target_os = "macos") {
                    out.push(Entry::new(
                        "Mac notifications",
                        self.authorization
                            .status
                            .label(pref.notification_minutes != 0),
                        Pick::Notifications,
                    ));
                    if matches!(
                        self.authorization.status,
                        notifications::Permission::Denied
                            | notifications::Permission::Quiet
                            | notifications::Permission::Unavailable
                    ) {
                        out.push(Entry::new(
                            "Open macOS Notification Settings",
                            "Allow banners for Ply",
                            Pick::SystemNotifications,
                        ));
                    }
                    if pref.notification_minutes != 0
                        && matches!(
                            self.authorization.status,
                            notifications::Permission::Allowed | notifications::Permission::Ask
                        )
                    {
                        out.push(Entry::new(
                            "Send test notification",
                            "This Mac only",
                            Pick::TestNotification,
                        ));
                    }
                    out.push(Entry::new(
                        "Inferred waits",
                        if pref.automatic_notifications {
                            "On"
                        } else {
                            "Off"
                        },
                        Pick::AutomaticNotifications,
                    ));
                }
                out.push(Entry::new(
                    "Reopen workspace",
                    if pref.reopen { "On" } else { "Off" },
                    Pick::Run(Action::ToggleReopen),
                ));
            }
            StatusBar => {
                out.push(Entry::new(
                    StatusBarScale.title(),
                    format!("{}%", pref.status_bar_scale),
                    Pick::Run(Action::Show(StatusBarScale)),
                ));
                for (field, name) in extensions::Field::ALL {
                    if pref.sidebar_mode && field == extensions::Field::TabDots {
                        continue;
                    }
                    out.push(Entry::new(
                        name,
                        if self.shown(field) { "On" } else { "Off" },
                        Pick::ToggleField(field),
                    ));
                    if field == extensions::Field::Context && self.shown(field) {
                        out.push(Entry::new(
                            "Context ring",
                            if pref.context_ring { "On" } else { "Off" },
                            Pick::ToggleContextRing,
                        ));
                    }
                }
            }
            Mcp | McpTools | McpTool => {
                menu.mcp_entries(&mut out);
                if !menu.mcp_ready() {
                    return out;
                }
            }
            Grid | Model | DefaultModel | Font | StatusBarScale | ChatWidth | LineSpacing
            | PreferredContext | HardContext | Colour(_) => {}
            FontFamily => {
                for family in std::iter::once("").chain(menu.fonts.iter().map(String::as_str)) {
                    let hint = match (family, family == pref.font_family.as_ref()) {
                        ("0xProto Nerd Font Mono", true) => "OMP · Selected",
                        ("0xProto Nerd Font Mono", false) => "OMP",
                        (_, true) => "Selected",
                        _ => "",
                    };
                    out.push(Entry::new(
                        if family.is_empty() { "Default" } else { family },
                        hint,
                        Pick::Choose(family.into()),
                    ));
                }
            }
            #[cfg(target_os = "macos")]
            AppIcon => {
                if menu.search.is_some() {
                    return vec![Entry::new("Loading icons…", "", Pick::Info)];
                }
                for (i, icon) in menu.icons.iter().enumerate() {
                    out.push(Entry::new(
                        &icon.name,
                        if icon.selected { "Selected" } else { "" },
                        Pick::SetAppIcon(i),
                    ));
                }
            }
            Colours => {
                for (i, &name) in colours::NAMES.iter().enumerate() {
                    out.push(Entry::new(
                        name,
                        format!("#{:06X}", pref.colours.0[i]),
                        Pick::Run(Action::Show(Colour(i))),
                    ));
                }
                out.push(Entry::new("Reset colours", "Defaults", Pick::ResetColours));
            }
            Collapse | ChatCollapse => {
                let local = pref.chat_visibility.get(&p.agent).copied();
                let selected = if page == ChatCollapse {
                    local
                } else {
                    Some(pref.tool_view())
                };
                for (level, label) in [
                    (ToolView::Full, "1   Show inputs and outputs"),
                    (ToolView::Inputs, "2   Show inputs only"),
                    (ToolView::Calls, "3   One row per tool call"),
                    (ToolView::Grouped, "4   Group tool calls into one row"),
                    (
                        ToolView::Quiet,
                        "5   Hide calls, agent messages and job wakes",
                    ),
                    (
                        ToolView::Answers,
                        "6   Show answers and the latest live update",
                    ),
                ] {
                    out.push(Entry::new(
                        label,
                        if Some(level) == selected {
                            "Selected"
                        } else {
                            ""
                        },
                        Pick::Visibility(level),
                    ));
                }
                if page == ChatCollapse {
                    out.push(Entry::new(
                        format!("Use default (level {})", pref.tool_view().level()),
                        if local.is_none() { "Selected" } else { "" },
                        Pick::InheritVisibility,
                    ));
                } else if !p.agent.is_empty() {
                    out.push(Entry::new(
                        "Override for this chat",
                        local.map_or_else(
                            || "Use default".to_owned(),
                            |v| format!("Level {}", v.level()),
                        ),
                        Pick::Run(Action::Show(ChatCollapse)),
                    ));
                }
            }
            Effort | DefaultEffort => {
                let current = if page == DefaultEffort {
                    &pref.effort
                } else {
                    &p.effort
                };
                for (id, name) in [
                    ("auto", "Auto (Jev)"),
                    ("low", "Low"),
                    ("medium", "Medium"),
                    ("high", "High"),
                    ("xhigh", "Extra high"),
                ] {
                    out.push(Entry::new(
                        name,
                        if id == current {
                            "Selected"
                        } else if page == Effort && p.state == "running" {
                            "Next request"
                        } else {
                            ""
                        },
                        Pick::Choose(id.into()),
                    ));
                }
            }
            Folder | Title => {
                if !input.is_empty() && (page != Folder || input.starts_with('/')) {
                    out.push(Entry::new(
                        if page == Folder {
                            if p.can_set_directory() && matches!(t.tree, Layout::Split { .. }) {
                                "Use for this pane only"
                            } else {
                                "Use for new agents in this tab"
                            }
                        } else {
                            "Save session name"
                        },
                        "Enter",
                        if page == Folder {
                            Pick::Project(projects::ProjectAction::Directory(input.into()))
                        } else {
                            Pick::Choose(input.into())
                        },
                    ));
                }
            }
            Inbox => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as i64;
                for row in &self.ping_inbox.items {
                    let Some(id) = row["id"].as_i64() else {
                        continue;
                    };
                    let agent = s(&row["agent"]);
                    let title = s(&row["title"]);
                    let status = if row["seen"] == 1 { "Read" } else { "Unread" };
                    out.push(
                        Entry::new(
                            row["message"].as_str().unwrap_or("Ping"),
                            status,
                            Pick::Ping(id, agent.to_owned()),
                        )
                        .detail(format!(
                            "{}  ·  {}",
                            if title.is_empty() {
                                agent.into()
                            } else {
                                pref.chat_title(title)
                            },
                            age(now.saturating_sub(row["since"].as_i64().unwrap_or(now)))
                        )),
                    );
                }
            }
            Sessions => {}
            Subagents => {
                for r in rows(&self.sessions) {
                    if r["parent"].is_null()
                        || (input.is_empty() && r["state"] == "killed")
                        || menu
                            .session_parent
                            .as_deref()
                            .is_some_and(|parent| r["parent"] != parent)
                    {
                        continue;
                    }
                    let id = s(&r["id"]);
                    out.push(
                        Entry::new(
                            pref.chat_title(s(&r["title"])),
                            s(&r["state"]),
                            Pick::Session(id.into()),
                        )
                        .detail(format!(
                            "{}  ·  {}",
                            self.model_effort(r),
                            usage(&self.usage, id, false)
                        )),
                    );
                }
            }
            Crons => {
                for r in rows(&self.crons) {
                    let id = s(&r["id"]);
                    let agent = r["target"].as_str().or_else(|| {
                        rows(&self.usage)
                            .iter()
                            .filter(|u| u["cron"] == id)
                            .max_by_key(|u| u["last"].as_i64())
                            .map(|u| s(&u["agent"]))
                    });
                    let schedule = r["cron"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| {
                            r["interval_ms"]
                                .as_u64()
                                .map(|ms| format!("Every {}s", ms / 1000))
                        })
                        .unwrap_or_else(|| "Once".into());
                    out.push(
                        Entry::new(
                            s(&r["prompt"]),
                            if r["enabled"] == true {
                                "Active"
                            } else {
                                "Paused"
                            },
                            agent.map_or(Pick::Info, |a| Pick::Session(a.into())),
                        )
                        .detail(format!("{schedule}  ·  {}", usage(&self.usage, id, true))),
                    );
                }
            }
            Tabs | MoveTab => {
                for (position, i) in self.visible_tabs().into_iter().enumerate() {
                    let tab = &self.tabs[i];
                    if page == MoveTab && i == self.current {
                        continue;
                    }
                    out.push(
                        Entry::new(
                            tab.title.to_string(),
                            format!("Tab {}", position + 1),
                            Pick::Tab(i),
                        )
                        .detail(if tab.project {
                            pref.project_name(&tab.cwd)
                        } else {
                            &tab.cwd
                        }),
                    );
                }
                if page == MoveTab && matches!(t.tree, Layout::Split { .. }) {
                    out.push(Entry::new("New tab", "", Pick::Tab(self.tabs.len())));
                }
            }
            Panes | Resize => {
                let mut rects = vec![];
                let mut handles = vec![];
                t.tree.arrange(
                    Rect {
                        min: [0.; 2],
                        max: [1000.; 2],
                    },
                    &mut rects,
                    &mut handles,
                );
                if page == Panes {
                    for (i, (id, _)) in rects.iter().enumerate() {
                        out.push(Entry::new(
                            self.panes[id].title.to_string(),
                            format!("Pane {}", i + 1),
                            Pick::Pane(*id),
                        ));
                    }
                } else {
                    for h in handles {
                        let a = h.axis;
                        let current = (h.line.min[a] - h.area.min[a]) / h.area.size()[a];
                        for delta in [-0.05, 0.05] {
                            let dir = match (a, delta < 0.) {
                                (0, true) => "left",
                                (0, false) => "right",
                                (_, true) => "up",
                                _ => "down",
                            };
                            out.push(Entry::new(
                                format!("Move divider {} {dir}", h.index + 1),
                                "5%",
                                Pick::Size(h.index, current + delta),
                            ));
                        }
                    }
                }
            }
            Find | Tools => {
                let Some((id, data)) = &menu.hits else {
                    return out;
                };
                let hits = rows(&data["hits"]);
                for hit in hits {
                    let body = s(&hit["body"]);
                    let kind = s(&hit["kind"]);
                    if body.trim().is_empty() && matches!(kind, "assistant" | "error") {
                        continue;
                    }
                    let hint = match kind {
                        "user" if hit["sender"].is_null() => "You",
                        "shell" | "tool_call" => "Tool",
                        _ => "Agent",
                    };
                    out.push(Entry::new(
                        if body.trim().is_empty() {
                            "Attachment".into()
                        } else {
                            body.replace(['\r', '\n'], " ")
                        },
                        hint,
                        Pick::Go(*id, hit["seq"].as_i64().unwrap()),
                    ));
                }
                if data["older"] == true
                    && let Some(hit) = hits.last()
                {
                    out.push(Entry::new(
                        "Older matches",
                        "",
                        Pick::Search(hit["seq"].as_i64()),
                    ));
                }
            }
            Prompts => {
                for (i, prompt) in menu
                    .hits
                    .iter()
                    .flat_map(|(_, list)| rows(list))
                    .enumerate()
                {
                    let name = s(&prompt["name"]);
                    out.push(match prompt["error"].as_str() {
                        Some(error) => Entry::new(name, error, Pick::Info),
                        None => Entry::new(name, "Insert", Pick::Prompt(i)).detail(
                            s(&prompt["text"])
                                .lines()
                                .find(|l| !l.trim().is_empty())
                                .unwrap_or_default(),
                        ),
                    });
                }
            }
            Files => {
                for (i, f) in p.input.read(cx).files.iter().enumerate() {
                    out.push(Entry::new(&f.name, "Remove", Pick::Remove(i)));
                }
            }
            Terminals => {
                for j in rows(&self.jobs)
                    .iter()
                    .filter(|j| j["pty"] == true && j["ended"].is_null())
                {
                    out.push(
                        Entry::new(
                            s(&j["cwd"]),
                            s(&j["state"]),
                            Pick::Attach(s(&j["id"]).into()),
                        )
                        .detail(format!(
                            "{} · PID {}",
                            s(&j["command"]),
                            j["pid"]
                        )),
                    );
                }
            }
            Pulls => {
                for pull in menu
                    .pulls
                    .iter()
                    .filter(|p| pref.pr_all_sessions || p.current)
                {
                    let key = &pull.key;
                    let state = &self.pr_states[key];
                    let title = state["title"].as_str().unwrap_or(key);
                    let status = cockpit::Badge::from_record(state).map_or("", |b| b.label);
                    if menu.pr_filter != 0 && status != PR_FILTERS[menu.pr_filter] {
                        continue;
                    }
                    let detail = if title == key {
                        pull.session.clone()
                    } else {
                        format!("{key} · {}", pull.session)
                    };
                    out.push(
                        Entry::new(title, status, Pick::Link(pull.url.clone())).detail(detail),
                    );
                }
            }
            Accounts | AddAccount | EditAccount => accounts::entries(
                self.target,
                &self.quota,
                &mut out,
                page,
                &menu.account,
                input,
            ),
            Usage | Import | Analytics | ConnectPhone => {}
            SessionUsage => {
                if !p.agent.is_empty() {
                    out.push(Entry::new(
                        "Session analytics",
                        "Context, compactions and most expensive sessions",
                        Pick::Run(Action::Show(Analytics)),
                    ));
                }
                out.push(
                    Entry::new(
                        model_name(&p.model),
                        format!("{}  {}", p.effort, if menu.breakdown { "▾" } else { "▸" }),
                        Pick::Breakdown,
                    )
                    .detail(usage(&self.usage, &p.agent, false)),
                );
                if menu.breakdown {
                    for (title, value) in live::breakdown(&self.usage, &p.agent) {
                        out.push(Entry::new(title, value, Pick::Info));
                    }
                }
                for r in rows(&self.sessions)
                    .iter()
                    .filter(|r| r["parent"] == p.agent)
                {
                    let id = s(&r["id"]);
                    out.push(
                        Entry::new(
                            pref.chat_title(s(&r["title"])),
                            "Subagent",
                            Pick::Session(id.into()),
                        )
                        .detail(usage(&self.usage, id, false)),
                    );
                }
            }
        }
        #[cfg(target_os = "macos")]
        if matches!(page, Settings | Commands) {
            out.push(Entry::new(
                AppIcon.title(),
                "Dock on this Mac",
                Pick::ShowAppIcons,
            ));
        }
        if page == Commands {
            out.extend(self.project_choices());
        }
        if !q.is_empty() && !page.editing() && !matches!(page, Find | Tools | Sessions) {
            out.retain(|e| {
                let mut hay = format!("{} {} {}", e.title, e.detail, e.hint).to_lowercase();
                #[cfg(feature = "plugins")]
                if let Pick::Install(plugin) = &e.pick {
                    hay.push(' ');
                    hay.push_str(&plugin.description.to_lowercase());
                }
                if matches!(e.pick, Pick::Run(Action::Detach)) {
                    hay.push_str(" detach from parent");
                }
                if matches!(e.pick, Pick::Run(Action::Show(Projects))) {
                    hay.push_str(" switch project set tab project");
                }
                if matches!(e.pick, Pick::Run(Action::Show(AddAccount))) {
                    hay.push_str(" sign in login antigravity agy gemini claude codex");
                }
                q.split_whitespace().all(|word| {
                    hay.contains(word)
                        || (word.contains('-') && hay.contains(&word.replace('-', " ")))
                })
            });
            out.sort_by_key(|e| {
                if e.detail.strip_prefix('/') == Some(q.as_str()) || e.title.to_lowercase() == q {
                    0
                } else if e.title.to_lowercase().starts_with(&q) {
                    1
                } else {
                    2
                }
            });
        }
        out
    }
    fn apply_grid(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let (cols, rows) = grid_size(i);
        self.arrange_grid(cols, rows, cx);
        self.panel = None;
        self.refocus(w, cx);
    }
    fn pick(&mut self, pick: Pick, w: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.panel.take() else {
            return;
        };
        let id = self.tabs[self.current].focus;
        if menu.page == Commands {
            let input = menu.input.read(cx).value();
            if !input.trim().is_empty()
                && self.command_history.last().is_none_or(|last| last != input)
            {
                if self.command_history.len() == 50 {
                    self.command_history.remove(0);
                }
                self.command_history.push(input.to_owned());
            }
        }
        let mut save = false;
        match pick {
            #[cfg(target_os = "macos")]
            Pick::StartOn(target) => self.start_on(target, w, cx),
            #[cfg(target_os = "macos")]
            Pick::ToggleHosts => self.toggle_hosts(w, cx),
            #[cfg(target_os = "macos")]
            Pick::ToggleHostTabs => {
                self.panel = Some(menu);
                self.toggle_host_tabs(w, cx);
            }
            #[cfg(target_os = "macos")]
            Pick::ToggleCloudBash => {
                self.panel = Some(menu);
                self.toggle_cloud_bash(w, cx);
            }
            Pick::Host(cmd, argv) => self.host_command(cmd, argv, cx),
            #[cfg(feature = "plugins")]
            Pick::Install(plugin) => self.install_plugin(plugin.prompt.clone(), cx),
            Pick::CompleteFilter(range, replacement, _) => {
                menu.input
                    .update(cx, |field, cx| field.complete(range, &replacement, w, cx));
                self.panel = Some(menu);
            }
            Pick::Filter(action) => {
                let result = self.filter_action(action.clone()).and_then(|_| {
                    if let crate::filters::FilterAction::Save(name, _) = action {
                        self.filter_action(crate::filters::FilterAction::Use(name))?;
                    }
                    Ok(())
                });
                if let Err(e) = result {
                    self.error = Some(e.into());
                    self.panel = Some(menu);
                }
            }
            Pick::AutomaticNotifications => {
                self.settings.automatic_notifications = !self.settings.automatic_notifications;
                self.alerts.reset_inferred(cx);
                self.panel = Some(menu);
                save = true;
            }
            Pick::TestNotification => {
                self.panel = Some(menu);
                self.authorization.test(cx);
            }
            Pick::SystemNotifications => {
                self.panel = Some(menu);
                cx.open_url("x-apple.systempreferences:com.apple.Notifications-Settings.extension");
            }
            Pick::Notifications => {
                if self.settings.notification_minutes != 0 {
                    self.settings.notification_minutes = 0;
                    self.alerts.clear(cx);
                } else {
                    self.settings.notification_minutes = notifications::IMMEDIATE;
                    self.authorization.check(true, cx);
                }
                self.panel = Some(menu);
                save = true;
            }
            Pick::SetActivity(group, folded) => {
                group.set(&mut self.settings.collapsed_activity, folded);
                for pane in self.panes.values_mut() {
                    group.set(&mut pane.collapsed_activity, folded);
                }
                self.save_workspace(cx);
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleTitleCase => {
                self.settings.title_case_chats = !self.settings.title_case_chats;
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleImmediateRead => {
                self.settings.mark_read_immediately = !self.settings.mark_read_immediately;
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleLatestButton => {
                self.settings.show_latest_button = !self.settings.show_latest_button;
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleIdleStatus => {
                self.settings.show_idle_status = Some(!self.settings.show_idle_status());
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleUnreadDivider => {
                self.settings.show_unread_divider = Some(!self.settings.show_unread_divider());
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleFinalAnswers => {
                self.settings.emphasize_final_answers = !self.settings.emphasize_final_answers;
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleContextRing => {
                self.settings.context_ring = !self.settings.context_ring;
                self.panel = Some(menu);
                save = true;
            }
            Pick::ToggleField(field) => {
                self.extensions.status_bar.toggle(&mut self.settings, field);
                self.panel = Some(menu);
                save = true;
            }
            Pick::InheritVisibility => {
                self.settings.chat_visibility.remove(&self.panes[&id].agent);
                self.apply_tool_view();
                save = true;
            }
            Pick::Visibility(level) => {
                if menu.page == ChatCollapse {
                    let agent = &self.panes[&id].agent;
                    if agent.is_empty() {
                        return;
                    }
                    self.settings.chat_visibility.insert(agent.clone(), level);
                } else {
                    self.settings.choose_tool_view(level);
                }
                self.apply_tool_view();
                save = true;
            }
            Pick::Project(action) => save = self.pick_project(menu, action, cx),
            Pick::Breakdown => {
                let mut menu = menu;
                menu.breakdown = !menu.breakdown;
                self.panel = Some(menu);
            }
            Pick::Run(action) => {
                if menu.page == Commands && !self.available(action, cx) {
                    self.panel = Some(menu);
                    return;
                }
                self.run_action(action, w, cx);
                if matches!(
                    action,
                    Action::ToggleReopen
                        | Action::ToggleMetrics
                        | Action::ToggleJevStatus
                        | Action::ToggleLiveActivity
                        | Action::ToggleSidebar
                        | Action::ToggleNotify
                ) {
                    self.panel = Some(menu);
                } else if let Some(child) = &mut self.panel {
                    child.parent = Some(Box::new(menu));
                }
            }
            Pick::Account(key) => {
                let name = rows(&self.quota.data["accounts"])
                    .iter()
                    .find(|r| r["id"] == key)
                    .map(|r| s(&r["label"]).to_owned())
                    .unwrap_or_default();
                self.show(EditAccount, cx);
                let child = self.panel.as_mut().unwrap();
                child.input.update(cx, |field, cx| {
                    let end = name.len();
                    field.restore(name, 0..end, false, vec![], cx);
                });
                child.account = key;
                child.parent = Some(Box::new(menu));
            }
            Pick::AccountUpdate(request) => {
                self.request_quota(request, cx);
                self.panel = menu.parent.map(|p| *p);
                if self.panel.is_none() {
                    self.show(Accounts, cx);
                }
            }
            Pick::RefreshAccounts => {
                self.request_quota(json!({"op":"refresh-usage"}), cx);
                self.panel = Some(menu);
            }
            Pick::Mcp(i) => self.open_mcp(menu, i, cx),
            Pick::RetryMcp => {
                self.panel = Some(menu);
                self.load_mcp(cx);
            }
            Pick::SignIn(command) => {
                self.show(Accounts, cx);
                self.sign_in(command, None, None, w, cx);
            }
            #[cfg(target_os = "macos")]
            Pick::ShowAppIcons => {
                self.show(AppIcon, cx);
                let child = self.panel.as_mut().unwrap();
                child.parent = Some(Box::new(menu));
                let target = child.input.entity_id();
                let icons = cx
                    .background_executor()
                    .spawn(async { app_icon::choices() });
                child.search = Some(cx.spawn(async move |view, cx| {
                    let icons = icons.await;
                    let _ = view.update(cx, |v, cx| {
                        if let Some(menu) = &mut v.panel
                            && menu.input.entity_id() == target
                        {
                            menu.search = None;
                            if menu.input.read(cx).value().is_empty() {
                                menu.index =
                                    icons.iter().position(|icon| icon.selected).unwrap_or(0);
                                menu.scroll.scroll_to_item(menu.index);
                            }
                            menu.icons = icons;
                            cx.notify();
                        }
                    });
                }));
            }
            #[cfg(target_os = "macos")]
            Pick::SetAppIcon(i) => {
                let mut menu = menu;
                match menu.icons[i].select() {
                    Ok(()) => {
                        for (j, icon) in menu.icons.iter_mut().enumerate() {
                            icon.selected = i == j;
                        }
                    }
                    Err(message) => self.error = Some(message.into()),
                }
                self.panel = Some(menu);
            }
            Pick::ResetColours => {
                self.settings.colours = Default::default();
                self.panel = Some(menu);
                save = true;
            }
            Pick::Ping(id, agent) => {
                self.edit_ping(id, false);
                self.open(&agent, w, cx);
            }
            Pick::Session(agent) => self.open(&agent, w, cx),
            Pick::Pane(i) => self.tabs[self.current].focus = i,
            Pick::Tab(i) if menu.page == MoveTab => self.move_to_tab(i, cx),
            Pick::Tab(i) => self.select(i),
            Pick::Size(index, value) => {
                self.tabs[self.current].tree.resize(index, value);
            }
            Pick::Go(target, seq) => {
                if id == target {
                    self.panes.get_mut(&id).unwrap().seek(id, seq, cx);
                }
            }
            Pick::Search(before) => {
                self.panel = Some(menu);
                self.find_page(before, cx);
            }
            Pick::Link(url) => cx.open_url(&url),
            Pick::Prompt(i) => {
                if let Some((target, list)) = &menu.hits
                    && *target == id
                {
                    let text = s(&list[i]["text"]);
                    self.panes[&id]
                        .input
                        .update(cx, |field, cx| field.insert(text, w, cx));
                }
            }
            Pick::Attach(job) => self.terminal(Some(job), cx),
            Pick::Remove(i) => {
                self.panes[&id]
                    .input
                    .update(cx, |field, cx| field.remove_file(i, w, cx));
            }
            Pick::Info => self.panel = Some(menu),
            Pick::Choose(value) => {
                let p = self.panes.get_mut(&id).unwrap();
                match menu.page {
                    FontFamily => {
                        self.settings.font_family = value.into();
                        self.panel = Some(menu);
                        save = true;
                    }
                    Model | Effort => {
                        let (model, effort) = if menu.page == Model {
                            (value, p.effort.clone())
                        } else {
                            (
                                p.handoff.as_ref().map_or(&p.model, |h| &h.target).clone(),
                                value,
                            )
                        };
                        if p.agent.is_empty() {
                            p.model = model;
                            p.effort = effort;
                        } else {
                            let _ = self.tx.send((
                                id,
                                json!({"op":"model","args":[p.agent,"-m",model,"-e",effort]}),
                            ));
                        }
                    }
                    Title
                        if self.settings.title_case_chats
                            && value == self.settings.chat_title(&p.title).trim() => {}
                    Title => {
                        let _ = self.tx.send((
                            id,
                            json!({"op":"title","args":["--agent",p.agent,"--",value]}),
                        ));
                    }
                    page => {
                        match page {
                            DefaultModel => self.settings.model = value,
                            DefaultEffort => self.settings.effort = value,
                            _ => unreachable!(),
                        }
                        save = true;
                        if let Some(parent) = menu.parent {
                            self.panel = Some(*parent);
                        } else {
                            self.show(Settings, cx);
                        }
                    }
                }
            }
        }
        if save && let Err(e) = self.preferences.save(&self.settings, &self.tx) {
            self.error = Some(e.to_string().into());
        }
        self.refocus(w, cx);
    }
    fn set_pr_scope(&mut self, all: bool, cx: &mut Context<Self>) {
        if all == self.settings.pr_all_sessions {
            return;
        }
        self.settings.pr_all_sessions = all;
        if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
            self.error = Some(e.to_string().into());
        }
        if let Some(menu) = &self.panel {
            self.filter_prs(menu.pr_filter, cx);
        }
    }

    fn pr_scope(&self, cx: &mut Context<Self>) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let options = ["This session", "All sessions"]
            .into_iter()
            .enumerate()
            .map(|(i, label)| {
                let all = i == 1;
                let selected = all == self.settings.pr_all_sessions;
                div()
                    .id(("pr-scope", i))
                    .px(unit(9.))
                    .rounded(unit(4.))
                    .cursor_pointer()
                    .text_color(rgb(if selected { accent } else { FG }))
                    .when(selected, |d| d.bg(rgb(0x383838)))
                    .when(!selected, |d| d.hover(|d| d.bg(rgb(RULE))))
                    .child(label)
                    .on_click(cx.listener(move |v, _, _, cx| v.set_pr_scope(all, cx)))
            });
        div()
            .flex()
            .items_center()
            .gap(unit(8.))
            .px(unit(12.))
            .py(unit(8.))
            .border_b_1()
            .border_color(rgb(RULE))
            .text_size(unit(13.))
            .child(
                div()
                    .flex()
                    .gap(unit(2.))
                    .p(unit(2.))
                    .rounded(unit(6.))
                    .bg(rgb(0x191919))
                    .children(options),
            )
            .child(
                div()
                    .text_size(unit(11.))
                    .text_color(rgb(DIM))
                    .child(format!("{PR_MODIFIER}S")),
            )
    }

    fn filter_prs(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.panel {
            menu.pr_filter = index;
            menu.index = 0;
            menu.scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    fn background_sessions(&mut self) -> bool {
        if self.panel.as_ref().is_some_and(|p| p.page == Sessions)
            && self.session_results["partial"] == true
        {
            self.background_search = self.panel.take();
            return true;
        }
        false
    }

    fn palette_back(&mut self, cx: &App) {
        if self.background_sessions() {
            return;
        }
        self.panel = self
            .panel
            .take()
            .and_then(|menu| menu.parent)
            .filter(|parent| {
                parent.page != Commands || parent.input.read(cx).value().trim().is_empty()
            })
            .map(|parent| *parent);
    }

    pub fn capture_shortcut(&mut self, stroke: &Keystroke, cx: &App) -> bool {
        let Some(menu) = &self.panel else {
            return false;
        };
        let key = stroke.key.as_str();
        if menu.capture.is_some() {
            if shortcuts::modifier(stroke) {
                return true;
            }
            let menu = self.panel.as_mut().unwrap();
            if key == "escape" {
                menu.capture = None;
                return true;
            }
            let capture = menu.capture.as_mut().unwrap();
            if capture.prefix.is_none() {
                if key == "tab" && !stroke.modifiers.modified() {
                    capture.chord = !capture.chord;
                    capture.error = None;
                    return true;
                }
                if self.settings.is_prefix(stroke)
                    || capture.chord && !(key == "backspace" && !stroke.modifiers.modified())
                {
                    match self.settings.validate_first(capture.command, stroke, true) {
                        Ok(()) => {
                            capture.prefix = Some(stroke.clone());
                            capture.error = None;
                        }
                        Err(error) => capture.error = Some(error),
                    }
                    return true;
                }
            }
            let previous = self.settings.shortcuts.clone();
            let result = self
                .settings
                .rebind(capture.command, capture.prefix.as_ref(), stroke)
                .and_then(|_| {
                    self.preferences
                        .save(&self.settings, &self.tx)
                        .map_err(|e| e.to_string())
                });
            if let Err(error) = result {
                self.settings.shortcuts = previous;
                capture.error = Some(error);
            } else {
                menu.capture = None;
            }
            return true;
        }
        if menu.page == Commands
            && shortcuts::primary(stroke.modifiers)
            && !stroke.modifiers.shift
            && !stroke.modifiers.alt
            && key == "b"
            && !menu.input.read(cx).composing()
        {
            let rows = self.entries(menu, cx);
            if let Some(Entry {
                pick: Pick::Run(action),
                ..
            }) = rows.get(menu.index.min(rows.len().saturating_sub(1)))
            {
                self.panel.as_mut().unwrap().capture = Some(Capture::new(*action));
            }
            return true;
        }
        false
    }
    pub fn palette_key(
        &mut self,
        key: &str,
        cmd: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let menu = self.panel.as_ref().unwrap();
        if menu.input.read(cx).composing() {
            return false;
        }
        if menu.page == Commands && !cmd && matches!(key, "up" | "down") && menu.index == 0 {
            let value = menu.input.read(cx).value();
            let history = &self.command_history;
            let position = menu
                .recalled
                .filter(|&i| history.get(i).is_some_and(|q| q == value));
            if let Some(i) = match (key, position) {
                ("up", Some(i)) => Some(i.saturating_sub(1)),
                ("up", None) if value.is_empty() => history.len().checked_sub(1),
                ("down", Some(i)) => Some(i + 1),
                _ => None,
            } {
                let menu = self.panel.as_mut().unwrap();
                menu.recalled = (i < history.len()).then_some(i);
                let next = history.get(i).map_or("", String::as_str);
                menu.input.update(cx, |field, cx| {
                    field.complete(0..field.value().len(), next, w, cx)
                });
                return true;
            }
        }
        if menu.page == ProjectIcon && cmd && key == "v" {
            return self.paste_logo(cx);
        }
        if menu.page == Pulls && cmd && key == "s" {
            self.set_pr_scope(!self.settings.pr_all_sessions, cx);
            return true;
        }
        if menu.page == Pulls
            && cmd
            && let Ok(i) = key.parse::<usize>()
            && i < PR_FILTERS.len()
        {
            self.filter_prs(i, cx);
            return true;
        }
        if let Some(list) = &menu.models
            && cmd
            && key == "d"
        {
            if let Some(id) = list.ids.get(menu.index) {
                self.favorite(id.clone(), w, cx);
            }
            return true;
        }
        if menu.page == Import {
            return self.import_key(key, cmd, w, cx);
        }
        if menu.page == Analytics && key != "escape" {
            return self.analytics_key(key, cmd, cx);
        }
        if menu.page == Usage && key != "escape" {
            match key {
                "left" | "h" => self.quota.window = (self.quota.window + 2) % 3,
                "right" | "l" | "tab" => self.quota.window = (self.quota.window + 1) % 3,
                "1" => self.quota.window = 0,
                "2" => self.quota.window = 1,
                "3" => self.quota.window = 2,
                "a" => self.pick(Pick::Run(Action::Show(Accounts)), w, cx),
                "s" => self.pick(Pick::Run(Action::Show(SessionUsage)), w, cx),
                _ => (),
            }
            cx.notify();
            return true;
        }
        if menu.slider.is_some() && key != "escape" {
            if matches!(menu.page, Colour(_)) && matches!(key, "up" | "down" | "tab") {
                self.panel
                    .as_mut()
                    .unwrap()
                    .slider
                    .as_mut()
                    .unwrap()
                    .cycle(key != "up");
                cx.notify();
                return true;
            }
            match key {
                "left" | "down" | "h" => menu.nudge(false, &self.settings, cx),
                "right" | "up" | "l" => menu.nudge(true, &self.settings, cx),
                "enter" => self.save_type(w, cx),
                _ => return false,
            }
            return true;
        }
        if menu.page == Grid && key != "escape" {
            let i = menu.index;
            if key == "enter" {
                self.apply_grid(i, w, cx);
                return true;
            }
            let menu = self.panel.as_mut().unwrap();
            menu.index = grid_move(i, &mut menu.grid_rows, key);
            menu.scroll.scroll_to_item(menu.index / GRID_COLS);
            return true;
        }
        if menu.page == McpTool && menu.mcp_ready() {
            let distance = match key {
                "up" | "down" | "tab" => 44. * self.settings.scale(),
                "pageup" | "pagedown" => f32::from(w.viewport_size().height) * 0.6,
                "enter" => return true,
                _ => 0.,
            };
            if distance != 0. {
                let mut offset = menu.scroll.offset();
                offset.y += px(if key.ends_with("up") {
                    distance
                } else {
                    -distance
                });
                menu.scroll.set_offset(offset);
                return true;
            }
        }
        match key {
            "backspace" if !cmd && menu.page == Inbox && menu.input.read(cx).value().is_empty() => {
                let index = menu.index;
                if let Some(Entry {
                    pick: Pick::Ping(id, _),
                    ..
                }) = self.entries(menu, cx).get(index)
                {
                    self.edit_ping(*id, true);
                    if self.ping_inbox.items.is_empty() {
                        self.panel = None;
                        self.refocus(w, cx);
                    } else {
                        self.panel.as_mut().unwrap().index =
                            index.min(self.ping_inbox.items.len() - 1);
                    }
                    cx.notify();
                }
            }
            "escape" => self.palette_back(cx),
            "up" | "down" | "tab" | "enter" => {
                if menu.page == Sessions {
                    self.session_key(key, w, cx);
                    return true;
                }
                let list = self.entries(menu, cx);
                if key == "tab"
                    && menu.page == FilterTabs
                    && let Some(i) = completion_index(&list, menu.index)
                {
                    self.pick(list[i].pick.clone(), w, cx);
                    return true;
                }
                let len = menu.models.as_ref().map_or(list.len(), |m| m.ids.len());
                if len == 0 {
                    return true;
                }
                let menu = self.panel.as_mut().unwrap();
                if key == "enter" {
                    let selected = menu.index.min(len - 1);
                    let pick = match &menu.models {
                        Some(m) => Pick::Choose(m.ids[selected].to_string()),
                        None => list.into_iter().nth(selected).unwrap().pick,
                    };
                    self.pick(pick, w, cx);
                } else {
                    menu.index = (menu.index + if key == "up" { len - 1 } else { 1 }) % len;
                    if let Some(m) = &menu.models {
                        m.scroll.scroll_to_item(menu.index, ScrollStrategy::Top);
                    } else {
                        menu.scroll.scroll_to_item(menu.index);
                    }
                }
            }
            _ => return false,
        }
        true
    }
    pub fn palette(
        &self,
        menu: &Palette,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let accent = crate::Theme::current(cx).accent();
        let page = menu.page;
        if let Some(slider) = &menu.slider {
            return self.slider_panel(menu, slider, cx);
        }
        if page == Usage {
            return self.overlay(self.quota_panel(w, cx), cx).items_center();
        }
        if page == ConnectPhone {
            let card = self.phone_panel(menu, w, cx);
            return self.overlay(card, cx).items_center();
        }
        if page == Analytics {
            let card = self.analytics_panel(menu, w, cx);
            return self.overlay(card, cx).items_center();
        }
        if page == Import {
            let card = self.import_panel(menu, w, cx);
            return self.overlay(card, cx).items_center();
        }
        let rows = self.entries(menu, cx);
        let active = menu.index.min(rows.len().saturating_sub(1));
        let completion = (page == FilterTabs)
            .then(|| completion_index(&rows, active))
            .flatten();
        let small = matches!(page, Effort | DefaultEffort);
        let height = f32::from(w.viewport_size().height);
        let max_h = (height * 0.8
            - (if page == Pulls { 152. } else { 64. }) * self.settings.scale())
        .max(96.);
        let mut list = div()
            .id("results")
            .max_h(px(max_h))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .p(unit(6.));
        let tool_detail = page == McpTool && menu.mcp_ready();
        if tool_detail {
            list = list.child(menu.mcp_description(cx));
        }
        if page == Inbox && !rows.is_empty() {
            list = list.child(
                div()
                    .px(unit(12.))
                    .py(unit(6.))
                    .text_size(unit(12.))
                    .text_color(rgb(DIM))
                    .child(if menu.input.read(cx).value().is_empty() {
                        "Enter to open  ·  Backspace to delete"
                    } else {
                        "Enter to open  ·  Clear search to delete"
                    }),
            );
        }
        if rows.is_empty() && menu.models.is_none() {
            list = list.child(
                div()
                    .py(unit(20.))
                    .px(unit(12.))
                    .text_color(rgb(DIM))
                    .child(if page == Inbox && self.ping_inbox.items.is_empty() {
                        "No pings yet".into()
                    } else if matches!(page, Find | Tools | Pulls) && menu.search.is_some() {
                        "Searching…".to_owned()
                    } else if page == Prompts && menu.search.is_some() {
                        "Loading…".to_owned()
                    } else if page == Prompts && menu.input.read(cx).value().is_empty() {
                        "Add Markdown files to ~/.ply/prompts on the host".into()
                    } else if matches!(page, Folder | ProjectPath) {
                        "Use an absolute path on the session host".to_owned()
                    } else if matches!(page, ProjectName | ProjectRename) {
                        "Enter a project name".into()
                    } else if page == Pulls && menu.pr_filter != 0 {
                        "No matches".into()
                    } else if menu.input.read(cx).value().is_empty() {
                        if page == Mcp {
                            "No MCP servers".into()
                        } else if page == Pulls && !self.settings.pr_all_sessions {
                            "No pull requests in this session".into()
                        } else if page == Subagents {
                            "None".into()
                        } else {
                            format!("No {}", page.title().to_lowercase())
                        }
                    } else {
                        "No matches".into()
                    }),
            );
        }
        for (i, e) in rows.into_iter().enumerate() {
            if tool_detail {
                list = list.child(mcp::argument(e));
                continue;
            }
            let shortcut = matches!(page, Commands | Slash) && matches!(e.pick, Pick::Run(_));
            let selected = i == active && !matches!(e.pick, Pick::Info);
            let unavailable = page == Commands
                && matches!(e.pick, Pick::Run(action) if !self.available(action,cx));
            let mut line = div()
                .when(unavailable, |d| d.text_color(rgb(DIM)))
                .id(("option", i))
                .flex()
                .items_center()
                .gap(unit(12.))
                .px(unit(12.))
                .py(unit(if shortcut { 6. } else { 9. }))
                .rounded(unit(7.))
                .when(selected, |d| d.bg(rgb(0x393939)))
                .when(!matches!(e.pick, Pick::Info), |d| {
                    d.hover(|h| h.bg(rgb(0x303030))).cursor_pointer()
                });
            #[cfg(feature = "plugins")]
            if let Pick::Install(plugin) = &e.pick {
                line = line.child(
                    img(plugin.image())
                        .w(unit(245.))
                        .h(unit(138.))
                        .flex_none()
                        .object_fit(ObjectFit::Contain)
                        .rounded(unit(5.)),
                );
            }
            #[cfg(target_os = "macos")]
            if let Pick::SetAppIcon(i) = e.pick
                && let Some(image) = &menu.icons[i].preview
            {
                line = line.child(img(image.clone()).size(unit(64.)).flex_none());
            }
            if let Pick::Project(action) = &e.pick
                && let Some(tile) = menu.project_icon(action, &self.settings, cx)
            {
                line = line.child(tile);
            }
            let mut label = div()
                .flex_1()
                .min_w_0()
                .when(
                    page == FontFamily && selected && e.title != "Default",
                    |d| d.font_family(e.title.clone()),
                )
                .child(div().truncate().child(e.title));
            if shortcut || !e.detail.is_empty() {
                if shortcut {
                    let slash = div()
                        .text_color(rgb(accent))
                        .text_size(unit(13.))
                        .child(e.detail);
                    line = line.child(slash.w(unit(100.)).truncate());
                } else {
                    label = label.child(
                        div()
                            .text_size(unit(13.))
                            .text_color(rgb(0xb4b4b4))
                            .truncate()
                            .child(e.detail),
                    );
                }
            }
            #[cfg(feature = "plugins")]
            if let Pick::Install(plugin) = &e.pick
                && !plugin.description.is_empty()
            {
                label = label.child(
                    div()
                        .mt(unit(6.))
                        .text_size(unit(14.))
                        .line_height(unit(19.))
                        .child(plugin.description.clone()),
                );
            }
            if page == Colours
                && let Pick::Run(Action::Show(Colour(slot))) = &e.pick
            {
                line = line.child(
                    div()
                        .flex_none()
                        .size(unit(17.))
                        .rounded(unit(4.))
                        .border_1()
                        .border_color(rgb(RULE))
                        .bg(rgb(self.settings.colours.0[*slot])),
                );
            }
            if self.jev_status
                && let Pick::CompleteFilter(_, _, Some(dot)) = &e.pick
            {
                line = line.child(dot.dot(("filter-status", i)));
            }
            let hint = div()
                .text_size(unit(13.))
                .text_color(rgb(
                    if e.hint == "Unread"
                        || e.hint == "Selected"
                        || e.hint == "On"
                        || e.hint == "running"
                    {
                        accent
                    } else {
                        0xbebebe
                    },
                ))
                .when(shortcut && !e.hint.is_empty(), |d| {
                    d.px(unit(6.)).rounded(unit(4.)).bg(rgba(0xffffff12))
                })
                .max_w(relative(0.55))
                .truncate()
                .child(e.hint);
            line = line.child(label);
            if completion == Some(i) {
                line = line.child(
                    div()
                        .flex_none()
                        .px(unit(6.))
                        .rounded(unit(4.))
                        .bg(rgba(0xffffff12))
                        .text_size(unit(12.))
                        .text_color(rgb(accent))
                        .child("Tab"),
                );
            }
            if selected
                && page == Commands
                && let Pick::Run(action) = e.pick
            {
                line = line.child(
                    div()
                        .id("bind-shortcut")
                        .text_size(unit(12.))
                        .text_color(rgb(accent))
                        .child(if cfg!(target_os = "macos") {
                            "⌘B  Bind"
                        } else {
                            "Ctrl+B  Bind"
                        })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(menu) = &mut v.panel {
                                menu.capture = Some(Capture::new(action));
                                cx.notify();
                            }
                        })),
                );
            }
            if let Pick::Link(url) = &e.pick
                && let Some(badge) = cockpit::Badge::for_url(url, cx)
            {
                line = line.child(badge.draw(unit(13.).to_pixels(w.rem_size())));
            } else {
                line = line.child(hint);
            }
            list = list.child(line.on_click(cx.listener(move |v, _, w, cx| {
                if let Some(menu) = &mut v.panel {
                    menu.index = i;
                }
                v.pick(e.pick.clone(), w, cx);
            })));
        }
        let nested_mcp = matches!(page, McpTools | McpTool);
        let header = div()
            .flex()
            .items_center()
            .px(unit(18.))
            .py(unit(13.))
            .gap(unit(12.))
            .border_b_1()
            .border_color(rgb(RULE))
            .child(
                div()
                    .text_color(rgb(accent))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(nested_mcp, |d| d.max_w(relative(0.55)).truncate())
                    .child(menu.heading()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .when(
                        menu.input.read(cx).value().is_empty()
                            && (!page.editing()
                                || matches!(page, ProjectIcon | FilterTabs | FilterName)),
                        |d| {
                            d.child(div().absolute().left_0().text_color(rgb(DIM)).child(
                                if page == Commands {
                                    "Search commands, shortcuts or projects…"
                                } else if menu.is_plugins() {
                                    "Search plugins…"
                                } else if page == FilterTabs {
                                    "Type a filter or pick a field…"
                                } else if page == FilterName {
                                    "Filter name…"
                                } else if page == ProjectIcon {
                                    "Paste an image or type a symbol…"
                                } else if page == Sessions {
                                    menu.session_hint(cx)
                                } else if menu.models.is_some() {
                                    "Search provider/model/version…"
                                } else {
                                    "Filter…"
                                },
                            ))
                        },
                    )
                    .child(menu.input.clone()),
            )
            .when(page == Sessions, |d| d.child(self.session_scopes(menu, cx)))
            .child(
                div()
                    .id("dismiss")
                    .cursor_pointer()
                    .text_color(rgb(DIM))
                    .text_size(unit(12.))
                    .child(
                        if page == Sessions && self.session_results["partial"] == true {
                            "Background  Esc"
                        } else if nested_mcp {
                            "Back  Esc"
                        } else {
                            "Esc"
                        },
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if nested_mcp || page == Sessions {
                            v.palette_back(cx);
                        } else {
                            v.panel = None;
                        }
                        v.refocus(w, cx);
                    })),
            );
        let card_body = if let Some(capture) = &menu.capture {
            let command = capture.command;
            let default = command.default_keys(&self.settings);
            let current = if self.settings.overridden(command.action) {
                command.hint(&self.settings)
            } else {
                default.into()
            };
            div()
                .p(unit(20.))
                .flex()
                .flex_col()
                .gap(unit(10.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(command.label))
                .child(format!("Current: {current}     Default: {default}"))
                .child(
                    div()
                        .text_color(rgb(accent))
                        .child(
                            capture
                                .error
                                .clone()
                                .unwrap_or_else(|| match &capture.prefix {
                                    Some(first) => format!(
                                        "{}   Press the second key…",
                                        first.display(shortcuts::OS)
                                    ),
                                    None if capture.chord => "Press the first shortcut…".into(),
                                    None => "Press a new shortcut…".into(),
                                }),
                        ),
                )
                .child(div().text_size(unit(13.)).text_color(rgb(DIM)).child(
                    if capture.prefix.is_some() {
                        "Esc  Cancel"
                    } else if capture.chord {
                        "Tab  Single shortcut      Esc  Cancel"
                    } else {
                        "Tab  Record chord      Backspace  Restore default      Esc  Cancel"
                    },
                ))
                .into_any_element()
        } else if page == Sessions {
            div()
                .child(header)
                .child(self.session_list(menu, max_h, cx))
                .into_any_element()
        } else if let Some(models) = &menu.models {
            div()
                .child(header)
                .child(self.model_list(models, max_h, cx))
                .into_any_element()
        } else if page == Grid {
            let i = menu.index;
            let (cols, rows) = grid_size(i);
            let grid = div()
                .p(unit(18.))
                .flex()
                .flex_col()
                .gap(unit(7.))
                .child(format!("{cols} columns × {rows} rows"));
            let mut cells = div()
                .id("grid-rows")
                .flex()
                .flex_col()
                .gap(unit(7.))
                .max_h(px((height * 0.8 - 94. * self.settings.scale()).max(48.)))
                .overflow_y_scroll()
                .track_scroll(&menu.scroll);
            for y in 0..menu.grid_rows {
                let mut line = div().flex_none().flex().gap(unit(7.));
                for x in 0..GRID_COLS {
                    let n = y * GRID_COLS + x;
                    line = line.child(
                        div()
                            .id(("cell", n))
                            .flex_1()
                            .h(unit(48.))
                            .rounded(unit(5.))
                            .cursor_pointer()
                            .border_1()
                            .border_color(rgb(RULE))
                            .bg(rgb(0x303030))
                            .when(x < cols && y < rows, |d| {
                                d.bg(rgb(0x424242)).border_color(rgb(accent))
                            })
                            .on_hover(cx.listener(move |v, hover: &bool, _, cx| {
                                if *hover && let Some(m) = &mut v.panel {
                                    m.index = n;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |v, _, w, cx| v.apply_grid(n, w, cx))),
                    );
                }
                cells = cells.child(line);
            }
            let grid = grid.child(cells);
            let plan = self.plan_grid(cols, rows, cx);
            let added = plan.cells.iter().filter(|id| id.is_none()).count();
            grid.child(div().text_color(rgb(DIM)).text_size(unit(13.)).child(
                if !plan.overflow.is_empty() {
                    format!(
                        "Longest running first · {} more in a new tab",
                        plan.overflow.len()
                    )
                } else if added > 0 {
                    format!("{added} new {}", if added == 1 { "pane" } else { "panes" })
                } else {
                    "Rearrange this tab".into()
                },
            ))
            .into_any_element()
        } else {
            div()
                .child(header)
                .when(page == Pulls, |d| d.child(self.pr_scope(cx)))
                .child(list)
                .when(page == Pulls, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(unit(4.))
                            .p(unit(8.))
                            .border_t_1()
                            .border_color(rgb(RULE))
                            .children(PR_FILTERS.iter().enumerate().map(|(i, label)| {
                                div()
                                    .id(("pr-filter", i))
                                    .flex()
                                    .items_center()
                                    .gap(unit(4.))
                                    .px(unit(6.))
                                    .rounded(unit(4.))
                                    .cursor_pointer()
                                    .text_size(unit(13.))
                                    .text_color(rgb(if i == menu.pr_filter { accent } else { FG }))
                                    .when(i == menu.pr_filter, |d| d.bg(rgb(0x383838)))
                                    .hover(|d| d.bg(rgb(RULE)))
                                    .child(
                                        div()
                                            .text_color(rgb(DIM))
                                            .text_size(unit(11.))
                                            .child(format!("{PR_MODIFIER}{i}")),
                                    )
                                    .child(*label)
                                    .on_click(cx.listener(move |v, _, _, cx| v.filter_prs(i, cx)))
                            })),
                    )
                })
                .into_any_element()
        };
        let card = div()
            .id("palette")
            .occlude()
            .w(unit(if page == Sessions {
                850.
            } else if menu.is_plugins() {
                790.
            } else if nested_mcp {
                740.
            } else if small {
                440.
            } else {
                620.
            }))
            .max_w(relative(0.94))
            .bg(rgb(0x232323))
            .rounded(unit(14.))
            .border_1()
            .border_color(rgb(0x494949))
            .overflow_hidden()
            .shadow_xl()
            .text_color(rgb(FG))
            .text_size(unit(15.))
            .line_height(unit(22.))
            .child(card_body);
        self.overlay(card, cx)
            .items_start()
            .pt(px((height * 0.12).min(106.)))
    }
    fn overlay(&self, card: impl IntoElement, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(
                        !self.panel.as_ref().is_some_and(|p| p.page == Analytics),
                        |d| d.bg(rgba(0x00000080)),
                    )
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, w, cx| {
                            // A click in a modal confirmation isn't a click outside Settings.
                            if v.confirming || w.has_active_prompt() {
                                return;
                            }
                            if !v.background_sessions() {
                                v.panel = None;
                            }
                            v.refocus(w, cx);
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(card)
    }
}

#[cfg(test)]
mod host_tests {
    use super::{Pick, host_entry, registry};
    #[test]
    fn every_registered_cli_can_be_selected_and_quotes_stay_literal() {
        for command in registry::HOST {
            let Pick::Host(cmd, args) = host_entry(command.name).unwrap().pick else {
                panic!()
            };
            assert_eq!(cmd.name, command.name);
            assert_eq!(args.join(" "), command.name);
        }
        let Pick::Host(_, args) = host_entry("ply agent send abc 'one | two; $HOME'")
            .unwrap()
            .pick
        else {
            panic!()
        };
        assert_eq!(args, ["ply", "agent", "send", "abc", "one | two; $HOME"]);
        for query in ["", "ply", "ply sp", "job", "pane", "ply sender"] {
            assert!(host_entry(query).is_none(), "{query}");
        }
        assert!(host_entry("bash -c anything").is_none());
        assert!(matches!(
            host_entry("ply agent send 'unfinished").unwrap().pick,
            Pick::Info
        ));
    }
}
