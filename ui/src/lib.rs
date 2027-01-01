mod activity;
mod alerts;
mod appearance;
mod attachments;
mod charts;
#[cfg(any(target_os = "macos", test))]
mod cloud_bash;
mod cockpit;
mod colours;
#[path = "../../shared/commands.rs"]
mod registry;
use colours::Colours as Theme;
mod commands;
mod dashboard;
mod drag;
mod palette;
mod phone;
mod terminal;
mod views;
use commands::{Action, Page, Preferences};
#[cfg(target_os = "macos")]
mod app_icon;
mod artifact;
mod chat;
mod extensions;
mod file_request;
mod filters;
mod frames;
mod history;
mod import;
mod indicator;
mod live;
#[path = "../../shared/telemetry.rs"]
mod telemetry;
use indicator::Indicator;
mod desktop;
mod notifications;
mod outbox;
mod preferences;
mod quota;
mod rail;
mod remote;
mod selection;
mod shortcuts;
mod sidebar;
mod startup;
mod subagents;
mod target;
use desktop::{Desktop, open_notification};
use selection::Selection;
use target::Target;
mod revisions;
mod transcript;
mod viewer;
mod viewport;
mod workspace;
use chat::{Block, UI};
use serde_json::{Value, json};
mod input;
mod instructions;
mod layout;
mod pane_map;
use gpui::{prelude::*, *};
use input::TextInput;
use layout::{Handle, Layout, Rect, neighbor};
use std::{borrow::Cow, collections::BTreeMap};

const BG: u32 = 0x1c1c1c;
const FG: u32 = 0xdcdcdc;
const DIM: u32 = 0xa3a3a3;
const RULE: u32 = 0x404040;
const ACCENT: u32 = 0x95dc99;
const ROW: f32 = 21.;
const BASE_REM: f32 = 16.;

fn spinner(size: f32, ink: u32) -> impl IntoElement {
    svg()
        .data(br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><path d="M12 2a10 10 0 1 1-10 10" fill="none" stroke="black" stroke-width="2.5" stroke-linecap="round"/></svg>"#)
        .size(unit(size))
        .flex_none()
        .text_color(rgb(ink))
        .with_timed_transformation(TimedTransformation::rotation(
            std::time::Duration::from_millis(950),
            Transformation::default(),
        ))
}
fn unit(n: f32) -> Rems {
    rems(n / BASE_REM)
}

impl TextInput {
    fn remove_file(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let range = self.files[index].span.clone();
        self.remove(range, w, cx);
    }
    fn with_previews(&self, field: impl IntoElement, cx: &mut Context<Self>) -> Div {
        let d = div().w_full().min_w_0();
        if self.files.is_empty() {
            return d.child(field);
        }
        let previews = div()
            .id("files")
            .flex()
            .items_start()
            .px(unit(14.))
            .gap(unit(8.))
            .overflow_x_scroll()
            .pb(unit(6.))
            .children(self.files.iter().enumerate().map(|(i, f)| {
                div()
                    .id(("preview", i))
                    .flex()
                    .flex_none()
                    .flex_col()
                    .items_center()
                    .w(unit(108.))
                    .p(unit(4.))
                    .gap(unit(3.))
                    .rounded(unit(6.))
                    .bg(rgb(0x323232))
                    .child(f.thumbnail(Theme::current(cx).accent()))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_center()
                            .text_color(rgb(FG))
                            .text_size(unit(12.))
                            .line_height(unit(16.))
                            .child(format!("#{}  {}", i + 1, f.name)),
                    )
                    .child(
                        div()
                            .id("remove")
                            .absolute()
                            .top(unit(2.))
                            .right(unit(2.))
                            .size(unit(17.))
                            .rounded_full()
                            .text_center()
                            .text_size(unit(14.))
                            .line_height(unit(16.))
                            .text_color(rgb(FG))
                            .bg(rgba(0x111111dd))
                            .hover(|d| d.bg(rgb(0x515151)))
                            .cursor_pointer()
                            .child("×")
                            .on_click(
                                cx.listener(move |input, _, w, cx| input.remove_file(i, w, cx)),
                            ),
                    )
            }));
        d.child(previews).child(field)
    }
}

#[derive(Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
enum ToolView {
    Full,
    Inputs,
    Calls,
    #[default]
    Grouped,
    Quiet,
    Answers,
}
impl ToolView {
    // Whether commands start collapsed, so their full text can wait.
    fn previews(self) -> bool {
        !matches!(self, Self::Full | Self::Inputs)
    }
}

impl ToolView {
    fn level(self) -> u8 {
        match self {
            Self::Full => 1,
            Self::Inputs => 2,
            Self::Calls => 3,
            Self::Grouped => 4,
            Self::Quiet => 5,
            Self::Answers => 6,
        }
    }

    fn grouped(self) -> bool {
        matches!(self, Self::Grouped | Self::Quiet | Self::Answers)
    }
}

#[derive(Default)]
struct Queued {
    // None until the server supplies its queue label or the transcript takes over.
    preview: Option<SharedString>,
    seq: Option<i64>,
    body: Option<SharedString>,
    parsed: std::cell::OnceCell<Box<Block>>,
    submitted: Option<std::time::Instant>,
}

