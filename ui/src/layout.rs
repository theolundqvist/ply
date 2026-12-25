#[derive(Clone, Copy)]
pub struct Rect {
    pub min: [f32; 2],
    pub max: [f32; 2],
}
impl Rect {
    pub fn size(self) -> [f32; 2] {
        [self.max[0] - self.min[0], self.max[1] - self.min[1]]
    }
    pub fn union(self, other: Self) -> Self {
        Self {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }
    fn snapped(self) -> Self {
        Self {
            min: self.min.map(f32::round),
            max: self.max.map(f32::round),
        }
    }
    fn center(self) -> [f32; 2] {
        [
            (self.min[0] + self.max[0]) * 0.5,
            (self.min[1] + self.max[1]) * 0.5,
        ]
    }
}
#[derive(Clone, Copy)]
pub struct Handle {
    pub index: usize,
    pub axis: usize,
    pub area: Rect,
    pub line: Rect,
}

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq)]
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
    pub fn contains(&self, id: usize) -> bool {
        match self {
            Self::Pane(p) => *p == id,
            Self::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }
    pub fn pair(first: Self, second: Self, horizontal: bool, ratio: f32) -> Self {
        Self::Split {
            horizontal,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }
    pub fn split(&mut self, focus: usize, next: usize, right: bool) -> bool {
        self.split_group(focus, &[next], right, false)
    }
    pub fn split_group(
        &mut self,
        focus: usize,
        next: &[usize],
        horizontal: bool,
        before: bool,
    ) -> bool {
        self.replace_pane(focus, &|| {
            let mut cells = next.to_vec();
            cells.insert(if before { cells.len() } else { 0 }, focus);
            Self::grid(&cells, if horizontal { cells.len() } else { 1 })
        })
    }
    pub fn replace_pane(&mut self, focus: usize, build: &impl Fn() -> Self) -> bool {
        match self {
            Self::Pane(id) if *id == focus => {
                *self = build();
                true
            }
            Self::Pane(_) => false,
            Self::Split { first, second, .. } => {
                first.replace_pane(focus, build) || second.replace_pane(focus, build)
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
    pub fn resize(&mut self, index: usize, value: f32) -> bool {
        let Self::Split {
            ratio,
            first,
            second,
            ..
        } = self
        else {
            return false;
        };
        if index == 0 {
            *ratio = value.clamp(0.1, 0.9);
            return true;
        }
        let left = first.splits();
        if index <= left {
            first.resize(index - 1, value)
        } else {
            second.resize(index - left - 1, value)
        }
    }
    fn splits(&self) -> usize {
        match self {
            Self::Pane(_) => 0,
            Self::Split { first, second, .. } => 1 + first.splits() + second.splits(),
        }
    }
    pub fn arrange(&self, area: Rect, out: &mut Vec<(usize, Rect)>, handles: &mut Vec<Handle>) {
        let Self::Split {
            horizontal,
            ratio,
            first,
            second,
        } = self
        else {
            if let Self::Pane(i) = self {
                out.push((*i, area.snapped()))
            }
            return;
        };
        let axis = usize::from(!*horizontal);
        let span = area.size()[axis];
        let mut a = area;
        let mut b = area;
        // Divide pane-plus-gutter spans; rounding a parent first shifts nested siblings.
        let edge = area.min[axis] + (span + 1.) * *ratio - 1.;
        a.max[axis] = edge;
        b.min[axis] = edge + 1.;
        let mut line = area;
        line.min[axis] = edge;
        line.max[axis] = edge + 1.;
        handles.push(Handle {
            index: handles.len(),
            axis,
            area,
            line: line.snapped(),
        });
        first.arrange(a, out, handles);
        second.arrange(b, out, handles);
    }
    pub fn neighbor(&self, area: Rect, id: usize, key: &str) -> Option<usize> {
        let mut rects = Vec::new();
        self.arrange(area, &mut rects, &mut Vec::new());
        neighbor(&rects, id, key)
    }
}

pub fn neighbor(layout: &[(usize, Rect)], id: usize, key: &str) -> Option<usize> {
    let r = layout.iter().find(|p| p.0 == id)?.1;
    let axis = usize::from(matches!(key, "j" | "k"));
    let cross = 1 - axis;
    layout
        .iter()
        .filter_map(|&(candidate, b)| {
            let gap = if matches!(key, "h" | "k") {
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
