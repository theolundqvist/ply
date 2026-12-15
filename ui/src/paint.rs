use eframe::egui::*;

pub fn fonts(ctx: &Context) {
    let mut defs = FontDefinitions::empty();
    for (name, family, bytes) in [
        (
            "Inter",
            FontFamily::Proportional,
            include_bytes!("../fonts/Inter-440.ttf").as_slice(),
        ),
        (
            "Inter Strong",
            strong(12.).family,
            include_bytes!("../fonts/Inter-630.ttf").as_slice(),
        ),
        (
            "JetBrains Mono",
            FontFamily::Monospace,
            include_bytes!("../fonts/JetBrainsMono.ttf").as_slice(),
        ),
    ] {
        defs.font_data
            .insert(name.into(), FontData::from_static(bytes).into());
        defs.families.insert(family, vec![name.into()]);
    }
    ctx.set_fonts(defs);
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Strong".into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}
pub fn sans(size: f32) -> FontId {
    FontId::proportional(size)
}

const fn rgb(n: u32) -> Color32 {
    Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}

#[derive(Clone, Copy)]
pub struct Ink {
    pub bg: Color32,
    pub rail: Color32,
    pub panel: Color32,
    pub inset: Color32,
    pub line: Color32,
    pub text: Color32,
    pub sub: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub on: Color32,
    pub wash: Color32,
    pub green: Color32,
    pub red: Color32,
    pub amber: Color32,
    pub violet: Color32,
}

pub const STUDIO: Ink = Ink {
    bg: rgb(0x15181e),
    rail: rgb(0x101218),
    panel: rgb(0x191d25),
    inset: rgb(0x20252e),
    line: rgb(0x2d333e),
    text: rgb(0xf0f2f7),
    sub: rgb(0xb4bdcd),
    dim: rgb(0x8590a3),
    accent: rgb(0x66dfc9),
    on: rgb(0x0d2928),
    wash: rgb(0x1b3436),
    green: rgb(0x80dca9),
    red: rgb(0xfe958b),
    amber: rgb(0xf6be71),
    violet: rgb(0xb4a1f7),
};
pub const FOLIO: Ink = Ink {
    bg: rgb(0xfffefa),
    rail: rgb(0xf4f3ed),
    panel: rgb(0xf9f8f3),
    inset: rgb(0xeeede6),
    line: rgb(0xdcdcd4),
    text: rgb(0x262925),
    sub: rgb(0x525850),
    dim: rgb(0x717870),
    accent: rgb(0xc54525),
    on: rgb(0xfffaf3),
    wash: rgb(0xfbe9de),
    green: rgb(0x147756),
    red: rgb(0xb8413b),
    amber: rgb(0x9d621b),
    violet: rgb(0x73569d),
};

pub const TERM: Color32 = rgb(0x101318);
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
pub fn fill(ui: &Ui, r: Rect, radius: u8, c: Color32) {
    ui.painter().rect_filled(r, radius, c);
}
pub fn border(ui: &Ui, r: Rect, radius: u8, c: Color32) {
    ui.painter()
        .rect_stroke(r, radius, Stroke::new(1_f32, c), StrokeKind::Inside);
}
pub fn line(ui: &Ui, a: Pos2, b: Pos2, c: Color32) {
    ui.painter().line_segment([a, b], (1., c));
}
pub fn hline(ui: &Ui, x: f32, y: f32, w: f32, c: Color32) {
    line(ui, pos2(x, y), pos2(x + w, y), c);
}
pub fn vline(ui: &Ui, x: f32, y: f32, h: f32, c: Color32) {
    line(ui, pos2(x, y), pos2(x, y + h), c);
}
pub fn dot(ui: &Ui, x: f32, y: f32, r: f32, c: Color32) {
    ui.painter().circle_filled(pos2(x, y), r, c);
}
pub fn text(ui: &Ui, x: f32, y: f32, s: &str, f: FontId, c: Color32) -> Rect {
    ui.painter().text(pos2(x, y), Align2::LEFT_CENTER, s, f, c)
}
pub fn right(ui: &Ui, x: f32, y: f32, s: &str, f: FontId, c: Color32) {
    ui.painter().text(pos2(x, y), Align2::RIGHT_CENTER, s, f, c);
}
pub fn center(ui: &Ui, x: f32, y: f32, s: &str, f: FontId, c: Color32) {
    ui.painter()
        .text(pos2(x, y), Align2::CENTER_CENTER, s, f, c);
}
pub fn paragraph(ui: &Ui, x: f32, y: f32, w: f32, s: &str, f: FontId, c: Color32) -> f32 {
    let g = ui.painter().layout(s.into(), f, c, w);
    let end = y + g.size().y;
    ui.painter().galley(pos2(x, y), g, c);
    end
}

pub fn child(ui: &mut Ui, r: Rect, id: impl std::hash::Hash) -> Ui {
    let mut u = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
    );
    u.set_clip_rect(r.intersect(ui.clip_rect()));
    u.spacing_mut().item_spacing = Vec2::ZERO;
    u
}