struct Pane {
    target: Target,
    agent: String,
    agent_cwd: Option<String>,
    cleared: Option<String>,
    title: SharedString,
    model: String,
    effort: String,
    resolved_effort: Option<String>,
    handoff: Option<live::Handoff>,
    state: String,
    indicator: Indicator,
    activity: String,
    live: activity::Live,
    collapsed_activity: activity::Collapsed,
    next_check: Option<i64>,
    queued: Vec<Queued>,
    file_requests: Vec<file_request::FileRequest>,
    smooth: Option<std::time::Instant>,
    following: bool,
    expanded: std::collections::BTreeSet<i64>,
    restore_offset: Option<f32>,
    cursor: i64,
    history: history::History,
    tool_view: ToolView,
    blocks: Vec<Block>,
    stream: transcript::Stream,
    import_source: Option<String>,
    continuing: bool,
    outbox: outbox::Outbox,
    page: Option<i64>,
    input: Entity<TextInput>,
    scroll: ListState,
    last_reply: Option<String>,
    parent: Option<(String, SharedString)>,
    term: Option<terminal::Terminal>,
    view: Option<views::View>,
    started: Option<u64>,
    sent: i64,
    sent_here: i64,
    updated: i64,
    interrupt_scroll: bool,
}
impl Pane {
    fn is_chat(&self) -> bool {
        self.term.is_none() && !self.is_view()
    }
    // Without a chat title bar, the top row remains the pane swap target.
    fn title_height(&self, sidebar_mode: bool) -> f32 {
        if self.is_chat() && !sidebar_mode {
            34.
        } else {
            ROW
        }
    }
    fn is_view(&self) -> bool {
        self.view.is_some() || self.import_source.is_some()
    }
    fn pending(&self) -> bool {
        self.continuing || !self.outbox.is_empty()
    }
    fn draw(
        &self,
        id: usize,
        r: Rect,
        window: &mut Window,
        view: &Preview,
        cx: &mut Context<Preview>,
    ) -> impl IntoElement + use<> {
        let tab = &view.tabs[view.current];
        let active = view.foreground && tab.focus == id;
        let scale = view.bar_scale(cx);
        let gutter = if r.size()[0] < 480. * view.settings.scale() {
            12.
        } else {
            20.
        };
        let inset = view
            .chat_inset(r.size()[0], cx)
            .max(gutter * view.settings.scale());
        let column = r.size()[0] - 2. * inset;
        let compact = self.is_chat() && view.settings.sidebar_mode;
        let indicator = view.pane_indicator(self);
        let session = extensions::Session {
            agent: &self.agent,
            index: id,
            indicator,
            row: None,
        };
        let width = if compact { column } else { r.size()[0] };
        let details = view.details(id, width / (view.settings.scale() * scale), cx);
        let bar = div()
            .flex()
            .items_center()
            .gap(unit(12. * scale))
            .flex_none()
            .whitespace_nowrap()
            .overflow_hidden();
        let draggable = |d: Div, cx: &mut Context<Preview>| {
            d.cursor(CursorStyle::OpenHand).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, _, _| v.begin_drag(id, e.position)),
            )
        };
        let pane = at(r)
            .id(("pane", id))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, w, cx| {
                    this.focus_pane(id, w, cx);
                }),
            )
            .when(self.is_chat(), |pane| {
                pane.drag_over::<gpui::ExternalPaths>(|d, _, _, _| d.bg(rgb(RULE)))
                    .on_drop(
                        cx.listener(move |this, paths: &gpui::ExternalPaths, w, cx| {
                            match attachments::dropped(paths) {
                                Ok(files) if !files.is_empty() => {
                                    // Finder delivers a drop without a prior mouse-down.
                                    // Bind typing and Enter to the recipient before the next event.
                                    if !this.foreground {
                                        let target = this.target;
                                        this.navigate(w, cx, move |d, w, cx| {
                                            d.focus(target, w, cx)
                                        });
                                    }
                                    this.focus_pane(id, w, cx);
                                    this.panes[&id]
                                        .input
                                        .update(cx, |field, cx| field.attach(files, w, cx));
                                }
                                Ok(_) => (),
                                Err(e) => {
                                    this.error = Some(e.into());
                                    cx.notify();
                                }
                            }
                        }),
                    )
            });
        let (pane, footer) = if compact {
            // In sidebar mode the chat status line lives inside the composer.
            let bar = bar
                .h(unit((ROW + 4.) * scale))
                .pl(unit(input::FIELD_INSET))
                .pr(unit(12.))
                .pb(unit(4.))
                .text_size(unit(13. * scale))
                .text_color(rgb(0x9b9b9b));
            let footer = view
                .with_extensions(bar, None, session, cx)
                .child(draggable(div().flex_1().h_full(), cx))
                .child(details);
            (pane, Some(footer))
        } else {
            let ink = if !active {
                DIM
            } else if self.is_chat() {
                FG
            } else {
                Theme::current(cx).accent()
            };
            let bar = bar
                .h(unit(self.title_height(view.settings.sidebar_mode) * scale))
                .px(unit(if self.is_chat() { gutter } else { 9. * scale }))
                .text_size(unit(14. * scale))
                .line_height(unit(ROW * scale))
                .when(!self.is_chat(), |d| d.border_b_1().border_color(rgb(RULE)))
                .text_color(rgb(ink));
            let title = div()
                .min_w_0()
                .max_w(relative(0.52))
                .truncate()
                .child(if self.is_chat() {
                    view.settings.chat_label(&self.title)
                } else {
                    self.title.clone()
                });
            let header = view
                .with_extensions(draggable(bar, cx), Some(title), session, cx)
                .child(details);
            (pane.child(header), None)
        };
        if self.import_source.is_some() {
            return pane.child(view.import_progress(id, cx));
        }
        if let Some(content) = &self.view {
            return pane.child(content.draw(id, view.online, cx));
        }
        let family = &view.settings.font_family;
        let output = div()
            .id(("output", id))
            .when(!family.is_empty(), |d| d.font_family(family.clone()))
            .flex_1()
            .min_h_0()
            .pb(unit(6.))
            // A headerless chat should scroll all the way to the pane edge.
            .when(!compact, |d| d.pt(unit(6.)))
            .overflow_hidden()
            .on_scroll(cx.listener(move |v, event: &ScrollEvent, w, cx| {
                v.scroll_chat(id, event, w, cx);
            }));
        self.prefill(id, window, cx);
        let output = self.transcript(
            output,
            id,
            view.extensions.styled(indicator),
            px(inset),
            &view.settings,
            cx,
        );
        let input = div()
            .flex()
            .flex_none()
            .mx(px(inset))
            .mt(unit(4.))
            .mb(unit(12.))
            .border_1()
            .overflow_hidden();
        let input = if let Some(footer) = footer {
            input
                .flex_col()
                .rounded(unit(14.))
                .bg(rgb(rail::HOVER))
                .border_color(rgb(if active { 0x3d3d3d } else { 0x2a2a2a }))
                .child(
                    div()
                        .flex()
                        .when(!family.is_empty(), |d| d.font_family(family.clone()))
                        .text_size(unit(16.))
                        .line_height(unit(22.))
                        .w_full()
                        .child(self.input.clone()),
                )
                .child(footer)
        } else {
            input
                .items_end()
                .rounded(unit(16.))
                .bg(rgb(0x252525))
                .border_color(if active {
                    rgba((Theme::current(cx).accent() << 8) | 0x99)
                } else {
                    rgb(0x383838)
                })
                .when(!family.is_empty(), |d| d.font_family(family.clone()))
                .text_size(unit(16.))
                .line_height(unit(22.))
                .child(div().flex_1().min_w_0().child(self.input.clone()))
                .when(column > 140. * view.settings.scale(), |d| {
                    // Keep the text's wrap width stable when focus moves between panes.
                    if !active {
                        return d.child(div().flex_none().w(unit(34.)));
                    }
                    d.child(
                        div()
                            .id(("send", id))
                            .flex_none()
                            .size(unit(28.))
                            .mr(unit(6.))
                            .mb(unit(5.))
                            .rounded_full()
                            .line_height(unit(28.))
                            .text_center()
                            .text_color(rgb(DIM))
                            .hover(|d| d.bg(rgb(RULE)).text_color(rgb(FG)))
                            .cursor_pointer()
                            .tooltip(|_, cx| cx.new(|_| quota::Tip("Send".into())).into())
                            .child("↑")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.tabs[v.current].focus == id
                                    && !v.panes[&id].input.read(cx).composing()
                                {
                                    v.submit(cx);
                                }
                            })),
                    )
                })
        };
        pane.child(output)
            .when(self.interrupt_scroll, |d| {
                d.child(
                    canvas(
                        |_, _, _| (),
                        |bounds, _, w, _| {
                            w.on_mouse_event(move |e: &ScrollEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && bounds.contains(&e.position)
                                    && e.delta.precise()
                                    && e.touch_phase != TouchPhase::Started
                                {
                                    cx.stop_propagation();
                                }
                            })
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .children(self.outbox.status(id, cx).map(|d| d.mx(px(inset))))
            .when_some(self.handoff.as_ref(), |p, handoff| {
                p.child(handoff.bar(id, view, column, cx).mx(px(inset)))
            })
            .when(view.settings.show_live_activity, |pane| {
                pane.children(self.pinned(
                    id,
                    inset,
                    column / view.settings.scale(),
                    r.size()[1] / view.settings.scale(),
                    cx,
                ))
            })
            .children(self.requests(id, inset, cx))
            .child(input)
    }
}

fn at(r: Rect) -> Div {
    div()
        .absolute()
        .left(px(r.min[0]))
        .top(px(r.min[1]))
        .w(px(r.size()[0].max(0.)))
        .h(px(r.size()[1].max(0.)))
}
#[derive(Clone, PartialEq)]
struct Tab {
    // A project is an explicit choice of preset, never inferred from an agent's cwd.
    project: bool,
    cwd: String,
    title: SharedString,
    // Follow the original session across focus changes and delayed auto-naming.
    title_pane: Option<usize>,
    tree: Layout,
    focus: usize,
    zoom: bool,
}
impl Tab {
    fn directory(&self) -> &std::path::Path {
        std::path::Path::new(&self.cwd)
    }
    fn rename(&mut self, title: SharedString) {
        self.title_pane = None;
        self.title = title;
    }
    fn session_title(&mut self, id: usize, title: &SharedString) {
        if self.title_pane == Some(id) && !title.is_empty() && self.tree.contains(id) {
            self.title = title.clone();
        }
    }
    fn sibling(&self, title: &'static str, focus: usize) -> Self {
        Self {
            project: self.project,
            ..Self::new(title, focus, self.cwd.clone())
        }
    }
    fn project_path(&self) -> Option<&std::path::Path> {
        self.project.then(|| self.directory())
    }
    fn new(title: &'static str, focus: usize, cwd: String) -> Self {
        Self {
            project: false,
            cwd,
            title: title.into(),
            title_pane: matches!(title, "New session" | "New tab" | "Workspace" | "Fork")
                .then_some(focus),
            tree: Layout::Pane(focus),
            focus,
            zoom: false,
        }
    }
}
struct Preview {
    desktop: WeakEntity<Desktop>,
    target: Target,
    foreground: bool,
    split_hosts: bool,
    host_tabs: bool,
    has_peer: bool,
    // Each daemon always keeps one placeholder pane. Don't show that empty
    // placeholder after closing the last tab on one of two hosts.
    parked: bool,
    bounds: Option<Rect>,
    panes: BTreeMap<usize, Pane>,
    workspace: workspace::Sync,
    reading: Option<(usize, Task<()>)>,
    closed: Vec<workspace::Closed>,
    daemon_status: Option<SharedString>,
    session_results: Value,
    recent_sessions: Value,
    background_search: Option<palette::Palette>,
    command_history: Vec<String>,
    extensions: extensions::Extensions,
    indicators: Value,
    children: subagents::Children,
    visible_sessions: Vec<usize>,
    next: usize,
    filter: Option<filters::Active>,
    tabs: Vec<Tab>,
    current: usize,
    leader: Option<Keystroke>,
    rename: Option<Entity<TextInput>>,
    rects: Vec<(usize, Rect)>,
    handles: Vec<Handle>,
    drag: Option<Handle>,
    strip: ScrollHandle,
    sidebar: ScrollHandle,
    sidebar_drag: bool,
    history_at: Option<std::time::Instant>,
    history_index: rail::History,
    history_requested: bool,
    unread_alerts: alerts::Alerts,
    tx: std::sync::mpsc::Sender<remote::Request>,
    online: bool,
    preferred_context: u16,
    hard_context: u16,
    jev_status: bool,
    report_activity: bool,
    ping_inbox: notifications::PingInbox,
    alerts: notifications::Alerts,
    authorization: notifications::Authorization,
    polling: Option<live::Poll>,
    last_full_poll: Option<std::time::Instant>,
    poll_after_send: bool,
    initial: bool,
    startup: Option<startup::Startup>,
    confirming: bool,
    refocus_needed: bool,
    panel: Option<palette::Palette>,
    analytics_cache: palette::analytics::Cache,
    #[cfg(feature = "plugins")]
    plugin_catalog: palette::PluginCatalog,
    viewer: Option<viewer::Viewer>,
    file_form: Option<file_request::Form>,
    table_drag: Option<chat::TableDrag>,
    settings: Preferences,
    preferences: preferences::Sync,
    jobs: Value,
    pr_states: Value,
    pr_refresh: Option<std::time::Instant>,
    moving: Option<drag::Moving>,
    error: Option<SharedString>,
    models: palette::models::Catalog,
    quota: quota::Usage,
    imports: import::Imports,
    sessions: Value,
    crons: Value,
    usage: Value,
}
impl Preview {
    fn new(
        target: Target,
        desktop: WeakEntity<Desktop>,
        window: &mut Window,
        cx: &mut Context<Self>,
        start: std::time::Instant,
    ) -> Self {
        let startup = Some(startup::Startup::new(start, cx));
        let (tx, rx) = remote::start(target);
        Self::listen(rx, window, cx);
        let settings = Preferences::default();
        let primary = Pane::new(target, &settings, cx);
        Self {
            target,
            desktop,
            foreground: !target.is_mac(),
            split_hosts: false,
            host_tabs: false,
            has_peer: false,
            parked: false,
            bounds: None,
            tx,
            online: false,
            preferred_context: 300,
            hard_context: 600,
            jev_status: false,
            report_activity: false,
            ping_inbox: Default::default(),
            alerts: Default::default(),
            authorization: Default::default(),
            polling: None,
            last_full_poll: None,
            poll_after_send: false,
            initial: true,
            startup,
            workspace: Default::default(),
            reading: None,
            closed: Vec::new(),
            daemon_status: None,
            session_results: Value::Null,
            recent_sessions: Value::Null,
            background_search: None,
            command_history: Vec::new(),
            extensions: extensions::Extensions::default(),
            indicators: Value::Null,
            children: Default::default(),
            visible_sessions: Vec::new(),
            confirming: false,
            refocus_needed: false,
            panel: None,
            analytics_cache: Default::default(),
            #[cfg(feature = "plugins")]
            plugin_catalog: Default::default(),
            viewer: None,
            file_form: None,
            table_drag: None,
            error: None,
            models: Default::default(),
            quota: quota::Usage::cached(target),
            imports: Default::default(),
            sessions: Value::Null,
            crons: Value::Null,
            usage: Value::Null,
            panes: BTreeMap::from([(0, primary)]),
            jobs: Value::Null,
            pr_states: Value::Null,
            pr_refresh: None,
            moving: None,
            next: 1,
            filter: None,
            tabs: vec![Tab::new("Workspace", 0, settings.folder.clone())],
            preferences: preferences::Sync::new(&settings),
            settings,
            current: 0,
            leader: None,
            rename: None,
            rects: vec![],
            handles: vec![],
            drag: None,
            strip: ScrollHandle::new(),
            sidebar: ScrollHandle::new(),
            sidebar_drag: false,
            history_at: None,
            history_index: Default::default(),
            history_requested: false,
            unread_alerts: Default::default(),
        }
    }
    fn focus_pane(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_name(cx);
        self.panel = None;
        self.tabs[self.current].focus = id;
        self.refocus(window, cx);
    }
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.foreground {
            return;
        }
        let pane = &self.panes[&self.tabs[self.current].focus];
        let input = self
            .file_form
            .as_ref()
            .map(|form| form.input())
            .or(self.panel.as_ref().map(|m| &m.input))
            .or(self.rename.as_ref())
            .or_else(|| pane.instruction_input())
            .unwrap_or(&pane.input);
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }
    fn solo_agent(&self, t: &Tab) -> Option<usize> {
        if !self.settings.sidebar_mode {
            return None;
        }
        match t.tree {
            Layout::Pane(id) => self
                .panes
                .get(&id)
                .filter(|p| !p.agent.is_empty())
                .map(|_| id),
            _ => None,
        }
    }
    fn tab_name(&self, tab: &Tab) -> SharedString {
        let title = match self.solo_agent(tab) {
            Some(id) if !self.panes[&id].title.is_empty() => &self.panes[&id].title,
            _ => &tab.title,
        };
        if self.settings.title_case_chats
            && let Layout::Pane(id) = tab.tree
            && self.panes.get(&id).is_some_and(Pane::is_chat)
        {
            return self.settings.chat_label(title);
        }
        title.clone()
    }
    fn tab_label(&self, tab: &Tab) -> SharedString {
        let label = self.tab_name(tab);
        if tab.zoom {
            format!("{label} · zoom").into()
        } else {
            label
        }
    }
    fn rename(&mut self, cx: &mut Context<Self>) {
        let title = self.tab_name(&self.tabs[self.current]);
        self.rename = Some(cx.new(|cx| TextInput::new(title, cx)));
    }
    fn apply_name(&mut self, cx: &App) {
        if let Some(edit) = self.rename.take() {
            let name = edit.read(cx).value().trim().to_owned();
            // Leaving the prefilled display name untouched isn't a rename.
            if name.is_empty()
                || (self.settings.title_case_chats
                    && name == self.tab_name(&self.tabs[self.current]).trim())
            {
                return;
            }
            if let Some(id) = self.solo_agent(&self.tabs[self.current]) {
                let p = self.panes.get_mut(&id).unwrap();
                p.title = name.clone().into();
                let _ = self.tx.send((
                    id,
                    json!({"op":"title","args":["--agent",p.agent,"--",name]}),
                ));
            } else {
                self.tabs[self.current].rename(name.into());
            }
        }
    }
    fn new_pane(&mut self, cx: &mut App) -> usize {
        let id = self.next;
        self.next += 1;
        self.panes
            .insert(id, Pane::new(self.target, &self.settings, cx));
        id
    }
    fn new_tab(&mut self, title: &'static str, cwd: String, cx: &mut App) -> usize {
        let id = self.new_pane(cx);
        self.tabs.push(Tab::new(title, id, cwd));
        self.select(self.tabs.len() - 1);
        id
    }
    fn split_pane(&mut self, right: bool, cx: &mut App) -> usize {
        let id = self.new_pane(cx);
        let tab = &mut self.tabs[self.current];
        tab.tree.split(tab.focus, id, right);
        tab.zoom = false;
        tab.focus = id;
        id
    }
    fn select(&mut self, i: usize) {
        self.moving = None;
        self.current = i;
        self.reveal_tab(i);
        self.drag = None;
    }
    fn strip_height(&self) -> f32 {
        ((ROW + 5.) * self.settings.scale()).max(if cfg!(target_os = "macos") { 26. } else { 0. })
    }
    fn area(&self, w: &Window) -> Rect {
        self.bounds.unwrap_or_else(|| self.content_area(w))
    }
    fn content_area(&self, w: &Window) -> Rect {
        let size = w.viewport_size();
        Rect {
            min: if self.settings.sidebar_mode {
                [self.sidebar_width(w), 0.]
            } else {
                [0., self.strip_height()]
            },
            max: [size.width.into(), size.height.into()],
        }
    }
    fn shortcut(&mut self, stroke: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "macos")]
        let normalized = shortcuts::shifted_digit(stroke);
        #[cfg(target_os = "macos")]
        let stroke = normalized.as_ref().unwrap_or(stroke);
        let key = stroke.key.as_str();
        let m = stroke.modifiers;
        let cmd = shortcuts::primary(m);
        if self.capture_shortcut(stroke, cx) {
            return true;
        }
        let id = self.tabs[self.current].focus;
        if self.leader.is_some() && shortcuts::modifier(stroke) {
            return true;
        }
        if let Some(first) = self.leader.take() {
            if key != "escape"
                && let Some(action) = self.settings.binding(Some(&first), stroke)
                && self.available(action, cx)
                && !(action == Action::Send && self.panes[&id].input.read(cx).composing())
            {
                self.run_action(action, w, cx);
            }
            return true;
        }
        let binding = self.settings.binding(None, stroke);
        if cmd && key == "c" && !m.alt && !m.shift && Selection::copy(cx) {
            return true;
        }
        if !matches!(key, "cmd" | "shift" | "ctrl" | "alt") {
            Selection::clear(cx);
        }
        use Action::*;
        let terminal = self.panes[&id].term.is_some();
        let is_view = self.panes[&id].is_view();
        self.moving = None;
        self.drag = None;
        if self.file_form.is_some() && !matches!(binding, Some(ZoomIn | ZoomOut | ResetZoom | Quit))
        {
            return self.form_key(stroke, w, cx);
        }
        if cmd
            && !m.shift
            && !m.alt
            && key == "p"
            && self.panel.as_ref().is_some_and(|p| p.page == Page::Import)
        {
            return self.palette_key(key, cmd, w, cx);
        }
        if self.panes[&id].handoff.is_some()
            && self.panel.is_none()
            && self.rename.is_none()
            && self.viewer.is_none()
            && (key == "escape" && !m.modified() || key == "enter" && m == Modifiers::alt())
            && !self.panes[&id].input.read(cx).composing()
        {
            self.finish_handoff(id, key == "enter");
            return true;
        }
        if let Some(action @ (ZoomIn | ZoomOut | ResetZoom | Quit)) = binding {
            self.run_action(action, w, cx);
            return true;
        }
        if self.viewer.is_some() {
            if key == "escape" || cmd && key == "w" {
                self.viewer = None;
                return true;
            }
            return true;
        }
        if self.panel.is_none()
            && self.rename.is_none()
            && let Some(number) = shortcuts::tab_number(stroke)
        {
            self.jump_tab(number, w, cx);
            return true;
        }
        if !self.workspace.loaded && self.settings.reopen {
            // The host picker is entirely local. Keep its keyboard navigation
            // and the new-chat shortcut available during an SSH outage, but
            // never run general commands against an unrestored workspace.
            #[cfg(target_os = "macos")]
            {
                if self.panel.as_ref().is_some_and(|p| {
                    matches!(
                        p.page,
                        Page::Commands | Page::Slash | Page::Location | Page::Settings
                    )
                }) {
                    return self.palette_key(key, cmd, w, cx);
                }
                if let Some(Show(page @ (Page::Commands | Page::Settings | Page::Location))) =
                    binding
                    && self.available(Show(page), cx)
                {
                    self.show(page, cx);
                    return true;
                }
                if self.host_tabs
                    && !cmd
                    && !m.alt
                    && key == "/"
                    && self.panes[&id].input.read(cx).value().is_empty()
                {
                    self.show(Page::Slash, cx);
                    return true;
                }
            }
            if binding == Some(Close)
                && self.has_peer
                && self.panel.is_none()
                && self.sole_blank(cx)
            {
                self.park_tab(w, cx);
                return true;
            }
            if binding == Some(Paste) {
                self.paste(w, cx);
                return true;
            }
            if key == "enter" && !self.panes[&id].input.read(cx).composing() {
                if m.shift {
                    self.panes[&id]
                        .input
                        .update(cx, |field, cx| field.insert("\n", w, cx));
                } else {
                    self.error = Some("Still connecting · press Enter once connected".into());
                }
                return true;
            }
            return false;
        }
        if let Some(Show(page @ (Page::Commands | Page::Settings | Page::Find))) = binding {
            if is_view && page == Page::Find {
                return true;
            }
            if self.panel.as_ref().is_some_and(|p| p.page == page) {
                self.panel = None;
            } else {
                self.show(page, cx);
            }
            return true;
        }
        if self.panel.is_none() && self.rename.is_none() && self.settings.is_prefix(stroke) {
            self.leader = Some(stroke.clone());
            return true;
        }
        if self.panel.is_none()
            && self.rename.is_none()
            && let Some(action) = binding
            && self.settings.overridden(action)
        {
            if self.available(action, cx)
                && !(action == Send && self.panes[&id].input.read(cx).composing())
            {
                self.run_action(action, w, cx);
            }
            return true;
        }
        // Do not let the text input's own paste binding revive a replaced shortcut.
        if self.panel.is_none()
            && self.rename.is_none()
            && cmd
            && key == "v"
            && self.settings.overridden(Paste)
        {
            return true;
        }
        let editor = self.panes[&id].instruction_input();
        if (m.alt || m.platform)
            && matches!(
                key,
                "left" | "right" | "up" | "down" | "backspace" | "delete"
            )
            && let Some(input) = self
                .panel
                .as_ref()
                .map(|m| &m.input)
                .or(self.rename.as_ref())
                .or(editor)
                .or_else(|| self.panes[&id].is_chat().then_some(&self.panes[&id].input))
        {
            return input.update(cx, |field, cx| field.modified_key(stroke, w, cx));
        }
        if self.panel.is_some() {
            return self.palette_key(key, cmd, w, cx);
        }
        if self.rename.is_some() {
            match key {
                "escape" => self.rename = None,
                "enter" => self.apply_name(cx),
                _ => return false,
            }
            return true;
        }
        if cmd && key == "s" && self.panes[&id].instructions().is_some() {
            self.retry_instruction(id, cx);
            return true;
        }
        if let Some(input) = editor {
            if input.read(cx).composing() {
                return false;
            }
            if cmd && key == "z" {
                input.update(cx, |field, cx| field.undo_edit(m.shift, w, cx));
                return true;
            }
            if key == "enter" {
                input.update(cx, |field, cx| field.insert("\n", w, cx));
                return true;
            }
        }
        let action = if let Some(action) = binding.filter(|a| match a {
            Stop => {
                !terminal
                    && self.panes[&id].state == "running"
                    && (cfg!(target_os = "macos")
                        || self.panes[&id].input.read(cx).selection().0.is_empty())
            }
            Send => !terminal && !self.panes[&id].input.read(cx).composing(),
            Jump(_) => !terminal,
            UndoClose => !self.closed.is_empty(),
            _ => true,
        }) {
            action
        } else if is_view {
            return editor.is_none();
        } else if terminal {
            self.terminal_key(id, stroke);
            return true;
        } else if !cmd
            && !m.alt
            && (stroke.key_char.as_deref() == Some("/") || key == "/")
            && self.panes[&id].input.read(cx).value().is_empty()
        {
            Show(Page::Slash)
        } else if key == "enter" && !self.panes[&id].input.read(cx).composing() {
            self.panes[&id]
                .input
                .update(cx, |field, cx| field.insert("\n", w, cx));
            return true;
        } else {
            return false;
        };
        if !is_view || self.available(action, cx) {
            self.run_action(action, w, cx);
        }
        true
    }
    fn workspace_status(&self, mut tools: Div, cx: &mut Context<Self>) -> Div {
        #[cfg(target_os = "macos")]
        if self.host_tabs && !self.online && !self.target.is_mac() {
            tools = tools.child(
                div()
                    .id("offline-local")
                    .flex_none()
                    .cursor_pointer()
                    .text_color(rgb(Theme::current(cx).accent()))
                    .hover(|d| d.text_color(rgb(FG)))
                    .child("New local chat")
                    .on_click(
                        cx.listener(|v, _, w, cx| v.start_on(target::Target::ThisMac, w, cx)),
                    ),
            );
        }
        if self.target.is_mac()
            && self.online
            && live::rows(&self.quota.data["accounts"]).is_empty()
        {
            tools = tools.child(
                div()
                    .id("mac-account")
                    .flex_none()
                    .cursor_pointer()
                    .text_color(rgb(Theme::current(cx).accent()))
                    .hover(|d| d.text_color(rgb(FG)))
                    .child("Add account")
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.show(Page::AddAccount, cx);
                        v.refocus(w, cx);
                    })),
            );
        }
        if let Some(status) = &self.daemon_status {
            tools = tools.child(status.clone());
        } else if let Some(error) = &self.error {
            tools = tools.child(div().text_color(rgb(0xff9285)).child(error.clone()));
        } else if !self.online {
            tools = tools.child("Connecting…");
        } else if let Some(status) = &cx.global::<workspace::Updates>().status {
            tools = tools.child(status.clone());
        }
        if let Some(status) = self.import_status() {
            tools = tools.child(
                div()
                    .id("open-import")
                    .cursor_pointer()
                    .text_color(rgb(Theme::current(cx).accent()))
                    .child(status)
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.show(Page::Import, cx);
                        v.refocus(w, cx);
                    })),
            );
        }
        if cx.global::<workspace::Updates>().available {
            tools = tools.child(
                div()
                    .id("update-now")
                    .cursor_pointer()
                    .text_color(rgb(Theme::current(cx).accent()))
                    .child("Update available")
                    .on_click(cx.listener(|v, _, _, cx| v.restart(cx))),
            );
        }
        tools
    }
    fn append_tabs(
        &self,
        mut bar: Stateful<Div>,
        offset: usize,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, usize) {
        let accent = Theme::current(cx).accent();
        let current = self.tabs[self.current].project_path();
        let mut visible = self.visible_tabs();
        // Keep the text editor mounted even if a live status change hides its tab.
        if self.rename.is_some()
            && let Err(pos) = visible.binary_search(&self.current)
        {
            visible.insert(pos, self.current);
        }
        let mixed = visible
            .iter()
            .any(|&i| self.tabs[i].project_path() != current);
        let show_tab_colors = self.jev_status && self.shown(extensions::Field::TabDots);
        for (position, &i) in visible.iter().enumerate() {
            let t = &self.tabs[i];
            let active = self.foreground && i == self.current;
            let target = self.target;
            let anchor = t.focus;
            if active && let Some(input) = &self.rename {
                bar = bar.child(
                    div()
                        .flex_none()
                        .w(unit(180.))
                        .px(unit(6.))
                        .text_color(rgb(FG))
                        .child(input.clone()),
                );
                continue;
            }
            let title = self.tab_label(t);
            bar = bar.child(
                div()
                    .id((if target.is_mac() { "mac-tab" } else { "tab" }, i))
                    .flex_none()
                    .h_full()
                    .whitespace_nowrap()
                    .px(unit(8.))
                    .cursor_pointer()
                    .border_b_1()
                    .border_color(rgba(0))
                    .when(active, |d| {
                        d.border_color(rgb(accent)).text_color(rgb(accent))
                    })
                    .when(!active, |d| {
                        d.when(self.moving.is_some(), |d| {
                            d.hover(|d| d.bg(rgb(RULE)).text_color(rgb(accent)))
                        })
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, w, cx| {
                                if this.moving.is_some() {
                                    this.move_to_tab(i, cx);
                                    this.refocus(w, cx);
                                    cx.stop_propagation();
                                }
                            }),
                        )
                    })
                    .flex()
                    .items_center()
                    .gap(unit(if mixed { 5. } else { 10. }))
                    .child(div().child(shortcuts::tab_label(offset + position)).when(
                        show_tab_colors,
                        |d| {
                            let status = self.extensions.styled(self.tab_indicator(t));
                            d.when_some(status.tab_number_color(), |d, color| {
                                d.text_color(rgb(color))
                            })
                        },
                    ))
                    .when(mixed && t.project, |d| {
                        d.child(self.settings.project_tile(&t.cwd, 16.))
                    })
                    .on_drag(
                        drag::TabDrag {
                            target,
                            pane: t.focus,
                            title: title.clone(),
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                        d.bg(rgb(RULE)).text_color(rgb(accent))
                    })
                    .on_drop(cx.listener(move |this, drag: &drag::TabDrag, _, cx| {
                        this.drop_tab(drag, i, cx);
                    }))
                    .child(title)
                    .when(target.is_mac(), |d| {
                        d.child(
                            div()
                                .text_size(unit(11.))
                                .text_color(rgb(DIM))
                                .child(target.label()),
                        )
                    })
                    .on_click(move |_, w, cx| {
                        if let Some(desktop) = w.root::<Desktop>().flatten() {
                            desktop.update(cx, |d, cx| d.click_tab(target, anchor, w, cx));
                        }
                    }),
            )
        }
        (bar, offset + visible.len())
    }
    fn strip_tools(&self, cx: &mut Context<Self>) -> Div {
        let visible = self.visible_tabs();
        let accent = Theme::current(cx).accent();
        let mut tools = div()
            .flex()
            .flex_none()
            .px(unit(9.))
            .gap(unit(14.))
            .text_size(unit(13.))
            .text_color(rgb(DIM))
            .when_some(self.leader.as_ref(), |d, k| {
                d.child(k.display(shortcuts::OS).to_string())
            });
        if let Some(filter) = &self.filter {
            let label = filter.name.as_deref().unwrap_or(&filter.source);
            let outside = !visible.contains(&self.current);
            tools = tools
                .child(
                    div()
                        .id("active-filter")
                        .cursor_pointer()
                        .text_color(rgb(accent))
                        .max_w(unit(215.))
                        .truncate()
                        .child(format!(
                            "{} · {}{}",
                            label,
                            visible.len(),
                            if outside { " · current outside" } else { "" }
                        ))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.show(Page::FilterTabs, cx);
                            v.refocus(w, cx);
                        })),
                )
                .child(
                    div()
                        .id("clear-filter")
                        .cursor_pointer()
                        .child("×")
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.filter = None;
                            v.reveal_tab(v.current);
                            v.refocus(w, cx);
                        })),
                );
        }
        let mut tools = self.workspace_status(tools, cx);
        let unread = self.ping_inbox.unread();
        for page in [
            Page::Projects,
            Page::Sessions,
            Page::Subagents,
            Page::Crons,
            Page::Inbox,
            Page::Commands,
        ] {
            if page == Page::Inbox && self.ping_inbox.items.is_empty() {
                continue;
            }
            let name = if page == Page::Sessions && self.background_search.is_some() {
                if self.session_results["partial"] == true {
                    "Searching…".into()
                } else if self.session_results["error"].is_string() {
                    "Search failed".into()
                } else {
                    "Search ready".into()
                }
            } else if page == Page::Inbox && unread > 0 {
                format!("Inbox · {unread}")
            } else if page == Page::Commands {
                shortcuts::command(Action::Show(page)).hint(&self.settings)
            } else {
                page.title().to_string()
            };
            tools = tools.child(
                div()
                    .id(page.title())
                    .cursor_pointer()
                    .when(
                        (page == Page::Inbox && unread > 0)
                            || self.panel.as_ref().is_some_and(|menu| menu.page == page),
                        |d| d.text_color(rgb(accent)),
                    )
                    .hover(|d| d.text_color(rgb(FG)))
                    .child(name)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.show(page, cx);
                        v.refocus(w, cx);
                    })),
            );
        }
        tools
    }
}

