//! Native pane plugin protocol. Executables run on the host, not on the desktop.
use serde::{Deserialize, Serialize};
pub use serde_json::{Value, json};
use std::io;

pub const VERSION: u8 = 1;

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && matches!(b, b'-' | b'_'))
        })
    {
        return Err("expected a plugin name, not a path or command".into());
    }
    Ok(())
}

// Bound the shape *before* converting JSON into recursive Rust types. Small
// wire payloads can otherwise expand to deep stacks or huge vectors of Nodes.
fn within_budget(value: &Value, levels: usize, remaining: &mut usize) -> bool {
    if levels == 0 || *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    let next = |child: &Value| within_budget(child, levels - 1, remaining);
    match value {
        Value::Array(a) => a.iter().all(next),
        Value::Object(o) => o.values().all(next),
        _ => true,
    }
}

pub fn validate_input(state: &Value, action: Option<&str>) -> Result<(), String> {
    if action.is_some_and(|s| s.is_empty() || s.len() > 1024) {
        return Err("plugin action must be 1–1024 bytes".into());
    }
    if !within_budget(state, 16, &mut 4096) {
        return Err("plugin state exceeds 16 levels or 4,096 values".into());
    }
    if state.to_string().len() > 64 * 1024 {
        return Err("plugin state exceeds 64 KiB".into());
    }
    Ok(())
}

/// Layout hint, not a device identifier. Older clients default to regular.
#[derive(Default, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Viewport {
    #[default]
    Regular,
    Compact,
}

impl Viewport {
    pub fn is_compact(&self) -> bool {
        matches!(self, Self::Compact)
    }
}

/// The desktop round-trips the last successful view's state independently for each pane.
#[derive(Serialize, Deserialize, Debug)]
pub struct Request {
    pub version: u8,
    pub state: Value,
    pub action: Option<String>,
    #[serde(default)]
    pub viewport: Viewport,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct View {
    pub version: u8,
    pub title: String,
    pub root: Node,
    #[serde(default)]
    pub state: Value,
}

impl View {
    pub fn new(title: impl Into<String>, root: Node) -> Self {
        Self {
            version: VERSION,
            title: title.into(),
            root,
            state: Value::Null,
        }
    }

    /// Both the host and the desktop check the wire data independently.
    pub fn decode(value: Value) -> Result<Self, String> {
        if !within_budget(&value, 24, &mut 65_536) {
            return Err("plugin response exceeds JSON complexity limit".into());
        }
        let view: Self = serde_json::from_value(value).map_err(|_| "invalid plugin view")?;
        view.validate()?;
        Ok(view)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != VERSION
            || self.title.trim().is_empty()
            || self.title.len() > 512
            || self.title.chars().any(char::is_control)
        {
            return Err("expected a version 1 plugin view with a short title".into());
        }
        validate_input(&self.state, None)?;
        // Only direct children of the root column are virtualized. A single
        // unbounded row defeats virtualization even if the whole view is small.
        let mut count = 0;
        let mut entry = 0;
        let mut text_bytes = 0;
        let mut stack = vec![(&self.root, 1)];
        while let Some((node, depth)) = stack.pop() {
            if depth == 2 && self.root.kind == Kind::Column {
                entry = 0;
            }
            count += 1;
            entry += 1;
            text_bytes += node.text.len();
            if count > 10_000 || depth > 10 || entry > 256 {
                return Err(
                    "plugin view exceeds 10,000 elements, 10 levels or 256 elements per list entry"
                        .into(),
                );
            }
            if node.text.len() > 8192 || text_bytes > 256 * 1024 || node.text.contains('\0') {
                return Err("invalid plugin text (8 KiB per label, 256 KiB total)".into());
            }
            if node.link.as_ref().is_some_and(|url| url.len() > 4096) {
                return Err("plugin link exceeds 4 KiB".into());
            }
            if node.kind == Kind::Text && !node.children.is_empty() {
                return Err("text nodes cannot have children".into());
            }
            if node.action.is_some() && node.link.is_some() {
                return Err("choose either a click action or a link".into());
            }
            if let Some(action) = &node.action {
                validate_input(&Value::Null, Some(action))?;
            }
            stack.extend(node.children.iter().map(|child| (child, depth + 1)));
        }
        Ok(())
    }

    pub fn state(mut self, state: Value) -> Self {
        self.state = state;
        self
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Row,
    Column,
    Text,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u16>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grow: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

pub fn row() -> Node {
    Node::new(Kind::Row)
}
pub fn column() -> Node {
    Node::new(Kind::Column)
}
pub fn text(label: impl Into<String>) -> Node {
    Node {
        text: label.into(),
        ..Node::new(Kind::Text)
    }
}

impl Node {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            text: String::new(),
            children: Vec::new(),
            id: None,
            pad: None,
            gap: None,
            size: None,
            bold: false,
            color: None,
            bg: None,
            grow: false,
            truncate: false,
            action: None,
            link: None,
        }
    }
    pub fn child(mut self, node: Node) -> Self {
        self.children.push(node);
        self
    }
    pub fn children(mut self, nodes: impl IntoIterator<Item = Node>) -> Self {
        self.children.extend(nodes);
        self
    }
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
    pub fn pad(mut self, px: u16) -> Self {
        self.pad = Some(px);
        self
    }
    pub fn gap(mut self, px: u16) -> Self {
        self.gap = Some(px);
        self
    }
    pub fn size(mut self, px: u16) -> Self {
        self.size = Some(px);
        self
    }
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub fn color(mut self, color: impl Into<String>) -> Self {
        self.color = Some(color.into());
        self
    }
    pub fn bg(mut self, color: impl Into<String>) -> Self {
        self.bg = Some(color.into());
        self
    }
    pub fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }
    pub fn grow(mut self) -> Self {
        self.grow = true;
        self
    }
    pub fn on_click(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }
    pub fn link(mut self, url: impl Into<String>) -> Self {
        self.link = Some(url.into());
        self
    }
}

/// Render once for a refresh or click. Only write protocol output to stdout.
pub fn serve(render: impl FnOnce(Request) -> Result<View, String>) -> io::Result<()> {
    let req: Request = serde_json::from_reader(io::stdin().lock())?;
    if req.version != VERSION {
        return Err(io::Error::other("unsupported plugin protocol"));
    }
    let result = render(req);
    let out = io::stdout().lock();
    match result {
        Ok(view) => serde_json::to_writer(out, &view)?,
        Err(error) => serde_json::to_writer(out, &json!({"error":error}))?,
    }
    Ok(())
}

#[test]
fn viewport_is_optional_and_bounded() {
    let mut raw = json!({"version":1,"state":null,"action":null});
    let parse = |v| serde_json::from_value::<Request>(v);
    assert!(!parse(raw.clone()).unwrap().viewport.is_compact());
    raw["viewport"] = json!("compact");
    assert!(parse(raw.clone()).unwrap().viewport.is_compact());
    raw["viewport"] = json!("unknown");
    assert!(parse(raw).is_err());
}
