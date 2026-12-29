use super::*;
use std::sync::OnceLock;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

pub(super) struct Code {
    pub(super) plain: Rich,
    language: Option<&'static str>,
    highlighted: OnceCell<Rc<OnceCell<Rich>>>,
}

impl Code {
    pub(super) fn new(source: &str, tag: Option<&str>) -> Self {
        let mut draft = Draft::default();
        draft.literal(source, &style(MONO, FG));
        Self {
            plain: draft.finish(),
            language: language(tag, source),
            highlighted: OnceCell::new(),
        }
    }

    pub(super) fn draw(&self, key: selection::Key, cx: &mut Context<Preview>) -> AnyElement {
        let rich = self
            .language
            .and_then(|lang| {
                self.highlighted
                    .get_or_init(|| {
                        let result = Rc::new(OnceCell::new());
                        let slot = Rc::downgrade(&result);
                        let text = self.plain.text.clone();
                        let links = self.plain.links.clone();
                        cx.spawn(async move |view, cx| {
                            if slot.strong_count() == 0 {
                                return;
                            }
                            let source = text.clone();
                            let spans = cx
                                .background_executor()
                                .spawn(async move { highlight(lang, &source) })
                                .await;
                            if let (Some(slot), Some(spans)) = (slot.upgrade(), spans) {
                                let runs =
                                    runs(&spans, links.as_deref().map_or(&[], Vec::as_slice));
                                let _ = slot.set(Rich {
                                    text,
                                    runs,
                                    links,
                                    math: Vec::new(),
                                    flash: None,
                                });
                                let _ = view.update(cx, |_, cx| cx.notify());
                            }
                        })
                        .detach();
                        result
                    })
                    .get()
            })
            .unwrap_or(&self.plain);
        div()
            .min_w_0()
            .rounded(unit(8.))
            .bg(rgba(0x00000040))
            .px(unit(13.))
            .py(unit(10.))
            .child(rich.draw_with_flash(key, self.plain.flash.as_deref(), cx))
            .into_any_element()
    }
}

fn language(tag: Option<&str>, source: &str) -> Option<&'static str> {
    let s = source.trim_start();
    let tag = tag.unwrap_or_default().to_ascii_lowercase();
    Some(match tag.as_str() {
        "ts" | "tsx" | "typescript" | "mts" | "cts" => "tsx",
        "js" | "jsx" | "javascript" | "mjs" | "cjs" => "js",
        "rust" | "rs" => "rust",
        "sh" | "bash" | "shell" | "zsh" => "bash",
        "py" | "python" | "python3" => "python",
        "go" | "golang" => "go",
        "swift" => "swift",
        "sql" | "postgresql" | "mysql" | "sqlite" => "sql",
        "json" | "jsonc" | "jsonl" => "json",
        "yml" | "yaml" => "yaml",
        "toml" => "toml",
        "html" | "xml" => "html",
        "css" => "css",
        "diff" | "patch" => "diff",
        "" => {
            let first = s.split_ascii_whitespace().next()?;
            match first {
                "diff" | "@@" | "---" => "diff",
                "def" | "from" | "async" if s.lines().next()?.ends_with(':') => "python",
                "fn" | "pub" | "impl" | "use" | "mod" => "rust",
                "func" | "package" if s.contains("package ") || s.contains(":=") => "go",
                "func" | "guard" => "swift",
                "SELECT" | "INSERT" | "UPDATE" | "CREATE" | "WITH" => "sql",
                "echo" | "export" | "curl" | "git" | "cargo" | "cd" | "sudo" | "npm" | "bun"
                | "ply" => "bash",
                _ if s.starts_with("#!") => "bash",
                _ if s.starts_with(['{', '['])
                    && serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok() =>
                {
                    "json"
                }
                _ if s.starts_with('<') && s.contains("</") => "html",
                _ if s.contains('(') || s.contains("=>") || s.contains(" = ") => "tsx",
                _ => return None,
            }
        }
        _ => return None,
    })
}

const COLORS: &[(&str, u32)] = &[
    ("keyword", 0xd2a8ff),
    ("operator", 0xff9090),
    ("function", 0x83c5ff),
    ("method", 0x83c5ff),
    ("string", 0xa5df9e),
    ("comment", 0x90999f),
    ("type", 0xffc78c),
    ("constructor", 0xffc78c),
    ("number", 0xffb987),
    ("constant", 0xffb987),
    ("boolean", 0xffb987),
    ("property", 0x7eddd8),
    ("field", 0x7eddd8),
    ("attribute", 0x7eddd8),
    ("tag", 0xff9090),
    ("variable.builtin", 0xd2a8ff),
    ("variable.parameter", 0xffc78c),
    ("escape", 0x77c8ff),
    ("label", 0x7eddd8),
];