impl Desktop {
    fn strip(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let front = self.focused();
        let height = px(front.read(cx).strip_height());
        let accent = Theme::current(cx).accent();
        let mut bar = div()
            .id("tabs")
            .absolute()
            .left_0()
            .top_0()
            .w_full()
            .h(height)
            .line_height(height)
            .flex()
            .overflow_x_scroll()
            .track_scroll(&front.read(cx).strip)
            .bg(rgb(0x222222))
            .text_size(unit(13.))
            .text_color(rgb(DIM));
        let mut offset = 0;
        for (_, host) in self.hosts() {
            (bar, offset) = host.update(cx, |v, cx| {
                if v.foreground
                    && let Some(index) = v.history_index.reveal.take()
                    && let Some(pos) = v.visible_tabs().iter().position(|i| *i == index)
                {
                    v.strip.scroll_to_item(offset + pos);
                }
                v.append_tabs(bar, offset, cx)
            });
        }
        let tools = front.update(cx, |v, cx| v.strip_tools(cx));
        // The empty space after the last tab is also a drop target.
        bar = bar.child(
            window_grip()
                .h_full()
                .flex_1()
                .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                    d.border_l_2().border_color(rgb(accent))
                })
                .on_drop(cx.listener(|this, drag: &drag::TabDrag, _, cx| {
                    if let Some((_, owner)) = this.hosts().find(|(t, _)| *t == drag.target) {
                        owner.update(cx, |v, cx| {
                            if let Some(&index) = v.visible_tabs().last() {
                                v.drop_tab(drag, index, cx);
                            }
                        });
                    }
                })),
        );
        div()
            .absolute()
            .top_0()
            .flex()
            .w_full()
            .h(height)
            .line_height(height)
            .bg(rgb(0x222222))
            .when(cfg!(target_os = "macos") && !window.is_fullscreen(), |d| {
                d.pl(px(76.))
            })
            .child(bar.relative().flex_1().min_w_0())
            // Keep a grip accessible even when tabs overflow the scroll area.
            .when(cfg!(target_os = "macos"), |d| {
                d.child(window_grip().h_full().flex_none().w(unit(20.)))
            })
            .child(tools)
    }
}
// Only blank titlebar space should hand a press back to AppKit.
fn window_grip() -> Div {
    div().when(cfg!(target_os = "macos"), |d| {
        d.on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
    })
}

