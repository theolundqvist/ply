mod overlay;

use crate::{fixture::*, paint::*};
use eframe::egui::{self, *};

#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    Studio,
    Folio,
}
#[derive(Clone, Copy, PartialEq, Hash)]
pub enum Pane {
    Chat,
    Review,
    Shell,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Menu {
    Search,
    Agents,
    Jobs,
    Rules,
    Attention,
    Artifact,
    Keys,
}

const NAV: &[(Menu, Icon, &str, &str)] = &[
    (Menu::Attention, Icon::Inbox, "Attention", "I"),
    (Menu::Jobs, Icon::Jobs, "Jobs", "J"),
    (Menu::Rules, Icon::Timer, "Automations", "U"),
];

const KEYS: &[(&str, &str)] = &[
    ("Global search", "K"),
    ("Workspace navigator", "B"),
    ("Attention", "I"),
    ("Jobs", "J"),
    ("Automations", "U"),
    ("Zoom chat / review / terminal", "1 / 2 / 3"),
    ("Restore splits", "0"),
    ("Focus composer", "Enter"),
    ("Focus terminal", "L"),
    ("Switch Studio / Folio", "\\"),
    ("Keyboard shortcuts", "/"),
];

pub struct Desk {
    pub layout: Layout,
    pub agent: usize,
    pub sessions: Vec<Session>,
    pub menu: Option<Menu>,
    pub zoom: Option<Pane>,
    pub focus: Option<Pane>,
    pub job: Option<usize>,
    sidebar: bool,
    collapsed: [bool; 3],
    split: [f32; 2],
    height: [f32; 2],
    query: String,
    selection: usize,
    rules: [bool; 3],
    pub ink: Ink,
}

impl Desk {
    pub fn new(ctx: &Context, layout: Layout) -> Self {
        fonts(ctx);
        let mut desk = Self {
            layout,
            agent: 0,
            sessions: AGENTS.iter().map(|_| Session::default()).collect(),
            menu: None,
            zoom: None,
            focus: None,
            job: None,
            sidebar: true,
            collapsed: [false; 3],
            split: [0.588, 0.559],
            height: [0.626, 0.701],
            query: String::new(),
            selection: 0,
            rules: [true, true, false],
            ink: STUDIO,
        };
        desk.theme(ctx);
        desk
    }

    fn theme(&mut self, ctx: &Context) {
        let mut visuals = if self.layout == Layout::Studio {
            self.ink = STUDIO;
            Visuals::dark()
        } else {
            self.ink = FOLIO;
            Visuals::light()
        };
        visuals.override_text_color = Some(self.ink.text);
        visuals.selection.bg_fill = self.ink.accent.gamma_multiply(0.35);
        visuals.selection.stroke = Stroke::new(1.5_f32, self.ink.accent);
        visuals.window_fill = self.ink.panel;
        ctx.set_visuals(visuals);
    }

    fn change_layout(&mut self, ctx: &Context) {
        self.layout = if self.layout == Layout::Studio {
            Layout::Folio
        } else {
            Layout::Studio
        };
        self.zoom = None;
        self.theme(ctx);
    }

    fn select(&mut self, index: usize) {
        self.agent = index;
        self.job = None;
        self.menu = None;
        self.zoom = None;
    }

    pub fn open(&mut self, menu: Menu) {
        self.menu = Some(menu);
        self.query.clear();
        self.selection = 0;
    }

    pub fn toggle(&mut self, pane: Pane) {
        self.zoom = if self.zoom == Some(pane) {
            None
        } else {
            Some(pane)
        };
    }

    fn keyboard(&mut self, ctx: &Context) {
        let key = |key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.menu.take().is_none() {
                self.zoom = None;
            }
            ctx.memory_mut(|m| m.stop_text_input());
        }
        for (k, m) in [
            (Key::K, Menu::Search),
            (Key::I, Menu::Attention),
            (Key::J, Menu::Jobs),
            (Key::U, Menu::Rules),
            (Key::Slash, Menu::Keys),
        ] {
            if key(k) {
                self.open(m);
            }
        }
        if key(Key::B) {
            if self.layout == Layout::Studio {
                self.sidebar = !self.sidebar;
            } else {
                self.open(Menu::Agents);
            }
        }
        if key(Key::Backslash) {
            self.change_layout(ctx);
        }
        if self.menu.is_some() {
            return;
        }
        for (k, pane) in [
            (Key::Num1, Pane::Chat),
            (Key::Num2, Pane::Review),
            (Key::Num3, Pane::Shell),
        ] {
            if key(k) {
                self.toggle(pane);
            }
        }
        if key(Key::Num0) {
            self.zoom = None;
        }
        for (k, pane) in [(Key::Enter, Pane::Chat), (Key::L, Pane::Shell)] {
            if key(k) {
                if self.zoom.is_some() {
                    self.zoom = Some(pane);
                }
                if pane == Pane::Shell {
                    self.job = None;
                }
                self.focus = Some(pane);
            }
        }
    }

