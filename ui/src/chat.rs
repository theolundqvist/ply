use super::{DIM, FG};
use gpui::{prelude::*, *};
use markdown::{ParseOptions, mdast::Node, to_mdast};
use std::{ops::Range, rc::Rc};
pub const MONO: &str = "JetBrains Mono";
pub const UI: &str = if cfg!(target_os = "macos") {
    ".SystemUIFont"
} else {
    "Lato"
};
const CODE: u32 = 0x00ff88;
const LINK: u32 = 0x00b4ff;
#[derive(Default)]
struct Rich {
    text: String,
    runs: Vec<TextRun>,
    links: Vec<(Range<usize>, String)>,
}
impl Rich {
    fn push(&mut self, s: &str, color: u32, mono: bool) {
        if s.is_empty() {
            return;
        }
        self.text.push_str(s);
        self.runs.push(TextRun {
            len: s.len(),
            font: font(if mono { MONO } else { UI }),
            color: rgb(color).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    fn append(&mut self, n: &Node, color: u32) {
        match n {
            Node::Text(t) => self.push(&t.value, color, false),
            Node::InlineCode(t) => self.push(&t.value, CODE, true),
            Node::Code(t) => self.push(&t.value, FG, true),
            Node::Break(_) => self.push("\n", color, false),
            Node::Link(link) => {
                let start = self.text.len();
                for child in &link.children {
                    self.append(child, LINK);
                }
                if ["https://", "http://", "prcockpit://"]
                    .iter()
                    .any(|prefix| link.url.starts_with(prefix))
                {
                    self.links.push((start..self.text.len(), link.url.clone()));
                }
            }
            Node::Image(img) => self.push(&img.alt, LINK, false),
            Node::Html(t) => self.push(&t.value, color, false),
            _ => {
                let color = match n {
                    Node::Heading(_) => LINK,
                    Node::Blockquote(_) => 0x9ca3b0,
                    _ => color,
                };
                if matches!(n, Node::ListItem(_)) {
                    self.push("•  ", LINK, false);
                }
                if let Some(children) = n.children() {
                    for (i, child) in children.iter().enumerate() {
                        if i > 0 {
                            match n {
                                Node::Root(_) | Node::Blockquote(_) => {
                                    self.push("\n\n", color, false)
                                }
                                Node::List(_) | Node::Table(_) | Node::ListItem(_) => {
                                    self.push("\n", color, false)
                                }
                                Node::TableRow(_) => self.push("    ", color, false),
                                _ => {}
                            }
                        }
                        self.append(child, color);
                    }
                }
            }
        }
    }
}
pub struct Block {
    text: SharedString,
    runs: Vec<TextRun>,
    links: Rc<Vec<(Range<usize>, String)>>,
    pub user: bool,
    tool: bool,
}
impl Block {
    pub fn new(kind: &str, body: &str) -> Self {
        let mut rich = Rich::default();
        let user = kind == "user";
        let tool = matches!(kind, "shell" | "output" | "tool_call" | "tool_result");
        if tool || kind == "error" {
            rich.push(
                body.trim_end(),
                match kind {
                    "error" => 0xff9285,
                    "output" | "tool_result" => DIM,
                    _ => FG,
                },
                true,
            );
        } else if let Ok(root) = to_mdast(body, &ParseOptions::gfm()) {
            rich.append(&root, FG);
        } else {
            rich.push(body, FG, false);
        }
        Self {
            text: rich.text.into(),
            runs: rich.runs,
            links: Rc::new(rich.links),
            user,
            tool,
        }
    }
    pub fn draw(&self, index: usize) -> Div {
        let text = StyledText::new(self.text.clone()).with_runs(self.runs.clone());
        let content = if self.links.is_empty() {
            text.into_any_element()
        } else {
            let links = self.links.clone();
            InteractiveText::new(("message", index), text)
                .on_click(
                    links.iter().map(|(r, _)| r.clone()).collect(),
                    move |i, _, cx| cx.open_url(&links[i].1),
                )
                .into_any_element()
        };
        let bubble = div()
            .min_w_0()
            .when(self.user, |d| {
                d.max_w(relative(0.84))
                    .bg(rgb(0x24333f))
                    .rounded(px(9.))
                    .px(px(11.))
                    .py(px(6.))
            })
            .when(self.tool, |d| {
                d.text_size(px(13.))
                    .border_l_2()
                    .border_color(rgb(0x394550))
                    .pl(px(9.))
            })
            .child(content);
        div()
            .flex()
            .w_full()
            .when(self.user, |d| d.justify_end())
            .py(px(if self.tool { 2. } else { 6. }))
            .child(bubble)
    }
}