struct SidebarMode(bool);
impl Global for SidebarMode {}

fn sidebar_mode(cx: &App) -> bool {
    cx.try_global::<SidebarMode>().is_some_and(|mode| mode.0)
}

struct AnalyticsBackdrop(WeakEntity<Preview>);

impl Render for AnalyticsBackdrop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |view, cx| {
                view.workspace_surface(div().size_full(), window, cx)
            })
            .unwrap()
    }
}

impl Preview {
    fn frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        window.set_rem_size(px(BASE_REM * self.settings.scale()));
        Selection::begin_frame(cx);
        if sidebar_mode(cx) != self.settings.sidebar_mode {
            cx.set_global(SidebarMode(self.settings.sidebar_mode));
            self.sidebar_drag = false;
            self.reveal_tab(self.current);
            #[cfg(target_os = "macos")]
            window.set_traffic_light_position(if self.settings.sidebar_mode {
                point(px(18.), px(18.))
            } else {
                point(px(10.), px(6.))
            });
        }
        self.unread_alerts.active = window.is_window_active() && window.is_visible();
        self.update_reads(window, cx);
        self.follow_stream(window, cx);
        if std::mem::take(&mut self.refocus_needed) {
            self.refocus(window, cx);
        }
        let (font_size, line_height) = self.chat_type(cx);
        if cx.global::<chat::Typeface>().0 != self.settings.font_family {
            cx.set_global(chat::Typeface(self.settings.font_family.clone()));
        }
        let colours = self.preview_colours(cx);
        if Theme::current(cx) != colours {
            cx.set_global(colours);
        }
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(colours.0[0]))
            .text_color(rgb(colours.0[1]))
            .font_family(UI)
            .text_size(unit(font_size))
            .line_height(unit(line_height))
            .capture_any_mouse_down(cx.listener(|this, _, w, cx| {
                this.leader = None;
                Selection::clear(cx);
                w.refresh();
            }))
            .capture_any_mouse_up(|_, _, cx| Selection::finish(cx))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some(drag) = &this.table_drag {
                    if e.pressed_button == Some(MouseButton::Left) {
                        drag.update(e.position.x);
                        cx.notify();
                        return;
                    }
                    this.table_drag = None;
                }
                if this.sidebar_drag && e.pressed_button == Some(MouseButton::Left) {
                    let width = f32::from(e.position.x) / this.settings.scale();
                    this.settings.sidebar = width
                        .clamp(*sidebar::WIDTH.start(), *sidebar::WIDTH.end())
                        .round() as u16;
                    cx.notify();
                    return;
                }
                if this.moving.is_some() {
                    this.move_drag(e, cx);
                    return;
                }
                if let Some(h) = this.drag {
                    if e.pressed_button != Some(MouseButton::Left) {
                        this.drag = None;
                        return;
                    }
                    let p = if h.axis == 0 {
                        e.position.x
                    } else {
                        e.position.y
                    };
                    let ratio =
                        (f32::from(p) - h.area.min[h.axis] + 1.) / (h.area.size()[h.axis] + 1.);
                    this.tabs[this.current].tree.resize(h.index, ratio);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.drag = None;
                    this.table_drag = None;
                    if std::mem::take(&mut this.sidebar_drag)
                        && let Err(e) = this.preferences.save(&this.settings, &this.tx)
                    {
                        this.error = Some(e.to_string().into());
                    }
                    this.finish_drag(cx);
                }),
            )
    }
    fn surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let area = self.area(window);
        let tab = &self.tabs[self.current];
        self.rects.clear();
        self.handles.clear();
        if tab.zoom {
            self.rects.push((tab.focus, area));
        } else {
            tab.tree.arrange(area, &mut self.rects, &mut self.handles);
        }
        let root = div().absolute().inset_0().id(self.target.label());
        let root = if let Some(backdrop) = self.panel.as_ref().and_then(|m| m.backdrop.as_ref()) {
            root.child(
                backdrop
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
        } else {
            root.child(self.workspace_surface(div().size_full(), window, cx))
        };
        root.into_any_element()
    }
    fn overlays(&self, root: Div, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let tab = &self.tabs[self.current];
        let root = root.when(
            tab.zoom
                && matches!(tab.tree, Layout::Split { .. })
                && self.panel.is_none()
                && self.viewer.is_none()
                && self.rename.is_none()
                && !self.confirming,
            |d| {
                d.on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
                    .when(
                        window.is_window_active()
                            && [Modifiers::control(), Modifiers::command_shift()]
                                .contains(&window.modifiers()),
                        |d| d.child(self.pane_map(window)),
                    )
            },
        );
        root.when_some(self.panel.as_ref(), |d, menu| {
            d.child(self.palette(menu, window, cx))
        })
        .when_some(self.viewer.as_ref(), |d, viewer| d.child(viewer.draw(cx)))
        .when_some(self.file_form.as_ref(), |d, form| {
            d.child(self.form_panel(form, window, cx))
        })
    }
}

