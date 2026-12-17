use super::*;

pub(super) struct Slider {
    min: u16,
    max: u16,
    step: u16,
    track: std::cell::Cell<Bounds<Pixels>>,
    dragging: bool,
    channel: usize,
}

impl Slider {
    pub fn new(page: Page) -> Option<Self> {
        let (min, max, step) = match page {
            Font => (12, 32, 1),
            PreferredContext | HardContext => (10, 1000, 10),
            LineSpacing => (100, 250, 5),
            StatusBarScale => (60, 200, 5),
            ChatWidth => (600, 2400, 50),
            Colour(_) => (0, 255, 1),
            _ => return None,
        };
        Some(Self {
            min,
            max,
            step,
            track: Default::default(),
            dragging: false,
            channel: 0,
        })
    }

    pub fn cycle(&mut self, forward: bool) {
        self.channel = (self.channel + if forward { 1 } else { 2 }) % 3;
    }
    fn shift(&self) -> usize {
        16 - self.channel * 8
    }

    fn at(&self, x: Pixels) -> u16 {
        let b = self.track.get();
        let position = ((x - b.left()) / b.size.width).clamp(0., 1.);
        self.min
            + self.step * (position * f32::from((self.max - self.min) / self.step)).round() as u16
    }
}

impl Palette {
    fn hex(&self, cx: &App) -> Option<u32> {
        let value = self.input.read(cx).value().trim();
        let value = value.strip_prefix('#').unwrap_or(value);
        if value.len() != 6 || !value.as_bytes().iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(value, 16).ok()
    }
    fn typed(&self, cx: &App) -> Option<u16> {
        let value = self.input.read(cx).value().trim();
        match self.page {
            Font => value.parse().ok().filter(|v| (1..=256).contains(v)),
            StatusBarScale => value
                .trim_end_matches('%')
                .parse()
                .ok()
                .filter(|v| (50..=300).contains(v)),
            ChatWidth => value
                .parse()
                .ok()
                .filter(|&v| v == 0 || (400..=4000).contains(&v)),
            PreferredContext | HardContext => value
                .strip_suffix(['k', 'K'])
                .or_else(|| value.strip_suffix("000"))?
                .parse()
                .ok()
                .filter(|&n| n > 0),
            Colour(_) => Some(((self.hex(cx)? >> self.slider.as_ref()?.shift()) & 255) as u16),
            LineSpacing => {
                let n = value.parse::<f32>().ok()?;
                (0.5..=10.).contains(&n).then(|| (n * 100.).round() as u16)
            }
            _ => None,
        }
    }

    fn set(&self, value: u16, cx: &mut App) {
        let text = if let Colour(i) = self.page {
            let shift = self.slider.as_ref().unwrap().shift();
            let base = self.hex(cx).unwrap_or_else(|| Theme::current(cx).0[i]);
            let rgb = base & !(255 << shift) | ((value as u32) << shift);
            format!("#{rgb:06X}")
        } else if matches!(self.page, PreferredContext | HardContext) {
            format!("{value}000")
        } else if self.page == LineSpacing {
            format!("{:.2}", value as f32 / 100.)
        } else {
            value.to_string()
        };
        self.set_text(text, cx);
    }
    fn set_text(&self, text: String, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            let end = text.len();
            input.restore(text, 0..end, false, vec![], cx);
        });
    }

    pub(super) fn nudge(&self, forward: bool, pref: &Preferences, cx: &mut App) {
        let slider = self.slider.as_ref().unwrap();
        let value = self.typed(cx).unwrap_or_else(|| match self.page {
            Font => pref.font,
            StatusBarScale => pref.status_bar_scale,
            ChatWidth => pref.chat_width,
            PreferredContext | HardContext => slider.min,
            Colour(i) => ((pref.colours.0[i] >> slider.shift()) & 255) as u16,
            _ => pref.spacing,
        });
        let value = if forward {
            value.saturating_add(slider.step)
        } else {
            value.saturating_sub(slider.step)
        };
        // Full width sits one step below the narrowest limit.
        let value = match (self.page == ChatWidth, forward) {
            (true, true) => value.max(slider.min),
            (true, false) if value < slider.min => 0,
            _ => value,
        };
        if (self.page == Font && (1..=256).contains(&value))
            || (self.page == LineSpacing && (50..=1000).contains(&value))
            || (self.page == StatusBarScale && (50..=300).contains(&value))
            || (self.page == ChatWidth && (value == 0 || (400..=4000).contains(&value)))
            || (matches!(self.page, PreferredContext | HardContext) && value > 0)
            || (matches!(self.page, Colour(_)) && value <= 255)
        {
            self.set(value, cx);
        }
    }

    fn drag_slider(&mut self, x: Pixels, down: bool, cx: &mut App) {
        let Some(slider) = self.slider.as_mut().filter(|s| s.dragging) else {
            return;
        };
        slider.dragging = down;
        let value = slider.at(x);
        if self.typed(cx) != Some(value) {
            self.set(value, cx);
        }
    }
}

