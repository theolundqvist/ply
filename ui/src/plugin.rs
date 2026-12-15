//! The host owns the plugin and its behavior. Only data crosses the bridge;
//! no executable, filesystem access or arbitrary desktop commands live here.
use super::*;
use plywake_plugin::{Kind, Node, View};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Source {
    pub name: String,
    pub state: Value,
}

#[derive(Deserialize)]
pub(super) struct Rendered {
    revision: String,
    view: View,
}

pub(super) type Reply = Result<Option<Rendered>, String>;

pub(super) fn decode(mut response: Value) -> Reply {
    if let Some(error) = response["error"].as_str() {
        return Err(error.into());
    }
    let rendered: Option<Rendered> =
        serde_json::from_value(response["ok"].take()).map_err(|e| e.to_string())?;
    if let Some(r) = &rendered {
        r.view.validate()?;
    }
    Ok(rendered)
}

pub(super) struct Plugin {
    pub source: Source,
    root: Option<Rc<Node>>,
    revision: Option<String>,
    error: Option<String>,
    list: ListState,
    last: Option<Instant>,
    loading: Option<Task<()>>,
    actions: VecDeque<String>,
}

impl Pane {
    pub fn open_plugin(&mut self, source: Source) {
        self.title = "Plugin".into();
        self.plugin = Some(Plugin::new(source));
    }
}

impl Plugin {
    fn new(source: Source) -> Self {
        Self {
            source,
            root: None,
            revision: None,
            error: None,
            list: ListState::new(0, ListAlignment::Top, px(100.)),
            last: None,
            loading: None,
            actions: VecDeque::new(),
        }
    }

    fn request(&mut self) -> Value {
        json!({"op":"plugin-render", "plugin":self.source.name, "state":self.source.state,
            "action":self.actions.pop_front(), "revision":self.revision})
    }

    // Serialize actions with polls: a click during a refresh uses the state
    // from that refresh, not a stale copy. Closing the pane drops the task.
    pub fn refresh(&mut self, id: usize, cx: &mut Context<Preview>) {
        if self.loading.is_some()
            || (self.actions.is_empty()
                && self
                    .last
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(2)))
        {
            return;
        }
        self.last = Some(Instant::now());
        let request = self.request();
        self.loading = Some(cx.spawn(async move |view, cx| {
            let reply = remote::render_plugin(request).await;
            let _ = view.update(cx, |v, cx| {
                let Some(pane) = v.panes.get_mut(&id) else {
                    return;
                };
                let Some(plugin) = &mut pane.plugin else {
                    return;
                };
                plugin.loading = None;
                if let Some(title) = plugin.receive(reply) {
                    pane.title = title.into();
                }
                if !plugin.actions.is_empty() && v.online {
                    plugin.refresh(id, cx);
                }
                cx.notify();
            });
        }));
    }

    fn receive(&mut self, reply: Reply) -> Option<String> {
        self.error = None;
        let rendered = match reply {
            Ok(Some(rendered)) => rendered,
            Ok(None) => return None,
            Err(error) => {
                self.error = Some(error);
                return None;
            }
        };
        let View {
            title, root, state, ..
        } = rendered.view;
        let mut top = self.list.logical_scroll_top();
        let items = entries(&root);
        // If rows were inserted above the viewport, keep the same item and
        // pixel offset in view. At the top, show newly inserted rows instead.
        if top.item_ix > 0
            && let Some(previous) = &self.root
            && let Some(key) = entries(previous)
                .get(top.item_ix)
                .and_then(|n| n.id.as_ref())
            && let Some(index) = items.iter().position(|n| n.id.as_ref() == Some(key))
        {
            top.item_ix = index;
        }
        self.list.reset(items.len());
        self.list.scroll_to(top);
        self.root = Some(Rc::new(root));
        self.source.state = state;
        self.revision = Some(rendered.revision);
        Some(title)
    }

    pub fn draw(&self, id: usize, online: bool, cx: &mut Context<Preview>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .text_size(unit(14.))
            .line_height(unit(19.));
        let error = if online {
            self.error.as_deref()
        } else {
            Some("Offline")
        };
        if let Some(error) = error {
            let state = if self.root.is_some() {
                "Stale"
            } else {
                "Unavailable"
            };
            body = body.child(
                div()
                    .p(unit(8.))
                    .text_color(rgb(0xffbf73))
                    .child(format!("{state} · {error}")),
            );
        }
        let Some(root) = &self.root else {
            return body.when(error.is_none(), |d| {
                d.child(
                    div()
                        .p(unit(10.))
                        .text_color(rgb(DIM))
                        .child("Loading plugin…"),
                )
            });
        };
        let tree = root.clone();
        let rows = list(
            self.list.clone(),
            cx.processor(move |_, index: usize, _, cx| {
                let items = entries(&tree);
                let gap = if index + 1 == items.len() {
                    0.
                } else {
                    spacing(tree.gap)
                };
                div()
                    .pb(unit(gap))
                    .child(draw_node(&items[index], index, id, cx))
                    .into_any_element()
            }),
        )
        .flex_1()
        .min_h_0()
        .w_full();
        if root.kind == Kind::Column {
            body.child(
                styled(root, 0, id, cx)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(rows),
            )
        } else {
            body.child(rows)
        }
    }
}

// A root column is a virtualized vertical list. Its direct children can be
// arbitrarily composed rows, nested columns, or standalone text.
fn entries(root: &Node) -> &[Node] {
    if root.kind == Kind::Column {
        &root.children
    } else {
        std::slice::from_ref(root)
    }
}

fn spacing(value: Option<u16>) -> f32 {
    value.unwrap_or_default().min(128) as f32
}

