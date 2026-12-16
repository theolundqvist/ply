use super::*;
use quota::{GOLD, bold, label, row, space, stamp};
use std::{cell::Cell, rc::Rc};

pub(crate) const DAY: i64 = 86_400_000;
const LEFT: f32 = 63.;
const TOP: f32 = 10.;
const RIGHT: f32 = 8.;
const SOURCES: &[(&str, u32)] = &[
    ("OMP", 0x83c999),
    ("Claude Code", 0xe49971),
    ("Codex", 0x7baff1),
    ("Antigravity", 0xb29be8),
    ("Paseo", 0xdcc170),
];

#[derive(Default)]
pub(crate) struct Sample {
    pub time: i64,
    pub parts: [f64; 6],
    pub note: String,
    pub marker: bool,
    pub missing: bool,
}
impl Sample {
    fn total(&self) -> f64 {
        self.parts.iter().sum()
    }
}

pub(crate) fn amount(n: f64, usd: bool) -> String {
    if usd {
        if n > 0. && n < 0.01 {
            return format!("${n:.5}");
        }
        return format!("${n:.2}");
    }
    if n >= 1e6 {
        format!("{:.2}M", n / 1e6)
    } else if n >= 1000. {
        format!("{:.1}k", n / 1000.)
    } else {
        format!("{n:.0}")
    }
}
fn axis(n: f64, usd: bool) -> String {
    if usd && n < 1000. {
        amount(n, true)
    } else {
        format!("{}{}", if usd { "$" } else { "" }, amount(n, false))
    }
}
pub(crate) fn small(t: impl Into<SharedString>, ink: u32) -> Div {
    label(t, ink).text_size(unit(12.)).line_height(unit(17.))
}

