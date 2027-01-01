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
    #[cfg(target_os = "macos")]
    Location,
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
    ToggleLiveActivity,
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
    Recent(bool),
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
    CopyChatLink,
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
    #[cfg(target_os = "macos")]
    (Show(Location), "New chat on Cloud or Local", "host", ""),
    (Show(Projects), "Change project", "project", ""),
    (Show(Inbox), "Inbox", "inbox", ""),
    (Show(Sessions), "Open session", "sessions", "⌘S"),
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
    (CopyChatLink, "Copy chat link", "copy-chat-link", ""),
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
    (Recent(true), "Back to last viewed pane", "", "Ctrl Tab"),
    (Recent(false), "Forward in viewed panes", "", "Ctrl ⇧ Tab"),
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
    (ToggleLiveActivity, "Show live activity", "", "Settings"),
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
    "ply where" => "Show where Bash runs (OS, architecture and current directory)",
    "ply help" => "[GROUP] [VERB | QUERY | --all]  Find local commands and desktop actions",
    "ply agent spawn" => "-m MODEL -e EFFORT [--title TITLE] [--cwd DIR] [--root] [--notify] [--pane | --right | --down] [--from ID] [--image FILE] [PROMPT]  Starts a hidden background subagent that reports every completion to its parent; --root creates an independent root. Visibility is separate from parentage.",
    "ply agent send" => "ID TEXT [--steer|--interrupt|--queue] [--key KEY] [--image FILE]  Send a message (IPC); reports wake an idle background parent",
    "ply agent list" => "[--all|--by ID] [--limit N] [--offset N]",
    "ply agent tree" => "[ID]  Show the agent and its descendants",
    "ply agent show" => "ID  Read status, activity, children, jobs and schedules",
    "ply agent states" => "[ID] [--limit N] [--local]  Report working, waiting and error states",
    "ply agent search" => "QUERY [--by ID] [--kind user|assistant|tool_call|title] [--limit N] [--offset N]  Search original history",
    "ply agent logs" => "ID [--after SEQ|--before SEQ] [--limit N | --tail N]  Read original events; --tail returns the last N in chronological order",
    "ply agent wait" => "ID  Block until the agent is idle",
    "ply agent watch" => "ID  Subscribe to the next completion without blocking. Parents already receive every subagent completion.",
    "ply agent stop" => "ID  Interrupt the current turn",
    "ply agent resume" => "ID  Resume a stopped agent. Only the user can resume a session they closed",
    "ply agent kill" => "ID  Stop the whole agent tree and its jobs",
    "ply agent promote" => "ID  Make a subagent an independent root",
    "ply agent fork" => "ID [--title TITLE]  Copy context into a new agent",
    "ply agent cwd" => "[DIR]  Read or change your working directory",
    "ply agent title" => "[--agent ID] [--auto] TITLE",
    "ply agent status" => "[--agent ID] [TEXT [--attention]]  Read or set a status message",
    "ply agent model" => "ID -m MODEL -e EFFORT",
    "ply agent usage" => "[ID]  Session token counts and API-equivalent costs",
    "ply agent analytics" => "[ID] | --top [5h|24h|7d] [codex|all]  Session timeline or most expensive sessions including subagents",
    "ply job run" => "[--cwd DIR] [--by ID] [--no-wake] [--new] [--] COMMAND [ARG...]  Run in background; --new starts a separate copy of an active job",
    "ply job pty" => "[--cwd DIR] [--by ID] [--cols N] [--rows N] [--no-wake] [--] [COMMAND]  Start a terminal",
    "ply job list" => "[--all|--by ID]  List background jobs and terminals",
    "ply job status" => "ID  Read state and exit code",
    "ply job logs" => "ID [--cursor BYTES | --tail LINES] [--follow]  Print output from a byte offset or the last N lines",
    "ply job read" => "ID [OFFSET]  Get one output chunk, next cursor, state and exit code as JSON",
    "ply job input" => "ID TEXT | ID --eof | ID --base64 DATA",
    "ply job resize" => "ID COLS ROWS",
    "ply job attach" => "ID  Attach an interactive terminal",
    "ply job wait" => "ID  Block until the job finishes",
    "ply job stop" => "ID  Stop the job",
    "ply job mute" => "ID  Suppress its completion wake without changing ownership",
    "ply schedule add" => "(--cron 'M H D M W'|--every 15m|--at EPOCH_MS) (--agent ID|-m MODEL -e EFFORT) PROMPT  Set a timer to wake an agent or start a new one",
    "ply schedule list" => "[--all|--by ID]  List schedules and next automation runs",
    "ply schedule pause" => "ID  Pause a schedule",
    "ply schedule resume" => "ID  Re-enable a schedule",
    "ply schedule remove" => "ID  Unschedule future runs",
    "ply reply read" => "SEQ... | A..B | --history SEQ  Read your published chat replies, not the live screen",
    "ply context meter" => "Inspect private context size, remaining tokens and cache use",
    "ply context list" => "[--origin human|agent|job|schedule|assistant|tool|system] [--largest N] [ID...]  Preview private context; --largest ranks visible entries by estimated text tokens",
    "ply context read" => "[ID...]  Read full private context entries",
    "ply context drop" => "ID...  Hide entries from future model input only",
    "ply context replace" => "ID TEXT|-  Replace private model input only; published chat unchanged",
    "ply context restore" => "ID...  Restore original entries to private context",
    "ply context compact" => "ID [manual|soft]  Request selective cleanup or a summary of older turns",
    "ply ui view" => "Read visible and nearby text on your desktop pane as TSV",
    "ply ui open" => "ID...  Show agents in the current tab",
    "ply ui close" => "[ID]  Close a pane on the connected desktop",
    "ply ui focus" => "ID  Focus an existing pane on the connected desktop",
    "ply ui tabs" => "[NAME]  List existing tabs, pane IDs and agent IDs, including pending iPhone panes. Use agent IDs with --from or -t",
    "ply ui tab" => "[--title TITLE] [--layout grid|stack|row] [ID...]  Always create a new visible tab; --title never selects an existing tab",
    "ply ui split" => "right|down [ID...] [--from ID]  Split beside an agent",
    "ply ui run" => "[--agent ID] NAME  Run an action on the user's screen",
    "ply ui notify" => "[\"Short reason\"]  Requested or urgent user ping only; visible on lock screens",
    "ply ui filter" => "list | save | rename | delete | use | apply | clear",
    "ply ui project" => "list | current | create | rename | icon | select | clear | forget",
    #[cfg(feature = "plugins")]
    "ply ui plugin" => "NAME [--right|--down] [--from ID]",
    "ply ui dashboard" => "/absolute/path.json",
    "ply file inspect" => "IMAGE...  Read pixels into private model context only",
    "ply file display" => "FILE... | --table FILE... | --table JSON|-  Show files or a table to the user only",
    "ply file request" => "PATH [--env NAME...] [--note TEXT] [--replace]  Ask the user for keys, a long paste or an upload, saved to PATH without showing you",
    "ply file requests" => "List requests waiting for the user",
    "ply file fill" => "ID [FILE]  Answer a request from a terminal with hidden input (user only)",
    "ply file cancel" => "ID  Withdraw a request",
    "ply mcp list" => "[--all]  List configured services, including alternate connections with --all",
    "ply mcp search" => "QUERY  Find available external tools",
    "ply mcp tools" => "SERVICE  List tools without executing them",
    "ply mcp describe" => "SERVICE TOOL  Read arguments without executing",
    "ply mcp call" => "SERVICE TOOL [JSON|-]  Execute an external tool with a JSON object or - for stdin; default {}",
    "ply break-pane" => "[-n NAME] [-s ID]  Move one agent into a new tab",
    "ply join-pane" => "[-h|-v] [-b] [-s ID] [-t ID]  Move a pane beside another",
    "ply new-window" => "[-n NAME] [ID]  Open a tab",
    #[cfg(not(feature = "plugins"))]
    "ply split-window" => "[-h|-v] [-b] [-t ID] [ID]  Open a pane beside another",
    #[cfg(feature = "plugins")]
    "ply split-window" => "[-h|-v] [-b] [-t ID] [ID|--plugin NAME]  Open a pane beside another",
    #[cfg(target_os = "macos")]
    "ply setup-omp" => "--check|--install  Check or install the local Claude and Codex gateway",
    "ply login" => "agy|claude|codex  Add an account",
    "ply import" => "[all|omp|claude|codex|agy|t3|paseo] [PATH] | paseo --agent ID",
    "ply models" => "[--enable astra,opus,... --default astra]",
    "ply catalog" => "List available provider/model IDs",
    "ply costs" => "Auxiliary inference costs (24h, 7d, all recorded)",
    "ply quota" => "Read quota history",
    "ply quota reset" => "\"ACCOUNT\" [--confirm]  Preview a saved Codex reset by account label; --confirm spends one",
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
            let invocation = format!("ply ui run {}", action.name());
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
