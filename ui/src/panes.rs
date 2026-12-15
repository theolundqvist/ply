mod review;
mod shell;

use crate::{
    desk::{Desk, Layout, Menu, Pane},
    fixture::*,
    paint::*,
};
use eframe::egui::*;

impl Desk {
    pub(crate) fn pane(&mut self, ui: &mut Ui, r: Rect, pane: Pane) {
        let u = &mut child(ui, r, pane);
        match pane {
            Pane::Chat => self.chat(u, r),
            Pane::Review => self.review(u, r),
            Pane::Shell => self.shell(u, r),
        }
    }

    fn zoom_button(&mut self, ui: &Ui, r: Rect, pane: Pane, t: Ink) {
        let zoom = self.zoom.is_some();
        if icon_button(
            ui,
            r.right() - 26.,
            r.center().y,
            if zoom { Icon::Split } else { Icon::Expand },
            if zoom {
                "Restore split view"
            } else {
                "Zoom pane"
            },
            t,
        ) {
            self.toggle(pane);
        }
    }

    fn chat(&mut self, ui: &mut Ui, r: Rect) {
        let t = self.ink;
        let a = &AGENTS[self.agent];
        let compact = r.height() < 735.;
        let pad = if r.width() > 580. { 30. } else { 18. };
        let (header, body) = r.split_top_bottom_at_y(r.top() + if compact { 50. } else { 61. });
        let (feed, input) =
            body.split_top_bottom_at_y(body.bottom() - if compact { 101. } else { 137. });
        let x = r.left() + pad;
        let y = header.center().y;
        fill(ui, r, 0, t.bg);
        let title = text(
            ui,
            x,
            y,
            a.name,
            strong(if compact { 17. } else { 18. }),
            t.text,
        );
        let reviewed = self.sessions[self.agent].reviewed;
        let status = if reviewed {
            "Reviewed"
        } else if a.state == "Review" {
            "Needs review"
        } else {
            a.state
        };
        let c = if !reviewed && a.state == "Review" {
            t.amber
        } else {
            t.green
        };
        let pill = rect(
            title.right() + 14.,
            y - 11.,
            if status == "Needs review" { 107. } else { 86. },
            22.,
        );
        fill(ui, pill, 6, c.gamma_multiply(0.11));
        dot(ui, pill.left() + 12., y, 2.7, c);
        text(ui, pill.left() + 22., y, status, strong(11.5), c);
        if r.width() > 563. {
            right(ui, r.right() - 55., y, "14:36", mono(11.5), t.dim);
            icon(ui, r.right() - 102., y, Icon::Clock, t.dim);
        }
        self.zoom_button(ui, header, Pane::Chat, t);
        hline(
            ui,
            header.left(),
            header.bottom() - 1.,
            header.width(),
            t.line,
        );

        let mut scroll = child(ui, feed, ("transcript", self.agent));
        ScrollArea::vertical().id_salt("events").stick_to_bottom(true).auto_shrink([false,false]).show(&mut scroll,|ui|{
            let start=ui.cursor().min.y;
            let margin=((feed.width()-880.)/2.).max(pad);
            let x=feed.left()+margin;
            let w=feed.width()-margin*2.;
            let mut y=start+if compact{26.}else{33.};
            let indent=if compact{34.}else{40.};
            let size=if compact{14.}else{15.};
            let body_x=x+indent;
            let w=w-indent;
            let message=|y:f32,agent:bool,time:&str,s:&str|{
                let size=if compact{size}else{size+0.2};
                let color=if agent{t.wash}else{t.inset};
                fill(ui,rect(x,y-12.,26.,26.),8,color);
                if agent {brand(ui,x+5.,y-5.,16.,t.accent);} else {center(ui,x+13.,y+1.,"T",strong(13.),t.sub);}
                let who=text(ui,body_x,y,if agent{a.model}else{"Theo"},strong(13.5),if agent{t.accent}else{t.text});
                text(ui,who.right()+10.,y,time,mono(10.5),t.dim);
                paragraph(ui,body_x,y+if compact{12.}else{17.},w,s,sans(size),t.text)
            };
            y=message(y,false,"14:28",a.task)+if compact{30.}else{38.};
            y=message(y,true,"14:35",a.reply)+if compact{20.}else{24.};
            let b=hover(ui,rect(body_x-5.,y-12.,(w+5.).min(327.),24.),t);
            let session=&mut self.sessions[self.agent];
            icon(ui,body_x+5.,y,if session.tools{Icon::Down}else{Icon::Next},t.dim);
            icon(ui,body_x+30.,y,Icon::Code,t.dim);
            let tool=text(ui,body_x+45.,y,"6 tool calls",strong(12.),t.sub);
            text(ui,tool.right()+11.,y,"·   3 files changed   ·   1m 24s",sans(12.),t.dim);
            if b.clicked(){session.tools=!session.tools;}
            if session.tools {
                for s in ["Read the request path", "Inspect existing tests", "Edit handler", "Add regression test", "Run cargo test", "Open pull request"] {
                    y+=21.;
                    icon(ui,body_x+10.,y,Icon::Check,t.green);
                    text(ui,body_x+29.,y,s,sans(12.),t.sub);
                }
            }
            y+=if compact{23.}else{31.};
            if self.agent==0 {
                let h=if compact{(feed.height()-225.).clamp(159.,230.)}else{(feed.height()-343.).clamp(222.,295.)};
                let card=rect(body_x,y,w,h);
                if chart(ui,card,t,compact,false){self.menu=Some(Menu::Artifact);}
                y=card.bottom()+if compact{15.}else{21.};
                y=paragraph(ui,body_x,y,w,if compact{"No increase in errors. Ready to ramp to 50%?"}else{"The canary is 64% faster at p95, with no increase in errors. Should I ramp it to 50%?"},sans(size),t.text);
            } else {
                let card=rect(body_x,y,w,89.);
                fill(ui,card,8,t.panel);
                border(ui,card,8,t.line);
                icon(ui,body_x+20.,y+22.,Icon::File,t.sub);
                text(ui,body_x+38.,y+22.,a.file,mono(12.),t.sub);
                text(ui,body_x+14.,y+48.,&format!("- {}",a.before),mono(12.),t.red);
                text(ui,body_x+14.,y+70.,&format!("+ {}",a.after),mono(12.),t.green);
                y=card.bottom();
            }
            for m in &session.messages { y=message(y+29.,false,"Preview",m); }
            ui.allocate_space(vec2(1.,y-start+if compact{9.}else{20.}));
        });
        self.composer(ui, input, compact, pad);
    }