    fn attention(&self) -> usize {
        AGENTS
            .iter()
            .zip(&self.sessions)
            .filter(|(a, s)| a.state == "Review" && !s.reviewed)
            .count()
    }

    fn nav(&mut self, ui: &Ui, x: f32, y: f32, horizontal: bool) {
        let t = self.ink;
        let mut x = x;
        let mut y = y;
        for &(m, i, s, key) in NAV {
            let count = match m {
                Menu::Attention => self.attention(),
                Menu::Jobs => JOBS.iter().filter(|j| j.1 == "Running").count(),
                _ => 0,
            };
            let w = if !horizontal {
                216.
            } else if m == Menu::Jobs {
                90.
            } else {
                125.
            };
            let b = hover(ui, rect(x, y - 16., w, 32.), t);
            icon(ui, x + 17., y, i, t.sub);
            let label = text(ui, x + 35., y, s, sans(13.), t.text);
            if count != 0 {
                let xx = if horizontal {
                    label.right() + 15.
                } else {
                    x + w - 17.
                };
                let c = if m == Menu::Attention { t.amber } else { t.dim };
                fill(
                    ui,
                    rect(xx - 10., y - 9., 20., 18.),
                    5,
                    c.gamma_multiply(0.13),
                );
                center(ui, xx, y, &count.to_string(), strong(11.), c);
            }
            if b.on_hover_text(format!("{} {key}", modifier())).clicked() {
                self.open(m);
            }
            if horizontal {
                x += w + 5.;
            } else {
                y += 35.;
            }
        }
    }

    fn search_button(&mut self, ui: &Ui, r: Rect) {
        let t = self.ink;
        let b = hit(ui, r);
        fill(ui, r, 7, if b.hovered() { t.inset } else { t.panel });
        border(ui, r, 7, t.line);
        let y = r.center().y;
        icon(ui, r.left() + 18., y, Icon::Search, t.dim);
        text(ui, r.left() + 34., y, "Search everything", sans(13.), t.dim);
        right(
            ui,
            r.right() - 12.,
            y,
            &format!("{} K", modifier()),
            mono(11.),
            t.dim,
        );
        if b.clicked() {
            self.open(Menu::Search);
        }
    }

    fn masthead(&mut self, ui: &Ui, r: Rect) {
        let t = self.ink;
        let a = &AGENTS[self.agent];
        let (x, y, w) = (r.left(), r.center().y, r.width());
        let dark = self.layout == Layout::Studio;
        fill(ui, r, 0, if dark { t.rail } else { t.bg });
        brand(ui, x + 21., y - 9., 24., t.accent);
        text(ui, x + 53., y, "Plywake", strong(17.), t.text);
        if dark {
            if icon_button(
                ui,
                x + 213.,
                y,
                Icon::Panel,
                "Toggle workspace navigator",
                t,
            ) {
                self.sidebar = !self.sidebar;
            }
            if w >= 1210. {
                vline(ui, x + 240., y - 11., 22., t.line);
                text(ui, x + 264., y, a.project, strong(13.), t.sub);
                icon(ui, x + 322., y, Icon::Next, t.dim);
                text(ui, x + 340., y, a.name, sans(13.), t.sub);
            }
            self.search_button(ui, rect(x + w * 0.5 - 153., y - 16., 306., 32.));
            dot(ui, r.right() - 197., y, 3., t.green);
            text(ui, r.right() - 186., y, "dev-west", mono(12.), t.sub);
        } else {
            vline(ui, x + 146., y - 11., 22., t.line);
            let b = hover(ui, rect(x + 165., y - 16., 122., 32.), t);
            icon(ui, x + 182., y, Icon::Folder, t.sub);
            text(ui, x + 198., y, a.project, strong(14.), t.text);
            icon(ui, x + 264., y, Icon::Down, t.dim);
            if b.clicked() {
                self.open(Menu::Agents);
            }
            self.nav(ui, x + 300., y, true);
            self.search_button(
                ui,
                rect(
                    r.right() - if w < 1220. { 343. } else { 400. },
                    y - 16.,
                    if w < 1220. { 227. } else { 284. },
                    32.,
                ),
            );
        }
        if icon_button(
            ui,
            r.right() - 85.,
            y,
            Icon::Split,
            "Switch Studio / Folio",
            t,
        ) {
            self.change_layout(ui.ctx());
        }
        let b = hit(ui, rect(r.right() - 56., y - 16., 36., 32.));
        ui.painter().circle_filled(
            pos2(r.right() - 38., y),
            14.,
            if dark { t.inset } else { t.text },
        );
        center(
            ui,
            r.right() - 38.,
            y,
            "T",
            strong(12.),
            if dark { t.sub } else { t.bg },
        );
        if b.on_hover_text("Keyboard shortcuts").clicked() {
            self.open(Menu::Keys);
        }
        hline(ui, x, r.bottom() - 1., w, t.line);
    }

