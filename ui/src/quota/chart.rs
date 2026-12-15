use super::*;

const WEEK: i64 = 7 * DAY;
const HOUR: i64 = DAY / 24;

struct Plot {
    now: i64,
    width: f32,
    high: f64,
    future: i64,
    resets: Vec<i64>,
    relative: bool,
    color: u32,
}

impl Plot {
    fn start(&self) -> f32 {
        35.
    }
    fn end(&self) -> f32 {
        self.width - 9.
    }
    fn present(&self) -> f32 {
        if self.future == 0 {
            self.end()
        } else {
            self.end() - ((self.end() - self.start()) / 8.).max(48.)
        }
    }
    fn x(&self, t: i64) -> f32 {
        // The shaded upcoming strip has its own labeled time scale.
        let origin = self.present();
        let scale = if t > self.now {
            (self.end() - origin) / self.future as f32
        } else {
            (origin - self.start()) / WEEK as f32
        };
        origin + (t - self.now) as f32 * scale
    }

    fn reset_width(&self) -> f32 {
        if self.relative { 62. } else { 38. }
    }

    fn axes(&self, mut graph: Div) -> Div {
        for (i, tick) in [self.high, self.high / 2., 0.].into_iter().enumerate() {
            graph = graph.child(
                label(tick.to_string(), DIM)
                    .absolute()
                    .top(unit(14. + i as f32 * 56.))
                    .left_0()
                    .w(unit(29.))
                    .text_right(),
            );
        }
        let width = self.reset_width();
        let spacing = width + 6.;
        let mut last = -spacing;
        let left = |t| (self.x(t) - width / 2.).min(self.width - width);
        let next = self
            .resets
            .iter()
            .find(|&&t| t > self.now)
            .map(|&t| left(t));
        for &t in &self.resets {
            let x = left(t);
            if t <= self.now && (x - last < spacing || next.is_some_and(|n| n - x < spacing)) {
                continue;
            }
            graph = graph.child(
                label(reset_time(t, self.now, self.relative, "%H:%M"), GOLD)
                    .absolute()
                    .left(unit(x))
                    .top_0()
                    .w(unit(width))
                    .text_center(),
            );
            if t > self.now {
                break;
            }
            last = x;
        }
        let tick = |x: f32, text: String, ink| {
            label(text, ink)
                .absolute()
                .top(unit(141.))
                .left(unit((x - 22.).min(self.width - 44.)))
                .w(unit(44.))
                .text_center()
        };
        let step = if self.present() - self.start() >= 335. {
            1
        } else {
            2
        };
        for day in (0..=7 - step).step_by(step as usize) {
            let t = self.now - (7 - day) * DAY;
            graph = graph.child(tick(self.x(t), stamp(t, "%-d %b"), DIM));
        }
        graph = graph.child(tick(self.present(), "Now".into(), FG));
        if self.future > 0 {
            let span = if self.future >= DAY {
                format!("+{}d", self.future / DAY)
            } else {
                format!("+{}h", self.future / HOUR)
            };
            graph = graph.child(tick(self.end() + 5., span, GOLD));
        }
        graph
    }

    fn readout(&self, x: f32, y: f32, samples: &[Value]) -> Option<(f32, String)> {
        let radius = if y < 20. { self.reset_width() / 2. } else { 5. };
        if let Some(&t) = self
            .resets
            .iter()
            .min_by(|&&a, &&b| (self.x(a) - x).abs().total_cmp(&(self.x(b) - x).abs()))
            .filter(|&&t| (self.x(t) - x).abs() <= radius)
        {
            let event = if t > self.now { "Resets" } else { "Reset" };
            let time = reset_time(t, self.now, self.relative, "%a %-d %b %H:%M %Z");
            return Some((self.x(t), format!("{event}  ·  {time}")));
        }
        if x < self.start() || x > self.present() {
            return None;
        }
        let time = self.now
            - ((self.present() - x) / (self.present() - self.start()) * WEEK as f32) as i64;
        let i = samples.partition_point(|p| p[0].as_i64() < Some(time));
        let sample = samples[i.saturating_sub(1)..]
            .iter()
            .take(2)
            .filter_map(|p| Some((p[0].as_i64()?, p[1].as_f64())))
            .min_by_key(|(t, _)| t.abs_diff(time));
        let (t, value) = sample
            .filter(|(t, _)| (self.x(*t) - x).abs() <= 3.)
            .unwrap_or((time, None));
        let amount = value.map_or_else(|| "No sample".into(), |v| format!("{v:.2} remaining"));
        Some((
            self.x(t),
            format!("{}  ·  {amount}", stamp(t, "%-d %b %H:%M %Z")),
        ))
    }

