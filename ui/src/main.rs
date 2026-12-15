mod layout;
use eframe::egui::{self, *};
use layout::{Layout, neighbor};
use std::collections::BTreeMap;

const BG: Color32 = Color32::from_rgb(16, 18, 21);
const FG: Color32 = Color32::from_rgb(217, 221, 225);
const DIM: Color32 = Color32::from_rgb(142, 153, 167);
const RULE: Color32 = Color32::from_rgb(57, 64, 71);
const GREEN: Color32 = Color32::from_rgb(131, 203, 160);
const RED: Color32 = Color32::from_rgb(231, 139, 130);
const CYAN: Color32 = Color32::from_rgb(117, 207, 220);
const SIZE: f32 = 14.;
const ROW: f32 = 21.;

struct Pane {
    title: &'static str,
    model: &'static str,
    lines: &'static str,
    draft: String,
}
impl Pane {
    fn new(title: &'static str, model: &'static str, lines: &'static str) -> Self {
        Self {
            title,
            model,
            lines,
            draft: String::new(),
        }
    }
    fn draw(&mut self, ui: &mut Ui, r: Rect, index: usize, active: bool, editing: bool) {
        let mut child = ui.new_child(UiBuilder::new().id_salt(index).max_rect(r));
        child.set_clip_rect(r);
        let ui = &mut child;
        let ink = if active { CYAN } else { DIM };
        let pad = 9.;
        let title = ui.painter().text(
            r.min + vec2(pad, ROW * 0.5),
            Align2::LEFT_CENTER,
            self.title,
            FontId::monospace(13.),
            ink,
        );
        if r.width() > title.width() + 104. {
            ui.painter().text(
                pos2(title.right() + 12., title.center().y),
                Align2::LEFT_CENTER,
                self.model,
                FontId::monospace(12.),
                DIM,
            );
        }
        ui.painter()
            .hline(r.x_range(), r.top() + ROW, Stroke::new(1_f32, RULE));
        if r.width() < 48. || r.height() < ROW * 2. + 10. {
            return;
        }
        let input = Rect::from_min_size(
            pos2(r.left() + pad, r.bottom() - ROW - 2.),
            vec2(r.width() - 2. * pad, ROW),
        );
        let output = Rect::from_min_max(
            pos2(r.left() + pad, r.top() + ROW + 4.),
            pos2(r.right() - pad, input.top() - 4.),
        );
        let mut body = ui.new_child(UiBuilder::new().max_rect(output).id_salt("output"));
        body.set_clip_rect(output);
        ScrollArea::vertical()
            .id_salt("scroll")
            .scroll_bar_visibility(scroll_area::ScrollBarVisibility::AlwaysHidden)
            .stick_to_bottom(true)
            .show(&mut body, |ui| {
                for line in self.lines.lines() {
                    let color = match line.as_bytes().first() {
                        Some(b'>') => CYAN,
                        Some(b'$' | b'|' | b':') => DIM,
                        Some(b'+') => GREEN,
                        Some(b'-') => RED,
                        _ => FG,
                    };
                    if line.is_empty() {
                        ui.add_space(ROW * 0.55);
                        continue;
                    }
                    ui.add(
                        Label::new(
                            RichText::new(line)
                                .monospace()
                                .size(SIZE)
                                .color(color)
                                .line_height(Some(ROW)),
                        )
                        .wrap()
                        .selectable(true),
                    );
                }
            });
        ui.painter().text(
            input.left_center(),
            Align2::LEFT_CENTER,
            if self.model == "bash" { "$" } else { ">" },
            FontId::monospace(SIZE),
            ink,
        );
        let field = Rect::from_min_max(input.min + vec2(18., 0.), input.max);
        let response = ui.put(
            field,
            TextEdit::singleline(&mut self.draft)
                .font(FontId::monospace(SIZE))
                .text_color(FG)
                .margin(Margin::ZERO)
                .frame(false)
                .desired_width(field.width()),
        );
        if active && !editing {
            response.request_focus();
        }
    }
}
struct Tab {
    title: String,
    tree: Layout,
    focus: usize,
    zoom: bool,
}
impl Tab {
    fn new(title: &str, focus: usize) -> Self {
        Self {
            title: title.into(),
            tree: Layout::Pane(focus),
            focus,
            zoom: false,
        }
    }
}
struct Rename {
    index: usize,
    text: String,
    begin: bool,
}
struct Preview {
    panes: BTreeMap<usize, Pane>,
    next: usize,
    tabs: Vec<Tab>,
    current: usize,
    leader: bool,
    rename: Option<Rename>,
    top: bool,
    rects: Vec<(usize, Rect)>,
}
impl Preview {
    fn new(ctx: &Context, top: bool) -> Self {
        let mut fonts = FontDefinitions::empty();
        fonts.font_data.insert(
            "mono".into(),
            FontData::from_static(include_bytes!("../fonts/JetBrainsMono.ttf")).into(),
        );
        for f in [FontFamily::Monospace, FontFamily::Proportional] {
            fonts.families.insert(f, vec!["mono".into()]);
        }
        ctx.set_fonts(fonts);
        ctx.style_mut(|s| {
            s.spacing.item_spacing = Vec2::ZERO;
            s.visuals.selection.bg_fill = Color32::from_rgb(41, 74, 83);
            s.visuals.text_cursor.stroke = Stroke::new(2_f32, CYAN);
        });
        let panes = BTreeMap::from([
            (
                0,
                Pane::new("RECONNECT", "astra 6.3", include_str!("reconnect.txt")),
            ),
            (
                1,
                Pane::new("SEARCH INDEX", "opus 5.5", include_str!("search.txt")),
            ),
            (
                2,
                Pane::new("~/dev/plywake", "bash", include_str!("terminal.txt")),
            ),
            (
                3,
                Pane::new(
                    "SESSION IMPORT",
                    "neon",
                    "> Check the importer against an archived session.\n\nThe session and both child conversations are searchable.\nThe second import added no duplicate messages.",
                ),
            ),
            (
                4,
                Pane::new(
                    "~/dev/scape",
                    "bash",
                    "$ git status -sb\n## staging...origin/staging",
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
        Self {
            panes,
            next: 5,
            tabs: vec![main, Tab::new("imports", 3), Tab::new("scape", 4)],
            current: 0,
            leader: false,
            rename: None,
            top,
            rects: vec![],
        }
    }
    fn rename(&mut self) {
        self.rename = Some(Rename {
            index: self.current,
            text: self.tabs[self.current].title.clone(),
            begin: true,
        });
    }
    fn apply_name(&mut self) {
        if let Some(edit) = self.rename.take()
            && !edit.text.trim().is_empty()
        {
            self.tabs[edit.index].title = edit.text.trim().into();
        }
    }
    fn new_pane(&mut self) -> usize {
        let id = self.next;
        self.next += 1;
        self.panes
            .insert(id, Pane::new("NEW AGENT", "astra 6.3", ""));
        id
    }
    fn shortcut(&mut self, key: Key, m: Modifiers, area: Rect) -> bool {
        if self.rename.is_some() {
            match key {
                Key::Escape => self.rename = None,
                Key::Enter => self.apply_name(),
                _ => return false,
            }
            return true;
        }
        let leader = std::mem::take(&mut self.leader);
        if !leader && m.ctrl && !m.shift && key == Key::B {
            self.leader = true;
            return true;
        }
        let keys = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        if m.command
            && !m.shift
            && let Some(n) = keys.iter().position(|k| *k == key)
        {
            if n < self.tabs.len() {
                self.current = n;
            }
            return true;
        }
        if m.ctrl && m.shift && matches!(key, Key::H | Key::L) {
            let len = self.tabs.len();
            self.current = (self.current + if key == Key::H { len - 1 } else { 1 }) % len;
            return true;
        }
        if (m.command && key == Key::T) || (leader && key == Key::C) {
            let id = self.new_pane();
            self.tabs.push(Tab::new("new", id));
            self.current = self.tabs.len() - 1;
            return true;
        }
        if leader && key == Key::Comma {
            self.rename();
            return true;
        }
        if m.command && key == Key::N {
            let id = self.new_pane();
            let tab = &mut self.tabs[self.current];
            tab.tree.split(tab.focus, id, !m.shift);
            tab.zoom = false;
            tab.focus = id;
            return true;
        }
        let tab = &mut self.tabs[self.current];
        if leader && key == Key::Z {
            tab.zoom = !tab.zoom;
            return true;
        }
        if !(leader || m.ctrl || m.command) {
            return false;
        }
        self.rects.clear();
        tab.tree.arrange(area, &mut self.rects, None);
        let pos = self.rects.iter().position(|p| p.0 == tab.focus).unwrap();
        let count = self.rects.len();
        if leader {
            match key {
                Key::Space => tab.tree = Layout::columns(&self.rects),
                Key::OpenCurlyBracket
                | Key::OpenBracket
                | Key::K
                | Key::CloseCurlyBracket
                | Key::CloseBracket
                | Key::J => {
                    let prev = matches!(key, Key::OpenCurlyBracket | Key::OpenBracket | Key::K);
                    let other = self.rects[(pos + if prev { count - 1 } else { 1 }) % count].0;
                    tab.tree.swap(tab.focus, other);
                }
                _ => {}
            }
            return true;
        }
        if m.command && key == Key::W {
            if count > 1 {
                self.panes.remove(&tab.focus);
                tab.tree.close(tab.focus);
                tab.focus = self.rects[if pos == 0 { 1 } else { pos - 1 }].0;
                tab.zoom = false;
            } else if self.tabs.len() > 1 {
                let closed = self.tabs.remove(self.current);
                self.panes.remove(&closed.focus);
                self.current = self.current.min(self.tabs.len() - 1);
            }
            return true;
        }
        if matches!(key, Key::H | Key::J | Key::K | Key::L) && (m.ctrl || m.mac_cmd && m.shift) {
            if let Some(other) = neighbor(&self.rects, tab.focus, key) {
                if m.mac_cmd && m.shift {
                    tab.tree.swap(tab.focus, other)
                } else {
                    tab.focus = other;
                }
            }
            return true;
        }
        false
    }
    fn strip(&mut self, ui: &mut Ui, bar: Rect) {
        ui.painter()
            .rect_filled(bar, 0, Color32::from_rgb(29, 33, 38));
        let mut x = bar.left();
        let mut clicked = None;
        for (i, t) in self.tabs.iter().enumerate() {
            let active = i == self.current;
            let label = format!(
                " {}:{}{} ",
                i + 1,
                t.title,
                if t.zoom { " [Z]" } else { "" }
            );
            let ink = if active {
                if self.top { CYAN } else { BG }
            } else {
                DIM
            };
            let text = ui
                .painter()
                .layout_no_wrap(label, FontId::monospace(13.), ink);
            let editing = self.rename.as_ref().is_some_and(|e| e.index == i);
            let width = if editing { 180. } else { text.size().x };
            let tab = Rect::from_min_size(pos2(x, bar.top()), vec2(width, ROW));
            if editing {
                let e = self.rename.as_mut().unwrap();
                let mut out = TextEdit::singleline(&mut e.text)
                    .id(Id::new("rename"))
                    .font(FontId::monospace(13.))
                    .desired_width(width - 8.)
                    .margin(Margin::ZERO)
                    .frame(false)
                    .show(&mut ui.new_child(UiBuilder::new().max_rect(tab.shrink2(vec2(4., 1.)))));
                if e.begin {
                    out.response.request_focus();
                    out.state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(e.text.chars().count()),
                        )));
                    out.state.store(ui.ctx(), out.response.id);
                    e.begin = false;
                }
            } else {
                if active {
                    if self.top {
                        ui.painter().hline(
                            tab.x_range(),
                            tab.bottom() - 1.,
                            Stroke::new(1_f32, CYAN),
                        );
                    } else {
                        ui.painter().rect_filled(tab, 0, CYAN);
                    }
                }
                ui.painter()
                    .galley(tab.left_center() - vec2(0., text.size().y / 2.), text, FG);
                if ui
                    .interact(tab, Id::new(("tab", i)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    clicked = Some(i);
                }
            }
            x = tab.right();
        }
        if let Some(i) = clicked {
            self.apply_name();
            if self.current == i {
                self.rename()
            } else {
                self.current = i;
            }
        }
        if self.leader {
            ui.painter().text(
                bar.right_center() - vec2(8., 0.),
                Align2::RIGHT_CENTER,
                "^B",
                FontId::monospace(13.),
                CYAN,
            );
        }
    }
}
impl eframe::App for Preview {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ctx, |ui| {
                let mut area = ui.max_rect();
                let mut bar = area;
                if self.top {
                    area.min.y += ROW;
                    bar.max.y = area.top();
                } else {
                    area.max.y -= ROW;
                    bar.min.y = area.bottom();
                }
                ctx.input_mut(|input| {
                    let mut skip = false;
                    input.events.retain(|e| match e {
                        Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => {
                            skip = self.shortcut(*key, *modifiers, area);
                            !skip
                        }
                        Event::Text(_) if skip => {
                            skip = false;
                            false
                        }
                        _ => true,
                    });
                });
                if ctx.input(|i| {
                    i.pointer.any_pressed()
                        && i.pointer.interact_pos().is_some_and(|p| area.contains(p))
                }) {
                    self.apply_name();
                }
                self.strip(ui, bar);
                let tab = &mut self.tabs[self.current];
                self.rects.clear();
                if tab.zoom {
                    self.rects.push((tab.focus, area));
                } else {
                    tab.tree.arrange(area, &mut self.rects, Some(ui));
                }
                if let Some(mouse) = ctx.input(|i| i.pointer.press_origin())
                    && let Some((id, _)) =
                        self.rects.iter().find(|r| r.1.shrink(3.).contains(mouse))
                {
                    tab.focus = *id;
                }
                for &(id, r) in &self.rects {
                    self.panes.get_mut(&id).unwrap().draw(
                        ui,
                        r,
                        id,
                        id == tab.focus,
                        self.rename.is_some(),
                    );
                }
            });
    }
}
fn main() -> eframe::Result {
    let top = std::env::args().nth(1).as_deref() == Some("top");
    eframe::run_native(
        "Plywake",
        eframe::NativeOptions {
            renderer: eframe::Renderer::Glow,
            viewport: ViewportBuilder::default()
                .with_inner_size([1440., 900.])
                .with_min_inner_size([580., 360.]),
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(Preview::new(&cc.egui_ctx, top)))),
    )
}
