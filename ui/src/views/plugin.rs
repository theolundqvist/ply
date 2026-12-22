//! The host owns the plugin and its behavior. Only data crosses the bridge;
//! no executable, filesystem access or arbitrary desktop commands live here.
use super::*;
use crate::target::Target;
use ply_plugin::{Kind, Node, View};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Source {
    pub name: String,
    pub state: Value,
}

struct Rendered {
    revision: String,
    view: View,
}

type Reply = Result<Option<Rendered>, String>;

fn decode(mut response: Value) -> Reply {
    if let Some(error) = response["error"].as_str() {
        return Err(error.chars().take(512).collect());
    }
    let mut result = response
        .get_mut("ok")
        .ok_or("Missing plugin response")?
        .take();
    if result.is_null() {
        return Ok(None);
    }
    let revision = result["revision"]
        .as_str()
        .filter(|s| s.len() <= 128)
        .ok_or("Invalid plugin revision")?
        .to_owned();
    let view = View::decode(result.get_mut("view").ok_or("Missing plugin view")?.take())?;
    Ok(Some(Rendered { revision, view }))
}

const MAX_FAILURES: u8 = 3;
const MAX_HIDDEN_VIEWS: usize = 8;

// Keep recent validated trees in their own panes, not in workspace storage.
// Let in-flight calls finish before parking so a click is never replayed.
pub(super) fn park_hidden(mut hidden: Vec<&mut Plugin>) {
    hidden.retain_mut(|p| {
        if p.loading.is_some() {
            return false;
        }
        p.actions.clear();
        p.workers = None;
        p.root.is_some()
    });
    if hidden.len() > MAX_HIDDEN_VIEWS {
        hidden.sort_unstable_by_key(|p| std::cmp::Reverse(p.last_visible));
        for p in &mut hidden[MAX_HIDDEN_VIEWS..] {
            p.evict();
        }
    }
}

pub(crate) struct Plugin {
    pub(super) source: Source,
    root: Option<Rc<Node>>,
    revision: Option<String>,
    error: Option<String>,
    list: ListState,
    resume: Option<ListOffset>,
    workers: Option<async_channel::Sender<PluginCall>>,
    failures: u8,
    last: Option<Instant>,
    last_visible: Instant,
    loading: Option<Task<()>>,
    actions: VecDeque<String>,
}

impl Pane {
    fn plugin_mut(&mut self) -> Option<&mut Plugin> {
        match self.view.as_mut()? {
            super::View::Plugin(p) => Some(p),
            _ => None,
        }
    }
}

impl Plugin {
    pub fn waiting_for_content(&self) -> bool {
        self.root.is_none() && self.error.is_none()
    }

    pub(super) fn restore(raw: &str) -> Option<Self> {
        let source: Source = serde_json::from_str(raw).ok()?;
        ply_plugin::validate_name(&source.name).ok()?;
        ply_plugin::validate_input(&source.state, None).ok()?;
        Some(Self::new(source))
    }

    pub(super) fn new(source: Source) -> Self {
        Self {
            source,
            root: None,
            revision: None,
            error: None,
            list: ListState::new(0, ListAlignment::Top, px(100.)),
            resume: None,
            workers: None,
            failures: 0,
            last: None,
            last_visible: Instant::now(),
            loading: None,
            actions: VecDeque::new(),
        }
    }

    pub fn show(&mut self, target: Target, id: usize, online: bool, cx: &mut Context<Preview>) {
        self.last_visible = Instant::now();
        // Start on the first frame instead of waiting for the workspace tick.
        // A recent cached view still observes the normal refresh interval.
        if online && self.workers.is_none() {
            self.refresh(target, id, cx);
        }
    }

    fn evict(&mut self) {
        if self.root.take().is_some() {
            self.resume = Some(self.list.logical_scroll_top());
            self.list.reset(0);
            self.revision = None;
            self.last = None;
        }
    }

    fn request(&mut self) -> Value {
        json!({"op":"plugin-render", "plugin":self.source.name, "state":self.source.state,
            "action":self.actions.pop_front(), "revision":self.revision})
    }

