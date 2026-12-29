use super::*;
use selection::Key;
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::Duration,
};
use transcript::Row;

// A request belongs to a Preview, not just a pane: the two hosts may have
// identical pane, agent and sequence IDs, and both can request the same frame.
#[derive(Default)]
struct Captures(BTreeMap<EntityId, Capture>);
impl Global for Captures {}

impl Captures {
    fn for_pane(&self, owner: EntityId, pane: usize) -> Option<&Capture> {
        self.0.get(&owner).filter(|capture| capture.pane == pane)
    }
}

struct Capture {
    pane: usize,
    target: String,
    reply: Box<dyn FnOnce(Value)>,
    _expiry: Task<()>,
    drawing: Cell<Option<usize>>,
    pieces: Rc<RefCell<BTreeMap<Key, Piece>>>,
}

struct Piece {
    text: SharedString,
    layout: TextLayout,
    mask: Bounds<Pixels>,
    align: TextAlign,
    links: Option<(Rc<chat::Links>, Vec<Range<usize>>)>,
    sources: Rc<chat::math::Sources>,
}

#[derive(Clone, Copy)]
struct Coverage {
    screen: Bounds<Pixels>,
}

fn pane_id(view: &Preview, target: &str, w: &Window) -> Result<usize, &'static str> {
    if !w.is_visible() || !w.is_window_active() {
        return Err("desktop window is hidden or inactive");
    }
    view.check_remote_ready()?;
    let tab = &view.tabs[view.current];
    view.panes
        .iter()
        .filter(|(id, pane)| {
            !target.is_empty()
                && pane.agent == target
                && pane.is_chat()
                && tab.tree.contains(**id)
                && (!tab.zoom || tab.focus == **id)
        })
        .map(|(&id, _)| id)
        .max_by_key(|&id| id == tab.focus)
        .ok_or("agent has no visible chat pane")
}

pub(super) fn request(
    view: &Preview,
    target: &str,
    w: &Window,
    cx: &mut Context<Preview>,
    reply: impl FnOnce(Value) + 'static,
) {
    let pane = match pane_id(view, target, w) {
        Ok(id) => id,
        Err(error) => return reply(json!({"error":error})),
    };
    let owner = cx.entity_id();
    if cx.default_global::<Captures>().0.contains_key(&owner) {
        return reply(json!({"error":"chat viewport capture already in progress"}));
    }
    let expiry = cx.spawn(async move |_, cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        cx.update(|cx| {
            if let Some(capture) = cx.global_mut::<Captures>().0.remove(&owner) {
                (capture.reply)(json!({"error":"chat pane did not render"}));
            }
        });
    });
    cx.global_mut::<Captures>().0.insert(
        owner,
        Capture {
            pane,
            target: target.to_owned(),
            reply: Box::new(reply),
            _expiry: expiry,
            drawing: Cell::new(None),
            pieces: Default::default(),
        },
    );
    cx.notify();
}

fn current<'a>(cx: &'a Context<Preview>, pane: usize) -> Option<&'a Capture> {
    cx.try_global::<Captures>()?.for_pane(cx.entity_id(), pane)
}

pub(super) fn drawing(pane: usize, block: &Block, cx: &Context<Preview>) {
    if let Some(capture) = current(cx, pane) {
        capture
            .drawing
            .set(block.published().then_some(block.seq as usize));
    }
}

pub(super) fn watch(
    key: Key,
    text: &SharedString,
    layout: &TextLayout,
    links: Option<(&Rc<chat::Links>, &[Range<usize>])>,
    sources: &[(Range<usize>, SharedString)],
    cx: &Context<Preview>,
) -> Option<impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + use<>> {
    if let Some(probe) = cx.try_global::<revisions::Measure>() {
        probe.push(text, layout);
        return None;
    }
    let capture = current(cx, key[0])?;
    if capture.drawing.get() != Some(key[1]) {
        return None;
    }
    let pieces = capture.pieces.clone();
    let text = text.clone();
    let layout = layout.clone();
    let sources = Rc::new(sources.to_vec());
    let links = Cell::new(links.map(|(targets, ranges)| (targets.clone(), ranges.to_vec())));
    Some(move |_, w: &mut Window, _: &mut App| {
        let mask = w.content_mask().bounds;
        if mask.size.width > px(0.) {
            pieces.borrow_mut().insert(
                key,
                Piece {
                    text: text.clone(),
                    layout: layout.clone(),
                    mask,
                    align: w.text_style().text_align,
                    links: links.take(),
                    sources: sources.clone(),
                },
            );
        }
    })
}

