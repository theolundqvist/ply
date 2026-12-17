//! Public commands shared by the desktop and host. No GPUI or daemon dependencies.
use std::borrow::Cow;

pub(crate) fn agy_profile(name: &str) -> bool {
    name == "agy"
        || name
            .strip_prefix("agy")
            .is_some_and(|n| !n.starts_with(['0', '+']) && n.parse::<u32>().is_ok_and(|n| n >= 2))
}

pub(crate) fn model_id(id: &str) -> Cow<'_, str> {
    match id.split_once('/') {
        Some(("antigravity-cli", "gemini-4-neon")) => Cow::Borrowed("neon"),
        Some((profile, model)) if agy_profile(profile) => match model {
            "gemini-4-neon" => Cow::Borrowed("neon"),
            _ => Cow::Owned(format!("antigravity-cli/{model}")),
        },
        _ => Cow::Borrowed(id),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Commands,
    Slash,
    Sessions,
    Inbox,
    Subagents,
    Crons,
    Model,
    Effort,
    Settings,
    StatusBar,
    StatusBarScale,
    ChatWidth,
    DefaultModel,
    DefaultEffort,
    Folder,
    Projects,
    ProjectPath,
    ProjectName,
    ProjectRename,
    ProjectIcon,
    FontFamily,
    Font,
    LineSpacing,
    PreferredContext,
    HardContext,
    #[cfg(target_os = "macos")]
    AppIcon,
    Colours,
    Colour(usize),
    FilterTabs,
    FilterName,
    Tabs,
    MoveTab,
    Panes,
    Resize,
    Title,
    Find,
    Usage,
    Import,
    SessionUsage,
    Analytics,
    ConnectPhone,
    Accounts,
    AddAccount,
    EditAccount,
    Tools,
    Collapse,
    ChatCollapse,
    Terminals,
    Pulls,
    Prompts,
    #[cfg(feature = "plugins")]
    Plugins,
    Files,
    Grid,
    Mcp,
    McpTools,
    McpTool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Show(Page),
    CurrentSubagents,
    New,
    Split(bool),
    Zoom,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    ToggleReopen,
    ToggleJevStatus,
    ToggleMetrics,
    ToggleSidebar,
    ToggleNotify,
    Columns,
    Swap(bool),
    Direction(&'static str, bool),
    Close,
    Clear,
    UndoClose,
    Instructions,
    DetachTerminal,
    CheckUpdates,
    UpdateDaemon,
    Restart,
    Switch(bool),
    Rename,
    Jump(bool),
    Bottom,
    Stop,
    Kill,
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
    ($($(#[$attr:meta])* ($action:expr,$label:literal,$slash:literal,$keys:literal)),*$(,)?) => {
        pub const COMMANDS: &[Command] = &[$($(#[$attr])* Command {
            id: stringify!($action), action: $action, label: $label, slash: $slash, keys: $keys,
        }),*];
    };
}
commands![
    (New, "New session in a tab", "new", "⌘T"),
    (Show(Projects), "Change project", "project", ""),
    (Show(Inbox), "Inbox", "inbox", ""),
    (Show(Sessions), "Open session", "sessions", ""),
    (Terminal, "Open terminal", "terminal", "⌘⇧T"),
    (DetachTerminal, "Detach terminal", "detach-terminal", ""),
    (Show(Terminals), "Reattach terminal", "terminals", ""),
    (Show(Pulls), "Open PR Cockpit link", "prs", ""),
    #[cfg(feature = "plugins")]
    (Show(Plugins), "Browse plugins", "plugins", ""),
    (Show(Tools), "Inspect tool output", "tools", ""),
    (Show(Collapse), "Choose tool visibility", "collapse", ""),
    (
        Show(ChatCollapse),
        "Override tool visibility for this chat",
        "collapse-chat",
        ""
    ),
    (Paste, "Paste from clipboard", "paste", "⌘V"),
    (Show(Prompts), "Prompts", "prompts", ""),
    (Show(Files), "Remove attachment", "files", ""),
    (Show(Model), "Change model", "model", ""),
    (Show(Effort), "Change reasoning effort", "effort", ""),
    (Show(Find), "Find in conversation", "find", "⌘F"),
    (CurrentSubagents, "Show current subagents", "subagents", ""),
    (Show(Subagents), "Show all subagents", "all-subagents", ""),
    (Show(Crons), "View scheduled runs", "crons", ""),
    (Show(Usage), "Account usage", "usage", ""),
    (Show(Import), "Import", "import", ""),
    (Show(Analytics), "Session analytics", "analytics", ""),
    (Show(ConnectPhone), "Connect phone", "connect-phone", ""),
    (
        Show(SessionUsage),
        "Session context and cost",
        "session-usage",
        ""
    ),
    (Show(Accounts), "Manage accounts", "accounts", ""),
    (Show(AddAccount), "Add account", "add-account", ""),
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
    (Kill, "Kill agent and subagents", "kill", ""),
    (Resume, "Resume stopped session", "resume", ""),
    // Keep the action ID for saved shortcuts and older desktop bridges.
    (Detach, "Promote subagent to root", "promote", ""),
    (Show(FilterTabs), "Filter tabs", "filter", ""),
    (Show(Tabs), "Switch tab", "tabs", "⌘1–9, ⌘⌥1–9, ⌘0"),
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
    (ResetZoom, "Reset interface zoom", "", "⌘⇧0"),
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
    (Clear, "Close session and start fresh here", "clear", ""),
    (UndoClose, "Reopen closed pane", "reopen", "⌘Z"),
    (Instructions, "System prompt and AGENTS.md", "agents.md", ""),
    (CheckUpdates, "Update Ply", "update", "Check for updates"),
    (
        UpdateDaemon,
        "Update daemon",
        "update-daemon",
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
    (Show(HardContext), "Hard context limit", "", "Settings"),
    (Show(Folder), "Working directory", "", "Settings"),
    (Show(FontFamily), "Font", "font", "Settings"),
    (Show(Font), "Font size", "", "Settings"),
    (Show(LineSpacing), "Line spacing", "", "Settings"),
    (Show(StatusBar), "Status bar", "", "Settings"),
    (
        Show(StatusBarScale),
        "Pane status bar scale",
        "",
        "Settings"
    ),
    (Show(ChatWidth), "Chat max width", "", "Settings"),
    (Show(Colours), "Colours", "", "Settings"),
    (ToggleSidebar, "Sidebar mode", "", "Settings"),
    (ToggleNotify, "Notify on unread chats", "", "Settings"),
    (ToggleReopen, "Reopen workspace", "", "Settings"),
    (ToggleJevStatus, "Waiting for you (Jev)", "", "Settings"),
    (ToggleMetrics, "Show context and cost", "", "Settings"),
];

impl Command {
    pub fn name(&self) -> String {
        let text = if self.slash.is_empty() {
            self.label
        } else {
            self.slash
        };
        text.to_ascii_lowercase().replace(' ', "-")
    }

    pub fn find(input: &str) -> Option<&'static Self> {
        let input = input.trim().trim_start_matches('/');
        let input = if input.eq_ignore_ascii_case("detach")
            || input.eq_ignore_ascii_case("detach from parent")
        {
            "promote"
        } else {
            input
        };
        COMMANDS.iter().find(|c| {
            c.name().eq_ignore_ascii_case(input)
                || c.label.eq_ignore_ascii_case(input)
                || c.id == input
                || (!c.slash.is_empty() && c.slash.eq_ignore_ascii_case(input))
        })
    }

    // New actions require approval until classified. Never let a host silently
    // operate on a local draft, clipboard, account, running session or app lifecycle.
    pub fn confirm_remote(&self) -> bool {
        self.action == Show(ConnectPhone)
            || !matches!(
                self.action,
                Show(_)
                    | CurrentSubagents
                    | New
                    | Split(_)
                    | Balance
                    | Columns
                    | Stack
                    | Swap(_)
                    | Direction(_, _)
                    | Zoom
                    | ZoomIn
                    | ZoomOut
                    | ResetZoom
                    | Switch(_)
                    | Jump(_)
                    | Bottom
                    | Close
                    | Rename
            )
    }
}

pub struct HostCommand {
    pub name: &'static str,
    pub usage: &'static str,
}
macro_rules! host {
    ($($(#[$attr:meta])* $name:literal => $usage:literal),* $(,)?) => {
        pub static HOST: &[HostCommand] = &[$($(#[$attr])* HostCommand { name: $name, usage: $usage }),*];
    };
}
// Executed by the same CLI binary whether launched from a terminal or the palette.
host! {
    "ply help" => "[TOPIC]  Show command help (try layout for tabs and panes)",
    "ply commands" => "[QUERY]  Search host commands",
    "ply ui" => "commands [QUERY] | [--agent ID] NAME  List or run desktop actions on the user’s screen. See ply ui --help",
    "ply view" => "Print visible and nearby messages and links from your desktop pane",
    "ply revise" => "SEQ [OLD NEW]  Show previous versions, or replace one exact match in your own displayed reply",
    "ply fold" => "SEQ...  Collapse your earlier replies into expandable rows",
    "ply unfold" => "SEQ...  Expand previously folded replies",
    "ply analytics" => "[ID] | --top [5h|24h|7d] [codex|all]  Session timeline or most expensive sessions including subagents",
    "ply usage" => "[ID]  Read session token counts and API-equivalent costs without opening a panel",
    "ply spawn" => "-m MODEL -e EFFORT [--title TITLE] [--cwd DIR] [--root] [--notify] [--pane | --right | --down] [--from ID] [PROMPT]  Stays hidden unless a pane is requested. From an agent: background subagent by default; --root creates an independent root. Visibility is separate from parentage. See ply spawn --help",
    #[cfg(feature = "plugins")]
    "ply plugin" => "NAME [--right|--down] [--from ID]",
    "ply dashboard" => "/absolute/path.json",
    "ply new-window" => "[-n NAME] [ID]",
    #[cfg(not(feature = "plugins"))]
    "ply split-window" => "[-h|-v] [-b] [-t ID] [ID]",
    #[cfg(feature = "plugins")]
    "ply split-window" => "[-h|-v] [-b] [-t ID] [ID|--plugin NAME]",
    "ply join-pane" => "[-h|-v] [-b] [-s ID] [-t ID]",
    "ply break-pane" => "[-n NAME] [-s ID]",
    "ply tab" => "[--title TITLE] [ID...]  Always creates a new visible tab. --title names it, never selects an existing tab",
    "ply pane" => "ID...  Show agents in the current tab. Only change the desktop for the user",
    "ply split" => "right|down [ID...] [--from ID]",
    "ply filter" => "list | save | rename | delete | use | apply | clear  See ply help filter (connected desktop)",
    "ply project" => "list | current | create | rename | icon | select | clear | forget  See ply help project (connected desktop)",
    "ply cwd" => "[DIR]",
    "ply list" => "[--all|--by ID] [--limit N] [--offset N]",
    "ply tree" => "[ID]",
    "ply show" => "ID",
    "ply states" => "[ID] [--limit N] [--local]",
    "ply search" => "QUERY [--by ID] [--kind user|assistant|tool_call|title] [--limit N] [--offset N]",
    "ply logs" => "ID [--after SEQ|--before SEQ] [--limit N]",
    "ply wait" => "ID",
    "ply watch" => "ID",
    "ply send" => "ID TEXT [--steer|--interrupt|--queue] [--key KEY] [--image FILE]  Peer messages cannot wake dormant sessions; use ply logs to read history",
    "ply stop" => "ID",
    "ply kill" => "ID",
    "ply resume" => "ID",
    "ply promote" => "ID  Make a subagent an independent root with its own pane lifetime",
    "ply detach" => "ID  Alias for ply promote",
    "ply fork" => "ID [--title TITLE]",
    "ply compact" => "ID [manual|soft]",
    "ply title" => "[--agent ID] TITLE",
    "ply notify" => "[\"Short reason\"]  Requested or urgent ping only; 100 characters max, visible on lock screens (agent only)",
    "ply status" => "[--agent ID] TEXT [--attention]",
    "ply model" => "ID -m MODEL -e EFFORT",
    "ply schedule" => "(--cron 'M H D M W'|--every 15m|--at EPOCH_MS) (--agent ID|-m MODEL -e EFFORT) PROMPT",
    "ply automations" => "[--all|--by ID]",
    "ply pause" => "ID",
    "ply enable" => "ID",
    "ply unschedule" => "ID",
    "job run" => "COMMAND",
    "job pty" => "[COMMAND]",
    "job list" => "[--all|--by ID]",
    "job read" => "ID [OFFSET]",
    "job input" => "ID TEXT",
    "job resize" => "ID COLS ROWS",
    "job attach" => "ID",
    "job logs" => "ID",
    "job wait" => "ID",
    "job stop" => "ID",
    "job detach" => "ID",
    "job status" => "ID",
    "context list" => "[ID...]",
    "context read" => "[ID...]",
    "context drop" => "ID...",
    "context replace" => "ID TEXT|-",
    "context restore" => "ID...",
    "context meter" => "",
    "inspect" => "IMAGE...  Read pixels into model context only",
    "display" => "FILE... | --table FILE... | --table JSON|-  Show files to the user only",
    "mcp" => "[--all | search QUERY | SERVICE [TOOL [JSON|--help]]]",
    "login" => "agy|claude|codex  Add an account",
    "ply import" => "[all|omp|claude|codex|agy|paseo] [PATH] | paseo --agent ID",
    "ply models" => "[--enable astra,opus,... --default astra]",
    "ply catalog" => "List available provider/model IDs",
    "ply costs" => "Auxiliary inference costs (24h, 7d, all recorded)",
    "ply quota reset" => "\"ACCOUNT\" [--confirm]  Preview a saved Codex reset by account label; --confirm spends one",
    "ply quota" => "Read quota history",
    "ply refresh-usage" => "Request a fresh account sample",
    "ply init" => "Initialize the host",
    "ply serve" => "Start the daemon",
    "ply bridge" => "Start a desktop bridge",
    "ply rpc" => "JSON",
    "ply shell" => "JSON|-",
}

#[cfg(test)]
mod tests {
    use super::{Action, COMMANDS, Command, HOST, Page};

    #[test]
    fn subagents_defaults_to_the_current_session() {
        assert!(Command::find("/subagents").unwrap().action == Action::CurrentSubagents);
        assert!(Command::find("/all-subagents").unwrap().action == Action::Show(Page::Subagents));
    }

    #[test]
    fn commands_have_unique_invocations_and_every_action_round_trips() {
        let mut names = std::collections::BTreeSet::new();
        for cmd in HOST {
            assert!(names.insert(cmd.name.to_owned()), "{}", cmd.name);
        }
        for action in COMMANDS {
            for key in [action.name().as_str(), action.id, action.label] {
                assert_eq!(Command::find(key).unwrap().id, action.id, "{key}");
            }
            let invocation = format!("ply ui {}", action.name());
            assert!(names.insert(invocation.clone()), "{invocation}");
        }
        for name in [
            "kill",
            "paste",
            "copy",
            "send-draft",
            "sidebar-mode",
            "notify-on-unread-chats",
            "quit-ply",
            "update-daemon",
        ] {
            assert!(Command::find(name).unwrap().confirm_remote());
        }
    }
}
