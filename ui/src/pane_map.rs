use super::*;

// Only the detached prepaint pass uses miniature geometry; the live lists, editors and PTYs keep their own state.
struct Scale(f32);
impl Global for Scale {}

pub(super) fn scale(cx: &App) -> Option<f32> {
    cx.try_global::<Scale>().map(|s| s.0)
}

pub(super) fn header(title: SharedString, active: bool) -> Div {
    div()
        .flex_none()
        .truncate()
        .px(px(6.))
        .text_size(px(12.))
        .line_height(px(23.))
        .border_b_1()
        .border_color(rgb(RULE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(if active { ACCENT } else { FG }))
        .child(title)
}

impl Preview {
    pub(super) fn pane_map(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let area = self.area(window);
        let [width, height] = area.size();
        let factor = 0.52_f32.min(920. / width);
        let rem = window.rem_size() * factor;
        let mut panes = Vec::new();
        let tab = &self.tabs[self.current];
        tab.tree.arrange(area, &mut panes, &mut Vec::new());
        let scaled = |p: [f32; 2]| [p[0] * factor, (p[1] - area.min[1]) * factor];
        for (_, r) in &mut panes {
            r.min = scaled(r.min).map(f32::round);
            r.max = scaled(r.max).map(f32::round);
            for axis in 0..2 {
                if r.min[axis] > 0. {
                    r.min[axis] = (r.min[axis] + 1.).min(r.max[axis]);
                }
            }
        }
        let focus = tab.focus;
        let outline = panes.iter().find(|p| p.0 == focus).unwrap().1;
        let draw = cx.processor(move |view, _: (), w, cx| {
            let (font_size, line_height) = view.chat_type(cx);
            let mut workspace = div()
                .id("unzoomed")
                .relative()
                .size_full()
                .overflow_hidden()
                .bg(rgb(0x606060))
                .text_size(unit(font_size))
                .line_height(unit(line_height));
            let bar = view.bar_scale(cx);
            for &(id, r) in &panes {
                let content = if let Some(term) = &mut view.panes.get_mut(&id).unwrap().term {
                    term.render(id, r, (focus == id, bar), None, w, cx)
                        .into_any_element()
                } else {
                    view.panes[&id].draw(id, r, w, view, cx).into_any_element()
                };
                workspace = workspace.child(content);
            }
            workspace.into_any_element()
        });
        let size = scaled(area.max);
        div()
            .absolute()
            .left(px((width - size[0]) / 2. - 8.))
            .top(px(area.min[1] + (height - size[1]) / 2. - 8.))
            .p(px(7.))
            .bg(rgb(0x151515))
            .border_1()
            .border_color(rgb(0x555555))
            .rounded(px(11.))
            .shadow_xl()
            .child(
                div()
                    .relative()
                    .w(px(size[0]))
                    .h(px(size[1]))
                    .child(
                        canvas(
                            move |bounds, w, cx| {
                                cx.set_global(Scale(factor));
                                let child = w.with_rem_size(Some(rem), |w| {
                                    let mut child = draw((), w, cx);
                                    child.prepaint_as_root(
                                        bounds.origin,
                                        bounds.size.map(AvailableSpace::Definite),
                                        w,
                                        cx,
                                    );
                                    child
                                });
                                cx.remove_global::<Scale>();
                                child
                            },
                            move |_, mut child, w, cx| {
                                w.with_rem_size(Some(rem), |w| child.paint(w, cx));
                            },
                        )
                        .size_full(),
                    )
                    .child(
                        at(outline)
                            .border_2()
                            .border_color(rgb(ACCENT))
                            .bg(rgba(0x65ef8410)),
                    )
                    .child(div().absolute().inset_0().occlude()),
            )
    }
}
