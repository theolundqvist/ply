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
    title: &'static str,
    model: &'static str,
    lines: &'static str,
    input: Entity<TextInput>,
    scroll: ScrollHandle,
}
impl Pane {
    fn new(title: &'static str, model: &'static str, lines: &'static str, cx: &mut App) -> Self {
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        Self {
            title,
            model,
            lines,
            input: cx.new(|cx| TextInput::new(SharedString::default(), cx)),
            scroll,
        }
    }
    fn draw(
        &self,
        id: usize,
        r: Rect,
        active: bool,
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
            .child(self.title)
            .child(div().text_color(rgb(DIM)).child(self.model));
        let lines = self.lines.lines().map(|line| {
            let color = match line.as_bytes().first() {
                Some(b'>') => CYAN,
                Some(b'$' | b'|' | b':') => DIM,
                Some(b'+') => 0x83cba0,
                Some(b'-') => 0xe78b82,
                _ => FG,
            };
            if line.is_empty() {
                div().h(px(10.))
            } else {
                div().text_color(rgb(color)).child(line)
            }
        });
        let output = div()
            .id(("output", id))
            .flex_1()
            .min_h_0()
            .px(px(9.))
            .py(px(3.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(lines);
        let input = div()
            .flex()
            .flex_none()
            .px(px(9.))
            .gap(px(9.))
            .h(px(ROW + 2.))
            .child(
                div()
                    .text_color(rgb(ink))
                    .child(if self.model == "bash" { "$" } else { ">" }),
            )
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
    top: bool,
    rects: Vec<(usize, Rect)>,
    handles: Vec<Handle>,
    drag: Option<Handle>,
    strip: ScrollHandle,
}
impl Preview {
    fn new(window: &mut Window, cx: &mut Context<Self>, top: bool) -> Self {
        let panes = BTreeMap::from([
            (
                0,
                Pane::new("RECONNECT", "astra 6.3", include_str!("reconnect.txt"), cx),
            ),
            (
                1,
                Pane::new("SEARCH INDEX", "opus 5.5", include_str!("search.txt"), cx),
            ),
            (
                2,
                Pane::new("~/dev/plywake", "bash", include_str!("terminal.txt"), cx),
            ),
            (
                3,
                Pane::new(
                    "SESSION IMPORT",
                    "neon",
                    "> Check the importer against an archived session.\n\nThe session and both child conversations are searchable.\nThe second import added no duplicate messages.",
                    cx,
                ),
            ),
            (
                4,
                Pane::new(
                    "~/dev/scape",
                    "bash",
                    "$ git status -sb\n## staging...origin/staging",
                    cx,
                ),
            ),
        ]);
        let mut main = Tab::new("plywake", 0);
        main.tree = Layout::pair(
            Layout::Pane(0),
            Layout::pair(Layout::Pane(1), Layout::Pane(2), false, 0.57),
            true,
            0.56,
        );
        let view = Self {
            panes,
            next: 5,
            tabs: vec![main, Tab::new("imports", 3), Tab::new("scape", 4)],
            current: 0,
            leader: false,
            rename: None,
            top,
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
        self.panes
            .insert(id, Pane::new("NEW AGENT", "astra 6.3", "", cx));
        id
    }
    fn select(&mut self, i: usize) {
        self.current = i;
        self.strip.scroll_to_item(i);
        self.drag = None;
    }
    fn area(&self, w: &Window) -> Rect {
        let size = w.viewport_size();
        let top = if self.top { ROW } else { 0. };
        Rect {
            min: [0., top],
            max: [size.width.into(), f32::from(size.height) - ROW + top],
        }
    }
    fn shortcut(&mut self, stroke: &Keystroke, w: &Window, cx: &mut Context<Self>) -> bool {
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
    fn strip(&self, w: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut bar = div()
            .id("tabs")
            .absolute()
            .left_0()
            .top(if self.top {
                px(0.)
            } else {
                w.viewport_size().height - px(ROW)
            })
            .w_full()
            .h(px(ROW))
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
            let label = format!("{}:{}{}", i + 1, t.title, if t.zoom { " [Z]" } else { "" });
            bar = bar.child(
                div()
                    .id(("tab", i))
                    .flex_none()
                    .h_full()
                    .whitespace_nowrap()
                    .px(px(8.))
                    .cursor_pointer()
                    .when(active && self.top, |d| {
                        d.text_color(rgb(CYAN)).border_b_1().border_color(rgb(CYAN))
                    })
                    .when(active && !self.top, |d| d.bg(rgb(CYAN)).text_color(rgb(BG)))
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
        bar.when(self.leader, |b| {
            b.child(div().ml_auto().px(px(8.)).text_color(rgb(CYAN)).child("^B"))
        })
    }
}
impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .font_family("JetBrains Mono")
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
            root = root.child(self.panes[&id].draw(id, r, id == tab.focus, cx));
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
        root.child(self.strip(window, cx))
    }
}
fn main() {
    let top = std::env::args().nth(1).as_deref() == Some("top");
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
            cx.new(|cx| Preview::new(w, cx, top))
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