impl Preview {
    pub(crate) fn preview_colours(&self, cx: &App) -> Theme {
        let mut theme = self.settings.colours;
        if let Some(menu) = &self.panel
            && let Colour(i) = menu.page
            && let Some(hex) = menu.hex(cx)
        {
            theme.0[i] = hex;
        }
        theme
    }
    pub(crate) fn bar_scale(&self, cx: &App) -> f32 {
        let percent = self
            .panel
            .as_ref()
            .filter(|m| m.page == StatusBarScale)
            .and_then(|m| m.typed(cx))
            .unwrap_or(self.settings.status_bar_scale);
        f32::from(percent) / 100.
    }
    pub(crate) fn chat_inset(&self, zoomed: bool, width: f32, cx: &App) -> f32 {
        let limit = self
            .panel
            .as_ref()
            .filter(|m| m.page == ChatWidth)
            .and_then(|m| m.typed(cx))
            .unwrap_or(self.settings.chat_width);
        self.settings.chat_inset(limit, zoomed, width)
    }
    pub(crate) fn chat_type(&self, cx: &App) -> (f32, f32) {
        let mut size = self.settings.font;
        let mut spacing = self.settings.spacing;
        if let Some(menu) = &self.panel
            && matches!(menu.page, Font | LineSpacing)
            && let Some(n) = menu.typed(cx)
        {
            if menu.page == Font {
                size = n;
            } else {
                spacing = n;
            }
        }
        (size as f32, size as f32 * spacing as f32 / 100.)
    }

