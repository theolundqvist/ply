//! LaTeX in Markdown, laid out by RaTeX and drawn with KaTeX glyphs.
use gpui::*;
use markdown::mdast::Node;
use mathglyph::{DisplayItem, MathLayout, PathCommand};
use std::{borrow::Cow, collections::HashMap, ops::Range, rc::Rc, sync::Arc};

// KaTeX faces have a small x-height; its stylesheet uses 1.21em.
const SCALE: f32 = 1.2;
const MAX_SOURCE: usize = 4096;
// Longer inline formulas get their own scrollable row, since they cannot wrap.
const MAX_INLINE: f32 = 24.;
pub const SPACE: char = '\u{a0}';
// Formulas pass through the Markdown parser as private-use tokens so their
// underscores, backslashes and pipes are not treated as markup.
const OPEN: char = '\u{e000}';
const CLOSE: char = '\u{e001}';

/// Ranges of drawn text that stand in for source text.
pub type Sources = Vec<(Range<usize>, SharedString)>;

pub fn load_fonts(cx: &App) {
    let fonts = mathglyph::FONT_FILES
        .iter()
        .filter(|file| {
            let name = file.trim_start_matches("KaTeX_").trim_end_matches(".ttf");
            in_atlas(name)
        })
        .filter_map(|name| mathglyph::font_bytes(name))
        .collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("Ply: KaTeX fonts: {error:#}");
    }
}

/// Whether GPUI can find this face by family and weight; others are drawn as outlines.
fn in_atlas(name: &str) -> bool {
    // GPUI rejects faces without an `m`. These italics are not flagged as such
    // in their files, so font matching confuses them with the upright faces.
    mathglyph::katex_has_m_glyph(name)
        && !matches!(name, "Main-Italic" | "Main-BoldItalic" | "SansSerif-Italic")
}

/// Copies `range`, replacing each stand-in it touches with the original source.
pub fn expand(text: &str, range: Range<usize>, sources: &[(Range<usize>, SharedString)]) -> String {
    let mut output = String::with_capacity(range.len());
    let mut from = range.start;
    for (span, source) in sources {
        if span.end <= from || span.start >= range.end {
            continue;
        }
        output.push_str(&text[from..span.start.max(from)]);
        output.push_str(source);
        from = span.end.min(range.end);
    }
    output.push_str(&text[from..range.end]);
    output
}

pub struct Formula {
    layout: Arc<MathLayout>,
    pub display: bool,
}

impl Formula {
    pub fn new(tex: &str, display: bool) -> Option<Self> {
        let tex = tex.trim();
        if tex.is_empty() || tex.len() > MAX_SOURCE {
            return None;
        }
        // A layout bug must not take down the chat that contains the formula.
        let layout = std::panic::catch_unwind(|| mathglyph::layout(tex, display))
            .ok()?
            .ok()
            .filter(|l| l.width > 0. && l.width.is_finite() && l.total_height().is_finite())?;
        if !display && layout.width > MAX_INLINE {
            return Self::new(tex, true);
        }
        Some(Self { layout, display })
    }

    /// Row height for a displayed formula, relative to the font size.
    pub fn line_height(&self) -> f32 {
        self.layout.total_height() * SCALE + 0.6
    }

    /// Unbroken blank text at least as wide as the formula.
    pub fn placeholder(&self, family: &SharedString, cx: &App) -> String {
        let text = cx.text_system();
        let size = px(16.);
        let space = text
            .advance(text.resolve_font(&font(family.clone())), size, SPACE)
            .map_or(0.25, |advance| advance.width / size)
            .max(0.1);
        let count = (self.layout.width * SCALE / space).ceil() as usize;
        SPACE.to_string().repeat(count.max(2))
    }

