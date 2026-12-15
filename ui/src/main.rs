mod chat;
mod live;
mod remote;
use chat::{Block, UI};
use serde_json::{Value, json};
mod input;
mod layout;
use gpui::{prelude::*, *};
use input::TextInput;
use layout::{Handle, Layout, Rect, neighbor};
use std::{borrow::Cow, collections::BTreeMap};

const BG: u32 = 0x101215;
const FG: u32 = 0xd9dde1;
const DIM: u32 = 0x8e99a7;
const RULE: u32 = 0x394047;
const CYAN: u32 = 0x75cfdc;
const ROW: f32 = 21.;

struct Pane {
    agent: String,
    title: SharedString,
    model: String,
    effort: String,
    state: String,
    cursor: i64,
    blocks: Vec<Block>,
    stream: String,
    pending: Option<String>,
    page: Option<usize>,
    input: Entity<TextInput>,
    scroll: ScrollHandle,
}
impl Pane {
    fn draw(
        &self,
        id: usize,
        r: Rect,
        active: bool,
        details: Div,
        cx: &mut Context<Preview>,
    ) -> impl IntoElement + use<> {
        let ink = if active { CYAN } else { DIM };
        let title = div()
            .flex()
            .gap(px(12.))
            .h(px(ROW))
            .flex_none()
            .px(px(9.))
            .text_size(px(13.))
            .border_b_1()
            .border_color(rgb(RULE))
            .text_color(rgb(ink))
            .whitespace_nowrap()
            .overflow_hidden()
            .child(self.title.clone())
            .child(details);
        let lines = self.blocks.iter().enumerate().map(|(i, block)| {
            block
                .draw(i)
                .when(self.page == Some(i), |d| d.bg(rgb(0x18232c)))
        });
        let output = div()
            .id(("output", id))
            .flex_1()
            .min_h_0()
            .px(px(14.))
            .py(px(6.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(move |v, _, _, _| v.panes.get_mut(&id).unwrap().page = None))
            .children(lines)
            .when(!self.stream.is_empty(), |d| {
                d.child(Block::new("assistant", &self.stream).draw(self.blocks.len()))
            })
            .when(self.pending.is_some(), |d| {
                d.child(div().text_color(rgb(DIM)).child("Sending…"))
            });
        let input = div()
            .flex()
            .flex_none()
            .px(px(9.))
            .gap(px(9.))
            .mx(px(10.))
            .mb(px(8.))
            .py(px(6.))
            .rounded(px(7.))
            .bg(rgb(0x1d2127))
            .border_1()
            .border_color(rgb(if active { 0x406474 } else { RULE }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(self.input.clone()),
            );
        at(r)
            .id(("pane", id))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, w, cx| {
                    this.apply_name(cx);
                    this.panel = None;
                    this.tabs[this.current].focus = id;
                    this.refocus(w, cx);
                }),
            )
            .child(title)
            .child(output)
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
struct Tab {
    title: SharedString,
    tree: Layout,
    focus: usize,
    zoom: bool,
}
impl Tab {
    fn new(title: &'static str, focus: usize) -> Self {
        Self {
            title: title.into(),
            tree: Layout::Pane(focus),
            focus,
            zoom: false,
        }
    }
}
struct Preview {
    panes: BTreeMap<usize, Pane>,
    next: usize,
    tabs: Vec<Tab>,
    current: usize,
    leader: bool,
    rename: Option<Entity<TextInput>>,
    rects: Vec<(usize, Rect)>,
    handles: Vec<Handle>,
    drag: Option<Handle>,
    strip: ScrollHandle,
    tx: std::sync::mpsc::Sender<remote::Request>,
    online: bool,
    polling: bool,
    initial: bool,
    refocus_needed: bool,
    panel: Option<&'static str>,
    error: Option<SharedString>,
    models: Value,
    sessions: Value,
    crons: Value,
    usage: Value,
}
impl Preview {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = remote::start();
        Self::listen(rx, cx);
        let view = Self {
            tx,
            online: false,
            polling: false,
            initial: true,
            refocus_needed: false,
            panel: None,
            error: None,
            models: Value::Null,
            sessions: Value::Null,
            crons: Value::Null,
            usage: Value::Null,
            panes: BTreeMap::from([(0, Pane::new(cx))]),
            next: 1,
            tabs: vec![Tab::new("Workspace", 0)],
            current: 0,
            leader: false,
            rename: None,
            rects: vec![],
            handles: vec![],
            drag: None,
            strip: ScrollHandle::new(),
        };
        let weak = cx.weak_entity();
        let handle = window.window_handle();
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
        view.refocus(window, cx);
        view
    }
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self
            .rename
            .as_ref()
            .unwrap_or(&self.panes[&self.tabs[self.current].focus].input);
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }
    fn rename(&mut self, cx: &mut Context<Self>) {
        let title = self.tabs[self.current].title.clone();
        self.rename = Some(cx.new(|cx| TextInput::new(title, cx)));
    }
    fn apply_name(&mut self, cx: &App) {
        if let Some(edit) = self.rename.take() {
            let name = edit.read(cx).value().trim();
            if !name.is_empty() {
                self.tabs[self.current].title = name.to_owned().into();
            }
        }
    }
    fn new_pane(&mut self, cx: &mut App) -> usize {
        let id = self.next;
        self.next += 1;
        self.panes.insert(id, Pane::new(cx));
        id
    }
    fn select(&mut self, i: usize) {
        self.current = i;
        self.strip.scroll_to_item(i);
        self.drag = None;
    }
    fn area(&self, w: &Window) -> Rect {
        let size = w.viewport_size();
        Rect {
            min: [0., ROW + 5.],
            max: [size.width.into(), size.height.into()],
        }
    }
    fn shortcut(&mut self, stroke: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = stroke.key.as_str();
        let m = stroke.modifiers;
        let cmd = m.platform || (!cfg!(target_os = "macos") && m.control);
        if self.rename.is_some() {
            match key {
                "escape" => self.rename = None,
                "enter" => self.apply_name(cx),
                _ => return false,
            }
            return true;
        }
        let leader = std::mem::take(&mut self.leader);
        if self.panel.take().is_some() {
            cx.notify();
            if key == "escape" {
                return true;
            }
        }
        let focused = self.tabs[self.current].focus;
        if !leader && m.control && matches!(key, "u" | "d") {
            self.panes.get_mut(&focused).unwrap().jump(key == "d");
            return true;
        }
        if !leader && key == "enter" && !self.panes[&focused].input.read(cx).composing() {
            self.submit(cx);
            return true;
        }
        if cmd && key == "q" {
            cx.quit();
            return true;
        }
        if !leader && m.control && !m.shift && key == "b" {
            self.leader = true;
            return true;
        }
        if cmd
            && !m.shift
            && let [digit @ b'1'..=b'9'] = key.as_bytes()
        {
            let n = (digit - b'1') as usize;
            if n < self.tabs.len() {
                self.select(n);
            }
            return true;
        }
        if m.control && m.shift && matches!(key, "h" | "l") {
            let len = self.tabs.len();
            self.select((self.current + if key == "h" { len - 1 } else { 1 }) % len);
            return true;
        }
        if (cmd && key == "t") || (leader && key == "c") {
            let id = self.new_pane(cx);
            self.tabs.push(Tab::new("new", id));
            self.select(self.tabs.len() - 1);
            return true;
        }
        if leader && key == "," {
            self.rename(cx);
            return true;
        }
        if cmd && key == "n" {
            let id = self.new_pane(cx);
            let tab = &mut self.tabs[self.current];
            tab.tree.split(tab.focus, id, !m.shift);
            tab.zoom = false;
            tab.focus = id;
            return true;
        }
        if !(leader || m.control || m.platform) {
            return false;
        }
        let area = self.area(w);
        let tab = &mut self.tabs[self.current];
        if leader && key == "z" {
            tab.zoom = !tab.zoom;
            return true;
        }
        self.rects.clear();
        self.handles.clear();
        tab.tree.arrange(area, &mut self.rects, &mut self.handles);
        let pos = self.rects.iter().position(|p| p.0 == tab.focus).unwrap();
        let count = self.rects.len();
        if leader {
            match key {
                "space" | " " => tab.tree = Layout::columns(&self.rects),
                "{" | "[" | "k" | "}" | "]" | "j" => {
                    let prev = matches!(key, "{" | "[" | "k");
                    let other = self.rects[(pos + if prev { count - 1 } else { 1 }) % count].0;
                    tab.tree.swap(tab.focus, other);
                }
                _ => {}
            }
            return true;
        }
        if cmd && key == "w" {
            if count > 1 {
                self.panes.remove(&tab.focus);
                tab.tree.close(tab.focus);
                tab.focus = self.rects[if pos == 0 { 1 } else { pos - 1 }].0;
                tab.zoom = false;
            } else if self.tabs.len() > 1 {
                let closed = self.tabs.remove(self.current);
                self.panes.remove(&closed.focus);
                self.select(self.current.min(self.tabs.len() - 1));
            }
            return true;
        }
        if matches!(key, "h" | "j" | "k" | "l") && (m.control || m.platform && m.shift) {
            if let Some(other) = neighbor(&self.rects, tab.focus, key) {
                if m.platform && m.shift {
                    tab.tree.swap(tab.focus, other)
                } else {
                    tab.focus = other;
                }
            }
            return true;
        }
        false
    }
    fn strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut bar = div()
            .id("tabs")
            .absolute()
            .left_0()
            .top_0()
            .w_full()
            .h(px(ROW + 5.))
            .line_height(px(ROW + 5.))
            .flex()
            .overflow_x_scroll()
            .track_scroll(&self.strip)
            .bg(rgb(0x1d2126))
            .text_size(px(13.))
            .text_color(rgb(DIM));
        for (i, t) in self.tabs.iter().enumerate() {
            let active = i == self.current;
            if active && let Some(input) = &self.rename {
                bar = bar.child(
                    div()
                        .flex_none()
                        .w(px(180.))
                        .px(px(6.))
                        .text_color(rgb(FG))
                        .child(input.clone()),
                );
                continue;
            }
            let label = format!(
                "{}   {}{}",
                i + 1,
                t.title,
                if t.zoom { " · zoom" } else { "" }
            );
            bar = bar.child(
                div()
                    .id(("tab", i))
                    .flex_none()
                    .h_full()
                    .whitespace_nowrap()
                    .px(px(8.))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.text_color(rgb(CYAN)).border_b_1().border_color(rgb(CYAN))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.apply_name(cx);
                        if this.current == i {
                            this.rename(cx)
                        } else {
                            this.select(i)
                        }
                        this.refocus(w, cx);
                    })),
            )
        }
        let mut tools = div()
            .flex()
            .flex_none()
            .px(px(9.))
            .gap(px(14.))
            .text_size(px(13.))
            .text_color(rgb(DIM))
            .when(self.leader, |d| d.child("^B"));
        if let Some(error) = &self.error {
            tools = tools.child(div().text_color(rgb(0xff9285)).child(error.clone()));
        } else if !self.online {
            tools = tools.child("Connecting…");
        }
        for name in ["Sessions", "Subagents", "Crons"] {
            tools = tools.child(
                div()
                    .id(name)
                    .cursor_pointer()
                    .when(self.panel == Some(name), |d| d.text_color(rgb(CYAN)))
                    .hover(|d| d.text_color(rgb(FG)))
                    .child(name)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.toggle(name);
                        cx.notify();
                    })),
            );
        }
        div()
            .absolute()
            .top_0()
            .flex()
            .w_full()
            .h(px(ROW + 5.))
            .line_height(px(ROW + 5.))
            .bg(rgb(0x1d2126))
            .child(bar.relative().flex_1().min_w_0())
            .child(tools)
    }
}
impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let mut root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BG))
            .text_color(rgb(FG))
            .font_family(UI)
            .text_size(px(14.))
            .line_height(px(ROW))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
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
                    let ratio = (f32::from(p) - h.area.min[h.axis]) / h.area.size()[h.axis];
                    this.tabs[this.current].tree.resize(h.index, ratio);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag = None),
            );
        for &(id, r) in &self.rects {
            root =
                root.child(self.panes[&id].draw(id, r, id == tab.focus, self.details(id, cx), cx));
        }
        for &h in &self.handles {
            let mut hit = h.line;
            hit.min[h.axis] -= 3.;
            hit.max[h.axis] += 3.;
            root = root.child(at(h.line).bg(rgb(RULE))).child(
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
        root.child(self.strip(cx))
            .when_some(self.panel, |d, which| d.child(self.menu(which, cx)))
    }
}
fn main() {
    gpui_platform::application().run(move |cx| {
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(
                include_bytes!("../fonts/JetBrainsMono.ttf").as_slice(),
            )])
            .expect("JetBrains Mono");
        input::bind(cx);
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
            titlebar: None,
            ..Default::default()
        };
        let opening = cx.open_window(options, move |w, cx| {
            w.set_window_title("Plywake");
            cx.new(|cx| Preview::new(w, cx))
        });
        cx.spawn(async move |cx| match opening.await {
            Ok(_) => cx.update(|cx| cx.activate(true)),
            Err(e) => {
                eprintln!("Plywake: {e:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