    // Serialize actions with polls: a click during a refresh uses the state
    // from that refresh, not a stale copy. Closing the pane drops the task.
    pub fn refresh(&mut self, target: Target, id: usize, cx: &mut Context<Preview>) {
        if self.loading.is_some()
            || self.failures >= MAX_FAILURES
            || (self.actions.is_empty()
                && self
                    .last
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(2)))
        {
            return;
        }
        let workers = self.workers.get_or_insert_with(|| pool(target));
        if workers.is_full() {
            return; // Backpressure: don't allocate a request or pop a click yet.
        }
        let workers = workers.clone();
        self.last = Some(Instant::now());
        // All producers run on this UI thread. Submit before yielding, so a
        // burst of visible panes cannot queue an unbounded set of send tasks.
        let (respond, reply) = async_channel::bounded(1);
        if workers.try_send((self.request(), respond)).is_err() {
            self.receive(Err("Plugin workers stopped".into()));
            self.workers = None;
            cx.notify();
            return;
        }
        self.loading = Some(cx.spawn(async move |view, cx| {
            let reply = reply
                .recv()
                .await
                .unwrap_or_else(|_| Err("Plugin worker stopped".into()));
            let _ = view.update(cx, |v, cx| {
                if reply.is_err()
                    && let Some(launch) = &mut v.startup
                {
                    launch.errors += 1;
                }
                let Some(pane) = v.panes.get_mut(&id) else {
                    return;
                };
                let Some(plugin) = pane.plugin_mut() else {
                    return;
                };
                plugin.loading = None;
                let changed = !matches!(reply, Ok(None)) || plugin.error.is_some();
                let title = plugin.receive(reply);
                if !plugin.actions.is_empty() && v.online {
                    plugin.refresh(v.target, id, cx);
                }
                if let Some(title) = title {
                    pane.title = title.into();
                }
                if changed {
                    cx.notify();
                }
            });
        }));
    }

    fn receive(&mut self, reply: Reply) -> Option<String> {
        self.error = None;
        if reply.is_ok() {
            self.failures = 0;
        }
        let rendered = match reply {
            Ok(Some(rendered)) => rendered,
            Ok(None) => return None,
            Err(error) => {
                self.error = Some(error);
                self.failures = self.failures.saturating_add(1);
                self.actions.clear();
                if self.failures >= MAX_FAILURES {
                    self.workers = None;
                    self.evict();
                }
                return None;
            }
        };
        let View {
            title, root, state, ..
        } = rendered.view;
        let mut top = self
            .resume
            .take()
            .unwrap_or_else(|| self.list.logical_scroll_top());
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
        if self.failures >= MAX_FAILURES {
            return body.when(online, |d| {
                d.child(
                    div()
                        .id(("retry-plugin", id))
                        .p(unit(8.))
                        .cursor_pointer()
                        .text_color(rgb(Theme::current(cx).accent()))
                        .child("Plugin paused · Retry")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view.online
                                && let Some(p) = view.panes.get_mut(&id).and_then(Pane::plugin_mut)
                            {
                                p.failures = 0;
                                p.last = None;
                                p.refresh(view.target, id, cx);
                                cx.notify();
                            }
                        })),
                )
            });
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
                let Some(item) = items.get(index) else {
                    return div().into_any_element();
                };
                let gap = if index + 1 == items.len() {
                    0.
                } else {
                    spacing(tree.gap)
                };
                div()
                    .pb(unit(gap))
                    .min_h(unit(1.))
                    .child(draw_node(item, index, id, cx))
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
        element =
            element
                .cursor_pointer()
                .hover(|d| d.underline())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cockpit::open(&url, window, cx);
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
                if let Some(plugin) = view.panes.get_mut(&id).and_then(Pane::plugin_mut)
                    && plugin.failures < MAX_FAILURES
                    && plugin.actions.len() < 8
                {
                    plugin.actions.push_back(action.clone());
                    plugin.refresh(view.target, id, cx);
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

// Keep slow renders off the desktop RPC queue and reuse host connections. A
// broken connection fails that request: never replay an action on reconnect.
type PluginCall = (Value, async_channel::Sender<Reply>);

// Each host has its own queue and persistent bridges. Weak handles let the
// last hidden/closed pane on that host release both bridges and workers.
fn pool(target: Target) -> async_channel::Sender<PluginCall> {
    thread_local! {
        static POOLS: std::cell::RefCell<BTreeMap<Target, async_channel::WeakSender<PluginCall>>> = const { std::cell::RefCell::new(BTreeMap::new()) };
    }
    POOLS.with_borrow_mut(|pools| {
        if let Some(send) = pools.get(&target).and_then(|p| p.upgrade()) {
            return send;
        }
        let (send, recv) = async_channel::bounded::<PluginCall>(4);
        for _ in 0..2 {
            let calls = recv.clone();
            let _ = std::thread::Builder::new()
                .name("plugin-render".into())
                .spawn(move || {
                    let mut bridge = None;
                    while let Ok((request, respond)) = calls.recv_blocking() {
                        if respond.is_closed() {
                            continue;
                        }
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            if bridge.is_none() {
                                bridge = Some(
                                    remote::Bridge::connect(target).map_err(|e| e.to_string())?,
                                );
                            }
                            // Allow space for the envelope around a 1 MiB view.
                            bridge
                                .as_mut()
                                .unwrap()
                                .call_bounded(&request, 2 * 1024 * 1024)
                                .map_err(|e| e.to_string())
                                .and_then(decode)
                        }));
                        let reply = result.unwrap_or_else(|_| Err("Plugin worker failed".into()));
                        if reply.is_err() {
                            bridge = None;
                        }
                        let _ = respond.send_blocking(reply);
                    }
                });
        }
        pools.insert(target, send.downgrade());
        send
    })
}