    pub fn paint(
        &self,
        text: &TextLayout,
        range: Range<usize>,
        color: Hsla,
        w: &mut Window,
        cx: &mut App,
    ) {
        let step = SPACE.len_utf8();
        let (Some(first), Some(end), Some(line)) = (
            text.position_for_index(range.start + step),
            text.position_for_index(range.end),
            text.line_layout_for_index(range.start),
        ) else {
            return;
        };
        let row = text.line_height();
        let mut em = line.font_size() * SCALE;
        let (left, width) = if first.y == end.y {
            let count = range.len() / step;
            let space = (end.x - first.x) / (count - 1) as f32;
            (first.x - space, space * count as f32)
        } else {
            // The pane is narrower than the formula, which starts its own row.
            let bounds = text.bounds();
            em *= (bounds.size.width / (em * self.layout.width)).min(1.);
            (bounds.left(), bounds.size.width)
        };
        let top = if self.display {
            end.y + (row - em * self.layout.total_height()) * 0.5
        } else {
            em *= (row * 1.2 / (em * self.layout.total_height())).min(1.);
            let baseline = end.y + (row - line.ascent() - line.descent()) * 0.5 + line.ascent();
            baseline - em * self.layout.height
        };
        let origin = point(left + (width - em * self.layout.width) * 0.5, top);
        self.draw(origin, em, color, w, cx);
    }

    fn draw(&self, origin: Point<Pixels>, em: Pixels, color: Hsla, w: &mut Window, cx: &mut App) {
        let at = |x: f64, y: f64| point(origin.x + em * x as f32, origin.y + em * y as f32);
        let tint = |c: &mathglyph::Color| {
            // Black is the layout engine's default, not a colour chosen by the author.
            if c.r == 0. && c.g == 0. && c.b == 0. {
                color
            } else {
                Rgba {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                    a: c.a,
                }
                .into()
            }
        };
        for item in self.layout.items() {
            match item {
                DisplayItem::GlyphPath {
                    x,
                    y,
                    scale,
                    font,
                    char_code,
                    color,
                } => match Glyphs::get(font, *char_code, w, cx) {
                    Some(Glyph::Atlas(font, glyph)) => {
                        let size = em * *scale as f32;
                        let _ = w.paint_glyph(at(*x, *y), font, glyph, size, tint(color));
                    }
                    Some(Glyph::Outline(path)) => {
                        let at = |px, py| at(x + px * scale, y + py * scale);
                        paint_path(&path, true, at, tint(color), w);
                    }
                    None => {}
                },
                DisplayItem::Line {
                    x,
                    y,
                    width,
                    thickness,
                    color,
                    ..
                } => {
                    let height = (em * *thickness as f32).max(px(1. / w.scale_factor()));
                    let origin = at(*x, *y) - point(px(0.), height * 0.5);
                    let bounds = Bounds::new(origin, size(em * *width as f32, height));
                    w.paint_quad(fill(bounds, tint(color)));
                }
                DisplayItem::Rect {
                    x,
                    y,
                    width,
                    height,
                    color,
                } => {
                    let size = size(em * *width as f32, em * *height as f32);
                    w.paint_quad(fill(Bounds::new(at(*x, *y), size), tint(color)));
                }
                DisplayItem::Path {
                    x,
                    y,
                    commands,
                    fill,
                    color,
                } => paint_path(commands, *fill, |px, py| at(x + px, y + py), tint(color), w),
            }
        }
    }
}

fn paint_path(
    commands: &[PathCommand],
    fill: bool,
    at: impl Fn(f64, f64) -> Point<Pixels>,
    color: Hsla,
    w: &mut Window,
) {
    let mut path = if fill {
        PathBuilder::fill()
    } else {
        PathBuilder::stroke(px(1.))
    };
    for command in commands {
        match *command {
            PathCommand::MoveTo { x, y } => path.move_to(at(x, y)),
            PathCommand::LineTo { x, y } => path.line_to(at(x, y)),
            PathCommand::QuadTo { x1, y1, x, y } => path.curve_to(at(x, y), at(x1, y1)),
            PathCommand::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => path.cubic_bezier_to(at(x, y), at(x1, y1), at(x2, y2)),
            PathCommand::Close => path.close(),
        }
    }
    if let Ok(path) = path.build() {
        w.paint_path(path, color);
    }
}

#[derive(Clone)]
enum Glyph {
    Atlas(FontId, GlyphId),
    Outline(Arc<Vec<PathCommand>>),
}