pub(super) fn observe(
    id: usize,
    output: Stateful<Div>,
    inset: Pixels,
    cx: &mut Context<Preview>,
) -> Stateful<Div> {
    let Some(capture) = current(cx, id) else {
        return output;
    };
    capture.pieces.borrow_mut().clear();
    let measure = cx.processor(move |view, _, w, cx| {
        let pane = &view.panes[&id];
        nearby(
            pane,
            id,
            view.row_style(id),
            pane.transcript_bounds(inset),
            w,
            cx,
        )
    });
    let finish = cx.processor(|view, coverage, w, cx| {
        let owner = cx.entity_id();
        if let Some(capture) = cx.global_mut::<Captures>().0.remove(&owner) {
            let result = read(view, &capture, coverage, w);
            (capture.reply)(result);
        }
    });
    output.child(
        canvas(measure, move |_, coverage, w, cx| finish(coverage, w, cx))
            .absolute()
            .inset_0(),
    )
}

fn nearby(
    pane: &Pane,
    id: usize,
    style: transcript::RowStyle,
    viewport: Bounds<Pixels>,
    w: &mut Window,
    cx: &mut Context<Preview>,
) -> Option<Coverage> {
    let screen = viewport.intersect(&w.content_mask().bounds);
    if screen.is_empty() {
        return None;
    }
    let half = screen.size.height * 0.5;
    let top = pane.scroll.logical_scroll_top();
    let mut before = viewport.top() - top.offset_in_item;
    let mut after = before;
    let mut next = top.item_ix;
    let count = pane.scroll.item_count();
    while after < viewport.bottom() && next < count {
        after = pane.scroll.bounds_for_item(next)?.bottom();
        next += 1;
    }
    let rows: Vec<_> = pane.visible_rows().collect();
    let space = size(
        AvailableSpace::Definite(viewport.size.width),
        AvailableSpace::MinContent,
    );
    // GPUI measures overdraw but only prepaints visible rows. Discard all offscreen hitboxes.
    let _ = w.transact(|w| -> Result<(), ()> {
        let mut extend = |position: usize, row: Row, edge: &mut Pixels, above: bool| {
            let mut element = pane
                .draw_row(position, row, id, style, cx)
                .into_any_element();
            let height = element.layout_as_root(space, w, cx).height;
            if above {
                *edge -= height;
            }
            if let Row::Block(i) = row
                && pane.blocks[i].published()
                && !pane.is_folded(pane.blocks[i].seq)
            {
                element.prepaint_at(point(viewport.left(), *edge), w, cx);
            }
            if !above {
                *edge += height;
            }
        };
        for (position, &row) in rows.iter().enumerate().take(top.item_ix).rev() {
            if before <= screen.top() - half {
                break;
            }
            extend(position, row, &mut before, true);
        }
        for (position, &row) in rows.iter().enumerate().skip(next) {
            if after >= screen.bottom() + half {
                break;
            }
            extend(position, row, &mut after, false);
        }
        Err(())
    });
    Some(Coverage { screen })
}

struct Message<'a> {
    seq: i64,
    role: &'static str,
    text: String,
    links: Vec<&'a str>,
}

#[derive(Default)]
struct Bucket<'a> {
    messages: Vec<Message<'a>>,
    last: Option<(Key, usize)>,
}

