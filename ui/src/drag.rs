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
    fn grid_positions(
        &self,
        mut origin: [usize; 2],
        out: &mut Vec<(usize, [usize; 2])>,
    ) -> [usize; 2] {
        match self {
            Self::Pane(id) => {
                out.push((*id, origin));
                [1, 1]
            }
            Self::Split {
                horizontal,
                first,
                second,
                ..
            } => {
                let axis = usize::from(!horizontal);
                let mut size = first.grid_positions(origin, out);
                origin[axis] += size[axis];
                let other = second.grid_positions(origin, out);
                size[axis] += other[axis];
                size[1 - axis] = size[1 - axis].max(other[1 - axis]);
                size
            }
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
impl Pane {
    pub(super) fn blank(&self, cx: &App) -> bool {
        self.agent.is_empty()
            && self.is_chat()
            && !self.pending()
            && self.input.read(cx).value().is_empty()
            && self.input.read(cx).files.is_empty()
    }
}

pub(super) struct Grid {
    pub cells: Vec<Option<usize>>,
    pub overflow: Vec<usize>,
    discard: Vec<usize>,
}

impl Preview {
    pub(super) fn plan_grid(&self, cols: usize, rows: usize, cx: &App) -> Grid {
        let capacity = cols * rows;
        let mut current = vec![];
        self.tabs[self.current]
            .tree
            .grid_positions([0, 0], &mut current);
        let (mut occupied, blanks): (Vec<_>, Vec<_>) = current
            .into_iter()
            .partition(|(id, _)| !self.panes[id].blank(cx));
        let mut overflow = vec![];
        if occupied.len() > capacity {
            occupied.sort_by_key(|(id, _)| {
                let started = self.panes[id].started;
                (started.is_none(), started)
            });
            overflow.extend(occupied.drain(capacity..).map(|(id, _)| id));
        }
        let mut cells = vec![None; capacity];
        let mut displaced = vec![];
        for group in [occupied, blanks] {
            for (id, [col, row]) in group {
                if col < cols && row < rows && cells[row * cols + col].is_none() {
                    cells[row * cols + col] = Some(id);
                } else {
                    displaced.push(id);
                }
            }
            let free = cells.iter_mut().filter(|s| s.is_none());
            let mut assigned = 0;
            for (slot, &id) in free.zip(&displaced) {
                *slot = Some(id);
                assigned += 1;
            }
            displaced.drain(..assigned);
        }
        Grid {
            cells,
            overflow,
            discard: displaced,
        }
    }

    pub fn arrange_grid(&mut self, cols: usize, rows: usize, cx: &mut App) {
        let Grid {
            cells,
            overflow,
            discard,
        } = self.plan_grid(cols, rows, cx);
        for id in discard {
            self.panes.remove(&id);
        }
        let cells: Vec<_> = cells
            .into_iter()
            .map(|id| id.unwrap_or_else(|| self.new_pane(cx)))
            .collect();
        let tab = &mut self.tabs[self.current];
        tab.tree = Layout::grid(&cells, cols);
        tab.zoom = false;
        if !cells.contains(&tab.focus) {
            tab.focus = cells[0];
        }
        if let Some(&first) = overflow.first() {
            let mut extra = tab.sibling("More panes", first);
            extra.tree = Layout::grid(&overflow, cols);
            self.tabs.insert(self.current + 1, extra);
        }
    }
    pub(super) fn move_to_tab(&mut self, target: usize, cx: &App) {
        let source = self.current;
        let id = self.tabs[source].focus;
        if target == self.tabs.len() {
            self.tabs.push(self.tabs[source].sibling("New tab", id));
        } else {
            let tab = &mut self.tabs[target];
            let focus = tab.focus;
            if self.panes[&focus].blank(cx) {
                tab.tree.swap(focus, id);
                self.panes.remove(&focus);
            } else {
                tab.tree.split(focus, id, true);
            }
            tab.focus = id;
            tab.zoom = false;
        }
        let mut ids = Vec::new();
        self.tabs[source].tree.order(&mut ids);
        self.remove_from_tab(source, id, &ids);
        self.select(target - usize::from(ids.len() == 1 && source < target));
    }

    pub fn begin_drag(&mut self, id: usize, start: Point<Pixels>) {
        if self.tabs.len() > 1 || self.rects.len() > 1 {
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
        let title_height = self.panes[&target].title_height(self.settings.sidebar_mode)
            * self.settings.scale()
            * f32::from(self.settings.status_bar_scale)
            / 100.;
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

#[derive(Clone)]
pub(super) struct TabDrag {
    pub target: Target,
    pub pane: usize,
    pub title: SharedString,
}

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(rgb(RULE))
            .text_color(rgb(Theme::current(cx).accent()))
            .text_size(unit(13.))
            .line_height(unit(ROW + 5.))
            .px(unit(8.))
            .rounded_sm()
            .whitespace_nowrap()
            .child(self.title.clone())
    }
}

// Track tabs by pane, not title or project: both can repeat.
fn reorder_tab(tabs: &mut Vec<Tab>, current: usize, pane: usize, target: usize) -> usize {
    let Some(source) = tabs.iter().position(|t| t.tree.contains(pane)) else {
        return current;
    };
    if source == target || target >= tabs.len() {
        return current;
    }
    let active = tabs[current].focus;
    let tab = tabs.remove(source);
    tabs.insert(target, tab);
    tabs.iter().position(|t| t.focus == active).unwrap()
}

impl Preview {
    pub(super) fn drop_tab(&mut self, drag: &TabDrag, target: usize, cx: &mut Context<Self>) {
        if drag.target != self.target {
            return;
        }
        self.current = reorder_tab(&mut self.tabs, self.current, drag.pane, target);
        self.reveal_tab(target);
        cx.notify();
    }
}

#[cfg(test)]
mod tab_tests {
    use super::{Tab, reorder_tab};

    #[test]
    fn reordering_keeps_the_same_project_and_panes_active() {
        let mut tabs: Vec<_> = (0..4)
            .map(|id| Tab::new("Tab", id, String::new()))
            .collect();
        tabs[1].tree.split(1, 4, true);
        tabs[1].project = true;
        let active = tabs[1].clone();
        let current = reorder_tab(&mut tabs, 1, 0, 3);
        assert_eq!(current, 0);
        assert!(tabs[current] == active);
        let current = reorder_tab(&mut tabs, current, 4, 2);
        assert_eq!(current, 2);
        assert!(tabs[current] == active);
        let current = reorder_tab(&mut tabs, current, 0, 0);
        assert_eq!(current, 3);
        assert_eq!(
            tabs.iter().map(|t| t.focus).collect::<Vec<_>>(),
            [0, 2, 3, 1]
        );
    }
}