#[derive(Clone)]
pub(crate) struct Chart {
    samples: Rc<[Sample]>,
    keys: &'static [(&'static str, u32)],
    start: i64,
    end: i64,
    high: f64,
    dollars: bool,
    bars: bool,
    daily: bool,
}
impl Chart {
    pub fn new(
        mut samples: Vec<Sample>,
        keys: &'static [(&'static str, u32)],
        dollars: bool,
        bars: bool,
        daily: bool,
    ) -> Self {
        samples.sort_by_key(|s| s.time);
        let start = samples.first().map_or(0, |s| s.time);
        let end = samples.last().map_or(0, |s| s.time);
        let peak = samples.iter().map(Sample::total).fold(0., f64::max);
        let step = 10_f64.powf(peak.max(0.000001).log10().floor() - 1.);
        let high = if peak > 0. {
            (peak / step).ceil() * step
        } else {
            1.
        };
        Self {
            samples: samples.into(),
            keys,
            start,
            end,
            high,
            dollars,
            bars,
            daily,
        }
    }
    pub fn domain(mut self, start: i64, end: i64) -> Self {
        self.start = start;
        self.end = end;
        self
    }
    fn ratio(&self, t: i64) -> f32 {
        if self.end <= self.start {
            0.5
        } else {
            ((t - self.start) as f64 / (self.end - self.start) as f64).clamp(0., 1.) as f32
        }
    }
    pub fn legend(&self) -> Div {
        let mut legend = div()
            .flex()
            .flex_wrap()
            .gap_x(unit(13.))
            .gap_y(unit(3.))
            .items_center();
        for (i, &(name, ink)) in self.keys.iter().enumerate() {
            if !self.samples.iter().any(|s| s.parts[i] > 0.) {
                continue;
            }
            legend = legend.child(
                div()
                    .flex()
                    .items_center()
                    .gap(unit(5.))
                    .child(div().size(unit(8.)).rounded(unit(2.)).bg(rgb(ink)))
                    .child(small(name, 0xcacaca)),
            );
        }
        legend
    }
    fn time_label(&self, time: i64, detail: bool) -> String {
        if self.daily {
            return jiff::Timestamp::from_millisecond(time)
                .map(|t| {
                    t.to_zoned(jiff::tz::TimeZone::UTC)
                        .strftime(if detail {
                            "%d %b %Y"
                        } else if self.end - self.start > 300 * DAY {
                            "%b %Y"
                        } else {
                            "%-d %b"
                        })
                        .to_string()
                })
                .unwrap_or_default();
        }
        stamp(
            time,
            if detail {
                "%-d %b %H:%M:%S"
            } else if self.end - self.start >= 2 * DAY {
                "%-d %b"
            } else if self.end - self.start < 120_000 {
                "%H:%M:%S"
            } else {
                "%H:%M"
            },
        )
    }
    fn nearest(&self, t: i64) -> Option<&Sample> {
        let i = self.samples.partition_point(|p| p.time < t);
        self.samples[i.saturating_sub(1)..]
            .iter()
            .take(2)
            .min_by_key(|p| p.time.abs_diff(t))
    }
    fn hint(&self, s: &Sample) -> Div {
        let mut tip = div()
            .flex()
            .flex_col()
            .gap(unit(3.))
            .p(unit(10.))
            .w(unit(if s.note.is_empty() { 218. } else { 320. }))
            .rounded(unit(6.))
            .shadow_md()
            .border_1()
            .border_color(rgb(0x505050))
            .bg(rgb(0x292929))
            .text_size(unit(13.))
            .line_height(unit(18.))
            .child(
                row()
                    .gap(unit(15.))
                    .child(bold(self.time_label(s.time, true)))
                    .child(space())
                    .child(bold(if s.missing && s.total() == 0. {
                        "—".to_owned()
                    } else {
                        amount(s.total(), self.dollars)
                    })),
            );
        for (i, &(name, ink)) in self.keys.iter().enumerate() {
            if s.parts[i] > 0. {
                tip = tip.child(
                    row()
                        .gap(unit(14.))
                        .child(small(name, ink))
                        .child(space())
                        .child(small(
                            if self.dollars {
                                amount(s.parts[i], true)
                            } else {
                                format!("{:.0}", s.parts[i])
                            },
                            FG,
                        )),
                );
            }
        }
        if !s.note.is_empty() {
            tip = tip.child(
                div()
                    .max_w(unit(320.))
                    .text_color(rgb(if s.marker { GOLD } else { FG }))
                    .child(s.note.clone()),
            );
        }
        if s.missing {
            tip = tip.child(small("Incomplete usage", GOLD));
        }
        tip
    }
    fn paint(
        &self,
        b: Bounds<Pixels>,
        width: f32,
        height: f32,
        focus: Option<i64>,
        w: &mut Window,
    ) {
        let k = f32::from(b.size.width) / width;
        let plot = width - LEFT - RIGHT;
        let x = |t| LEFT + self.ratio(t) * plot;
        let y = |v: f64| TOP + height * (1. - (v / self.high).clamp(0., 1.) as f32);
        let xy = |x: f32, y: f32| b.origin + point(px(x * k), px(y * k));
        let rect = |w: &mut Window, x: f32, y: f32, width: f32, h: f32, color: u32| {
            w.paint_quad(fill(
                Bounds::new(xy(x, y), size(px(width * k), px(h * k))),
                rgb(color),
            ))
        };
        for dx in [0., 0.5, 1.] {
            rect(w, LEFT, TOP + dx * height, plot, 1., 0x383838);
        }
        if self.bars || self.samples.len() == 1 {
            let bar = if self.daily {
                (plot * DAY as f32 / (self.end - self.start).max(DAY) as f32).clamp(1., 32.)
            } else {
                (plot / self.samples.len().max(1) as f32).clamp(1., 13.)
            };
            for s in self.samples.iter() {
                let mut sum = 0.;
                let left = x(s.time) - bar / 2.;
                let right = (left + (bar - 1.).max(1.)).min(LEFT + plot + 0.5);
                let left = left.max(LEFT - 0.5);
                let extent = (right - left).max(1.);
                for (i, &(_, ink)) in self.keys.iter().enumerate() {
                    let v = s.parts[i];
                    if v > 0. {
                        let top = y(sum + v);
                        rect(w, left, top, extent, (y(sum) - top).max(0.6), ink);
                        sum += v;
                    }
                }
                if s.missing {
                    rect(w, left, y(0.) - 2., extent, 2., GOLD);
                }
            }
        } else {
            for (i, &(_, ink)) in self.keys.iter().enumerate() {
                for part in self.samples.split(|s| s.missing && s.total() == 0.) {
                    if part.is_empty() || !part.iter().any(|s| s.parts[i] > 0.) {
                        continue;
                    }
                    let mut path = PathBuilder::fill();
                    let base = |s: &Sample| s.parts[..i].iter().sum::<f64>();
                    let top = |s: &Sample| y(base(s) + s.parts[i]);
                    path.move_to(xy(x(part[0].time), top(&part[0])));
                    for pair in part.windows(2) {
                        let right = x(pair[1].time);
                        path.line_to(xy(right, top(&pair[0])));
                        path.line_to(xy(right, top(&pair[1])));
                    }
                    let last = part.last().unwrap();
                    let end = (x(last.time) + 1.).min(LEFT + plot);
                    path.line_to(xy(end, top(last)));
                    path.line_to(xy(end, y(base(last))));
                    for pair in part.windows(2).rev() {
                        let right = x(pair[1].time);
                        path.line_to(xy(right, y(base(&pair[1]))));
                        path.line_to(xy(right, y(base(&pair[0]))));
                    }
                    path.line_to(xy(x(part[0].time), y(base(&part[0]))));
                    path.close();
                    if let Ok(p) = path.build() {
                        w.paint_path(p, rgb(ink));
                    }
                }
            }
        }
        for s in self
            .samples
            .iter()
            .filter(|s| s.marker || (!self.daily && !s.note.is_empty() && !self.bars))
        {
            let radius = if s.marker { 4. } else { 2. };
            let r = px(radius * k);
            let center = xy(x(s.time), y(s.total()));
            w.paint_quad(
                fill(
                    Bounds::new(center - point(r, r), size(r * 2., r * 2.)),
                    rgb(if s.marker { GOLD } else { 0xd6d6d6 }),
                )
                .corner_radii(r),
            );
        }
        if let Some(t) = focus {
            rect(w, x(t), TOP, 1., height, 0xe5e5e5);
        }
    }
    pub fn view(&self, width: f32, height: f32, focus: Option<i64>) -> Div {
        self.linked(width, height, focus, Rc::new(Cell::new(None)))
    }
    pub fn linked(
        &self,
        width: f32,
        height: f32,
        focus: Option<i64>,
        cursor: Rc<Cell<Option<i64>>>,
    ) -> Div {
        let mut graph = div()
            .w(unit(width))
            .h(unit(height + 36.))
            .relative()
            .flex_none()
            .on_mouse_move(|_, w, _| w.refresh())
            .hover(|d| d.bg(rgba(0xffffff03)));
        for i in 0..3 {
            let f = i as f32 / 2.;
            graph = graph.child(
                small(axis(self.high * (1. - f as f64), self.dollars), DIM)
                    .absolute()
                    .top(unit(TOP + f * height - 8.))
                    .left_0()
                    .w(unit(LEFT - 8.))
                    .text_right(),
            );
        }
        let ticks = if self.end == self.start {
            0
        } else {
            ((width - LEFT) / 118.).clamp(2., 8.) as i64
        };
        let mut prior = String::new();
        for i in 0..=ticks {
            let t = self.start + (self.end - self.start) * i / ticks.max(1);
            let text = self.time_label(t, false);
            if text == prior {
                continue;
            }
            prior.clone_from(&text);
            graph = graph.child(
                small(text, DIM)
                    .absolute()
                    .top(unit(TOP + height + 6.))
                    .left(unit(
                        (LEFT + self.ratio(t) * (width - LEFT - RIGHT) - 39.).min(width - 78.),
                    ))
                    .w(unit(78.))
                    .text_center(),
            );
        }
        let chart = self.clone();
        let active = cursor.clone();
        graph.child(
            canvas(
                move |bounds, w, cx| {
                    let mouse = w.mouse_position();
                    let scale = f32::from(bounds.size.width) / width;
                    let ratio = (f32::from(mouse.x - bounds.left()) / scale - LEFT)
                        / (width - LEFT - RIGHT);
                    let sample = if bounds.contains(&mouse) && (0.0..=1.0).contains(&ratio) {
                        let t =
                            chart.start + ((chart.end - chart.start) as f64 * ratio as f64) as i64;
                        chart.nearest(t)
                    } else {
                        None
                    };
                    let hint = sample.map(|s| {
                        active.set(Some(s.time));
                        let mut el = chart.hint(s).into_any_element();
                        let extent = el.layout_as_root(
                            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                            w,
                            cx,
                        );
                        let x = if mouse.x + extent.width + px(14.) > bounds.right() {
                            mouse.x - extent.width - px(12.)
                        } else {
                            mouse.x + px(12.)
                        };
                        let y = (bounds.center().y - extent.height / 2.)
                            .max(px(4.))
                            .min((w.viewport_size().height - extent.height).max(px(4.)));
                        el.prepaint_at(point(x.max(bounds.left()), y), w, cx);
                        (s.time, el)
                    });
                    (chart, hint)
                },
                move |bounds, (chart, hint), w, cx| {
                    chart.paint(bounds, width, height, cursor.get().or(focus), w);
                    if chart.bars || chart.daily {
                        cursor.set(None);
                    }
                    if let Some((_, mut hint)) = hint {
                        hint.paint(w, cx);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

#[derive(Default)]
pub(crate) struct Spend {
    pub busy: bool,
    pub revision: u64,
    charts: Option<[Chart; 2]>,
    total: Option<f64>,
    detail: String,
    partial: bool,
    pub cumulative: bool,
}
impl Spend {
    pub fn receive(&mut self, mut reply: Value) {
        self.busy = reply["ok"]["busy"] == true;
        if let Some(error) = reply["error"]
            .as_str()
            .or_else(|| reply["ok"]["data"]["error"].as_str())
        {
            self.detail = error.to_owned();
            self.partial = true;
            return;
        }
        self.revision = reply["ok"]["revision"].as_u64().unwrap_or_default();
        let data = reply["ok"]["data"].take();
        if data.is_null() {
            return;
        }
        let n = |key: &str| data[key].as_u64().unwrap_or_default();
        if data["total"].is_number() {
            self.total = data["total"].as_f64();
        }
        let mut notes = Vec::new();
        if self.busy {
            notes.push(format!("Reading {} / {}", n("scanned"), n("files")));
        }
        if n("unpriced") > 0 {
            notes.push(format!("{} unpriced", n("unpriced")));
        }
        if n("errors") > 0 {
            notes.push(format!("{} unreadable", n("errors")));
        }
        if let Some(v) = data["undated"].as_f64().filter(|v| *v > 0.) {
            notes.push(format!("${v:.2} undated"));
        }
        self.partial = self.busy || n("unpriced") > 0 || n("errors") > 0;
        self.detail = notes.join(" · ");
        if self.busy && !data["days"].is_array() {
            return;
        }
        let mut days: Vec<_> = live::rows(&data["days"])
            .iter()
            .filter_map(|d| {
                Some(Sample {
                    time: d["day"].as_i64()?,
                    parts: ["omp", "claude", "codex", "agy", "paseo", "unknown"]
                        .map(|key| d[key].as_f64().unwrap_or_default()),
                    ..Default::default()
                })
            })
            .collect();
        days.sort_by_key(|p| p.time);
        let mut sums = [0.; 6];
        let cumulative = days
            .iter()
            .map(|d| {
                for (sum, n) in sums.iter_mut().zip(d.parts) {
                    *sum += n;
                }
                Sample {
                    time: d.time,
                    parts: sums,
                    ..Default::default()
                }
            })
            .collect();
        self.charts = (!days.is_empty()).then(|| {
            [
                Chart::new(days, SOURCES, true, true, true),
                Chart::new(cumulative, SOURCES, true, false, true),
            ]
        });
    }
    pub fn panel(&self, width: f32, height: f32, cx: &Context<Preview>) -> Div {
        let mut header = row()
            .gap(unit(10.))
            .h(unit(42.))
            .child(bold("Total spend"))
            .child(
                bold(self.total.map_or_else(
                    || "—".into(),
                    |v| format!("{}${v:.2}", if self.partial { "≥" } else { "" }),
                ))
                .text_size(unit(18.)),
            )
            .when(width > 475., |d| {
                d.child(small("API equivalent · UTC", DIM))
            })
            .child(space());
        for (i, name) in ["Daily", "Cumulative"].into_iter().enumerate() {
            let active = self.cumulative == (i == 1);
            header = header.child(
                small(name, if active { ACCENT } else { FG })
                    .id(name)
                    .cursor_pointer()
                    .px(unit(7.))
                    .py(unit(3.))
                    .rounded(unit(4.))
                    .when(active, |d| d.bg(rgb(0x303b32)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.imports.spend.cumulative = i == 1;
                        cx.notify();
                    })),
            );
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .pb(unit(9.))
            .child(header);
        if let Some(charts) = &self.charts {
            let chart = &charts[self.cumulative as usize];
            panel = panel
                .child(chart.view(width, height, None))
                .child(chart.legend());
        } else {
            panel = panel.child(
                small(
                    if self.busy || self.revision == 0 {
                        "Reading local history…"
                    } else {
                        "No dated spend available"
                    },
                    DIM,
                )
                .py(unit(10.)),
            );
        }
        if !self.detail.is_empty() {
            panel = panel.child(
                small(self.detail.clone(), if self.partial { GOLD } else { DIM }).truncate(),
            );
        }
        panel
    }
}
