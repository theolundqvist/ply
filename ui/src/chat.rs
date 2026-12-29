use super::{ACCENT, DIM, FG, Preview, RULE, cockpit, selection, unit, viewport};
use crate::target::Target;
use gpui::{prelude::*, *};
use markdown::{
    ParseOptions,
    mdast::{AlignKind, Node, Table as MdTable},
    to_mdast,
};
use std::{borrow::Cow, cell::OnceCell, cmp::Ordering, mem, ops::Range, rc::Rc, time::Instant};

pub(super) mod math;
mod syntax;

// Use the bundled face on every platform. Missing system fonts fall back to
// proportional text, breaking column alignment in code and box drawings.
pub const MONO: &str = "JetBrains Mono";
pub(super) struct Typeface(pub SharedString);
impl Global for Typeface {}
pub const UI: &str = if cfg!(target_os = "macos") {
    ".SystemUIFont"
} else {
    "Lato"
};
pub(super) const CODE: u32 = 0x00ff88;
pub(super) const LINK: u32 = 0x09b3ff;

pub(super) type Links = Vec<(Range<usize>, String)>;
type Formulas = Vec<(Range<usize>, Rc<math::Formula>)>;

const CHAT_PREFIX: &str = "ply://chat/";

pub(super) fn copy_link(agent: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(format!("{CHAT_PREFIX}{agent}")));
}