fn color(value: &str, theme: Theme) -> Option<u32> {
    match value {
        "foreground" => Some(theme.0[1]),
        "muted" => Some(DIM),
        "surface" => Some(0x282828),
        "accent" => Some(theme.accent()),
        _ => extensions::color(value),
    }
}

fn styled(node: &Node, index: usize, id: usize, cx: &mut Context<Preview>) -> Stateful<Div> {
    let theme = Theme::current(cx);
    let mut element = div()
        .id(("plugin-node", index))
        .min_w_0()
        .p(unit(spacing(node.pad)))
        .when_some(node.size, |d, size| {
            let size = size.clamp(8, 64) as f32;
            d.text_size(unit(size))
                .line_height(unit((size * 1.36).round()))
        })
        .when(node.bold, |d| d.font_weight(FontWeight::BOLD))
        .when(node.truncate, |d| d.truncate())
        .when_some(
            node.color.as_deref().and_then(|s| color(s, theme)),
            |d, c| d.text_color(rgb(c)),
        )
        .when_some(node.bg.as_deref().and_then(|s| color(s, theme)), |d, c| {
            d.bg(rgb(c))
        });
    if let Some(url) = node.link.as_deref().and_then(dashboard::link) {
        element = element
            .cursor_pointer()
            .hover(|d| d.underline())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&url);
            });
    } else if let Some(action) = node.action.clone() {
        element = element
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff16)))
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                if !view.online {
                    return;
                }
                if let Some(plugin) = view.panes.get_mut(&id).and_then(|p| p.plugin.as_mut())
                    && plugin.actions.len() < 8
                {
                    plugin.actions.push_back(action.clone());
                    plugin.refresh(id, cx);
                }
            }));
    }
    element
}

fn draw_node(node: &Node, index: usize, id: usize, cx: &mut Context<Preview>) -> Stateful<Div> {
    let element = styled(node, index, id, cx);
    if node.kind == Kind::Text {
        return element.child(node.text.clone());
    }
    let row = node.kind == Kind::Row;
    element
        .flex()
        .gap(unit(spacing(node.gap)))
        .when(row, |d| d.items_center())
        .when(!row, |d| d.flex_col())
        .children(
            node.children.iter().enumerate().map(|(i, child)| {
                draw_node(child, i, id, cx).when(child.grow && row, |d| d.flex_1())
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::{Plugin, Source, Theme, color, decode, entries, json};
    use gpui::{ListOffset, px};
    use plywake_plugin::{View, column, row, text};

    fn demo() -> Plugin {
        Plugin::new(Source {
            name: "demo".into(),
            state: json!(null),
        })
    }

    #[test]
    fn click_uses_latest_state_and_is_not_replayed_on_failure() {
        let mut pane = demo();
        assert_eq!(
            pane.request(),
            json!({"op":"plugin-render","plugin":"demo","action":null,"state":null,"revision":null})
        );
        pane.actions.push_back("next".into());
        let view = View::new("Test", text("One").on_click("next")).state(json!({"v":1}));
        let reply = decode(json!({"ok":{"revision":"r1","view":view}}));
        assert_eq!(pane.receive(reply).as_deref(), Some("Test"));
        assert_eq!(
            pane.request(),
            json!({"op":"plugin-render","plugin":"demo","action":"next","state":{"v":1},"revision":"r1"})
        );
        pane.receive(decode(json!({"error":"timed out"})));
        assert_eq!(pane.error.as_deref(), Some("timed out"));
        assert_eq!(pane.request()["action"], json!(null));
        assert_eq!(pane.root.as_ref().unwrap().text, "One");
        pane.receive(decode(json!({"ok":null})));
        assert!(pane.error.is_none());
        assert_eq!(pane.request()["revision"], "r1");
        let saved = serde_json::to_value(&pane.source).unwrap();
        assert_eq!(saved, json!({"name":"demo","state":{"v":1}}));
        let mut restored = Plugin::new(serde_json::from_value(saved).unwrap());
        assert_eq!(restored.request()["state"], json!({"v":1}));
        assert_eq!(restored.request()["revision"], json!(null));
        assert_eq!(demo().request()["state"], json!(null));
    }

    #[test]
    fn virtualized_root_keeps_anchor_across_inserts_and_rejects_bad_views() {
        let mut pane = demo();
        let render = |from: usize| {
            let root = column()
                .children((from..20).map(|i| row().id(i.to_string()).child(text("Item").grow())));
            let view = View::new("List", root);
            decode(json!({"ok":{"revision":from.to_string(),"view":view}}))
        };
        pane.receive(render(3));
        pane.list.scroll_to(ListOffset {
            item_ix: 5,
            offset_in_item: px(8.),
        });
        pane.receive(render(0));
        let top = pane.list.logical_scroll_top();
        assert_eq!(top.item_ix, 8);
        assert_eq!(top.offset_in_item, px(8.));
        let invalid = View::new("List", text("bad").child(text("nested")));
        pane.receive(decode(json!({"ok":{"revision":"invalid","view":invalid}})));
        assert!(pane.error.is_some());
        assert_eq!(pane.request()["revision"], "0");
        assert_eq!(entries(pane.root.as_ref().unwrap()).len(), 20);
        assert_eq!(
            entries(&row().child(text("First")).child(text("Second"))).len(),
            1
        );
    }

    #[test]
    fn plugin_palette_resolves_theme_and_exact_hex_only() {
        let theme = Theme([1, 2, 3, 4, 5]);
        assert_eq!(color("foreground", theme), Some(2));
        assert_eq!(color("accent", theme), Some(3));
        assert_eq!(color("#ABCDef", theme), Some(0xabcdef));
        assert_eq!(color("#fff", theme), None);
    }
}