#[derive(Default)]
struct Glyphs(HashMap<String, HashMap<u32, Option<Glyph>>>);
impl Global for Glyphs {}

impl Glyphs {
    fn get(name: &str, code: u32, w: &Window, cx: &mut App) -> Option<Glyph> {
        let faces = &mut cx.default_global::<Self>().0;
        if let Some(hit) = faces.get(name).and_then(|glyphs| glyphs.get(&code)) {
            return hit.clone();
        }
        let glyph = Self::resolve(name, code, w);
        faces
            .entry(name.to_owned())
            .or_default()
            .insert(code, glyph.clone());
        glyph
    }

    fn resolve(name: &str, code: u32, w: &Window) -> Option<Glyph> {
        let ch = char::from_u32(code)?;
        let (family, style) = name.split_once('-').unwrap_or((name, ""));
        let mut run = super::style(super::UI, super::FG);
        if style.contains("Bold") {
            run.font.weight = FontWeight::BOLD;
        }
        if let Some(data) = mathglyph::font_bytes(&format!("KaTeX_{name}.ttf")) {
            let face = ttf_parser::Face::parse(&data, 0).ok()?;
            if let Some(glyph) = face.glyph_index(ch) {
                run.font.family = format!("KaTeX_{family}").into();
                let text = w.text_system();
                let font = text.resolve_font(&run.font);
                let width = f32::from(face.glyph_hor_advance(glyph)?);
                let expected = px(width * 1000. / f32::from(face.units_per_em()));
                // Glyph IDs only make sense in the face they came from.
                let found = in_atlas(name)
                    && text
                        .advance(font, px(1000.), ch)
                        .is_ok_and(|size| (size.width - expected).abs() < px(5.));
                return if found {
                    Some(Glyph::Atlas(font, GlyphId(glyph.0.into())))
                } else {
                    mathglyph::katex_glyph_outline(name, code).map(Glyph::Outline)
                };
            }
        }
        // Letters KaTeX lacks, such as `å` in `\text`, use the interface font.
        let text = ch.to_string();
        run.len = text.len();
        let line = w
            .text_system()
            .shape_line(text.into(), px(16.), &[run], None);
        let run = line.runs.first()?;
        Some(Glyph::Atlas(run.font_id, run.glyphs.first()?.id))
    }
}

/// A Markdown document whose formulas were replaced by tokens.
#[derive(Default)]
pub struct Document {
    pub markdown: String,
    formulas: Vec<(String, Rc<Formula>)>,
}

pub enum Part<'a> {
    Text(&'a str),
    Math(&'a str, &'a Rc<Formula>),
}

impl Document {
    /// `root` is the plain parse of `source`; its code and links are left alone.
    pub fn extract(source: &str, root: &Node) -> Option<Self> {
        if !(source.contains('$') || source.contains("\\(") || source.contains("\\["))
            || source.contains([OPEN, CLOSE])
        {
            return None;
        }
        let mut literal = Vec::new();
        literals(root, &mut literal);
        literal.sort_unstable_by_key(|range| range.start);
        let mut document = Self::default();
        let mut copied = 0;
        let mut at = 0;
        let mut literal = literal.into_iter().peekable();
        while at < source.len() {
            if let Some(range) = literal.next_if(|range| range.start <= at) {
                at = at.max(range.end);
                continue;
            }
            let limit = literal.peek().map_or(source.len(), |range| range.start);
            let Some((end, formula)) = formula(source, at, limit) else {
                at += match source.as_bytes()[at] {
                    b'\\' => 2,
                    b'$' => source[at..].bytes().take_while(|&b| b == b'$').count(),
                    _ => 1,
                };
                continue;
            };
            document.markdown.push_str(&source[copied..at]);
            document
                .markdown
                .push_str(&format!("{OPEN}{}{CLOSE}", document.formulas.len()));
            document
                .formulas
                .push((source[at..end].to_owned(), Rc::new(formula)));
            copied = end;
            at = end;
        }
        if document.formulas.is_empty() {
            return None;
        }
        document.markdown.push_str(&source[copied..]);
        Some(document)
    }