impl<'a> Bucket<'a> {
    fn add(&mut self, key: Key, user: bool, piece: &'a Piece, range: Range<usize>) {
        let seq = key[1] as i64;
        let Range { start, end } = range;
        let targets = piece.links.iter().flat_map(|(links, ranges)| {
            let first = ranges.partition_point(|span| span.end <= start);
            ranges[first..]
                .iter()
                .zip(&links[first..])
                .take_while(move |(span, _)| span.start < end)
                .filter_map(move |(span, (_, target))| {
                    let label = &piece.text[span.start.max(start)..span.end.min(end)];
                    (!label.trim().is_empty()).then_some(target.as_str())
                })
        });
        if self.messages.last().is_none_or(|m| m.seq != seq) {
            self.messages.push(Message {
                seq,
                role: if user { "user" } else { "assistant" },
                text: String::new(),
                links: Vec::new(),
            });
            self.last = None;
        }
        let message = self.messages.last_mut().unwrap();
        if let Some((previous, end)) = self.last {
            if previous != key {
                message.text.push(if previous[..4] == key[..4] {
                    '\t'
                } else {
                    '\n'
                });
            } else if end != range.start {
                let gap = &piece.text[end..range.start];
                if gap.bytes().all(|b| b == b'\n') {
                    message.text.push_str(gap);
                } else {
                    message.text.push('\n');
                }
            }
        }
        self.last = Some((key, range.end));
        message
            .text
            .push_str(&chat::math::expand(&piece.text, range, &piece.sources));
        for target in targets {
            if !message.links.contains(&target) {
                message.links.push(target);
            }
        }
    }
}

impl Piece {
    fn visit(&self, screen: Bounds<Pixels>, mut emit: impl FnMut(usize, Range<usize>)) {
        let bounds = self.layout.bounds();
        let half = screen.size.height * 0.5;
        let low = screen.top() - half;
        let high = screen.bottom() + half;
        let left = self.mask.left().max(screen.left());
        let right = self.mask.right().min(screen.right());
        if bounds.bottom() <= low || bounds.top() >= high || left >= right {
            return;
        }
        let height = self.layout.line_height();
        let mut y = bounds.top();
        let mut base = 0;
        let mut mixed: Vec<(Range<usize>, usize)> = Vec::new();
        for line in self.layout.line_layouts() {
            if y >= high {
                break;
            }
            let count = line.wrap_boundaries().len() + 1;
            let first = ((low - y) / height).floor().max(0.) as usize;
            let ordered = first >= count
                || self.text[base..base + line.len()].is_ascii()
                || line
                    .runs()
                    .iter()
                    .flat_map(|run| &run.glyphs)
                    .is_sorted_by_key(|g| g.index);
            let leading = (height - line.ascent() - line.descent()).max(px(0.)) * 0.5;
            for i in first..count {
                let top = y + height * i;
                if top >= high {
                    break;
                }
                let bottom = top + height - leading;
                let top = top + leading;
                let bucket = if bottom <= screen.top() && bottom > low {
                    0
                } else if top >= screen.bottom() && top < high {
                    2
                } else if bottom > screen.top().max(self.mask.top())
                    && top < screen.bottom().min(self.mask.bottom())
                {
                    1
                } else {
                    continue;
                };
                let boundary = |n: usize| {
                    let wrap = line.wrap_boundaries().get(n)?;
                    let glyph = &line.runs()[wrap.run_ix].glyphs[wrap.glyph_ix];
                    Some((glyph.index, glyph.position.x, wrap.run_ix, wrap.glyph_ix))
                };
                let (start, x, run_ix, glyph_ix) =
                    i.checked_sub(1)
                        .and_then(boundary)
                        .unwrap_or((0, px(0.), 0, 0));
                let (end, limit, _, _) =
                    boundary(i).unwrap_or((line.len(), line.unwrapped_layout.width, 0, 0));
                let width = limit - x;
                let origin = bounds.left()
                    + match self.align {
                        TextAlign::Left => px(0.),
                        TextAlign::Center => (bounds.size.width - width) * 0.5,
                        TextAlign::Right => bounds.size.width - width,
                    };
                if origin >= right || origin + width <= left {
                    continue;
                }
                if ordered && origin >= left && origin + width <= right {
                    if start < end {
                        emit(bucket, base + start..base + end);
                    }
                    continue;
                }
                let mut glyphs = line.runs()[run_ix..]
                    .iter()
                    .enumerate()
                    .flat_map(|(r, run)| run.glyphs[if r == 0 { glyph_ix } else { 0 }..].iter())
                    .take_while(|g| g.position.x < limit)
                    .peekable();
                let mut range = end..end;
                while let Some(glyph) = glyphs.next() {
                    if origin + (glyph.position.x - x) >= right {
                        break;
                    }
                    let next = glyphs.peek();
                    let next_x = next.map_or(limit, |g| g.position.x);
                    if origin + (next_x - x) <= left {
                        continue;
                    }
                    if ordered {
                        range.start = range.start.min(glyph.index);
                        range.end = next.map_or(end, |g| g.index);
                    } else {
                        mixed.push((glyph.index..line.len(), bucket));
                    }
                }
                if !range.is_empty() {
                    emit(bucket, base + range.start..base + range.end);
                }
            }
            if !mixed.is_empty() {
                mixed.sort_unstable_by_key(|(span, _)| span.start);
                mixed.dedup_by_key(|(span, _)| span.start);
                for glyph in line.runs().iter().flat_map(|run| &run.glyphs) {
                    let i = mixed.partition_point(|(span, _)| span.start < glyph.index);
                    if i > 0 {
                        let span = &mut mixed[i - 1].0;
                        span.end = span.end.min(glyph.index);
                    }
                }
                for (span, bucket) in mixed.drain(..) {
                    emit(bucket, base + span.start..base + span.end);
                }
            }
            y += height * count;
            base += line.len() + 1;
        }
    }
}

