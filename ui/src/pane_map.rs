use super::*;

impl Preview {
    pub(super) fn pane_map(&self, window: &Window) -> Div {
        let tab = &self.tabs[self.current];
        let area = self.area(window);
        let [width, height] = area.size();
        let scale = 0.52_f32.min(760. / width);
        let size = [width * scale, height * scale];
        let mut panes = Vec::new();
        tab.tree.arrange(
            Rect {
                min: [0.; 2],
                max: size,
            },
            &mut panes,
            &mut Vec::new(),
        );
        let mut map = div()
            .absolute()
            .left(px(area.min[0] + (width - size[0]) / 2. - 8.))
            .top(px(area.min[1] + (height - size[1]) / 2. - 8.))
            .w(px(size[0] + 16.))
            .h(px(size[1] + 16.))
            .bg(rgb(0x151515))
            .border_1()
            .border_color(rgb(0x555555))
            .rounded(px(13.))
            .shadow_xl();
        for (id, r) in panes {
            let pane = &self.panes[&id];
            let active = id == tab.focus;
            let border = if active { 2. } else { 1. };
            let show_status =
                self.jev_status && self.shown(extensions::Field::State) && !pane.agent.is_empty();
            let cell = at(Rect {
                min: r.min.map(|v| v + 11. - border),
                max: r.max.map(|v| v + 4. + border),
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .rounded(px(5. + border))
            .bg(rgb(if !active {
                0x262626
            } else if self.settings.sidebar_mode {
                0x1e2636
            } else {
                0x213628
            }))
            .border(px(border))
            .border_color(rgb(if !active {
                0x444444
            } else if self.settings.sidebar_mode {
                self.settings.colours.accent()
            } else {
                ACCENT
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(24.))
                    .px(px(6.))
                    .text_size(px(12.))
                    .line_height(px(23.))
                    .border_b_1()
                    .border_color(rgb(RULE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active { ACCENT } else { FG }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(pane.title.clone()),
                    )
                    .when(show_status, |d| {
                        let status = self.extensions.styled(self.pane_indicator(pane));
                        d.child(status.dot(("map-state", id)))
                    }),
            );
            let [w, h] = r.size();
            map = map.child(cell.when(w > 48. && h > 44., |d| {
                d.child(pane.miniature(((h - 28.) / 12.) as usize))
            }));
        }
        map
    }
}

impl Pane {
    fn miniature(&self, lines: usize) -> Div {
        // Drawing a second interactive pane would move its scroll anchor or resize its PTY.
        let body = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_end()
            .px(px(6.))
            .py(px(4.))
            .gap(px(4.))
            .text_size(px(8.5))
            .line_height(px(12.))
            .text_color(rgb(0xbcbcbc));
        if let Some(term) = &self.term {
            return body.font_family(chat::MONO).children(
                term.miniature(lines)
                    .map(|line| div().truncate().child(line)),
            );
        }
        let mut rows = Vec::new();
        for block in self
            .blocks
            .iter()
            .rev()
            .take(80)
            .filter(|b| !b.background && !b.work && !self.is_folded(b.seq))
            .take(lines.min(16))
        {
            if let Some(text) = block.miniature() {
                rows.push(
                    div()
                        .flex_none()
                        .line_clamp(3)
                        .overflow_hidden()
                        .when(block.user, |d| {
                            d.self_end()
                                .bg(rgb(0x3b3b3b))
                                .px(px(4.))
                                .rounded(px(3.))
                                .max_w(relative(0.86))
                        })
                        .child(text),
                );
            }
        }
        body.children(rows.into_iter().rev())
    }
}