#[cfg(test)]
mod tests {
    use super::{Plugin, Source, Target, Theme, color, decode, entries, json, pool};
    use gpui::{ListOffset, px};
    use ply_plugin::{View, column, row, text};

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
    fn worker_connections_are_shared_only_within_the_same_host() {
        let cloud = pool(Target::Cloud);
        let local = pool(Target::ThisMac);
        assert!(!cloud.same_channel(&local));
        assert!(cloud.same_channel(&pool(Target::Cloud)));
        assert!(local.same_channel(&pool(Target::ThisMac)));
        let old = cloud.downgrade();
        drop(cloud);
        assert!(old.upgrade().is_none());
        assert!(local.same_channel(&pool(Target::ThisMac)));
    }

    #[test]
    fn hidden_pane_releases_workers_but_reuses_unchanged_view() {
        let mut pane = demo();
        let view = View::new("Test", text("One")).state(json!(42));
        pane.receive(decode(json!({"ok":{"revision":"r1","view":view}})));
        pane.workers = Some(pool(Target::Cloud));
        let pool = pane.workers.as_ref().unwrap().downgrade();
        let last = super::Instant::now();
        pane.last = Some(last);
        let root = pane.root.clone().unwrap();
        super::park_hidden(vec![&mut pane]);
        assert!(pool.upgrade().is_none());
        assert_eq!(pane.last, Some(last));
        assert_eq!(pane.request()["revision"], "r1");
        assert_eq!(pane.request()["state"], 42);
        pane.receive(Ok(None));
        assert!(super::Rc::ptr_eq(&root, pane.root.as_ref().unwrap()));
    }

    #[test]
    fn oldest_hidden_view_is_evicted_but_its_state_and_scroll_survive() {
        let mut panes: Vec<_> = (0..=super::MAX_HIDDEN_VIEWS).map(|_| demo()).collect();
        let view =
            View::new("Test", column().child(text("One")).child(text("Two"))).state(json!(42));
        for p in &mut panes {
            p.receive(decode(json!({"ok":{"revision":"r1","view":view}})));
            p.list.scroll_to(ListOffset {
                item_ix: 1,
                offset_in_item: px(3.),
            });
        }
        panes[1].last_visible = panes[0].last_visible - super::Duration::from_secs(1);
        super::park_hidden(panes.iter_mut().collect());
        for (i, p) in panes.iter_mut().enumerate() {
            assert_eq!(p.root.is_none(), i == 1);
            if i == 1 {
                assert_eq!(p.request()["revision"], json!(null));
                assert_eq!(p.request()["state"], 42);
                p.receive(decode(json!({"ok":{"revision":"r2","view":view}})));
            }
            let top = p.list.logical_scroll_top();
            assert_eq!(top.item_ix, 1);
            assert_eq!(top.offset_in_item, px(3.));
        }
    }

    #[test]
    fn repeated_failures_discard_cached_view() {
        let mut pane = demo();
        let view = View::new("Test", text("One")).state(json!(42));
        pane.receive(decode(json!({"ok":{"revision":"r1","view":view}})));
        for _ in 0..super::MAX_FAILURES {
            pane.actions.push_back("never replay".into());
            pane.receive(Err("crashed".into()));
        }
        assert!(pane.actions.is_empty() && pane.root.is_none());
        assert_eq!(pane.failures, super::MAX_FAILURES);
        assert_eq!(pane.source.state, 42);
    }

    #[test]
    fn reject_heavy_rows_and_deep_views_before_drawing() {
        let check = |view| decode(json!({"ok":{"revision":"r","view":view}})).is_ok();
        assert!(check(View::new(
            "List",
            column().children((0..400).map(|_| text("x")))
        )));
        assert!(!check(View::new(
            "Wide",
            row().children((0..400).map(|_| text("x")))
        )));
        assert!(!check(View::new("Long", text("x".repeat(8193)))));
        let deep = (0..35).fold(text("x"), |n, _| column().child(n));
        assert!(!check(View::new("Nested", deep)));
        assert!(decode(json!({"ok":false})).is_err());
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