fn config(lang: &str) -> &'static HighlightConfiguration {
    macro_rules! grammar {
        ($language:expr, $query:expr) => {{
            static CONFIG: OnceLock<HighlightConfiguration> = OnceLock::new();
            CONFIG.get_or_init(|| {
                let mut c = HighlightConfiguration::new($language.into(), lang, $query, "", "")
                    .expect("bundled highlight query");
                c.configure(&COLORS.iter().map(|(name, _)| *name).collect::<Vec<_>>());
                c
            })
        }};
    }
    match lang {
        "tsx" => grammar!(
            tree_sitter_typescript::LANGUAGE_TSX,
            &[
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            ]
            .join("\n")
        ),
        "js" => grammar!(
            tree_sitter_javascript::LANGUAGE,
            &[
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            ]
            .join("\n")
        ),
        "json" => grammar!(
            tree_sitter_json::LANGUAGE,
            tree_sitter_json::HIGHLIGHTS_QUERY
        ),
        "rust" => grammar!(
            tree_sitter_rust::LANGUAGE,
            tree_sitter_rust::HIGHLIGHTS_QUERY
        ),
        "python" => grammar!(
            tree_sitter_python::LANGUAGE,
            tree_sitter_python::HIGHLIGHTS_QUERY
        ),
        "bash" => grammar!(
            tree_sitter_bash::LANGUAGE,
            tree_sitter_bash::HIGHLIGHT_QUERY
        ),
        "go" => grammar!(tree_sitter_go::LANGUAGE, tree_sitter_go::HIGHLIGHTS_QUERY),
        "swift" => grammar!(
            tree_sitter_swift::LANGUAGE,
            tree_sitter_swift::HIGHLIGHTS_QUERY
        ),
        "sql" => grammar!(
            tree_sitter_sequel::LANGUAGE,
            tree_sitter_sequel::HIGHLIGHTS_QUERY
        ),
        "yaml" => grammar!(
            tree_sitter_yaml::LANGUAGE,
            tree_sitter_yaml::HIGHLIGHTS_QUERY
        ),
        "toml" => grammar!(
            tree_sitter_toml_ng::LANGUAGE,
            tree_sitter_toml_ng::HIGHLIGHTS_QUERY
        ),
        "html" => grammar!(
            tree_sitter_html::LANGUAGE,
            tree_sitter_html::HIGHLIGHTS_QUERY
        ),
        "css" => grammar!(tree_sitter_css::LANGUAGE, tree_sitter_css::HIGHLIGHTS_QUERY),
        "diff" => grammar!(
            tree_sitter_diff::LANGUAGE,
            tree_sitter_diff::HIGHLIGHTS_QUERY
        ),
        _ => unreachable!(),
    }
}

fn highlight(lang: &str, source: &str) -> Option<Vec<(usize, u32)>> {
    let mut highlighter = Highlighter::new();
    let mut spans: Vec<(usize, u32)> = Vec::new();
    let mut colors = Vec::new();
    for event in highlighter
        .highlight(config(lang), source.as_bytes(), None, |_| None)
        .ok()?
    {
        match event.ok()? {
            HighlightEvent::HighlightStart(h) => colors.push(COLORS[h.0].1),
            HighlightEvent::HighlightEnd => {
                colors.pop();
            }
            HighlightEvent::Source { end, .. } => {
                let color = colors.last().copied().unwrap_or(FG);
                if let Some(last) = spans.last_mut()
                    && last.1 == color
                {
                    last.0 = end;
                } else {
                    spans.push((end, color));
                }
            }
        }
    }
    Some(spans)
}

// Link ends must remain run boundaries for Cockpit badges.
fn runs(spans: &[(usize, u32)], links: &[(Range<usize>, String)]) -> Vec<TextRun> {
    let mut runs = Vec::with_capacity(spans.len());
    let mut offset = 0;
    let mut links = links.iter().peekable();
    for &(end, color) in spans {
        while offset < end {
            let (until, ink) = match links.peek() {
                Some((range, _)) if offset == range.start => {
                    let stop = range.end;
                    links.next();
                    (stop, LINK)
                }
                Some((range, _)) => (end.min(range.start), color),
                None => (end, color),
            };
            runs.push(TextRun {
                len: until - offset,
                ..style(MONO, ink)
            });
            offset = until;
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::{Code, FG, LINK, highlight, language, rgb, runs};
    #[test]
    fn colors_do_not_change_source_or_link_offsets() {
        let code =
            "await atlas.get({ name: 'café' }) // https://github.com/example/project/pull/42";
        let block = Code::new(code, None);
        let spans = highlight(block.language.unwrap(), code).unwrap();
        let r = runs(&spans, block.plain.links.as_deref().unwrap());
        assert_eq!(r.iter().map(|run| run.len).sum::<usize>(), code.len());
        assert_eq!(
            r.last().unwrap().len,
            "https://github.com/example/project/pull/42".len()
        );
        assert_eq!(r.last().unwrap().color, rgb(LINK).into());
        assert!(r.iter().any(|run| run.color == rgb(0xa5df9e).into()));
    }
    #[test]
    fn bundled_queries_color_code() {
        for (tag, source) in [
            ("ts", "const count: number = 42"),
            ("jsx", "<Title text='ok'/>"),
            ("py", "def add(x): return x+1"),
            ("go", "package main"),
            ("rs", "fn main() {}"),
            ("swift", "let x = 1"),
            ("sh", "echo 'ok'"),
            ("json", r#"{"x":42}"#),
            ("sql", "SELECT name FROM cities;"),
            ("yaml", "name: 'city'"),
            ("toml", "name = 'city'"),
            ("html", "<section>ok</section>"),
            ("css", "body {color: red;}"),
            ("diff", "+added\n-removed\n"),
        ] {
            let spans = highlight(language(Some(tag), source).unwrap(), source).unwrap();
            assert!(spans.iter().any(|(_, c)| *c != FG), "{tag}");
            assert_eq!(spans.last().unwrap().0, source.len());
        }
    }
}