    fn tabs(&mut self, ui: &Ui, r: Rect) {
        let t = self.ink;
        fill(ui, r, 0, t.rail);
        let project = AGENTS[self.agent].project;
        let mut x = r.left();
        let y = r.center().y;
        let agents = AGENTS
            .iter()
            .enumerate()
            .filter(|(_, a)| a.project == project);
        for (n, a) in agents {
            let row = rect(x, r.top(), 195., r.height());
            let b = hit(ui, row);
            if n == self.agent {
                fill(ui, row, 0, t.bg);
                fill(ui, rect(x, r.bottom() - 2., 195., 2.), 0, t.accent);
            } else if b.hovered() {
                fill(ui, row, 0, t.inset);
            }
            state(ui, x + 22., y, self.status(n), t);
            text(
                ui,
                x + 36.,
                y,
                a.name,
                if n == self.agent {
                    strong(13.)
                } else {
                    sans(13.)
                },
                if n == self.agent { t.text } else { t.sub },
            );
            vline(ui, row.right(), row.top(), row.height(), t.line);
            if b.clicked() {
                self.select(n);
            }
            x += 195.;
        }
        let b = hover(ui, rect(r.right() - 154., y - 15., 140., 30.), t);
        icon(ui, r.right() - 138., y, Icon::Panel, t.dim);
        text(ui, r.right() - 120., y, "All agents", strong(12.), t.sub);
        right(
            ui,
            r.right() - 23.,
            y,
            &AGENTS.len().to_string(),
            mono(12.),
            t.dim,
        );
        if b.clicked() {
            self.open(Menu::Agents);
        }
        hline(ui, r.left(), r.bottom(), r.width(), t.line);
    }