    fn paint(&self, bounds: Bounds<Pixels>, samples: &[Value], hover: Option<f32>, w: &mut Window) {
        let scale = f32::from(bounds.size.width) / self.width;
        let height = 112.;
        let xy = |x, y| bounds.origin + point(px(x * scale), px((22. + y * height) * scale));
        for y in [0., 0.5, 1.] {
            let extent = size(px((self.end() - self.start()) * scale), px(scale));
            w.paint_quad(fill(Bounds::new(xy(self.start(), y), extent), rgb(LINE)));
        }
        let split = self.resets.partition_point(|&t| t <= self.now);
        for (resets, ink) in [
            (&self.resets[..split], 0x665f50),
            (&self.resets[split..], 0xb4915d),
        ] {
            if resets.is_empty() {
                continue;
            }
            let mut path =
                PathBuilder::stroke(px(scale)).dash_array(&[px(3. * scale), px(4. * scale)]);
            for &t in resets {
                let x = self.x(t);
                path.move_to(xy(x, 0.));
                path.line_to(xy(x, 1.));
            }
            if let Ok(path) = path.build() {
                w.paint_path(path, rgb(ink));
            }
        }
        for (x, ink) in [
            ((self.future > 0).then(|| self.present()), 0x787878),
            (hover, SOFT),
        ] {
            if let Some(x) = x {
                let extent = size(px(scale), px(height * scale));
                w.paint_quad(fill(Bounds::new(xy(x, 0.), extent), rgb(ink)));
            }
        }
        let dot = |w: &mut Window, p: Point<Pixels>, radius: f32| {
            let r = px(radius * scale);
            w.paint_quad(
                fill(
                    Bounds::new(p - point(r, r), size(r * 2., r * 2.)),
                    rgb(self.color),
                )
                .corner_radii(r),
            );
        };
        let mut curve = PathBuilder::stroke(px(1.9 * scale));
        let mut last = None;
        let mut connected = false;
        for sample in samples {
            let Some(t) = sample[0]
                .as_i64()
                .filter(|t| (self.now - WEEK..=self.now).contains(t))
            else {
                continue;
            };
            let Some(value) = sample[1].as_f64() else {
                if let Some(p) = last.take()
                    && !connected
                {
                    dot(w, p, 2.);
                }
                continue;
            };
            let p = xy(self.x(t), 1. - (value / self.high) as f32);
            connected = last.is_some();
            if connected {
                curve.line_to(p);
            } else {
                curve.move_to(p);
            }
            last = Some(p);
        }
        if let Ok(path) = curve.build() {
            w.paint_path(path, rgb(self.color));
        }
        if let Some(p) = last {
            dot(w, p, 3.5);
        }
    }
}

impl Pool<'_> {
    pub(super) fn chart(&self, width: f32, cx: &Context<Preview>) -> Div {
        let samples = rows(&self.series["points"]);
        let peak = samples
            .iter()
            .filter_map(|p| p[1].as_f64())
            .reduce(f64::max);
        let now = self.now;
        let mut resets: Vec<_> = rows(&self.series["resets"])
            .iter()
            .filter_map(Value::as_i64)
            .chain(
                self.accounts
                    .iter()
                    .filter(|a| a.status.is_none())
                    .filter_map(|a| a.reset),
            )
            .filter(|t| (now - WEEK..=now + WEEK).contains(t))
            .collect();
        resets.sort_unstable();
        resets.dedup();
        let horizon = (resets.last().copied().unwrap_or(now) - now).max(0);
        let tick = if horizon >= DAY { DAY } else { HOUR };
        let plot = Plot {
            width,
            now,
            resets,
            relative: self.usage.relative,
            color: self.color,
            high: self.capacity.max(peak.unwrap_or_default().ceil()).max(1.),
            future: (horizon + tick - 1) / tick * tick,
        };
        let mut graph = div()
            .relative()
            .flex_none()
            .w(unit(width))
            .h(unit(168.))
            .text_size(unit(12.))
            .line_height(unit(16.))
            .hover(|d| d.bg(rgba(0xffffff03)))
            .on_mouse_move(|_, w, _| w.refresh());
        if plot.future > 0 {
            graph = graph.child(
                div()
                    .absolute()
                    .left(unit(plot.present()))
                    .w(unit(plot.end() - plot.present()))
                    .top(unit(22.))
                    .h(unit(112.))
                    .bg(rgba(0xe7be8209)),
            );
        }
        graph = plot.axes(graph);
        if peak.is_none() {
            graph = graph.child(
                label("No samples", DIM)
                    .absolute()
                    .top(unit(58.))
                    .w_full()
                    .text_center(),
            );
        }
        let view = cx.weak_entity();
        let key = self.key;
        graph.child(
            canvas(
                move |bounds, w, cx| {
                    let mouse = w.mouse_position();
                    let hover = if bounds.contains(&mouse)
                        && let Some(view) = view.upgrade()
                    {
                        let scale = f32::from(bounds.size.width) / width;
                        let offset = mouse - bounds.origin;
                        let points = rows(&view.read(cx).quota.series(key)["points"]);
                        plot.readout(
                            f32::from(offset.x) / scale,
                            f32::from(offset.y) / scale,
                            points,
                        )
                    } else {
                        None
                    };
                    let hint = hover.map(|(x, text)| {
                        let mut hint = bubble(text.into()).into_any_element();
                        let size = hint.layout_as_root(
                            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                            w,
                            cx,
                        );
                        let left = (mouse.x + px(10.))
                            .min(bounds.right() - size.width)
                            .max(bounds.left());
                        let top = bounds.top()
                            + bounds.size.height
                                * if mouse.y > bounds.center().y {
                                    0.2
                                } else {
                                    0.56
                                };
                        hint.prepaint_at(point(left, top), w, cx);
                        (x, hint)
                    });
                    (view, plot, hint)
                },
                move |bounds, (view, plot, hint), w, cx| {
                    if let Some(view) = view.upgrade() {
                        let points = rows(&view.read(cx).quota.series(key)["points"]);
                        plot.paint(bounds, points, hint.as_ref().map(|(x, _)| *x), w);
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