    fn composer(&mut self, ui: &mut Ui, r: Rect, compact: bool, pad: f32) {
        let t = self.ink;
        let a = &AGENTS[self.agent];
        let margin = ((r.width() - 880.) / 2.).max(pad);
        let card = rect(
            r.left() + margin,
            r.top() + 4.,
            r.width() - margin * 2.,
            r.height() - if compact { 18. } else { 28. },
        );
        fill(ui, card, 10, t.panel);
        let x = card.left() + 16.;
        let y = card.bottom() - 24.;
        let id = ui.id().with(("message", self.agent));
        let session = &mut self.sessions[self.agent];
        let placeholder = format!("Message {}…", a.model);
        let entry = ui.put(
            rect(x, card.top() + 10., card.width() - 32., 24.),
            TextEdit::singleline(&mut session.draft)
                .id(id)
                .frame(false)
                .font(sans(15.))
                .text_color(t.text)
                .hint_text(RichText::new(placeholder).color(t.dim)),
        );
        if self.focus == Some(Pane::Chat) {
            entry.request_focus();
            self.focus = None;
        }
        border(
            ui,
            card,
            10,
            if entry.has_focus() { t.accent } else { t.line },
        );
        brand(ui, x, y - 6., 15., t.accent);
        let model = text(ui, x + 22., y, a.model, strong(12.), t.sub);
        let left = model.right() + 10.;
        vline(ui, left, y - 6., 12., t.line);
        let effort = ["High", "Xhigh", "Low", "Medium"];
        let b = hover(ui, rect(left + 6., y - 12., 82., 24.), t);
        let level = text(ui, left + 14., y, effort[session.effort], sans(12.), t.sub);
        icon(ui, level.right() + 11., y, Icon::Down, t.dim);
        if b.on_hover_text("Cycle effort").clicked() {
            session.effort = (session.effort + 1) % effort.len();
        }
        let send = rect(card.right() - 42., y - 15., 30., 30.);
        let b = hit(ui, send);
        fill(ui, send, 8, t.accent);
        icon(ui, send.center().x, y, Icon::Send, t.on);
        if card.width() > 430. {
            right(ui, send.left() - 14., y, "Enter to send", sans(11.5), t.dim);
        }
        let submit = entry.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if (b.on_hover_text("Add to preview conversation").clicked() || submit)
            && !session.draft.trim().is_empty()
        {
            session.messages.push(std::mem::take(&mut session.draft));
            entry.request_focus();
        }
    }
}

