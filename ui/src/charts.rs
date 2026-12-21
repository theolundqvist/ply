use super::*;
use image::{Frame, RgbaImage};
use quota::{GOLD, bold, label, row, space, stamp};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

pub(crate) const DAY: i64 = 86_400_000;
pub(crate) const RESET: u32 = 0xc499ff;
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
    pub reset: bool,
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

#[derive(Default)]
pub(crate) struct Brush {
    bounds: Cell<(Pixels, Pixels)>,
    anchor: Cell<Option<Pixels>>,
}
impl Brush {
    fn clamp(&self, x: Pixels) -> Pixels {
        let (left, right) = self.bounds.get();
        x.clamp(left, right)
    }
    pub fn begin(&self, x: Pixels) {
        self.anchor.set(Some(self.clamp(x)));
    }
    pub fn finish(&self, x: Pixels) -> Option<(f64, f64)> {
        let a = self.anchor.take()?;
        let b = self.clamp(x);
        let (left, right) = self.bounds.get();
        if (a - b).abs() < px(4.) || right <= left {
            return None;
        }
        let ratio = |v: Pixels| f64::from((v - left) / (right - left));
        Some((ratio(a.min(b)), ratio(a.max(b))))
    }
}
#[derive(Clone)]
pub(crate) struct Chart {
    samples: Rc<[Sample]>,
    range: std::ops::Range<usize>,
    texture: Rc<RefCell<Option<Arc<RenderImage>>>>,
    markers: Rc<[usize]>,
    present: [bool; 6],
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
        let markers = samples
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                (s.marker || s.reset || (!daily && !bars && !s.note.is_empty())).then_some(i)
            })
            .collect();
        Self {
            range: 0..0,
            samples: samples.into(),
            texture: Default::default(),
            markers,
            present: [false; 6],
            keys,
            start,
            end,
            high: 1.,
            dollars,
            bars,
            daily,
        }
        .domain(start, end)
    }
    pub fn cumulative_cost(&self) -> Self {
        let mut parts = [0.; 6];
        let mut missing = false;
        let totals = self
            .samples
            .iter()
            .map(|sample| {
                for (sum, value) in parts.iter_mut().zip(sample.parts) {
                    *sum += value;
                }
                missing |= sample.missing;
                Sample {
                    time: sample.time,
                    parts,
                    missing,
                    ..Default::default()
                }
            })
            .collect();
        Self::new(totals, self.keys, true, false, false).domain(self.start, self.end)
    }

    fn running_cost(&self) -> bool {
        self.dollars && !self.bars && !self.daily
    }

    pub fn domain(mut self, start: i64, end: i64) -> Self {
        self.zoom(start, end);
        self
    }
    pub fn zoom(&mut self, start: i64, end: i64) {
        self.start = start;
        self.end = end;
        self.range = self.samples.partition_point(|s| s.time < start)
            ..self.samples.partition_point(|s| s.time <= end);
        if self.running_cost()
            && self.range.start > 0
            && self
                .samples
                .get(self.range.start)
                .is_none_or(|s| s.time > start)
        {
            self.range.start -= 1;
        }
        let mut peak = 0.0_f64;
        self.present = [false; 6];
        for s in &self.samples[self.range.clone()] {
            peak = peak.max(s.total());
            for (show, v) in self.present.iter_mut().zip(s.parts) {
                *show |= v > 0.;
            }
        }
        let step = 10_f64.powf(peak.max(0.000001).log10().floor() - 1.);
        self.high = if peak > 0. {
            (peak / step).ceil() * step
        } else {
            1.
        };
        self.texture = Default::default();
    }
    pub fn latest(&self) -> Option<f64> {
        self.samples[self.range.clone()]
            .last()
            .filter(|p| !p.missing)
            .map(Sample::total)
    }
    pub fn contains(&self, time: i64) -> bool {
        (self.start..=self.end).contains(&time)
    }
    pub fn has_points(&self, start: i64, end: i64) -> bool {
        self.samples
            .get(self.samples.partition_point(|p| p.time < start))
            .is_some_and(|p| p.time <= end)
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
            if !self.present[i] {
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
        let visible = &self.samples[self.range.clone()];
        if self.running_cost() {
            return visible[..visible.partition_point(|p| p.time <= t)].last();
        }
        let i = visible.partition_point(|p| p.time < t);
        visible[i.saturating_sub(1)..]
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
                    } else if self.running_cost() && s.missing {
                        format!("≥{}", amount(s.total(), true))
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
                    .text_color(rgb(if s.reset {
                        RESET
                    } else if s.marker {
                        GOLD
                    } else {
                        FG
                    }))
                    .child(s.note.clone()),
            );
        }
        if s.missing && !s.reset {
            let message = if self.bars || self.dollars {
                "Incomplete usage"
            } else {
                "No context reading"
            };
            tip = tip.child(small(message, GOLD));
        }
        tip
    }
    // Paint the static stacks once per viewport, not once per pointer event.
    fn raster(&self, width: usize, height: usize, scale: f32) -> Arc<RenderImage> {
        let mut image = RgbaImage::new(width as u32, height as u32);
        let buf = image.as_mut();
        let samples = &self.samples[self.range.clone()];
        let x = |s: &Sample| (self.ratio(s.time) * (width - 1) as f32).round() as usize;
        let bar = if self.daily {
            width as f32 * DAY as f32 / (self.end - self.start).max(DAY) as f32
        } else {
            width as f32 / samples.len().max(1) as f32
        };
        let bar = (bar.min(scale * if self.daily { 32. } else { 13. }) - scale)
            .round()
            .max(1.) as usize;
        for (i, s) in samples.iter().enumerate() {
            let center = x(s);
            let (left, right) = if self.running_cost() {
                (center, samples.get(i + 1).map_or(width, x))
            } else if self.bars || samples.len() == 1 {
                (
                    center.saturating_sub(bar / 2),
                    (center + bar.div_ceil(2)).min(width),
                )
            } else {
                let end = samples.get(i + 1).map_or(center + 1, x);
                (center, end.max(center + 1))
            };
            let mut bottom = height;
            let mut sum = 0.;
            for (part, &(_, ink)) in s.parts.iter().zip(self.keys) {
                if *part <= 0. {
                    continue;
                }
                sum += part;
                let top = height.saturating_sub((sum / self.high * height as f64).round() as usize);
                let pixel = (ink | 0xff000000).to_le_bytes();
                for y in top..bottom {
                    buf[(y * width + left) * 4..(y * width + right) * 4]
                        .as_chunks_mut::<4>()
                        .0
                        .fill(pixel);
                }
                bottom = top;
            }
            if s.missing && self.bars {
                let offset = ((height - 1) * width + center) * 4;
                buf[offset..offset + 4].copy_from_slice(&(GOLD | 0xff000000).to_le_bytes());
            }
        }
        Arc::new(RenderImage::new([Frame::new(image)]))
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
        let scale = k * w.scale_factor();
        let dim = (
            (plot * scale).round().max(1.) as usize,
            (height * scale).round().max(1.) as usize,
        );
        let mut image = self.texture.borrow_mut();
        if image.as_ref().is_none_or(|img| {
            img.size(0) != size(DevicePixels(dim.0 as i32), DevicePixels(dim.1 as i32))
        }) {
            *image = Some(self.raster(dim.0, dim.1, scale));
        }
        let area = Bounds::new(xy(LEFT, TOP), size(px(plot * k), px(height * k)));
        let _ = w.paint_image(
            area,
            area,
            Default::default(),
            image.as_ref().unwrap().clone(),
            0,
            false,
        );
        for &i in self.markers.iter().filter(|i| self.range.contains(i)) {
            let s = &self.samples[i];
            if s.reset {
                rect(w, x(s.time), TOP, 2., height, RESET);
                if !s.marker {
                    continue;
                }
            }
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
        if !self.daily
            && !self.bars
            && let Some(last) = self.samples[self.range.clone()]
                .last()
                .filter(|s| !s.missing && !s.marker)
        {
            let r = px(3. * k);
            let center = xy(x(last.time), y(last.total()));
            w.paint_quad(
                fill(
                    Bounds::new(center - point(r, r), size(r * 2., r * 2.)),
                    rgb(FG),
                )
                .corner_radii(r),
            );
        }
        if let Some(t) = focus.filter(|t| self.contains(*t)) {
            rect(w, x(t), TOP, 1., height, 0xe5e5e5);
        }
    }
    pub fn view(&self, width: f32, height: f32, focus: Option<i64>) -> Div {
        self.linked(width, height, focus, Rc::new(Cell::new(None)), None)
            .on_mouse_move(|_, w, _| w.refresh())
    }
    pub fn linked(
        &self,
        width: f32,
        height: f32,
        focus: Option<i64>,
        cursor: Rc<Cell<Option<i64>>>,
        brush: Option<Rc<Brush>>,
    ) -> Div {
        let mut graph = div()
            .w(unit(width))
            .h(unit(height + 36.))
            .relative()
            .flex_none()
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
        let input = brush.clone();
        graph.child(
            canvas(
                move |bounds, w, cx| {
                    let mouse = w.mouse_position();
                    let scale = f32::from(bounds.size.width) / width;
                    let ratio = (f32::from(mouse.x - bounds.left()) / scale - LEFT)
                        / (width - LEFT - RIGHT);
                    if let Some(input) = &input {
                        input.bounds.set((
                            bounds.left() + px(LEFT * scale),
                            bounds.right() - px(RIGHT * scale),
                        ));
                    }
                    let sample = if input.as_ref().is_none_or(|b| b.anchor.get().is_none())
                        && bounds.contains(&mouse)
                        && (0.0..=1.0).contains(&ratio)
                    {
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
                    if let Some(input) = &brush
                        && let Some(a) = input.anchor.get()
                    {
                        let b = input.clamp(w.mouse_position().x);
                        let k = f32::from(bounds.size.width) / width;
                        w.paint_quad(fill(
                            Bounds::new(
                                point(a.min(b), bounds.top() + px(TOP * k)),
                                size((a - b).abs(), px(height * k)),
                            ),
                            rgba(0x9bd9ff55),
                        ));
                    }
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
        if self.busy && !data["days"].is_array() {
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
        self.partial = n("unpriced") > 0 || n("errors") > 0;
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
        let accent = crate::Theme::current(cx).accent();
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
                small(name, if active { accent } else { FG })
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

#[cfg(test)]
mod tests {
    use super::{Chart, Sample};

    #[test]
    fn cumulative_spend_keeps_prior_charges_in_zoom_and_never_uses_future_costs() {
        let sample = |time, parts, missing| Sample {
            time,
            parts,
            missing,
            ..Default::default()
        };
        let mut chart = Chart::new(
            vec![
                sample(40, [0., 0., 4., 0., 0., 0.], false),
                sample(10, [1., 0., 0., 0., 0., 0.], false),
                sample(20, [0., 2., 0., 0., 0., 0.], false),
                sample(20, [0., 0., 0., 8., 0., 0.], false),
                sample(30, [0.; 6], true),
            ],
            &[
                ("Cached", 0),
                ("Uncached", 1),
                ("Output", 2),
                ("Unsplit", 3),
            ],
            true,
            true,
            false,
        )
        .cumulative_cost();
        assert_eq!(chart.nearest(19).unwrap().total(), 1.);
        assert_eq!(chart.nearest(20).unwrap().total(), 11.);
        chart.zoom(25, 40);
        let prior = chart.nearest(25).unwrap();
        assert_eq!(prior.parts, [1., 2., 0., 8., 0., 0.]);
        assert!(!prior.missing);
        let last = chart.nearest(40).unwrap();
        assert_eq!(last.parts, [1., 2., 4., 8., 0., 0.]);
        assert!(last.missing);
    }
}
