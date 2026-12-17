mod alerts;
mod attachments;
mod charts;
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
mod artifact;
mod chat;
mod extensions;
mod filters;
mod frames;
mod history;
mod import;
mod indicator;
mod live;
#[path = "../../shared/telemetry.rs"]
mod telemetry;
use indicator::Indicator;
mod notifications;
mod outbox;
mod preferences;
mod quota;
mod rail;
mod remote;
mod selection;
mod shortcuts;
mod startup;
mod subagents;
use selection::Selection;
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

const BG: u32 = 0x181818;
const FG: u32 = 0xd8d8d8;
const DIM: u32 = 0x9b9b9b;
const RULE: u32 = 0x2a2a2a;
const ACCENT: u32 = 0x6b8fd6;
const ROW: f32 = 21.;
const SIDEBAR: std::ops::RangeInclusive<f32> = 140.0..=480.;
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
                    .child(f.thumbnail())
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

struct Queued {
    preview: SharedString,
    seq: Option<i64>,
    body: Option<SharedString>,
}

struct Pane {
    agent: String,
    agent_cwd: Option<String>,
    title: SharedString,
    model: String,
    effort: String,
    resolved_effort: Option<String>,
    handoff: Option<live::Handoff>,
    state: String,
    indicator: Indicator,
    activity: String,
    next_check: Option<i64>,
    queued: Vec<Queued>,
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
    // Chat panes have no title bar; their top edge is still the swap target.
    fn title_height(&self) -> f32 {
        ROW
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
        let active = tab.focus == id;
        let ink = if !active {
            DIM
        } else if self.is_chat() {
            FG
        } else {
            Theme::current(cx).accent()
        };
        let scale = view.bar_scale(cx);
        let gutter = if r.size()[0] < 480. * view.settings.scale() {
            12.
        } else {
            20.
        };
        let title = div()
            .flex()
            .items_center()
            .gap(unit(12. * scale))
            .h(unit(self.title_height() * scale))
            .flex_none()
            .px(unit(if self.is_chat() { gutter } else { 9. * scale }))
            .text_size(unit(14. * scale))
            .line_height(unit(ROW * scale))
            .when(!self.is_chat(), |d| d.border_b_1().border_color(rgb(RULE)))
            .text_color(rgb(ink))
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, _, _| v.begin_drag(id, e.position)),
            );
        let indicator = view.pane_indicator(self);
        let session = extensions::Session {
            agent: &self.agent,
            index: id,
            indicator,
            row: None,
        };
        let details = view.details(id, r.size()[0] / (view.settings.scale() * scale), cx);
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
        if self.import_source.is_some() {
            return pane.child(view.import_progress(id, cx));
        }
        if let Some(content) = &self.view {
            let title = view
                .with_extensions(
                    title,
                    div()
                        .flex_none()
                        .min_w_0()
                        .max_w(relative(0.52))
                        .truncate()
                        .child(self.title.clone()),
                    session,
                    cx,
                )
                .child(details);
            return pane.child(title).child(content.draw(id, view.online, cx));
        }
        // Chat panes carry their status line inside the composer card.
        let footer = view
            .with_extensions(
                div()
                    .flex()
                    .items_center()
                    .gap(unit(12. * scale))
                    .h(unit((ROW + 4.) * scale))
                    .flex_none()
                    .px(unit(12.))
                    .pb(unit(4.))
                    .text_size(unit(13. * scale))
                    .text_color(rgb(DIM))
                    .whitespace_nowrap()
                    .overflow_hidden(),
                div(),
                session,
                cx,
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .cursor(CursorStyle::OpenHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, _, _| {
                            v.begin_drag(id, e.position)
                        }),
                    ),
            )
            .child(details);
        let inset = view
            .settings
            .chat_inset(tab.zoom, r.size()[0])
            .max(gutter * view.settings.scale());
        let column = r.size()[0] - 2. * inset;
        let family = &view.settings.font_family;
        let output = div()
            .id(("output", id))
            .when(!family.is_empty(), |d| d.font_family(family.clone()))
            .flex_1()
            .min_h_0()
            .py(unit(6.))
            .overflow_hidden()
            .on_scroll(cx.listener(move |v, event: &ScrollEvent, w, cx| {
                v.scroll_chat(id, event, w, cx);
            }));
        self.prefill(id, window, cx);
        let output = self.transcript(output, id, view.extensions.styled(indicator), px(inset), cx);
        let input = div()
            .flex()
            .flex_col()
            .flex_none()
            .mx(px(inset))
            .mt(unit(4.))
            .mb(unit(12.))
            .rounded(unit(14.))
            .bg(rgb(rail::HOVER))
            .border_1()
            .border_color(rgb(if active { 0x3d3d3d } else { RULE }))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .when(!family.is_empty(), |d| d.font_family(family.clone()))
                    .text_size(unit(16.))
                    .line_height(unit(22.))
                    .w_full()
                    .child(self.input.clone()),
            )
            .child(footer);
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
            .child(input)
    }
}