const CONTROL: [f32; 40] = [
    216., 220., 207., 215., 244., 238., 218., 226., 232., 218., 224., 208., 212., 229., 242., 238.,
    225., 218., 224., 238., 227., 221., 216., 218., 233., 251., 229., 223., 225., 231., 215., 211.,
    209., 219., 223., 241., 239., 230., 222., 228.,
];
const CANARY: [f32; 40] = [
    176., 158., 163., 137., 131., 119., 124., 113., 127., 118., 112., 95., 101., 96., 88., 93.,
    86., 96., 104., 86., 88., 76., 82., 89., 92., 87., 79., 83., 86., 75., 69., 72., 85., 89., 81.,
    90., 94., 85., 77., 82.,
];

pub(crate) fn chart(ui: &Ui, r: Rect, t: Ink, small: bool, expanded: bool) -> bool {
    let x = r.left() + 16.;
    let y = r.top() + 19.;
    let response = hit(ui, r);
    fill(ui, r, 9, t.panel);
    border(
        ui,
        r,
        9,
        if response.hovered() && !expanded {
            t.dim
        } else {
            t.line
        },
    );
    icon(ui, x + 6., y, Icon::Chart, t.sub);
    text(ui, x + 22., y, "Feed latency", strong(13.), t.text);
    if r.width() > 390. {
        text(ui, x + 116., y, "p95   /   last 30 min", sans(11.5), t.dim);
    }
    if !expanded {
        icon(ui, r.right() - 19., y, Icon::Expand, t.dim);
    }
    let value_y = y + if small { 29. } else { 41. };
    let val = text(
        ui,
        x,
        value_y,
        "82",
        strong(if small { 22. } else { 31. }),
        t.text,
    );
    let unit = text(ui, val.right() + 4., value_y + 3., "ms", sans(14.), t.sub);
    let delta = rect(unit.right() + 11., value_y - 10., 56., 21.);
    fill(ui, delta, 5, t.green.gamma_multiply(0.12));
    center(ui, delta.center().x, value_y, "−64%", strong(12.), t.green);
    let base = t.dim;
    if r.width() > 370. {
        let lx = r.right() - 171.;
        dot(ui, lx, value_y, 3., base);
        text(ui, lx + 9., value_y, "Control", sans(11.5), t.sub);
        dot(ui, lx + 78., value_y, 3., t.accent);
        text(ui, lx + 87., value_y, "Canary", sans(11.5), t.sub);
    }
    let plot = Rect::from_min_max(
        pos2(x + 32., value_y + if small { 21. } else { 35. }),
        r.right_bottom() - vec2(23., 30.),
    );
    let point = |i: usize, v: f32| {
        pos2(
            plot.left() + plot.width() * i as f32 / 39.,
            plot.bottom() - plot.height() * v / 300.,
        )
    };
    for value in [0, 100, 200, 300] {
        let y = point(0, value as f32).y;
        hline(ui, plot.left(), y, plot.width(), t.line);
        right(
            ui,
            plot.left() - 11.,
            y,
            &value.to_string(),
            mono(10.),
            t.dim,
        );
    }
    for (i, label) in ["14:05", "14:15", "14:25", "14:35"].iter().enumerate() {
        center(
            ui,
            point(i * 13, 0.).x,
            plot.bottom() + 15.,
            label,
            mono(10.),
            t.dim,
        );
    }
    let mut mesh = Mesh::default();
    for (i, &v) in CANARY.iter().enumerate() {
        mesh.colored_vertex(point(i, v), t.accent.gamma_multiply(0.29));
        mesh.colored_vertex(point(i, 0.), t.accent.gamma_multiply(0.015));
        if i > 0 {
            let n = i as u32 * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    ui.painter().add(Shape::mesh(mesh));
    for (values, c, width) in [(&CONTROL, base, 1.5), (&CANARY, t.accent, 2.25)] {
        let points = values
            .iter()
            .enumerate()
            .map(|(i, &v)| point(i, v))
            .collect();
        ui.painter().line(points, (width, c));
        let p = point(39, values[39]);
        dot(ui, p.x, p.y, 5., t.panel);
        dot(ui, p.x, p.y, 3., c);
    }
    if let Some(p) = response.hover_pos()
        && plot.contains(p)
    {
        let i = ((p.x - plot.left()) / plot.width() * 39.).round() as usize;
        let pos = point(i, CANARY[i]);
        vline(ui, pos.x, plot.top(), plot.height(), t.dim);
        dot(ui, pos.x, pos.y, 4., t.accent);
        let tip = rect(
            (pos.x - 80.).clamp(plot.left(), plot.right() - 160.),
            plot.top() + 4.,
            160.,
            25.,
        );
        fill(ui, tip, 5, t.text);
        center(
            ui,
            tip.center().x,
            tip.center().y,
            &format!("{} ms  /  {} ms", CONTROL[i], CANARY[i]),
            mono(11.),
            t.bg,
        );
    }
    response.clicked()
}