impl Preview {
    fn workspace_surface(
        &mut self,
        mut root: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let tab = &self.tabs[self.current];
        let bar_scale = self.bar_scale(cx);
        for &(id, r) in &self.rects {
            let pane = self.panes.get_mut(&id).unwrap();
            #[cfg(feature = "plugins")]
            if let Some(views::View::Plugin(plugin)) = &mut pane.view {
                plugin.show(self.target, id, self.online, cx);
            }
            if let Some(term) = pane.term.as_mut() {
                root = root.child(term.render(
                    id,
                    r,
                    (self.foreground && id == tab.focus, bar_scale),
                    &self.tx,
                    window,
                    cx,
                ));
            } else {
                if pane.is_chat() {
                    pane.size_history(px(r.size()[1]));
                }
                root = root.child(self.panes[&id].draw(id, r, window, self, cx));
            }
        }
        for &h in &self.handles {
            let mut hit = h.line;
            hit.min[h.axis] -= 3.;
            hit.max[h.axis] += 3.;
            root = root.child(at(h.line).bg(rgb(0x606060))).child(
                at(hit)
                    .cursor(if h.axis == 0 {
                        CursorStyle::ResizeLeftRight
                    } else {
                        CursorStyle::ResizeUpDown
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.drag = Some(h);
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        self.startup_frame(window, cx);
        let accent = Theme::current(cx).accent();
        root.when_some(self.drop_preview(), |d, r| {
            d.child(
                at(r)
                    .bg(rgba((accent << 8) | 0x24))
                    .border_2()
                    .border_color(rgb(accent))
                    .rounded(unit(7.)),
            )
        })
    }
}

pub fn run() {
    let start = std::time::Instant::now();
    let Some(_lock) = workspace::instance().expect("Open workspace lock") else {
        return;
    };
    let mode = desktop::HostMode::load();
    let _local_lock = if mode.first().is_mac() {
        let Some(lock) = workspace::lock(Target::ThisMac).expect("Open local workspace lock")
        else {
            return;
        };
        Some(lock)
    } else {
        None
    };
    let mut guard = telemetry::init("desktop", workspace::installed_revision());
    let application = gpui_platform::application();
    application.run(move |cx| {
        if guard.is_some() {
            frames::start(cx);
            cx.on_app_quit(move |_| {
                drop(guard.take());
                std::future::ready(())
            })
            .detach();
        }
        #[cfg(target_os = "macos")]
        cx.on_app_quit(|cx| {
            if sidebar_mode(cx) {
                remote::disconnect();
            }
            std::future::ready(())
        })
        .detach();
        #[cfg(target_os = "macos")]
        app_icon::install();
        #[cfg(target_os = "macos")]
        cloud_bash::install(cx);
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(
                include_bytes!("../fonts/JetBrainsMono.ttf").as_slice(),
            )])
            .expect("JetBrains Mono");
        chat::math::load_fonts(cx);
        input::bind(cx);
        cx.set_global(Selection::default());
        cx.set_global(chat::Typeface(SharedString::default()));
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(580.), px(360.))),
            app_owns_titlebar_drag: cfg!(target_os = "macos"),
            titlebar: cfg!(target_os = "macos").then(|| TitlebarOptions {
                appears_transparent: true,
                traffic_light_position: Some(point(px(10.), px(6.))),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opening = cx.open_window(options, move |w, cx| {
            w.set_window_title("Ply");
            cx.new(|cx| Desktop::new(w, cx, start, mode))
        });
        cx.spawn(async move |cx| {
            if let Err(e) = opening.await {
                eprintln!("Ply: {e:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
