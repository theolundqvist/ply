use eframe::egui::*;

pub enum Layout {
    Pane(usize),
    Split {
        horizontal: bool,
        ratio: f32,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}
impl Layout {
    pub fn pair(first: Self, second: Self, horizontal: bool, ratio: f32) -> Self {
        Self::Split {
            horizontal,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }
    pub fn split(&mut self, focus: usize, next: usize, right: bool) -> bool {
        match self {
            Self::Pane(id) if *id == focus => {
                *self = Self::pair(Self::Pane(focus), Self::Pane(next), right, 0.5);
                true
            }
            Self::Pane(_) => false,
            Self::Split { first, second, .. } => {
                first.split(focus, next, right) || second.split(focus, next, right)
            }
        }
    }
    pub fn close(&mut self, focus: usize) -> bool {
        let Self::Split { first, second, .. } = self else {
            return false;
        };
        let survivor = if matches!(**first,Self::Pane(i) if i==focus) {
            second
        } else if matches!(**second,Self::Pane(i) if i==focus) {
            first
        } else {
            return first.close(focus) || second.close(focus);
        };
        *self = std::mem::replace(&mut **survivor, Self::Pane(focus));
        true
    }
    pub fn swap(&mut self, a: usize, b: usize) {
        match self {
            Self::Pane(id) => {
                if *id == a {
                    *id = b
                } else if *id == b {
                    *id = a
                }
            }
            Self::Split { first, second, .. } => {
                first.swap(a, b);
                second.swap(a, b)
            }
        }
    }
    pub fn columns(ids: &[(usize, Rect)]) -> Self {
        let mut tree = Self::Pane(ids.last().unwrap().0);
        for (i, (id, _)) in ids.iter().enumerate().rev().skip(1) {
            tree = Self::pair(Self::Pane(*id), tree, true, 1. / (ids.len() - i) as f32)
        }
        tree
    }
    pub fn arrange(&mut self, area: Rect, out: &mut Vec<(usize, Rect)>, mut ui: Option<&mut Ui>) {
        let Self::Split {
            horizontal,
            ratio,
            first,
            second,
        } = self
        else {
            if let Self::Pane(i) = self {
                out.push((*i, area))
            }
            return;
        };
        let axis = usize::from(!*horizontal);
        let span = area.size()[axis];
        let mut a = area;
        let mut b = area;
        let edge = area.min[axis] + ((span - 1.) * *ratio).round();
        a.max[axis] = edge;
        b.min[axis] = edge + 1.;
        if let Some(ui) = ui.as_deref_mut() {
            let mut line = area;
            line.min[axis] = edge;
            line.max[axis] = edge + 1.;
            let response = ui
                .allocate_rect(line.expand(2.), Sense::drag())
                .on_hover_cursor(if *horizontal {
                    CursorIcon::ResizeHorizontal
                } else {
                    CursorIcon::ResizeVertical
                });
            if response.dragged()
                && let Some(p) = response.interact_pointer_pos()
            {
                *ratio = ((p[axis] - area.min[axis]) / span).clamp(0.1, 0.9);
            }
            ui.painter().rect_filled(
                line,
                0,
                if response.hovered() || response.dragged() {
                    super::CYAN
                } else {
                    super::RULE
                },
            );
        }
        first.arrange(a, out, ui.as_deref_mut());
        second.arrange(b, out, ui);
    }
}

pub fn neighbor(layout: &[(usize, Rect)], id: usize, key: Key) -> Option<usize> {
    let r = layout.iter().find(|p| p.0 == id)?.1;
    let axis = usize::from(matches!(key, Key::J | Key::K));
    let cross = 1 - axis;
    layout
        .iter()
        .filter_map(|&(candidate, b)| {
            let gap = if matches!(key, Key::H | Key::K) {
                r.min[axis] - b.max[axis]
            } else {
                b.min[axis] - r.max[axis]
            };
            if gap < 0. || b.max[cross] <= r.min[cross] || b.min[cross] >= r.max[cross] {
                return None;
            }
            let distance = (b.center()[cross] - r.center()[cross]).abs();
            Some((candidate, gap, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .map(|x| x.0)
}