    fn status(&self, n: usize) -> &'static str {
        if self.sessions[n].reviewed {
            "Idle"
        } else {
            AGENTS[n].state
        }
    }

    fn sidebar(&mut self, ui: &Ui, r: Rect) {
        let t = self.ink;
        let x = r.left();
        fill(ui, r, 0, t.rail);
        vline(ui, r.right() - 1., r.top(), r.height(), t.line);
        self.nav(ui, x + 12., r.top() + 30., false);
        hline(ui, x + 18., r.top() + 131., r.width() - 36., t.line);
        let mut y = r.top() + 162.;
        text(ui, x + 22., y, "WORKSPACES", strong(10.5), t.dim);
        y += 33.;
        let mut idx = 0;
        for collapsed in &mut self.collapsed {
            let name = AGENTS[idx].project;
            let count = AGENTS[idx..]
                .iter()
                .take_while(|a| a.project == name)
                .count();
            let b = hover(ui, rect(x + 12., y - 15., 216., 30.), t);
            icon(
                ui,
                x + 24.,
                y,
                if *collapsed { Icon::Next } else { Icon::Down },
                t.dim,
            );
            icon(ui, x + 44., y, Icon::Folder, t.sub);
            text(ui, x + 61., y, name, strong(13.5), t.text);
            right(ui, x + 216., y, &count.to_string(), mono(11.), t.dim);
            if b.clicked() {
                *collapsed = !*collapsed;
            }
            if !*collapsed {
                vline(ui, x + 24., y + 17., count as f32 * 34. - 5., t.line);
                for n in idx..idx + count {
                    y += 34.;
                    let a = &AGENTS[n];
                    let row = rect(x + 34., y - 15.5, 194., 31.);
                    let b = hit(ui, row);
                    if n == self.agent {
                        fill(ui, row, 6, t.wash);
                    } else if b.hovered() {
                        fill(ui, row, 6, t.inset);
                    }
                    state(
                        ui,
                        x + 48.,
                        y,
                        if self.sessions[n].reviewed {
                            "Idle"
                        } else {
                            a.state
                        },
                        t,
                    );
                    text(
                        ui,
                        x + 61.,
                        y,
                        a.name,
                        if n == self.agent {
                            strong(12.5)
                        } else {
                            sans(12.5)
                        },
                        if n == self.agent { t.accent } else { t.sub },
                    );
                    right(
                        ui,
                        x + 217.,
                        y,
                        a.time,
                        mono(10.5),
                        if n == self.agent { t.accent } else { t.dim },
                    );
                    if b.clicked() {
                        self.agent = n;
                        self.zoom = None;
                        self.job = None;
                    }
                }
            }
            idx += count;
            y += 46.;
        }
    }

    fn foot(&mut self, ui: &Ui, r: Rect) {
        let t = self.ink;
        let y = r.center().y;
        fill(ui, r, 0, t.rail);
        hline(ui, r.left(), r.top(), r.width(), t.line);
        dot(ui, r.left() + 20., y, 3., t.green);
        text(
            ui,
            r.left() + 31.,
            y,
            "dev-west  /  18 ms",
            mono(11.),
            t.sub,
        );
        icon(ui, r.left() + 199., y, Icon::Git, t.dim);
        text(
            ui,
            r.left() + 214.,
            y,
            AGENTS[self.agent].branch,
            mono(11.),
            t.sub,
        );
        let x = r.right();
        right(
            ui,
            x - 325.,
            y,
            if self.layout == Layout::Studio {
                "STUDIO   /   PREVIEW"
            } else {
                "FOLIO   /   PREVIEW"
            },
            mono(10.5),
            t.dim,
        );
        right(
            ui,
            x - 165.,
            y,
            &format!("{} 1–3   Zoom pane", modifier()),
            sans(11.5),
            t.sub,
        );
        let b = hover(ui, rect(x - 146., y - 11., 138., 22.), t);
        right(
            ui,
            x - 19.,
            y,
            &format!("{} /   Shortcuts", modifier()),
            sans(11.5),
            t.sub,
        );
        if b.clicked() {
            self.open(Menu::Keys);
        }
    }

    fn panes(&mut self, ui: &mut Ui, r: Rect) {
        if let Some(pane) = self.zoom {
            self.pane(ui, r, pane);
            return;
        }
        let dark = self.layout == Layout::Studio;
        let n = if dark { 0 } else { 1 };
        let min_left = if dark { 435. } else { 475. };
        let w = (r.width() * self.split[n]).clamp(min_left, r.width() - 365.);
        let x = r.left() + w;
        let (left, right) = r.split_left_right_at_x(x);
        let column = if dark { right } else { left };
        let h = (r.height() * self.height[n]).clamp(328., r.height() - 178.);
        let y = r.top() + h;
        let (top, bottom) = column.split_top_bottom_at_y(y);
        self.pane(ui, if dark { left } else { top }, Pane::Chat);
        self.pane(ui, if dark { top } else { right }, Pane::Review);
        self.pane(ui, bottom, Pane::Shell);
        let v = ui
            .interact(
                rect(x - 3., r.top(), 6., r.height()),
                ui.id().with("columns"),
                Sense::drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        let h = ui
            .interact(
                rect(column.left(), y - 3., column.width(), 6.),
                ui.id().with("rows"),
                Sense::drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeVertical);
        if v.dragged()
            && let Some(p) = v.interact_pointer_pos()
        {
            self.split[n] = (p.x - r.left()) / r.width();
        }
        if h.dragged()
            && let Some(p) = h.interact_pointer_pos()
        {
            self.height[n] = (p.y - r.top()) / r.height();
        }
        vline(
            ui,
            x,
            r.top(),
            r.height(),
            if v.hovered() || v.dragged() {
                self.ink.accent
            } else {
                self.ink.line
            },
        );
        hline(
            ui,
            column.left(),
            y,
            column.width(),
            if h.hovered() || h.dragged() {
                self.ink.accent
            } else {
                self.ink.line
            },
        );
    }
}

pub fn modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

impl eframe::App for Desk {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.keyboard(ctx);
        CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.ink.bg))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                let mut desk = child(ui, r, "desk");
                let active = self.menu;
                if active.is_some() {
                    desk.disable();
                }
                let (top, rest) = r.split_top_bottom_at_y(r.top() + 56.);
                let (mut center, bottom) = rest.split_top_bottom_at_y(rest.bottom() - 29.);
                self.masthead(&desk, top);
                if self.layout == Layout::Folio {
                    let (tabs, body) = center.split_top_bottom_at_y(center.top() + 43.);
                    self.tabs(&desk, tabs);
                    center = body;
                } else if self.sidebar && center.width() >= 1050. {
                    let (side, body) = center.split_left_right_at_x(center.left() + 240.);
                    self.sidebar(&desk, side);
                    center = body;
                }
                self.panes(&mut desk, center);
                self.foot(&desk, bottom);
                if let Some(m) = active {
                    self.overlay(ui, r, m);
                }
                if self.menu != active {
                    ctx.request_repaint();
                }
            });
    }
}