    pub(super) fn save_type(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.panel else { return };
        let Some(n) = menu.typed(cx) else { return };
        match menu.page {
            Colour(_) => self.settings.colours = self.preview_colours(cx),
            Font => self.settings.font = n,
            StatusBarScale => self.settings.status_bar_scale = n,
            ChatWidth => self.settings.chat_width = n,
            PreferredContext | HardContext => {
                let (id, op) = if menu.page == HardContext {
                    (live::HARD_CONTEXT, "hard-context")
                } else {
                    (live::CONTEXT_LIMIT, "preferred-context")
                };
                if self.tx.send((id, json!({"op":op,"thousands":n}))).is_err() {
                    self.error = Some("Server disconnected".into());
                    return;
                }
                self.panel = None;
                self.refocus(w, cx);
                return;
            }
            _ => self.settings.spacing = n,
        }
        if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
            self.error = Some(e.to_string().into());
        }
        self.panel = None;
        self.refocus(w, cx);
    }

    pub(super) fn slider_panel(
        &self,
        menu: &Palette,
        slider: &Slider,
        cx: &mut Context<Self>,
    ) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let view = cx.weak_entity();
        let typed = menu.typed(cx);
        let colour = matches!(menu.page, Colour(_));
        let fraction = (f32::from(typed.unwrap_or(slider.min)) - f32::from(slider.min))
            / f32::from(slider.max - slider.min);
        let pos = relative(fraction.clamp(0., 1.));
        let track = div()
            .relative()
            .flex_1()
            .h(unit(32.))
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top(unit(14.))
                    .w_full()
                    .h(unit(4.))
                    .rounded_full()
                    .bg(rgb(RULE))
                    .child(div().h_full().w(pos).rounded_full().bg(rgb(accent))),
            )
            .child(
                div()
                    .absolute()
                    .top(unit(9.))
                    .left(pos)
                    .ml(unit(-7.))
                    .size(unit(14.))
                    .rounded_full()
                    .bg(rgb(accent)),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        if let Some(v) = view.upgrade()
                            && let Some(s) =
                                v.read(cx).panel.as_ref().and_then(|p| p.slider.as_ref())
                        {
                            s.track.set(b);
                        }
                        let motion = view.clone();
                        w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && e.pressed_button == Some(MouseButton::Left)
                            {
                                let _ = motion.update(cx, |v, cx| {
                                    if let Some(p) = &mut v.panel {
                                        p.drag_slider(e.position.x, true, cx);
                                    }
                                });
                            }
                        });
                        w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                                let _ = view.update(cx, |v, cx| {
                                    if let Some(p) = &mut v.panel {
                                        p.drag_slider(e.position.x, false, cx);
                                    }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, _, cx| {
                    let menu = v.panel.as_mut().unwrap();
                    menu.slider.as_mut().unwrap().dragging = true;
                    menu.drag_slider(e.position.x, true, cx);
                    cx.stop_propagation();
                }),
            );
        let context = matches!(menu.page, PreferredContext | HardContext);
        let field = div()
            .flex()
            .gap(unit(4.))
            .px(unit(8.))
            .py(unit(4.))
            .w(unit(if context {
                128.
            } else if colour {
                110.
            } else {
                84.
            }))
            .min_w_0()
            .rounded(unit(5.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(if typed.is_some() { RULE } else { 0xf48282 }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(menu.input.clone()),
            )
            .child(div().text_color(rgb(DIM)).child(if colour {
                ""
            } else if context {
                "tokens"
            } else if matches!(menu.page, Font | ChatWidth) {
                "px"
            } else if menu.page == StatusBarScale {
                "%"
            } else {
                "×"
            }));
        let card = div()
            .id("typography")
            .text_color(rgb(FG))
            .occlude()
            .w(unit(if context {628.} else if colour { 556. } else { 502. }))
            .max_w(relative(0.96))
            .bg(rgb(0x252525))
            .rounded(unit(11.))
            .border_1()
            .border_color(rgb(0x505050))
            .shadow_lg()
            .text_size(unit(15.))
            .line_height(unit(21.))
            .px(unit(16.))
            .py(unit(12.))
            .when(colour, |d| {
                let hex = menu.hex(cx).unwrap_or_default();
                let mut channels = div()
                    .flex()
                    .gap(unit(12.))
                    .items_center()
                    .mb(unit(10.))
                    .child(
                        div()
                            .size(unit(23.))
                            .rounded(unit(5.))
                            .bg(rgb(hex))
                            .border_1()
                            .border_color(rgb(RULE)),
                    );
                for (i, label) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                    let channel = (hex >> (16 - i * 8)) & 255;
                    channels = channels.child(
                        div()
                            .id(("channel", i))
                            .cursor_pointer()
                            .text_color(rgb(if i == slider.channel { accent } else { DIM }))
                            .child(format!("{label} {channel}"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.panel.as_mut().unwrap().slider.as_mut().unwrap().channel = i;
                                cx.notify();
                            })),
                    );
                }
                d.child(
                    channels.child(div().flex_1()).child(
                        div()
                            .text_color(rgb(DIM))
                            .text_size(unit(13.))
                            .child("Tab  Channel"),
                    ),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(unit(18.))
                    .items_center()
                    .child(menu.page.title())
                    .child(track)
                    .child(field),
            )
            .when(context, |d|d.child(div().text_size(unit(13.)).text_color(rgb(DIM)).child(
                match typed {
                    None=>"Use multiples of 1,000 tokens, e.g. 300000 or 300k.".to_owned(),
                    Some(_) if menu.page==HardContext=>"Tells the agent to compact now. Earlier if the model has less room.".to_owned(),
                    Some(v)=>format!("Reminder at {} tokens. Larger idle chats compact before estimated cache expiry.",u32::from(v)*900),
                }
            )))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .mt(unit(6.))
                    .text_size(unit(13.))
                    .text_color(rgb(DIM))
                    .child(if typed.is_none() {
                        if colour {
                            "Enter #RRGGBB"
                        } else if context {
                            "Enter a whole number"
                        } else if menu.page == Font {
                            "Enter 1–256 px"
                        } else if menu.page == ChatWidth {
                            "Enter 400–4000 px, or 0 for full width"
                        } else if menu.page == StatusBarScale {
                            "Enter 50–300%"
                        } else {
                            "Enter 0.50–10.00×"
                        }
                    } else if menu.page == ChatWidth && typed == Some(0) {
                        "Full width  ·  L / → to set a limit"
                    } else if menu.page == ChatWidth {
                        "H / L   or   ← / →   ·   0 for full width"
                    } else {
                        "H / L   or   ← / →"
                    })
                    .child(
                        div().flex().gap(unit(14.)).child("Esc  Cancel").child(
                            div()
                                .id("save-type")
                                .when(typed.is_some(), |d| {
                                    d.text_color(rgb(accent))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|v, _, w, cx| v.save_type(w, cx)))
                                })
                                .child("Enter  Save"),
                        ),
                    ),
            );
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_end()
            .pb(unit(54.))
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, w, cx| {
                    v.save_type(w, cx);
                    cx.stop_propagation();
                }),
            ))
            .child(card)
    }
}