pub(super) fn chat_target(url: &str) -> Option<&str> {
    let id = url.strip_prefix(CHAT_PREFIX)?;
    // New chats have eight hex digits. Older and imported chats can have
    // longer IDs; agents also refer to them by unambiguous short addresses.
    ((8..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub(super) fn open_link(view: &Entity<Preview>, url: &str, window: &mut Window, cx: &mut App) {
    if let Some(id) = chat_target(url) {
        view.update(cx, |v, cx| v.open_chat_link(id, window, cx));
    } else {
        cockpit::open(view, url, cx);
    }
}

fn plugin_link(url: &str) -> bool {
    #[cfg(feature = "plugins")]
    {
        super::views::plugin_target(url).is_some()
    }
    #[cfg(not(feature = "plugins"))]
    {
        let _ = url;
        false
    }
}

pub(super) fn bare_scheme(prefix: &str) -> Option<&'static str> {
    let token = prefix
        .rsplit(|c: char| !c.is_alphanumeric() && !"_+./-".contains(c))
        .next()?;
    ["prcockpit", "https", "http", "pr", "ply"]
        .into_iter()
        .find(|scheme| token.eq_ignore_ascii_case(scheme))
}

fn bare_links(text: &str) -> impl Iterator<Item = (Range<usize>, String)> + '_ {
    text.match_indices("://").filter_map(move |(colon, _)| {
        let scheme = bare_scheme(&text[..colon])?;
        let start = colon - scheme.len();
        let rest = &text[start..];
        let host = scheme.len() + 3;
        let from = if rest[host..].starts_with("[::1]") {
            host + 5
        } else {
            host
        };
        let end = rest[from..]
            .find(|c: char| c.is_whitespace() || "<>\"'`|[](){}\\".contains(c))
            .map_or(rest.len(), |end| from + end);
        let url = rest[..end].trim_end_matches(['.', ',', ':', ';', '!', '?', '*']);
        (cockpit::is_pr(url)
            || chat_target(url).is_some()
            || plugin_link(url)
            || crate::remote::loopback(url).is_some())
        .then(|| (start..start + url.len(), url.to_owned()))
    })
}

fn style(family: &'static str, color: u32) -> TextRun {
    TextRun {
        font: font(family),
        color: rgb(color).into(),
        ..Default::default()
    }
}

#[derive(Default)]
struct Draft {
    text: String,
    runs: Vec<TextRun>,
    links: Links,
    math: Formulas,
}
impl Draft {
    fn push(&mut self, text: &str, run: &TextRun) {
        if !text.is_empty() {
            self.text.push_str(text);
            self.runs.push(TextRun {
                len: text.len(),
                ..run.clone()
            });
        }
    }

    fn literal(&mut self, text: &str, run: &TextRun) {
        let mut from = 0;
        for (range, url) in bare_links(text) {
            if range.start < from {
                continue;
            }
            self.push(&text[from..range.start], run);
            let start = self.text.len();
            from = range.end;
            self.push(
                &text[range],
                &TextRun {
                    color: rgb(LINK).into(),
                    ..run.clone()
                },
            );
            self.links.push((start..self.text.len(), url));
        }
        self.push(&text[from..], run);
    }

    fn formula(&mut self, source: &str, formula: Rc<math::Formula>, run: &TextRun) {
        let start = self.text.len();
        self.push(source, run);
        self.math.push((start..self.text.len(), formula));
    }

    fn trim_end(&mut self) {
        let mut extra = self.text.len() - self.text.trim_end_matches([' ', '\n']).len();
        self.text.truncate(self.text.len() - extra);
        while extra > 0 {
            let run = self.runs.last_mut().unwrap();
            let cut = extra.min(run.len);
            run.len -= cut;
            extra -= cut;
            if run.len == 0 {
                self.runs.pop();
            }
        }
    }

    fn finish(self) -> Rich {
        Rich {
            text: self.text.into(),
            runs: self.runs,
            links: (!self.links.is_empty()).then(|| Rc::new(self.links)),
            math: self.math,
            flash: None,
        }
    }
}

struct Flash {
    at: Instant,
    range: Range<usize>,
}

struct Rich {
    text: SharedString,
    runs: Vec<TextRun>,
    links: Option<Rc<Links>>,
    // Formulas and the source text they cover.
    math: Formulas,
    flash: Option<Box<Flash>>,
}
impl Rich {
    fn flash_changes(&mut self, previous: Option<&Self>, at: Instant) {
        let old = previous.map_or("", |rich| &rich.text[..]);
        let new = &self.text[..];
        let shared = |(a, b): &(char, char)| a == b;
        let prefix: usize = new
            .chars()
            .zip(old.chars())
            .take_while(shared)
            .map(|(c, _)| c.len_utf8())
            .sum();
        let suffix: usize = new[prefix..]
            .chars()
            .rev()
            .zip(old[prefix..].chars().rev())
            .take_while(shared)
            .map(|(c, _)| c.len_utf8())
            .sum();
        let range = prefix..new.len() - suffix;
        self.flash = (!range.is_empty()).then(|| Box::new(Flash { at, range }));
    }

    fn draw(&self, key: selection::Key, cx: &Context<Preview>) -> AnyElement {
        self.draw_with_flash(key, self.flash.as_deref(), cx)
    }

    fn draw_with_flash(
        &self,
        key: selection::Key,
        flash: Option<&Flash>,
        cx: &Context<Preview>,
    ) -> AnyElement {
        let mut runs = Cow::Borrowed(self.runs.as_slice());
        if let Some(flash) = flash {
            let remaining = 1. - flash.at.elapsed().as_secs_f32() / 1.5;
            if remaining > 0. {
                let blue = rgba(0x358aff00 | (140. * remaining) as u32);
                selection::shade(runs.to_mut(), flash.range.clone(), blue.into());
            }
        }
        if self.links.is_none() && self.math.is_empty() {
            let mut runs = runs.into_owned();
            super::Theme::current(cx).paint(&mut runs);
            let body = selection::styled(key, self.text.clone(), runs, &[], cx);
            let watch = viewport::watch(key, &self.text, body.layout(), None, &[], cx);
            return selection::selectable(key, self.text.clone(), body.layout().clone(), body, cx)
                .when_some(watch, Div::on_children_prepainted)
                .into_any_element();
        }
        let links = self.links.clone().unwrap_or_default();
        let mut ranges = Vec::with_capacity(links.len());
        let mut decorated = Draft::default();
        let mut badges = Vec::new();
        let mut sources = math::Sources::new();
        let mut formulas = Vec::new();
        let mut math = self.math.iter().peekable();
        let mut offset = 0;
        for run in runs.iter() {
            let end = offset + run.len;
            if let Some((span, formula)) = math.peek()
                && span.start <= offset
            {
                // Reserve unbroken blank text; the formula is painted over it.
                if span.start == offset {
                    let mut run = run.clone();
                    run.font = font(UI);
                    let family = &cx.global::<Typeface>().0;
                    let family = if family.is_empty() {
                        &run.font.family
                    } else {
                        family
                    };
                    let start = decorated.text.len();
                    decorated.push(&formula.placeholder(family, cx), &run);
                    let drawn = start..decorated.text.len();
                    sources.push((drawn.clone(), self.text[span.clone()].to_owned().into()));
                    formulas.push((drawn, decorated.runs.len() - 1, formula.clone()));
                }
                offset = end;
                if span.end <= end {
                    math.next();
                }
                continue;
            }
            decorated.push(&self.text[offset..end], run);
            offset = end;
            if let Some((span, url)) = links.get(ranges.len())
                && span.end == end
            {
                let start = decorated.text.len() - span.len();
                if let Some(badge) = super::cockpit::Badge::for_url(url, cx) {
                    // Reserve an unbroken, clickable span; the smaller chip follows its wrapped line.
                    let spacer = TextRun {
                        color: transparent_black(),
                        ..style(UI, FG)
                    };
                    decorated.push(" \u{a0}", &spacer);
                    decorated.push(badge.label, &spacer);
                    decorated.push(badge.suffix(), &spacer);
                    badges.push((decorated.text.len(), badge));
                }
                ranges.push(start..decorated.text.len());
            }
        }
        super::Theme::current(cx).paint(&mut decorated.runs);
        let formulas: Vec<_> = formulas
            .into_iter()
            .map(|(range, run, formula)| (range, decorated.runs[run].color, formula))
            .collect();
        let content: SharedString = decorated.text.into();
        let text = selection::styled(key, content.clone(), decorated.runs, &sources, cx);
        let layout = text.layout().clone();
        let watch = viewport::watch(
            key,
            &content,
            &layout,
            Some((&links, &ranges)),
            &sources,
            cx,
        );
        // A click can originate in the unfocused workspace. Pane IDs and
        // relative paths are meaningful only in the Preview that drew them.
        let origin = cx.weak_entity();
        let body = InteractiveText::new(("link", key[2] + key[4]), text).on_click(
            ranges,
            move |i, window, cx| {
                cx.stop_propagation();
                let url = &links[i].1;
                #[cfg(feature = "plugins")]
                if let Some(plugin) = super::views::linked_plugin(url) {
                    if let Some(view) = origin.upgrade() {
                        view.update(cx, |v, cx| v.open_adjacent(key[0], plugin, window, cx));
                    }
                    return;
                }
                if let Some(path) = super::views::file_link(url) {
                    if let Some(view) = origin.upgrade() {
                        view.update(cx, |v, cx| v.open_file(key[0], path, window, cx));
                    }
                } else if let Some(view) = origin.upgrade() {
                    open_link(&view, url, window, cx);
                }
            },
        );
        let body = selection::selectable(key, content, layout.clone(), body, cx)
            .when_some(watch, Div::on_children_prepainted);
        if badges.is_empty() && formulas.is_empty() {
            return body.into_any_element();
        }
        div()
            .relative()
            .min_w_0()
            .child(body)
            .child(
                canvas(
                    move |_, w, cx| {
                        let chips = badges
                            .into_iter()
                            .filter_map(|(end, badge)| {
                                let at = layout.position_for_index(end)?;
                                let font = layout.line_layout_for_index(end)?.font_size();
                                let mut chip = badge.draw(font * 0.8).into_any_element();
                                let bounds = chip.layout_as_root(
                                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                                    w,
                                    cx,
                                );
                                chip.prepaint_at(
                                    point(
                                        at.x - bounds.width,
                                        at.y + (layout.line_height() - bounds.height) * 0.5,
                                    ),
                                    w,
                                    cx,
                                );
                                Some(chip)
                            })
                            .collect::<Vec<_>>();
                        (chips, layout)
                    },
                    move |_, (chips, layout), w, cx| {
                        for (range, color, formula) in formulas {
                            formula.paint(&layout, range, color, w, cx);
                        }
                        for mut chip in chips {
                            chip.paint(w, cx);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum Group {
    Bullet,
    Quote,
}

enum Section {
    Text(Rich),
    Math(Rich),
    Code(syntax::Code),
    Table(Table),
    Group { kind: Group, end: usize },
}

impl Section {
    fn draw(
        sections: &[Self],
        mut parts: Range<usize>,
        index: usize,
        pane: usize,
        cx: &mut Context<Preview>,
    ) -> impl Iterator<Item = AnyElement> {
        let mut after_bullet = false;
        std::iter::from_fn(move || {
            let part = parts.next()?;
            let section = &sections[part];
            let element = match section {
                Self::Text(text) => text.draw([pane, index, part, 0, 0], cx),
                Self::Math(math) => div()
                    .id(("math", part))
                    .flex()
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(
                        div()
                            .flex_none()
                            .mx_auto()
                            .whitespace_nowrap()
                            .line_height(relative(math.math[0].1.line_height()))
                            .child(math.draw([pane, index, part, 0, 0], cx)),
                    )
                    .into_any_element(),
                Self::Code(code) => code.draw([pane, index, part, 0, 0], cx),
                Self::Table(table) => table.draw(part, index, pane, cx).into_any_element(),
                Self::Group { kind, end } => {
                    parts.start = *end;
                    let content = div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(unit(10.))
                        .children(Self::draw(sections, part + 1..*end, index, pane, cx));
                    match kind {
                        Group::Quote => content
                            .ml(unit(2.))
                            .my(unit(5.))
                            .border_l_2()
                            .border_color(rgb(0x919191))
                            .pl(unit(15.))
                            .py(unit(3.)),
                        Group::Bullet => div()
                            .flex()
                            .items_start()
                            .when(after_bullet, |d| d.mt(unit(-7.)))
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .w(unit(20.))
                                    .child(div().size(unit(6.)).rounded_full().bg(rgb(FG)))
                                    .child("\u{a0}"),
                            )
                            .child(content.flex_1()),
                    }
                    .into_any_element()
                }
            };
            after_bullet = matches!(
                section,
                Self::Group {
                    kind: Group::Bullet,
                    ..
                }
            );
            Some(element)
        })
    }
}

#[derive(Default)]
struct Markdown<'a> {
    sections: Vec<Section>,
    draft: Draft,
    definitions: Vec<(&'a str, &'a str)>,
    math: math::Document,
    in_table: bool,
}
impl<'a> Markdown<'a> {
    fn parse(root: &'a Node, math: math::Document) -> Vec<Section> {
        let mut md = Self {
            math,
            ..Self::default()
        };
        md.definitions(root);
        md.append(root, style(UI, FG));
        md.flush();
        md.sections
    }

    fn definitions(&mut self, node: &'a Node) {
        if let Node::Definition(def) = node {
            self.definitions.push((&def.identifier, &def.url));
        } else if let Some(children) = node.children() {
            for child in children {
                self.definitions(child);
            }
        }
    }

    fn flush(&mut self) {
        if !self.draft.text.is_empty() {
            let text = mem::take(&mut self.draft).finish();
            self.sections.push(Section::Text(text));
        }
    }

    fn display(&mut self, source: &str, formula: Rc<math::Formula>, run: &TextRun) {
        self.draft.trim_end();
        self.flush();
        let mut draft = Draft::default();
        draft.formula(source, formula, run);
        self.sections.push(Section::Math(draft.finish()));
    }

    fn text(&mut self, text: &str, run: &TextRun) {
        let math = mem::take(&mut self.math);
        let mut after_display = false;
        for part in math.parts(text) {
            match part {
                math::Part::Text(text) if after_display => {
                    self.draft.literal(text.trim_start(), run);
                }
                math::Part::Text(text) => self.draft.literal(text, run),
                math::Part::Math(source, formula) if formula.display && !self.in_table => {
                    self.display(source, formula.clone(), run);
                    after_display = true;
                    continue;
                }
                math::Part::Math(source, formula) => {
                    self.draft.formula(source, formula.clone(), run);
                }
            }
            after_display = false;
        }
        self.math = math;
    }

    fn group(&mut self, kind: Group, node: &Node, run: &TextRun) {
        self.flush();
        let start = self.sections.len();
        self.sections.push(Section::Group { kind, end: start });
        self.children(node, run);
        self.flush();
        let end = self.sections.len();
        if end == start + 1 {
            self.sections.pop();
        } else {
            self.sections[start] = Section::Group { kind, end };
        }
    }

    fn append(&mut self, node: &Node, mut run: TextRun) {
        let literal = match node {
            Node::Text(t) => Some(t.value.as_str()),
            Node::InlineCode(t) => {
                run.font.family = MONO.into();
                run.color = rgb(CODE).into();
                Some(t.value.as_str())
            }
            Node::Code(t) => {
                self.flush();
                if t.lang.as_deref() == Some("math")
                    && let Some(formula) = math::Formula::new(&t.value, true)
                {
                    self.display(&t.value, Rc::new(formula), &run);
                    return;
                }
                self.sections.push(Section::Code(syntax::Code::new(
                    &t.value,
                    t.lang.as_deref(),
                )));
                return;
            }
            Node::Break(_) => Some("\n"),
            Node::Html(t) if matches!(t.value.as_str(), "<br>" | "<br/>" | "<br />") => Some("\n"),
            Node::Html(t) => Some(t.value.as_str()),
            Node::Image(img) => Some(img.alt.as_str()),
            _ => None,
        };
        if let Some(text) = literal {
            if run.underline.is_some() {
                self.draft.push(&self.math.restore(text), &run);
            } else if matches!(node, Node::Text(_)) {
                self.text(text, &run);
            } else {
                self.draft.literal(&self.math.restore(text), &run);
            }
            return;
        }
        if let Node::List(list) = node
            && !list.ordered
        {
            for item in &list.children {
                self.group(Group::Bullet, item, &run);
            }
            return;
        }
        if let Node::Blockquote(_) = node {
            run.color = rgb(0xb8b8b8).into();
            self.group(Group::Quote, node, &run);
            return;
        }
        if let Node::Table(table) = node {
            self.flush();
            let table = self.table(table, &run);
            self.sections.push(Section::Table(table));
            return;
        }
        let url = match node {
            Node::Link(link) => Some(link.url.as_str()),
            Node::LinkReference(link) => self
                .definitions
                .iter()
                .find(|(id, _)| *id == link.identifier)
                .map(|(_, url)| *url),
            _ => None,
        };
        let target = url.filter(|url| {
            url.starts_with("https://")
                || url.starts_with("http://")
                || cockpit::is_pr(url)
                || chat_target(url).is_some()
                || plugin_link(url)
                || super::views::file_link(url).is_some()
        });
        let start = self.draft.text.len();
        if target.is_some() {
            run.color = rgb(LINK).into();
            run.underline = Some(UnderlineStyle {
                thickness: px(1.),
                ..Default::default()
            });
        }
        match node {
            Node::Heading(_) => {
                run.color = rgb(ACCENT).into();
                run.font.weight = FontWeight::BOLD;
            }
            Node::Strong(_) => {
                run.font.weight = FontWeight::BOLD;
                if run.color == rgb(FG).into() {
                    run.color = rgb(0xf2f2f2).into();
                }
            }
            Node::Emphasis(_) => run.font.style = FontStyle::Italic,
            Node::Delete(_) => {
                run.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                })
            }
            Node::ListItem(_) => self.draft.push("•  ", &style(UI, ACCENT)),
            _ => {}
        }
        self.children(node, &run);
        if let Some(url) = target
            && start < self.draft.text.len()
        {
            self.draft
                .links
                .push((start..self.draft.text.len(), url.to_owned()));
        }
    }

    fn children(&mut self, node: &Node, run: &TextRun) {
        let Some(children) = node.children() else {
            return;
        };
        for (i, child) in children.iter().enumerate() {
            if matches!(child, Node::Definition(_)) {
                continue;
            }
            if i > 0
                && !self.draft.text.is_empty()
                && !matches!(child, Node::Table(_) | Node::Code(_) | Node::Blockquote(_))
                && !matches!(child,Node::List(list) if !list.ordered)
            {
                match node {
                    Node::Root(_) | Node::Blockquote(_) => self.draft.push("\n\n", run),
                    Node::List(_) | Node::ListItem(_) => self.draft.push("\n", run),
                    _ => {}
                }
            }
            self.append(child, run.clone());
        }
    }

    fn table(&mut self, table: &MdTable, run: &TextRun) -> Table {
        self.in_table = true;
        let mut rows = Vec::with_capacity(table.children.len());
        for (i, row) in table.children.iter().enumerate() {
            let mut run = run.clone();
            if i == 0 {
                run.font.weight = FontWeight::SEMIBOLD;
                run.color = rgb(0xeeeeee).into();
            }
            let mut cells = Vec::with_capacity(table.align.len());
            for cell in row.children().unwrap().iter().take(table.align.len()) {
                self.append(cell, run.clone());
                cells.push(mem::take(&mut self.draft).finish());
            }
            cells.resize_with(table.align.len(), || Draft::default().finish());
            rows.push(cells);
        }
        self.in_table = false;
        Table::new(&table.align, rows)
    }
}

struct Column {
    width: f32,
    align: TextAlign,
}
pub(super) struct TableDrag {
    scroll: ScrollHandle,
    grab: Pixels,
}

impl TableDrag {
    pub(super) fn update(&self, x: Pixels) {
        let bounds = self.scroll.bounds();
        let max = self.scroll.max_offset().x;
        let width = bounds.size.width;
        let target = (x - bounds.left() - self.grab) * ((width + max) / width);
        self.scroll
            .set_offset(point(-target.clamp(px(0.), max), px(0.)));
    }
}

fn table_thumb(scroll: &ScrollHandle) -> Option<Bounds<Pixels>> {
    let overflow = scroll.max_offset().x;
    if overflow <= px(0.) {
        return None;
    }
    let b = scroll.bounds();
    let ratio = b.size.width / (b.size.width + overflow);
    Some(Bounds::new(
        point(b.left() - scroll.offset().x * ratio, b.bottom() - px(7.)),
        size(b.size.width * ratio, px(6.)),
    ))
}

struct Table {
    columns: Vec<Column>,
    scroll: ScrollHandle,
    rows: Vec<Vec<Rich>>,
    files: std::collections::BTreeMap<(usize, usize), super::artifact::Artifact>,
    order: Vec<usize>,
    sort: Option<(usize, bool)>,
}

fn number(text: &str) -> Option<f64> {
    let value = text
        .trim()
        .trim_start_matches(['$', '£', '€'])
        .trim_end_matches('%');
    if !matches!(
        value.as_bytes().first(),
        Some(b'0'..=b'9' | b'-' | b'+' | b'.')
    ) {
        return None;
    }
    if value.contains(',') {
        value.replace(',', "").parse().ok()
    } else {
        value.parse().ok()
    }
}

fn compare(a: &str, b: &str) -> Ordering {
    match (number(a), number(b)) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a
            .chars()
            .flat_map(char::to_lowercase)
            .cmp(b.chars().flat_map(char::to_lowercase)),
    }
}

impl Table {
    fn new(align: &[AlignKind], rows: Vec<Vec<Rich>>) -> Self {
        let columns = align
            .iter()
            .enumerate()
            .map(|(i, align)| {
                let mut width: f32 = 80.;
                let mut numeric = None;
                for (r, row) in rows.iter().enumerate() {
                    let text = &row[i].text;
                    let chars = text.chars().take(28).count();
                    width = width.max(chars as f32 * 8. + if r == 0 { 44. } else { 22. });
                    if r > 0
                        && !text.is_empty()
                        && *align == AlignKind::None
                        && numeric != Some(false)
                    {
                        numeric = Some(number(text).is_some());
                    }
                }
                let align = match align {
                    AlignKind::Center => TextAlign::Center,
                    AlignKind::Right => TextAlign::Right,
                    AlignKind::None if numeric == Some(true) => TextAlign::Right,
                    _ => TextAlign::Left,
                };
                Column {
                    width: width.min(232.),
                    align,
                }
            })
            .collect();
        Self {
            columns,
            scroll: ScrollHandle::new(),
            order: (1..rows.len()).collect(),
            files: Default::default(),
            rows,
            sort: None,
        }
    }

    fn sort(&mut self, column: usize) {
        self.sort = match self.sort {
            Some((i, false)) if i == column => Some((i, true)),
            Some((i, true)) if i == column => None,
            _ => Some((column, false)),
        };
        self.order.clear();
        self.order.extend(1..self.rows.len());
        if let Some((i, descending)) = self.sort {
            self.order.sort_by(|&a, &b| {
                let cmp = compare(&self.rows[a][i].text, &self.rows[b][i].text);
                if descending { cmp.reverse() } else { cmp }
            });
        }
    }

    fn draw(&self, part: usize, index: usize, pane: usize, cx: &mut Context<Preview>) -> Div {
        let width = self.columns.iter().map(|c| c.width.min(144.)).sum::<f32>();
        let track = self.scroll.clone();
        let handle = self.scroll.clone();
        let compact = crate::sidebar_mode(cx);
        let accent = super::Theme::current(cx).accent();
        let rows = std::iter::once(0)
            .chain(self.order.iter().copied())
            .enumerate()
            .map(|(pos, r)| {
                let row = div()
                    .id(("row", r))
                    .flex()
                    .w_full()
                    .bg(rgb(if r == 0 {
                        0x303030
                    } else if pos % 2 == 0 {
                        0x232323
                    } else {
                        0x202020
                    }))
                    .when(r != 0, |row| {
                        row.border_t_1()
                            .border_color(rgb(0x383838))
                            .hover(|s| s.bg(rgb(0x292929)))
                    });
                row.children(self.columns.iter().enumerate().map(|(i, col)| {
                    let rich = &self.rows[r][i];
                    let cell = div()
                        .flex()
                        .min_w(unit(col.width.min(144.)))
                        .w(unit(col.width))
                        .flex_grow(col.width)
                        .gap(unit(6.))
                        .px(unit(10.))
                        .py(unit(6.))
                        .when(i != 0, |d| d.border_l_1().border_color(rgb(0x383838)))
                        .when(col.align == TextAlign::Center, |d| d.justify_center())
                        .when(col.align == TextAlign::Right, |d| d.justify_end());
                    if let Some(file) = self.files.get(&(r, i)) {
                        return cell
                            .items_center()
                            .justify_center()
                            .child(file.draw(pane, false, cx))
                            .into_any_element();
                    }
                    let label = div()
                        .min_w_0()
                        .when(rich.links.is_none() && rich.math.is_empty(), |d| {
                            d.text_align(col.align)
                        })
                        .child(rich.draw([pane, index, part, pos, i], cx));
                    if r != 0 {
                        return cell
                            .child(label.when(col.align == TextAlign::Left, |d| d.flex_1()))
                            .into_any_element();
                    }
                    let direction = self.sort.filter(|&(c, _)| c == i).map(|(_, desc)| desc);
                    let arrow = div()
                        .flex_none()
                        .text_size(unit(14.))
                        .text_color(rgb(if direction.is_some() { accent } else { DIM }))
                        .child(match direction {
                            Some(false) => "↑",
                            Some(true) => "↓",
                            None => "↕",
                        });
                    cell.id(("sort", i))
                        .items_center()
                        .cursor_pointer()
                        .when(direction.is_some(), |d| d.bg(rgb(0x3c3c3c)))
                        .hover(|s| s.bg(rgb(0x414141)))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let p = v.transcript_pane(pane);
                            let block = if let Some(super::views::View::File(file)) = &mut p.view {
                                file.block_mut()
                            } else {
                                p.index(index as i64).map(|i| &mut p.blocks[i])
                            };
                            if let Some(Block {
                                body: Body::Message(sections),
                                ..
                            }) = block
                                && let Some(Section::Table(table)) = sections.get_mut(part)
                            {
                                table.sort(i);
                                cx.notify();
                            }
                        }))
                        .child(label)
                        .child(arrow)
                        .into_any_element()
                }))
            });
        div()
            .relative()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(unit(7.))
            .border_1()
            .border_color(rgb(RULE))
            .on_scroll(|event, _, cx| {
                let delta = event.delta.pixel_delta(px(23.));
                if delta.x.abs() > delta.y.abs() {
                    cx.stop_propagation();
                }
            })
            .child(
                div()
                    .id(("table", part))
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .restrict_scroll_to_axis()
                    .child(
                        div()
                            .w_full()
                            .min_w(unit(width))
                            .whitespace_normal()
                            .when(!compact, |d| d.text_size(unit(16.)).line_height(unit(23.)))
                            .children(rows),
                    ),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, w, _| {
                        if let Some(thumb) = table_thumb(&track) {
                            w.paint_quad(fill(thumb, rgb(0x939393)).corner_radii(px(3.)));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                    let Some(thumb) = table_thumb(&handle) else {
                        return;
                    };
                    if e.position.y < thumb.top() - px(3.) {
                        return;
                    }
                    let grab = if e.position.x >= thumb.left() && e.position.x <= thumb.right() {
                        e.position.x - thumb.left()
                    } else {
                        thumb.size.width * 0.5
                    };
                    let drag = TableDrag {
                        scroll: handle.clone(),
                        grab,
                    };
                    drag.update(e.position.x);
                    v.table_drag = Some(drag);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ToolKind {
    Shell,
    Call,
    Notice { wake: bool },
}
const INLINE_OUTPUT: usize = 64 * 1024;
struct Tool {
    kind: ToolKind,
    started: Option<u64>,
    elapsed: Option<u64>,
    id: Option<String>,
    index: Option<u64>,
    body: String,
    command_len: usize,
    preview: SharedString,
    breaks: usize,
    detail: Option<Box<OnceCell<Rich>>>,
    input_only: bool,
    lazy: bool,
    clipped: bool,
    through: i64,
    loading: Option<Task<()>>,
    pending: Vec<serde_json::Value>,
}
impl Tool {
    fn defer_output(&mut self) {
        self.body.truncate(self.command_len);
        self.body.shrink_to_fit();
        self.breaks = self.body.matches('\n').count();
        self.through = 0;
        self.lazy = true;
    }

    fn preview(kind: ToolKind, body: &str) -> SharedString {
        fn first_line(text: &str) -> &str {
            let line = text.trim_start();
            let limit = line.char_indices().nth(120).map_or(line.len(), |(i, _)| i);
            let line = &line[..limit];
            &line[..line.find(['\n', '\r']).unwrap_or(line.len())]
        }
        if kind == ToolKind::Call
            && let Some(end) = body.find(" {")
            && let Ok(data) = serde_json::from_str::<serde_json::Value>(&body[end + 1..])
        {
            let name = first_line(&body[..end]);
            let detail = [
                "i",
                "description",
                "path",
                "command",
                "query",
                "url",
                "pattern",
            ]
            .iter()
            .find_map(|key| data[*key].as_str());
            return match detail {
                Some(detail) => format!("{}  {}", name, first_line(detail)).into(),
                None => name.into(),
            };
        }
        first_line(body).into()
    }

    fn draw(
        &self,
        index: usize,
        pane: usize,
        turn_start: Option<u64>,
        cx: &mut Context<Preview>,
    ) -> Div {
        let compact = crate::sidebar_mode(cx);
        let accent = super::Theme::current(cx).accent();
        let lines = self.breaks + usize::from(!self.body.ends_with('\n'));
        let label = match self.kind {
            ToolKind::Shell => "Shell",
            ToolKind::Call => "Tool",
            ToolKind::Notice { .. } => "From",
        };
        let open = self.detail.is_some() && !self.input_only;
        let running = self
            .started
            .filter(|start| turn_start.is_some_and(|turn| *start >= turn));
        let elapsed = running
            .map(|start| {
                let now = std::time::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .as_millis() as u64;
                now.saturating_sub(start)
            })
            .or(self.elapsed);
        let header = div()
            .id("disclosure")
            .flex()
            .w_full()
            .items_center()
            .gap(unit(8.))
            .px(unit(6.))
            .py(unit(2.))
            .rounded(unit(5.))
            .cursor_pointer()
            .hover(|s| s.text_color(rgb(FG)))
            .on_click(cx.listener(move |v, _, _, cx| {
                let p = v.transcript_pane(pane);
                let seq = index as i64;
                let Some(i) = p.index(seq) else { return };
                p.smooth = None;
                p.page = (!open).then_some(seq);
                if open {
                    p.blocks[i].set_visibility(if p.tool_view == super::ToolView::Inputs {
                        super::ToolView::Inputs
                    } else {
                        super::ToolView::Calls
                    });
                } else if p.blocks[i].work {
                    p.inspect(i);
                    p.load_tool(pane, i, cx);
                } else {
                    p.blocks[i].expand();
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .w(unit(10.))
                    .text_color(rgb(DIM))
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if open { accent } else { 0xc2c2c2 }))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(!compact, |d| d.font_family(MONO))
                    .text_color(rgb(DIM))
                    .when(
                        self.detail.is_none() || matches!(self.kind, ToolKind::Notice { .. }),
                        |d| d.child(self.preview.clone()),
                    ),
            )
            .when(self.loading.is_some(), |d| d.child("Loading…"))
            .when_some(elapsed, |d, ms| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(unit(14.))
                        .text_color(rgb(if running.is_some() { accent } else { DIM }))
                        .child(format!("{:.1}s", ms as f64 / 1000.)),
                )
            })
            .when(lines > 1 && elapsed.is_none(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(unit(13.))
                        .text_color(rgb(DIM))
                        .child(format!("{lines} lines")),
                )
            });
        div()
            .w_full()
            .min_w_0()
            .when(!compact, |d| d.text_size(unit(16.)).line_height(unit(23.)))
            .child(header)
            .when(
                (open && self.lazy || self.input_only && self.clipped) && self.loading.is_none(),
                |d| {
                    let view = cx.weak_entity();
                    d.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, w, cx| {
                                if bounds.intersects(&w.content_mask().bounds) {
                                    cx.defer(move |cx| {
                                        let _ = view.update(cx, |v, cx| {
                                            if let Some(p) = v.chat_pane(pane)
                                                && let Some(i) = p.index(index as i64)
                                            {
                                                p.load_tool(pane, i, cx);
                                            }
                                        });
                                    });
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                },
            )
            .when_some(self.detail.as_ref(), |d, detail| {
                let body = detail.get_or_init(|| {
                    let mut draft = Draft::default();
                    let text = if self.input_only {
                        &self.body[..self.command_len]
                    } else {
                        &self.body
                    };
                    let text = text.trim_end_matches(['\n', '\r']);
                    let (command, output) = text.split_at(self.command_len.min(text.len()));
                    draft.literal(command, &style(MONO, FG));
                    draft.literal(output, &style(MONO, 0xbfbfbf));
                    draft.finish()
                });
                d.child(
                    div()
                        .ml(unit(10.))
                        .pl(unit(12.))
                        .py(unit(5.))
                        .border_l_2()
                        .border_color(rgb(RULE))
                        .child(body.draw([pane, index, 0, 0, 0], cx)),
                )
            })
    }
}

enum Body {
    Message(Vec<Section>),
    Tool(Tool),
    Media(super::artifact::Artifact, bool),
}
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Reply {
    #[default]
    Plain,
    Progress,
    Explicit,
    Final,
}

pub struct Block {
    pub(super) reply: Reply,
    pub seq: i64,
    pub time: Option<u64>,
    pub bytes: usize,
    pub user: bool,
    pub work: bool,
    pub background: bool,
    prose: bool,
    body: Body,
    prs: OnceCell<Vec<String>>,
}
impl super::Pane {
    pub(super) fn load_tool(&mut self, id: usize, i: usize, cx: &mut Context<Preview>) {
        if !matches!(&self.blocks[i].body, Body::Tool(t) if (t.lazy || t.clipped) && t.loading.is_none())
        {
            return;
        }
        let seq = self.blocks[i].seq;
        let mut q = self.query(id);
        q["tool"] = seq.into();
        let Body::Tool(tool) = &mut self.blocks[i].body else {
            unreachable!()
        };
        let target = self.target;
        tool.loading = Some(cx.spawn(async move |view, cx| {
            let result = super::remote::metadata(target, q).await;
            let _ = view.update(cx, |v, cx| {
                let Some(p) = v.chat_pane(id) else { return };
                let Some(i) = p.index(seq) else { return };
                let block = &mut p.blocks[i];
                let Body::Tool(tool) = &mut block.body else {
                    return;
                };
                tool.loading = None;
                let pending = mem::take(&mut tool.pending);
                match result {
                    Ok(data) => {
                        tool.lazy = false;
                        if mem::take(&mut tool.clipped)
                            && let Some(input) = data["input"].as_str()
                        {
                            tool.body = input.to_owned();
                            tool.command_len = input.len();
                            tool.breaks = input.matches('\n').count();
                            if let Some(detail) = &mut tool.detail {
                                detail.take();
                            }
                        }
                        for e in super::live::rows(&data["events"]).iter().chain(&pending) {
                            block.append_result(e, super::live::s(&e["body"]));
                        }
                    }
                    Err(error) => {
                        tool.detail = None;
                        v.error = Some(error.into());
                    }
                }
                cx.notify();
            });
        }));
    }
}

pub(super) fn user_bubble<D: Styled>(d: D) -> D {
    d.max_w(relative(0.80))
        .bg(rgb(0x303030))
        .rounded(unit(18.))
        .px(unit(15.))
        .py(unit(8.))
}

impl Block {
    pub fn new(kind: &str, body: &str) -> Self {
        let sections = if kind == "text-file" {
            let mut draft = Draft::default();
            draft.push(body, &style(MONO, FG));
            vec![Section::Text(draft.finish())]
        } else if kind != "error"
            && let Ok(root) = to_mdast(body, &ParseOptions::gfm())
        {
            // Formulas are found around the parsed code and links, then hidden from Markdown.
            match math::Document::extract(body, &root)
                .and_then(|m| Some((to_mdast(&m.markdown, &ParseOptions::gfm()).ok()?, m)))
            {
                Some((root, math)) => Markdown::parse(&root, math),
                None => Markdown::parse(&root, math::Document::default()),
            }
        } else {
            let mut draft = Draft::default();
            if kind == "error" {
                draft.literal(body.trim_end(), &style(MONO, 0xff9285));
            } else {
                draft.literal(body, &style(UI, FG));
            }
            vec![Section::Text(draft.finish())]
        };
        Self {
            seq: 0,
            time: None,
            bytes: body.len(),
            user: kind == "user",
            work: false,
            background: false,
            reply: Reply::Plain,
            prose: matches!(kind, "user" | "assistant"),
            body: Body::Message(sections),
            prs: OnceCell::new(),
        }
    }

    pub fn media(target: Target, data: &serde_json::Value, sent: bool) -> Self {
        if !sent
            && let Some(rows) = data["table"].as_array()
            && let Some(block) = Self::display_table(target, rows)
        {
            return block;
        }
        Self {
            seq: 0,
            time: None,
            bytes: data["data"].as_str().map_or(0, str::len),
            user: false,
            work: false,
            background: false,
            reply: Reply::Plain,
            prose: false,
            body: Body::Media(super::artifact::Artifact::new(target, data), sent),
            prs: OnceCell::new(),
        }
    }

    fn display_table(target: Target, rows: &[serde_json::Value]) -> Option<Self> {
        let width = rows.first()?.as_array()?.len();
        if width == 0 {
            return None;
        }
        let mut bytes = 0;
        let mut cells = Vec::with_capacity(rows.len());
        let mut files = std::collections::BTreeMap::new();
        for (r, row) in rows.iter().enumerate() {
            let row = row.as_array().filter(|row| row.len() == width)?;
            let mut values = Vec::with_capacity(width);
            for (i, item) in row.iter().enumerate() {
                let mut draft = Draft::default();
                let text = if let Some(text) = item.as_str() {
                    text
                } else {
                    let path = item["source"].as_str()?;
                    files.insert((r, i), super::artifact::Artifact::new(target, item));
                    bytes += item["data"].as_str().map_or(0, str::len);
                    path.rsplit('/').next()?
                };
                bytes += text.len();
                let mut run = style(UI, FG);
                if r == 0 {
                    run.font.weight = FontWeight::SEMIBOLD;
                }
                draft.literal(text, &run);
                values.push(draft.finish());
            }
            cells.push(values);
        }
        let mut table = Table::new(&vec![AlignKind::None; width], cells);
        for &(_, i) in files.keys() {
            table.columns[i].width = 320.;
        }
        table.files = files;
        Some(Self {
            seq: 0,
            time: None,
            bytes,
            user: false,
            work: false,
            background: false,
            reply: Reply::Plain,
            prose: false,
            body: Body::Message(vec![Section::Table(table)]),
            prs: OnceCell::new(),
        })
    }

    pub fn tool(event: &serde_json::Value, body: &str) -> Self {
        let kind = if let Some(sender) = event["sender"].as_str() {
            ToolKind::Notice {
                wake: matches!(sender, "Job" | "Schedule"),
            }
        } else if event["kind"] == "shell" {
            ToolKind::Shell
        } else {
            ToolKind::Call
        };
        Self {
            seq: 0,
            time: None,
            bytes: body.len(),
            user: false,
            work: !matches!(kind, ToolKind::Notice { .. }),
            background: false,
            reply: Reply::Plain,
            prose: false,
            body: Body::Tool(Tool {
                kind,
                started: event["tool_started"].as_u64(),
                elapsed: event["tool_ms"].as_u64(),
                id: event["tool_id"].as_str().map(str::to_owned),
                index: event["tool_index"].as_u64(),
                body: body.to_owned(),
                command_len: body.len(),
                preview: match event["sender"].as_str() {
                    Some(sender) => format!("{sender}  ·  {}", Tool::preview(kind, body)).into(),
                    None => Tool::preview(kind, body),
                },
                breaks: body.matches('\n').count(),
                detail: None,
                input_only: false,
                lazy: event["lazy"] == true,
                clipped: event["clipped"] == true,
                through: 0,
                loading: None,
                pending: Vec::new(),
            }),
            prs: OnceCell::new(),
        }
    }

    pub(super) fn flash_changes(&mut self, previous: &Self, at: Instant) {
        let (Body::Message(sections), Body::Message(old)) = (&mut self.body, &previous.body) else {
            return;
        };
        for (i, section) in sections.iter_mut().enumerate() {
            let before = old.get(i);
            let text = match section {
                Section::Group { .. } => continue,
                Section::Text(text) | Section::Math(text) => text,
                Section::Code(code) => &mut code.plain,
                Section::Table(table) => {
                    for (r, row) in table.rows.iter_mut().enumerate() {
                        for (c, cell) in row.iter_mut().enumerate() {
                            let old = match before {
                                Some(Section::Table(t)) => t.rows.get(r).and_then(|row| row.get(c)),
                                _ => None,
                            };
                            cell.flash_changes(old, at);
                        }
                    }
                    continue;
                }
            };
            let old = match before {
                Some(Section::Text(text) | Section::Math(text)) => Some(text),
                Some(Section::Code(code)) => Some(&code.plain),
                _ => None,
            };
            text.flash_changes(old, at);
        }
    }

    pub(super) fn published(&self) -> bool {
        self.prose && self.seq > 0
    }

    pub(super) fn activity_label(group: &[Self], turn: Option<u64>) -> String {
        use std::fmt::Write;
        let (mut calls, mut messages, mut wakes) = (0, 0, 0);
        let mut last = None;
        let mut running = 0;
        let mut earliest = None;
        for block in group {
            let Body::Tool(tool) = &block.body else {
                continue;
            };
            match tool.kind {
                ToolKind::Notice { wake: true } => wakes += 1,
                ToolKind::Notice { wake: false } => messages += 1,
                _ => {
                    calls += 1;
                    last = tool.elapsed;
                    if let Some(start) = tool.started.filter(|&s| turn.is_some_and(|t| s >= t)) {
                        running += 1;
                        earliest = Some(earliest.map_or(start, |first: u64| first.min(start)));
                    }
                }
            }
        }
        let mut label = String::new();
        for (n, name) in [
            (calls, "tool call"),
            (
                group.iter().filter(|b| b.reply == Reply::Progress).count(),
                "update",
            ),
            (messages, "agent message"),
            (wakes, "job wake"),
        ] {
            if n == 0 {
                continue;
            }
            if !label.is_empty() {
                label.push_str(" · ");
            }
            let _ = write!(label, "{n} {name}{}", if n == 1 { "" } else { "s" });
        }
        if let Some(start) = earliest {
            let now = std::time::UNIX_EPOCH
                .elapsed()
                .unwrap_or_default()
                .as_millis() as u64;
            let _ = write!(
                label,
                " · {running} running · {:.1}s",
                now.saturating_sub(start) as f64 / 1000.
            );
        } else if let Some(ms) = last {
            let _ = write!(
                label,
                " · {}{:.1}s",
                if calls > 1 { "last " } else { "" },
                ms as f64 / 1000.
            );
        }
        label
    }

    pub fn is_tool(&self) -> bool {
        self.work && matches!(self.body, Body::Tool(_))
    }

    pub(super) fn is_output(&self) -> bool {
        matches!(self.body, Body::Media(_, false))
            || !self.prose
                && matches!(&self.body, Body::Message(s) if matches!(s.as_slice(), [Section::Table(_)]))
    }

    pub fn is_media(&self) -> bool {
        matches!(self.body, Body::Media(..))
            || matches!(&self.body, Body::Message(s) if matches!(s.as_slice(),[Section::Table(t)] if !t.files.is_empty()))
    }

    pub fn append_result(&mut self, event: &serde_json::Value, text: &str) -> bool {
        let Body::Tool(tool) = &mut self.body else {
            return false;
        };
        if matches!(tool.kind, ToolKind::Notice { .. })
            || (event["kind"] == "output" || event["kind"] == "shell_end")
                != (tool.kind == ToolKind::Shell)
            || tool.id.as_deref() != event["tool_id"].as_str()
            || tool.index != event["tool_index"].as_u64()
        {
            return false;
        }
        let seq = event["seq"].as_i64().unwrap();
        if seq <= tool.through {
            return true;
        }
        if event["kind"] != "output" {
            tool.started = None;
            tool.elapsed = event["tool_ms"].as_u64();
        }
        if tool.lazy {
            if tool.loading.is_some() {
                tool.pending.push(event.clone());
            }
            return true;
        }
        tool.through = seq;
        if text.is_empty() || (tool.kind == ToolKind::Call && text == tool.body) {
            return true;
        }
        if (tool.detail.is_none() || tool.input_only)
            && tool.body.len() - tool.command_len + text.len() > INLINE_OUTPUT
        {
            tool.defer_output();
            self.prs.take();
            return true;
        }
        if tool.body.len() == tool.command_len && !tool.body.ends_with('\n') {
            tool.body.push('\n');
            tool.breaks += 1;
        }
        tool.body.push_str(text);
        tool.breaks += text.matches('\n').count();
        if let Some(detail) = &mut tool.detail {
            detail.take();
        }
        self.prs.take();
        true
    }

    pub fn expand(&mut self) {
        if let Body::Tool(tool) = &mut self.body {
            if tool.input_only {
                tool.detail = None;
            }
            tool.input_only = false;
            tool.detail.get_or_insert_with(Default::default);
        }
    }

    pub(super) fn set_visibility(&mut self, level: super::ToolView) {
        if let Body::Tool(tool) = &mut self.body {
            let full = self.work && level == super::ToolView::Full;
            tool.input_only = self.work && level == super::ToolView::Inputs;
            tool.detail = (full || tool.input_only).then(Default::default);
            if !full {
                tool.loading = None;
                tool.pending.clear();
            }
            if !full && tool.body.len() - tool.command_len > INLINE_OUTPUT {
                tool.defer_output();
                self.prs.take();
            }
        }
    }

    pub(super) fn miniature(&self) -> Option<SharedString> {
        let Body::Message(sections) = &self.body else {
            return None;
        };
        let text = sections.iter().find_map(|section| match section {
            Section::Group { .. } => None,
            Section::Text(r) | Section::Math(r) => Some(&r.text),
            Section::Code(c) => Some(&c.plain.text),
            Section::Table(table) => table.rows.first()?.first().map(|r| &r.text),
        })?;
        Some(if text.len() > 600 {
            text[..text.floor_char_boundary(600)].to_owned().into()
        } else {
            text.clone()
        })
    }

    pub fn pr_links(&self) -> &[String] {
        self.prs.get_or_init(|| {
            let mut prs = Vec::new();
            match &self.body {
                Body::Media(..) => (),
                Body::Tool(tool) => {
                    for (_, url) in bare_links(&tool.body) {
                        if cockpit::is_pr(&url) && !prs.contains(&url) {
                            prs.push(url);
                        }
                    }
                }
                Body::Message(sections) => {
                    let mut collect = |rich: &Rich| {
                        if let Some(links) = &rich.links {
                            for (_, url) in links.iter() {
                                if cockpit::is_pr(url) && !prs.contains(url) {
                                    prs.push(url.clone());
                                }
                            }
                        }
                    };
                    for section in sections {
                        match section {
                            Section::Group { .. } | Section::Math(_) => (),
                            Section::Text(text) => collect(text),
                            Section::Code(code) => collect(&code.plain),
                            Section::Table(table) => {
                                table.rows.iter().flatten().for_each(&mut collect)
                            }
                        }
                    }
                }
            }
            prs
        })
    }

    pub fn draw(
        &self,
        index: usize,
        pane: usize,
        turn_start: Option<u64>,
        cx: &mut Context<Preview>,
    ) -> Div {
        let bubble = self.bubble(index, pane, turn_start, cx);
        if self.user {
            return user_row().child(bubble);
        }
        div()
            .flex()
            .w_full()
            .min_w_0()
            .py(unit(if self.is_tool() { 1. } else { 6. }))
            .child(bubble)
    }

    pub(super) fn bubble(
        &self,
        index: usize,
        pane: usize,
        turn_start: Option<u64>,
        cx: &mut Context<Preview>,
    ) -> Stateful<Div> {
        viewport::drawing(pane, self, cx);
        let bubble = div()
            .id(("message", index))
            .min_w_0()
            .when(!self.user, |d| d.w_full())
            .when(self.user, user_bubble);
        let index = if self.seq == 0 && self.user {
            // Pending user rows have distinct local keys, not transcript sequences.
            index
        } else if self.seq == 0 {
            usize::MAX
        } else {
            self.seq as usize
        };
        match &self.body {
            Body::Media(artifact, sent) => bubble
                .when(*sent, |d| d.flex().justify_end())
                .child(artifact.draw(pane, *sent, cx)),
            Body::Tool(tool) => bubble.child(tool.draw(index, pane, turn_start, cx)),
            Body::Message(sections) => bubble
                .flex()
                .flex_col()
                .gap(unit(10.))
                .when(
                    self.user && sections.iter().any(|s| matches!(s, Section::Table(_))),
                    |d| d.w_full(),
                )
                .children(Section::draw(sections, 0..sections.len(), index, pane, cx)),
        }
    }
}

pub(super) fn user_row() -> Div {
    div().flex().w_full().min_w_0().justify_end().py(unit(6.))
}

#[cfg(test)]
mod file_tests {
    use super::{Block, Body, Section};

    #[test]
    fn chat_links_work_in_bare_text_and_markdown_but_reject_arbitrary_routes() {
        let block = Block::new(
            "assistant",
            "(ply://chat/d2800a6f), [Ply Icon](ply://chat/0123456789abcdef0123456789abcdef). `ply://chat/aabbccdd` [bad](ply://chat/d2800a6f/kill)",
        );
        assert!(block.pr_links().is_empty());
        let Body::Message(sections) = &block.body else {
            panic!()
        };
        let Section::Text(text) = &sections[0] else {
            panic!()
        };
        let links: Vec<_> = text
            .links
            .as_ref()
            .unwrap()
            .iter()
            .map(|(range, url)| (&text.text[range.clone()], super::chat_target(url).unwrap()))
            .collect();
        assert_eq!(
            links,
            [
                ("ply://chat/d2800a6f", "d2800a6f"),
                ("Ply Icon", "0123456789abcdef0123456789abcdef"),
                ("ply://chat/aabbccdd", "aabbccdd")
            ]
        );
        for invalid in [
            "",
            "foo",
            "../abcdef12",
            "1234567z",
            "abcdefgh",
            "d2800a6f?x",
            "d2800a6f#x",
            "0123456789abcdef0123456789abcdef0",
        ] {
            assert!(super::chat_target(&format!("ply://chat/{invalid}")).is_none());
        }
    }

    #[test]
    fn chat_keeps_original_pr_targets_for_click_time_routing_and_the_picker() {
        let block = Block::new(
            "assistant",
            "👋 (prcockpit://pr/org/app/42), [PR](https://github.com/org/app/pull/43) and pr://org/app/44.",
        );
        assert_eq!(
            block.pr_links(),
            [
                "prcockpit://pr/org/app/42",
                "https://github.com/org/app/pull/43",
                "pr://org/app/44"
            ]
        );
        let Body::Message(sections) = &block.body else {
            panic!()
        };
        let Section::Text(text) = &sections[0] else {
            panic!()
        };
        let labels: Vec<_> = text
            .links
            .as_ref()
            .unwrap()
            .iter()
            .map(|(range, _)| &text.text[range.clone()])
            .collect();
        assert_eq!(
            labels,
            ["prcockpit://pr/org/app/42", "PR", "pr://org/app/44"]
        );
    }

    #[test]
    fn markdown_links_keep_files_clickable_but_code_and_other_schemes_inert() {
        let block = Block::new(
            "assistant",
            "[**notes**](docs/plan%20A.md#top) [web](https://example.org) [skip](javascript:alert) `[code](x.md)`",
        );
        let Body::Message(sections) = block.body else {
            panic!()
        };
        let Section::Text(text) = &sections[0] else {
            panic!()
        };
        let links = text.links.as_ref().unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!(&text.text[links[0].0.clone()], "notes");
        assert_eq!(links[0].1, "docs/plan%20A.md#top");
        assert_eq!(links[1].1, "https://example.org");
    }
}
