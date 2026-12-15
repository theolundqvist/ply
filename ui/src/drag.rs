use super::*;
pub struct Moving {
    source: usize,
    start: Point<Pixels>,
    preview: Option<(Layout, Rect)>,
}
impl Layout {
    fn balanced(&mut self, axis: bool) -> usize {
        match self {
            Self::Pane(_) => 1,
            Self::Split {
                horizontal,
                ratio,
                first,
                second,
            } => {
                let a = first.balanced(*horizontal);
                let b = second.balanced(*horizontal);
                *ratio = a as f32 / (a + b) as f32;
                if axis == *horizontal { a + b } else { 1 }
            }
        }
    }
    pub fn balance(&mut self) {
        self.balanced(true);
    }
    pub fn grid(ids: &[usize], cols: usize) -> Self {
        if ids.len() == 1 {
            return Self::Pane(ids[0]);
        }
        if ids.len() > cols {
            let rows = ids.len().div_ceil(cols);
            Self::pair(
                Self::grid(&ids[..cols], cols),
                Self::grid(&ids[cols..], cols),
                false,
                1. / rows as f32,
            )
        } else {
            Self::pair(
                Self::Pane(ids[0]),
                Self::grid(&ids[1..], cols),
                true,
                1. / ids.len() as f32,
            )
        }
    }
    pub fn order(&self, ids: &mut Vec<usize>) {
        match self {
            Self::Pane(i) => ids.push(*i),
            Self::Split { first, second, .. } => {
                first.order(ids);
                second.order(ids);
            }
        }
    }
}
impl Preview {
    pub fn arrange_grid(&mut self, cols: usize, rows: usize, cx: &mut App) {
        let mut ids = vec![];
        let t = &self.tabs[self.current];
        t.tree.order(&mut ids);
        let capacity = cols * rows;
        if let Some(pos) = ids.iter().position(|i| *i == t.focus)
            && pos >= capacity
        {
            ids.swap(0, pos);
        }
        while ids.len() < capacity {
            ids.push(self.new_pane(cx));
        }
        let tab = &mut self.tabs[self.current];
        tab.tree = Layout::grid(&ids[..capacity], cols);
        tab.zoom = false;
        if ids.len() > capacity {
            let mut extra = Tab::new("More panes", ids[capacity]);
            extra.tree = Layout::grid(&ids[capacity..], cols);
            self.tabs.insert(self.current + 1, extra);
        }
    }
    pub fn begin_drag(&mut self, id: usize, start: Point<Pixels>) {
        if !self.tabs[self.current].zoom && self.rects.len() > 1 {
            self.moving = Some(Moving {
                source: id,
                start,
                preview: None,
            });
        }
    }
    pub fn drop_preview(&self) -> Option<Rect> {
        Some(self.moving.as_ref()?.preview.as_ref()?.1)
    }
    pub fn move_drag(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.moving = None;
            cx.notify();
            return;
        }
        let drag = self.moving.as_mut().unwrap();
        let diff = e.position - drag.start;
        if diff.x.abs() + diff.y.abs() < px(5.) && drag.preview.is_none() {
            return;
        }
        let p = [f32::from(e.position.x), f32::from(e.position.y)];
        let src = drag.source;
        drag.preview = None;
        cx.notify();
        let Some(&(target, r)) = self
            .rects
            .iter()
            .find(|(i, r)| *i != src && (0..2).all(|a| p[a] >= r.min[a] && p[a] < r.max[a]))
        else {
            return;
        };
        let mut tree = self.tabs[self.current].tree.clone();
        let title_height = ROW * self.settings.scale();
        if p[1] < r.min[1] + title_height {
            tree.swap(src, target);
            drag.preview = Some((tree, r));
            return;
        }
        let x = (p[0] - r.min[0]) / r.size()[0];
        let y = (p[1] - r.min[1] - title_height) / (r.size()[1] - title_height);
        let horizontal = (x - 0.5).abs() > (y - 0.5).abs();
        let before = if horizontal { x < 0.5 } else { y < 0.5 };
        tree.close(src);
        tree.split(target, src, horizontal);
        if before {
            tree.swap(src, target);
        }
        let mut rects = vec![];
        tree.arrange(self.handles[0].area, &mut rects, &mut vec![]);
        if let Some((_, area)) = rects.iter().find(|(i, _)| *i == src) {
            drag.preview = Some((tree, *area));
        }
    }
    pub fn finish_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.moving.take()
            && let Some((tree, _)) = m.preview
        {
            let tab = &mut self.tabs[self.current];
            tab.tree = tree;
            tab.focus = m.source;
            cx.notify();
        }
    }
}