fn read(view: &Preview, capture: &Capture, coverage: Option<Coverage>, w: &Window) -> Value {
    let id = match pane_id(view, &capture.target, w) {
        Ok(id) if id == capture.pane => id,
        Ok(_) => return json!({"error":"no current chat layout"}),
        Err(error) => return json!({"error":error}),
    };
    let Some(coverage) = coverage else {
        return json!({"error":"chat viewport is empty or not laid out"});
    };
    let pane = &view.panes[&id];
    let pieces = capture.pieces.borrow();
    let mut buckets = [Bucket::default(), Bucket::default(), Bucket::default()];
    for (&key, piece) in pieces.iter() {
        let seq = key[1] as i64;
        let Some(i) = pane.index(seq) else { continue };
        if !pane.blocks[i].published() || pane.is_folded(seq) {
            continue;
        }
        piece.visit(coverage.screen, |bucket, range| {
            buckets[bucket].add(key, pane.blocks[i].user, piece, range);
        });
    }
    use std::fmt::Write;
    let mut output = String::new();
    for (region, bucket) in ["before", "visible", "after"].into_iter().zip(buckets) {
        for message in bucket.messages {
            if !output.is_empty() {
                output.push('\n');
            }
            write!(output, "{region}\t{}\t{}\t", message.seq, message.role).unwrap();
            for c in message.text.chars() {
                match c {
                    '\n' => output.push_str("\\n"),
                    '\t' => output.push_str("\\t"),
                    c if c.is_control() => (),
                    c => output.push(c),
                }
            }
            for link in message.links {
                output.push('\t');
                output.extend(link.chars().filter(|c| !c.is_control()));
            }
        }
    }
    output.into()
}

#[cfg(test)]
mod tests {
    use super::{Capture, Captures, Cell, EntityId, Task};

    #[test]
    fn matching_panes_capture_and_finish_in_their_own_preview() {
        let (cloud, mac) = (EntityId::from(1), EntityId::from(2));
        let capture = || Capture {
            pane: 7,
            target: "same-agent".into(),
            reply: Box::new(|_| {}),
            _expiry: Task::ready(()),
            drawing: Cell::new(None),
            pieces: Default::default(),
        };
        let mut captures = Captures::default();
        captures.0.insert(cloud, capture());
        assert!(captures.for_pane(mac, 7).is_none());
        assert!(captures.for_pane(cloud, 8).is_none());
        captures.0.insert(mac, capture());
        captures.for_pane(cloud, 7).unwrap().drawing.set(Some(42));
        assert_eq!(captures.for_pane(mac, 7).unwrap().drawing.get(), None);
        captures.0.remove(&mac);
        assert_eq!(captures.for_pane(cloud, 7).unwrap().drawing.get(), Some(42));
    }
}