pub fn hit(ui: &Ui, r: Rect) -> Response {
    ui.interact(
        r,
        ui.id().with((r.min.x.to_bits(), r.min.y.to_bits())),
        Sense::click(),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}
pub fn hover(ui: &Ui, r: Rect, ink: Ink) -> Response {
    let response = hit(ui, r);
    if response.hovered() {
        fill(ui, r, 6, ink.inset);
    }
    response
}

pub fn state(ui: &Ui, x: f32, y: f32, status: &str, ink: Ink) {
    match status {
        "Running" => {
            dot(ui, x, y, 6., ink.green.gamma_multiply(0.13));
            dot(ui, x, y, 3.2, ink.green);
        }
        "Review" => {
            dot(ui, x, y, 3.6, ink.amber);
        }
        _ => {
            ui.painter().circle_stroke(pos2(x, y), 3.1, (1.4, ink.dim));
        }
    }
}

pub fn brand(ui: &Ui, x: f32, y: f32, size: f32, c: Color32) {
    let pp = |a: f32, b: f32| pos2(x + a * size, y + b * size);
    for i in 0..3 {
        let t = i as f32 * 0.255;
        let start = 0.16 - 0.08 * i as f32;
        ui.painter().add(Shape::convex_polygon(
            vec![
                pp(start, 0.28 + t),
                pp(start + 0.29, t),
                pp(1. - i as f32 * 0.08, t),
                pp(0.71 - i as f32 * 0.08, 0.28 + t),
            ],
            c.gamma_multiply(1. - 0.18 * i as f32),
            Stroke::NONE,
        ));
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Search,
    Inbox,
    Jobs,
    Timer,
    Git,
    Pr,
    Terminal,
    Expand,
    Close,
    Down,
    Next,
    Check,
    Chart,
    File,
    Send,
    Split,
    Panel,
    Folder,
    Code,
    Copy,
    Clock,
}

pub fn icon(ui: &Ui, x: f32, y: f32, i: Icon, c: Color32) {
    let p = ui.painter();
    let a = |x1: f32, y1: f32| pos2(x + x1, y + y1);
    let st = Stroke::new(1.45_f32, c);
    let path = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|&(u, v)| a(u, v)).collect(), st);
    };
    let circle = |u, v, r| {
        p.circle_stroke(a(u, v), r, st);
    };
    let frame = |u, v, w, h| {
        p.rect_stroke(
            Rect::from_min_size(a(u, v), vec2(w, h)),
            2,
            st,
            StrokeKind::Middle,
        );
    };
    match i {
        Icon::Search => {
            circle(-1.5, -1.5, 4.9);
            path(&[(2., 2.), (6.6, 6.6)]);
        }
        Icon::Inbox => {
            path(&[
                (-7., 0.),
                (-4., -5.),
                (4., -5.),
                (7., 0.),
                (7., 5.5),
                (-7., 5.5),
                (-7., 0.),
                (-3., 0.),
                (-2., 2.),
                (2., 2.),
                (3., 0.),
                (7., 0.),
            ]);
        }
        Icon::Jobs => {
            frame(-7., -6., 14., 12.);
            path(&[(-4., -2.5), (-1.5, 0.), (-4., 2.5)]);
            path(&[(0., 2.5), (4., 2.5)]);
        }
        Icon::Timer => {
            path(&[
                (-6., -1.),
                (-5., -4.),
                (-2., -6.),
                (2., -6.),
                (6., -3.),
                (6., -6.),
            ]);
            path(&[(2., -3.), (6., -3.)]);
            path(&[
                (6., 1.),
                (5., 4.),
                (2., 6.),
                (-2., 6.),
                (-6., 3.),
                (-6., 6.),
            ]);
            path(&[(-2., 3.), (-6., 3.)]);
        }
        Icon::Git => {
            circle(-4., -5., 1.8);
            circle(-4., 5., 1.8);
            circle(4., -3., 1.8);
            path(&[(-4., -3.), (-4., 3.)]);
            path(&[(4., -1.), (4., 0.), (3., 1.5), (-2., 3.5)]);
        }
        Icon::Pr => {
            circle(-5., -5., 1.8);
            circle(-5., 5., 1.8);
            circle(5., 5., 1.8);
            path(&[(-5., -3.), (-5., 3.)]);
            path(&[(5., 3.), (5., -3.), (3., -5.), (0., -5.)]);
            path(&[(2.5, -7.5), (0., -5.), (2.5, -2.5)]);
        }
        Icon::Terminal => {
            path(&[(-6., -5.), (-1., 0.), (-6., 5.)]);
            path(&[(0., 5.), (6., 5.)]);
        }
        Icon::Expand => {
            path(&[(-6., -1.), (-6., -6.), (-1., -6.)]);
            path(&[(6., 1.), (6., 6.), (1., 6.)]);
            path(&[(1., -6.), (6., -6.), (6., -1.)]);
            path(&[(-1., 6.), (-6., 6.), (-6., 1.)]);
        }
        Icon::Close => {
            path(&[(-4., -4.), (4., 4.)]);
            path(&[(-4., 4.), (4., -4.)]);
        }
        Icon::Down => path(&[(-4., -2.), (0., 2.), (4., -2.)]),
        Icon::Next => path(&[(-2., -4.), (2., 0.), (-2., 4.)]),
        Icon::Check => path(&[(-4.5, 0.), (-1.5, 3.), (5., -3.5)]),
        Icon::Chart => {
            frame(-7., -6., 14., 12.);
            path(&[(-4., 2.), (0., -2.), (2., 0.), (5., -3.)]);
        }
        Icon::File => {
            path(&[
                (-5., -7.),
                (1., -7.),
                (5., -3.),
                (5., 7.),
                (-5., 7.),
                (-5., -7.),
            ]);
            path(&[(1., -7.), (1., -3.), (5., -3.)]);
        }
        Icon::Send => {
            path(&[(0., 6.), (0., -6.)]);
            path(&[(-5., -1.), (0., -6.), (5., -1.)]);
        }
        Icon::Split => {
            frame(-7., -6., 14., 12.);
            path(&[(0., -6.), (0., 6.)]);
            path(&[(0., 0.), (7., 0.)]);
        }
        Icon::Panel => {
            frame(-7., -6., 14., 12.);
            path(&[(-2., -6.), (-2., 6.)]);
        }
        Icon::Folder => path(&[
            (-7., -5.),
            (-2., -5.),
            (0., -3.),
            (7., -3.),
            (7., 5.),
            (-7., 5.),
            (-7., -5.),
        ]),
        Icon::Code => {
            path(&[(-3., -4.), (-7., 0.), (-3., 4.)]);
            path(&[(3., -4.), (7., 0.), (3., 4.)]);
        }
        Icon::Copy => {
            frame(-3., -3., 9., 10.);
            path(&[(2., -5.), (2., -7.), (-6., -7.), (-6., 3.), (-5., 3.)]);
        }
        Icon::Clock => {
            circle(0., 0., 6.);
            path(&[(0., -4.), (0., 0.), (3., 1.5)]);
        }
    }
}

pub fn icon_button(ui: &Ui, x: f32, y: f32, i: Icon, tip: &str, ink: Ink) -> bool {
    let b = hover(ui, rect(x - 14., y - 14., 28., 28.), ink);
    icon(ui, x, y, i, if b.hovered() { ink.text } else { ink.dim });
    b.on_hover_text(tip).clicked()
}