    pub fn parts<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Part<'a>> {
        let mut rest = text;
        std::iter::from_fn(move || {
            if rest.is_empty() {
                return None;
            }
            if let Some(token) = rest.strip_prefix(OPEN)
                && let Some((index, after)) = token.split_once(CLOSE)
                && let Some((source, formula)) =
                    index.parse().ok().and_then(|i: usize| self.formulas.get(i))
            {
                rest = after;
                return Some(Part::Math(source, formula));
            }
            let skip = if rest.starts_with(OPEN) {
                OPEN.len_utf8()
            } else {
                0
            };
            let end = rest[skip..].find(OPEN).map_or(rest.len(), |i| skip + i);
            let (text, after) = rest.split_at(end);
            rest = after;
            Some(Part::Text(text))
        })
    }

    /// Puts the source back where a token ended up in code or a URL.
    pub fn restore<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if !text.contains(OPEN) {
            return text.into();
        }
        self.parts(text)
            .map(|part| match part {
                Part::Text(text) | Part::Math(text, _) => text,
            })
            .collect::<String>()
            .into()
    }
}

fn literals(node: &Node, ranges: &mut Vec<Range<usize>>) {
    if matches!(
        node,
        Node::Code(_)
            | Node::InlineCode(_)
            | Node::Html(_)
            | Node::Link(_)
            | Node::LinkReference(_)
            | Node::Image(_)
            | Node::ImageReference(_)
            | Node::Definition(_)
    ) {
        ranges.extend(node.position().map(|p| p.start.offset..p.end.offset));
    } else if let Some(children) = node.children() {
        for child in children {
            literals(child, ranges);
        }
    }
}

/// Parses the formula opening at `at` and returns the end of its delimiters.
fn formula(source: &str, at: usize, limit: usize) -> Option<(usize, Formula)> {
    let bytes = source.as_bytes();
    let (open, close) = match bytes[at..] {
        [b'\\', b'(', ..] => (2, "\\)"),
        [b'\\', b'[', ..] => (2, "\\]"),
        [b'$', b'$', b'$', ..] => return None,
        [b'$', b'$', ..] => (2, "$$"),
        [b'$', ..] => (1, "$"),
        _ => return None,
    };
    let start = at + open;
    let stop = closing(source, start, limit, close)?;
    let mut end = stop + close.len();
    let body = &source[start..stop];
    // Without other signs of math, `$5 to 10$` is a price range.
    let shortest = if close == "$" && body.contains(' ') {
        2
    } else {
        3
    };
    if prose(body, shortest) {
        return None;
    }
    let line = source[..at].rfind('\n').map_or(0, |i| i + 1);
    let before = &source[line..at];
    let display = matches!(close, "\\]" | "$$");
    let mut mark = "";
    if display {
        let rest = source[end..].lines().next().unwrap_or_default().trim_end();
        let alone = matches!(rest, "" | "." | "," | ";" | ":")
            && before
                .chars()
                .all(|c| c.is_ascii_digit() || " \t>-*+.)".contains(c));
        // `\[draft\]` is also how Markdown escapes ordinary brackets.
        if close == "\\]" && !alone && !body.contains(['\\', '^', '=']) {
            return None;
        }
        if alone {
            mark = rest;
            end += rest.len();
        }
    } else if close == "$" {
        // Leave prices and shell variables alone.
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        if source[..at].ends_with(word)
            || source[end..].starts_with(word)
            || body.starts_with(char::is_whitespace)
            || body.ends_with(char::is_whitespace)
        {
            return None;
        }
    }
    let mut tex = String::with_capacity(body.len() + 1);
    let quoted = before.trim_start().starts_with('>');
    for (i, line) in body.split('\n').enumerate() {
        let line = if i > 0 && quoted {
            line.trim_start_matches([' ', '>'])
        } else {
            line
        };
        if i > 0 {
            tex.push('\n');
        }
        tex.push_str(line);
    }
    tex.truncate(tex.trim_end().len());
    tex.push_str(mark);
    Some((end, Formula::new(&tex, display)?))
}