impl Queued {
    fn draw(&self, id: usize, i: usize, cx: &mut Context<Preview>) -> Div {
        let (label, preview) = self
            .preview
            .split_once(" · ")
            .unwrap_or(("", &self.preview));
        let text = self
            .body
            .clone()
            .unwrap_or_else(|| SharedString::from(preview.to_owned()));
        let key = [id, usize::MAX, 1, self.seq.map_or(i, |n| n as usize), 0];
        let mut run = TextRun {
            len: text.len(),
            font: font(UI),
            color: rgb(FG).into(),
            ..Default::default()
        };
        Theme::current(cx).paint(std::slice::from_mut(&mut run));
        let body = selection::styled(key, text.clone(), vec![run], cx);
        div()
            .w_full()
            .flex()
            .justify_end()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(unit(5.))
                    .max_w(relative(0.85))
                    .rounded(unit(8.))
                    .bg(rgb(0x343434))
                    .px(unit(10.))
                    .py(unit(3.))
                    .mb(unit(3.))
                    .when(!label.is_empty(), |d| {
                        d.child(div().flex_none().child(format!("{label} ·")))
                    })
                    .child(selection::selectable(
                        key,
                        text,
                        body.layout().clone(),
                        body,
                    )),
            )
            .text_size(unit(14.))
            .line_height(unit(21.))
            .text_color(rgb(FG))
            .opacity(0.65)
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
    panes: BTreeMap<usize, Pane>,
    workspace: workspace::Sync,
    closed: Vec<workspace::Closed>,
    update_status: Option<SharedString>,
    daemon_status: Option<SharedString>,
    running_revision: Option<String>,
    update_available: bool,
    session_results: Value,
    recent_sessions: Value,
    background_search: Option<palette::Palette>,
    command_history: Vec<String>,
    extensions: extensions::Extensions,
    indicators: Value,
    unread_alerts: alerts::Alerts,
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
    sidebar: ScrollHandle,
    history_at: Option<std::time::Instant>,
    scoped_directory: bool,
    tx: std::sync::mpsc::Sender<remote::Request>,
    online: bool,
    preferred_context: u16,
    hard_context: u16,
    jev_status: bool,
    report_activity: bool,
    alerts: notifications::Alerts,
    authorization: notifications::Authorization,
    polling: Option<live::Poll>,
    initial: bool,
    startup: Option<startup::Startup>,
    confirming: bool,
    refocus_needed: bool,
    panel: Option<palette::Palette>,
    #[cfg(feature = "plugins")]
    plugin_catalog: palette::PluginCatalog,
    viewer: Option<viewer::Viewer>,
    table_drag: Option<chat::TableDrag>,
    sidebar_drag: bool,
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
    fn new(window: &mut Window, cx: &mut Context<Self>, start: std::time::Instant) -> Self {
        let startup = Some(startup::Startup::new(start, cx));
        let (tx, rx) = remote::start();
        Self::listen(rx, window, cx);
        Self::track_quit(window, cx);
        let running_revision = workspace::installed_revision();
        if running_revision.is_some() {
            Self::watch_updates(cx);
        }
        let settings = Preferences::default();
        let primary = Pane::new(&settings, cx);
        cx.observe_window_activation(window, |this, window, _| {
            this.unread_alerts.active = window.is_window_active();
        })
        .detach();
        let mut view = Self {
            tx,
            online: false,
            preferred_context: 300,
            hard_context: 600,
            jev_status: false,
            report_activity: false,
            alerts: Default::default(),
            authorization: Default::default(),
            polling: None,
            initial: true,
            startup,
            workspace: Default::default(),
            closed: Vec::new(),
            update_status: None,
            daemon_status: None,
            running_revision,
            update_available: false,
            session_results: Value::Null,
            recent_sessions: Value::Null,
            background_search: None,
            command_history: Vec::new(),
            extensions: extensions::Extensions::default(),
            indicators: Value::Null,
            unread_alerts: Default::default(),
            children: Default::default(),
            visible_sessions: Vec::new(),
            confirming: false,
            refocus_needed: false,
            panel: None,
            #[cfg(feature = "plugins")]
            plugin_catalog: Default::default(),
            viewer: None,
            table_drag: None,
            sidebar_drag: false,
            error: None,
            models: Default::default(),
            quota: Default::default(),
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
            sidebar: ScrollHandle::new(),
            history_at: None,
            scoped_directory: false,
        };
        let weak = cx.weak_entity();
        let handle = window.window_handle();
        notifications::listen(handle, cx);
        cx.observe_window_activation(window, |v, w, cx| {
            if w.is_window_active() && v.panel.as_ref().is_some_and(|m| m.page == Page::Settings) {
                v.authorization.check(false, cx);
            }
        })
        .detach();
        cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != handle {
                return;
            }
            if let Some(view) = weak.upgrade() {
                view.update(cx, |this, cx| {
                    if this.shortcut(&event.keystroke, window, cx) {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.refocus(window, cx);
                    }
                });
            }
        })
        .detach();
        view.unread_alerts.active = window.is_window_active();
        view.unread_alerts.started = rail::now();
        view.refocus(window, cx);
        view
    }
    fn focus_pane(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_name(cx);
        self.panel = None;
        self.tabs[self.current].focus = id;
        self.refocus(window, cx);
    }
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = &self.panes[&self.tabs[self.current].focus];
        let input = self
            .panel
            .as_ref()
            .map(|m| &m.input)
            .or(self.rename.as_ref())
            .or_else(|| pane.instruction_input())
            .unwrap_or(&pane.input);
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }
    fn solo_agent(&self, t: &Tab) -> Option<usize> {
        match t.tree {
            Layout::Pane(id) => self.panes.get(&id).filter(|p| !p.agent.is_empty()).map(|_| id),
            _ => None,
        }
    }
    fn tab_name(&self, t: &Tab) -> SharedString {
        match self.solo_agent(t) {
            Some(id) if !self.panes[&id].title.is_empty() => self.panes[&id].title.clone(),
            _ => t.title.clone(),
        }
    }
    fn rename(&mut self, cx: &mut Context<Self>) {
        let title = self.tab_name(&self.tabs[self.current]);
        self.rename = Some(cx.new(|cx| TextInput::new(title, cx)));
    }
    fn apply_name(&mut self, cx: &App) {
        if let Some(edit) = self.rename.take() {
            let name = edit.read(cx).value().trim().to_owned();
            if name.is_empty() {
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
        self.panes.insert(id, Pane::new(&self.settings, cx));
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
    fn sidebar_width(&self) -> f32 {
        f32::from(self.settings.sidebar) * self.settings.scale()
    }
    fn area(&self, w: &Window) -> Rect {
        let size = w.viewport_size();
        Rect {
            min: [self.sidebar_width(), 0.],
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
        if !self.workspace.loaded && self.settings.reopen {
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
        let action = if let Some(number) = shortcuts::tab_number(stroke) {
            let entries = self.sidebar_entries();
            if let Some(entry) = if number == 0 {
                entries.last()
            } else {
                entries.get(number - 1)
            } {
                self.open_entry(entry, w, cx);
            }
            return true;
        } else if let Some(action) = binding.filter(|a| match a {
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
    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let accent = Theme::current(cx).accent();
        let row = unit(ROW + 9.);
        let mut list = div()
            .id("tabs")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(unit(6.))
            .overflow_y_scroll()
            .track_scroll(&self.sidebar);
        let current = self.tabs[self.current].project_path();
        let visible = self.visible_tabs();
        let mut entries = self.sidebar_entries();
        // Keep the text editor mounted even if a live status change hides its tab.
        if self.rename.is_some() && !visible.contains(&self.current) {
            entries.insert(0, rail::Entry::Tab(self.current));
        }
        let mixed = visible
            .iter()
            .any(|&i| self.tabs[i].project_path() != current);
        let now = rail::now();
        for (n, item) in self.sidebar_rows(entries).into_iter().enumerate() {
            let entry = match item {
                rail::Row::Day(label) => {
                    list = list.child(
                        div()
                            .flex_none()
                            .px(unit(10.))
                            .pt(unit(12.))
                            .pb(unit(4.))
                            .text_size(unit(12.))
                            .text_color(rgb(rail::FAINT))
                            .child(label),
                    );
                    continue;
                }
                rail::Row::Entry(entry) => entry,
            };
            let (tab, title, indicator, updated, id) = match &entry {
                rail::Entry::Tab(i) => {
                    let t = &self.tabs[*i];
                    let title = if t.zoom {
                        format!("{} · zoom", self.tab_name(t)).into()
                    } else {
                        self.tab_name(t)
                    };
                    let id = ElementId::from(("tab", *i));
                    (Some(t), title, self.tab_indicator(t), self.tab_updated(t), id)
                }
                rail::Entry::Session(agent) => {
                    let Some(r) = self.session_row(agent) else {
                        continue;
                    };
                    let title = SharedString::from(live::s(&r["title"]).to_owned());
                    let updated = r["updated"].as_i64().unwrap_or(0);
                    let id = ElementId::Name(format!("session-{agent}").into());
                    (None, title, self.session_indicator(r), updated, id)
                }
            };
            let index = match entry {
                rail::Entry::Tab(i) => Some(i),
                rail::Entry::Session(_) => None,
            };
            let active = index == Some(self.current);
            if active && let Some(input) = &self.rename {
                list = list.child(
                    div()
                        .flex_none()
                        .h(row)
                        .flex()
                        .items_center()
                        .px(unit(10.))
                        .text_color(rgb(FG))
                        .child(input.clone()),
                );
                continue;
            }
            let item = div()
                .id(id)
                .flex_none()
                .h(row)
                .flex()
                .items_center()
                .gap(unit(10.))
                .px(unit(10.))
                .rounded(unit(8.))
                .cursor_pointer()
                .when(active || indicator.unread, |d| d.text_color(rgb(FG)))
                .when(active, |d| d.bg(rgb(rail::SELECTED)))
                .when(!active, |d| d.hover(|d| d.bg(rgb(rail::HOVER)).text_color(rgb(FG))))
                .child(rail::marker(indicator, ("ring", n)))
                .when_some(tab.filter(|t| mixed && t.project), |d, t| {
                    d.child(self.settings.project_tile(&t.cwd, 16.))
                })
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_size(unit(12.))
                        .text_color(rgb(rail::FAINT))
                        .child(rail::age(updated, now)),
                );
            let item = match (index, tab) {
                (Some(i), Some(t)) => item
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
                    .on_drag(
                        drag::TabDrag {
                            pane: t.focus,
                            title,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                        d.bg(rgb(RULE)).text_color(rgb(accent))
                    })
                    .on_drop(cx.listener(move |this, drag: &drag::TabDrag, _, cx| {
                        this.drop_tab(drag, i, cx);
                    })),
                _ => item,
            };
            list = list.child(item.on_click(cx.listener(
                move |this, e: &ClickEvent, w, cx| {
                    this.apply_name(cx);
                    this.open_entry(&entry, w, cx);
                    if e.click_count() >= 2 {
                        this.rename(cx);
                    }
                    this.refocus(w, cx);
                },
            )));
        }
        // Only blank titlebar space should hand a press back to AppKit.
        let window_grip = || {
            div().when(cfg!(target_os = "macos"), |d| {
                d.on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.titlebar_double_click();
                    } else {
                        window.start_window_move();
                    }
                })
            })
        };
        // The empty space after the last tab is also a drop target.
        list = list.child(
            div()
                .flex_1()
                .min_h(row)
                .drag_over::<drag::TabDrag>(move |d, _, _, _| {
                    d.border_t_2().border_color(rgb(accent))
                })
                .on_drop(cx.listener(|this, drag: &drag::TabDrag, _, cx| {
                    if let Some(&target) = this.visible_tabs().last() {
                        this.drop_tab(drag, target, cx);
                    }
                })),
        );
        let mut tools = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(unit(14.))
            .py(unit(8.))
            .gap(unit(4.))
            .text_size(unit(12.))
            .text_color(rgb(DIM))
            .when_some(self.leader.as_ref(), |d, k| {
                d.child(k.display(shortcuts::OS).to_string())
            });
        if let Some(filter) = &self.filter {
            let label = filter.name.as_deref().unwrap_or(&filter.source);
            let outside = !visible.contains(&self.current);
            tools = tools.child(
                div()
                    .flex()
                    .gap(unit(8.))
                    .child(
                        div()
                            .id("active-filter")
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .text_color(rgb(accent))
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
                    ),
            );
        }
        if let Some(status) = &self.daemon_status {
            tools = tools.child(status.clone());
        } else if let Some(error) = &self.error {
            tools = tools.child(div().text_color(rgb(0xff9285)).child(error.clone()));
        } else if !self.online {
            tools = tools.child("Connecting…");
        } else if let Some(status) = &self.update_status {
            tools = tools.child(status.clone());
        }
        if let Some(status) = self.import_status() {
            tools = tools.child(
                div()
                    .id("open-import")
                    .cursor_pointer()
                    .text_color(rgb(ACCENT))
                    .child(status)
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.show(Page::Import, cx);
                        v.refocus(w, cx);
                    })),
            );
        }
        if self.update_available {
            tools = tools.child(
                div()
                    .id("update-now")
                    .cursor_pointer()
                    .text_color(rgb(ACCENT))
                    .child("Update available")
                    .on_click(cx.listener(|v, _, _, cx| v.restart(cx))),
            );
        }
        let top = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            50.
        } else {
            10.
        };
        div()
            .absolute()
            .left_0()
            .top_0()
            .h_full()
            .w(px(self.sidebar_width()))
            .flex()
            .flex_col()
            .bg(rgb(rail::SURFACE))
            .border_r_1()
            .border_color(rgb(RULE))
            .text_size(unit(13.))
            .text_color(rgb(DIM))
            .child(window_grip().flex_none().h(px(top)))
            .child(list)
            .child(tools)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right(px(-3.))
                    .w(px(6.))
                    .h_full()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_drag = true;
                            cx.stop_propagation();
                        }),
                    ),
            )
    }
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

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(BASE_REM * self.settings.scale()));
        cx.global::<Selection>().begin_frame();
        self.follow_stream(window, cx);
        if std::mem::take(&mut self.refocus_needed) {
            self.refocus(window, cx);
        }
        let area = self.area(window);
        let tab = &self.tabs[self.current];
        self.rects.clear();
        self.handles.clear();
        if tab.zoom {
            self.rects.push((tab.focus, area));
        } else {
            tab.tree.arrange(area, &mut self.rects, &mut self.handles);
        }
        let (font_size, line_height) = self.chat_type(cx);
        if cx.global::<chat::Typeface>().0 != self.settings.font_family {
            cx.set_global(chat::Typeface(self.settings.font_family.clone()));
        }
        let colours = self.preview_colours(cx);
        if Theme::current(cx) != colours {
            cx.set_global(colours);
        }
        let root = div()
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
                    this.settings.sidebar =
                        width.clamp(*SIDEBAR.start(), *SIDEBAR.end()).round() as u16;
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
            );
        let root = if let Some(backdrop) = self.panel.as_ref().and_then(|m| m.backdrop.as_ref()) {
            root.child(
                backdrop
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
        } else {
            self.workspace_surface(root, window, cx)
        };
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
    }
}