/// Finds an unescaped closing delimiter in the same paragraph.
fn closing(source: &str, start: usize, limit: usize, close: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let limit = limit.min(start + MAX_SOURCE);
    let mut at = start;
    let mut blank = false;
    while at < limit {
        if bytes[at..].starts_with(close.as_bytes()) {
            return (at + close.len() <= limit).then_some(at);
        }
        match bytes[at] {
            b'\\' => {
                blank = false;
                at += 1;
            }
            b'\n' if blank => return None,
            b'\n' => blank = true,
            b' ' | b'\t' | b'\r' | b'>' => {}
            _ => blank = false,
        }
        at += 1;
    }
    None
}

/// Whether escaped brackets or dollar signs surround words rather than math.
fn prose(body: &str, shortest: usize) -> bool {
    !body.contains(['\\', '^', '_', '=', '<', '>', '+'])
        && body
            .split(|c: char| !c.is_alphabetic())
            .any(|word| word.chars().count() >= shortest && word.contains(char::is_lowercase))
}

#[cfg(test)]
mod tests {
    // A glob would import GPUI's `test` attribute.
    use super::{Document, expand};
    use markdown::{ParseOptions, to_mdast};

    fn formulas(source: &str) -> Vec<(String, bool)> {
        let root = to_mdast(source, &ParseOptions::gfm()).unwrap();
        let Some(document) = Document::extract(source, &root) else {
            return Vec::new();
        };
        assert_eq!(document.restore(&document.markdown), source);
        document
            .formulas
            .into_iter()
            .map(|(source, formula)| (source, formula.display))
            .collect()
    }

    #[test]
    fn finds_every_delimiter_around_real_formulas() {
        for (source, expected, display) in [
            (
                "compute:\n\n\\[\n(10,000 \\times 100)^2 = 10^{12}\n\\]\n\nnext",
                "\\[\n(10,000 \\times 100)^2 = 10^{12}\n\\]",
                true,
            ),
            (
                "\\[\nN_{\\text{rows}}^2\n+\nN_{\\text{features}}\n\\]",
                "\\[\nN_{\\text{rows}}^2\n+\nN_{\\text{features}}\n\\]",
                true,
            ),
            ("- so $$x_1 = 2$$ holds", "$$x_1 = 2$$", true),
            ("> \\[\n> a^2\n> \\]", "\\[\n> a^2\n> \\]", true),
            ("where \\(d\\) is", "\\(d\\)", false),
            ("where $d_k$, the", "$d_k$", false),
            ("| a |\n|-|\n| \\(|x|\\) |", "\\(|x|\\)", false),
        ] {
            assert_eq!(
                formulas(source),
                [(expected.to_owned(), display)],
                "{source}"
            );
        }
        assert_eq!(formulas("\\[x^2\\]."), [("\\[x^2\\].".to_owned(), true)]);
        let long = format!("so \\({}x\\)", "x + ".repeat(30));
        assert!(formulas(&long)[0].1, "long inline math gets its own row");
    }

    #[test]
    fn leaves_code_prices_variables_and_escaped_brackets_alone() {
        for source in [
            "`\\(x\\)` and `$x$`",
            "```\n\\[\nx^2\n\\]\n```",
            "costs $5 and $10",
            "from $5 to 10$",
            "$5-$10 or $3/$4",
            "$HOME/$PATH and $A, $B",
            "\\[WIP\\] title",
            "- \\[x\\] done",
            "\\(see note\\)",
            "\\[ x^2",
            "\\(x\n\ny\\)",
            "[a](https://example.org/$x$)",
            "\\(\\frac{1\\)",
            "\\\\(x\\\\)",
        ] {
            assert_eq!(formulas(source), [], "{source}");
        }
    }

    #[test]
    fn copying_any_part_of_a_formula_yields_its_source() {
        let sources = vec![(2..8, "$x$".into())];
        let text = "a \u{a0}\u{a0}\u{a0} b";
        assert_eq!(expand(text, 0..text.len(), &sources), "a $x$ b");
        assert_eq!(expand(text, 4..text.len(), &sources), "$x$ b");
        assert_eq!(expand(text, 0..2, &sources), "a ");
    }
}