impl Preview {
    fn workspace_surface(
        &mut self,
        mut root: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.unread_alerts.active = window.is_window_active();
        let watching = self.watching(self.unread_alerts.active).is_some();
        let mut read = false;
        let tab = &self.tabs[self.current];
        let bar_scale = self.bar_scale(cx);
        for &(id, r) in &self.rects {
            let pane = self.panes.get_mut(&id).unwrap();
            #[cfg(feature = "plugins")]
            if let Some(views::View::Plugin(plugin)) = &mut pane.view {
                plugin.show(id, self.online, cx);
            }
            if tab.focus == id
                && watching
                && pane.history.loading.is_none()
                && pane.smooth.is_none()
            {
                // Use rendered content, not the server head: it can be ahead of
                // this pane when replaying a backlog or fetching older pages.
                read |= self
                    .workspace
                    .reads
                    .mark(&pane.agent, pane.history.result_seq);
            }
            if let Some(term) = pane.term.as_mut() {
                root = root.child(term.render(
                    id,
                    r,
                    (id == tab.focus, bar_scale),
                    &self.tx,
                    window,
                    cx,
                ));
            } else {
                root = root.child(self.panes[&id].draw(id, r, window, self, cx));
            }
        }
        if read {
            self.sync_alerts(cx);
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
        root.child(self.sidebar(window, cx))
            .when_some(self.drop_preview(), |d, r| {
                d.child(
                    at(r)
                        .bg(rgba(ACCENT << 8 | 0x24))
                        .border_2()
                        .border_color(rgb(ACCENT))
                        .rounded(unit(7.)),
                )
            })
    }
}

// Older installed updaters package only the executable, without an icon resource.
#[cfg(target_os = "macos")]
fn install_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let artwork = NSData::with_bytes(include_bytes!("../Ply.icns"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &artwork) {
        // SAFETY: AppKit requires a non-null icon and a main-thread call.
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&icon)) };
    }
}

pub fn run() {
    let start = std::time::Instant::now();
    let Some(_lock) = workspace::instance().expect("Open workspace lock") else {
        return;
    };
    let mut guard = telemetry::init("desktop", workspace::installed_revision());
    gpui_platform::application().run(move |cx| {
        if guard.is_some() {
            frames::start(cx);
            cx.on_app_quit(move |_| {
                drop(guard.take());
                std::future::ready(())
            })
            .detach();
        }
        cx.on_app_quit(|_| {
            remote::disconnect();
            std::future::ready(())
        })
        .detach();
        #[cfg(target_os = "macos")]
        install_dock_icon();
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(
                include_bytes!("../fonts/JetBrainsMono.ttf").as_slice(),
            )])
            .expect("JetBrains Mono");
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
                traffic_light_position: Some(point(px(18.), px(18.))),
                ..Default::default()
            }),
            ..Default::default()
        };
        let opening = cx.open_window(options, move |w, cx| {
            w.set_window_title("Ply");
            cx.new(|cx| Preview::new(w, cx, start))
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
