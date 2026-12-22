//! One window. Each host owns an immutable connection, tabs and workspace.
//! The desktop only composes them: focus, keyboard navigation and an optional
//! divider. No foreign pane, directory, draft or session enters a host snapshot.
use super::*;
use Target::{Cloud, ThisMac};
use std::{fs, time::Instant};

pub(super) struct Desktop {
    cloud: Entity<Preview>,
    local: Option<Entity<Preview>>,
    // Do not race a previous version of the desktop still saving local chats.
    #[cfg(target_os = "macos")]
    local_lock: Option<fs::File>,
    pub(super) active: Target,
    split: bool,
    ratio: f32,
    dragging: bool,
    chrome: Option<Chrome>,
    pub(super) shutdown: workspace::Shutdown,
}

// Only layout belongs to the window. Never seed the other daemon with a
// Preferences object, which also includes folders, projects and agent IDs.
#[derive(Copy, Clone, PartialEq)]
struct Chrome {
    sidebar: bool,
    width: u16,
    zoom: i8,
}
impl Chrome {
    fn from(prefs: &Preferences) -> Self {
        Self {
            sidebar: prefs.sidebar_mode,
            width: prefs.sidebar,
            zoom: prefs.zoom_steps,
        }
    }
    fn apply(self, prefs: &mut Preferences) {
        prefs.sidebar_mode = self.sidebar;
        prefs.sidebar = self.width;
        prefs.zoom_steps = self.zoom;
    }
}

pub(super) fn active_preview(window: &Window, cx: &App) -> Option<Entity<Preview>> {
    Some(window.root::<Desktop>().flatten()?.read(cx).focused())
}

pub(super) fn open_notification(
    handle: AnyWindowHandle,
    target: Target,
    agent: &str,
    unread: bool,
    cx: &mut App,
) {
    let Some(window) = handle.downcast::<Desktop>() else {
        return;
    };
    let _ = window.update(cx, |d, w, cx| {
        let Some((_, owner)) = d.hosts().find(|(t, _)| *t == target) else {
            return;
        };
        if unread && !alerts::enabled(&owner.read(cx).settings) {
            return;
        }
        d.focus(target, w, cx);
        owner.update(cx, |v, cx| v.open_notification(agent, unread, w, cx));
    });
}

impl Desktop {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Self>, start: Instant) -> Self {
        Self::watch_updates(cx);
        let cloud = Self::connect(Cloud, w, cx, start);
        let desktop = Self {
            cloud,
            local: None,
            #[cfg(target_os = "macos")]
            local_lock: None,
            active: Cloud,
            split: false,
            ratio: 0.5,
            dragging: false,
            chrome: None,
            shutdown: Default::default(),
        };
        Self::track_quit(w, cx);
        let handle = w.window_handle();
        notifications::listen(handle, cx);
        cx.observe_window_activation(w, |d, w, cx| {
            d.focused().update(cx, |v, cx| {
                v.unread_alerts.active = w.is_window_active() && w.is_visible();
                if w.is_window_active()
                    && v.panel.as_ref().is_some_and(|m| m.page == Page::Settings)
                {
                    v.authorization.check(false, cx);
                }
            });
            cx.notify();
        })
        .detach();
        let weak = cx.weak_entity();
        cx.intercept_keystrokes(move |event, w, cx| {
            if w.window_handle() != handle {
                return;
            }
            let _ = weak.update(cx, |d, cx| {
                let handled = d.focused().update(cx, |v, cx| {
                    if v.shortcut(&event.keystroke, w, cx) {
                        v.refocus(w, cx);
                        true
                    } else {
                        false
                    }
                });
                if handled {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            });
        })
        .detach();
        #[cfg(target_os = "macos")]
        let desktop = {
            let mut desktop = desktop;
            desktop.restore(w, cx);
            desktop
        };
        desktop.focused().update(cx, |v, cx| v.refocus(w, cx));
        desktop
    }

    fn connect(
        target: Target,
        w: &mut Window,
        cx: &mut Context<Self>,
        start: Instant,
    ) -> Entity<Preview> {
        let desktop = cx.weak_entity();
        let view = cx.new(|cx| Preview::new(target, desktop, w, cx, start));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        view
    }

    pub(super) fn hosts(&self) -> impl Iterator<Item = (Target, Entity<Preview>)> + use<> {
        std::iter::once((Cloud, self.cloud.clone()))
            .chain(self.local.clone().map(|view| (ThisMac, view)))
    }
    pub(super) fn focused(&self) -> Entity<Preview> {
        match self.active {
            Cloud => self.cloud.clone(),
            ThisMac => self
                .local
                .clone()
                .expect("focus requires a connected workspace"),
        }
    }

    #[cfg(target_os = "macos")]
    fn restore(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let state = fs::read_to_string(Self::state_path()).unwrap_or_default();
        if state.is_empty() && !ThisMac.path().with_file_name("instance.lock").exists() {
            return;
        }
        if !self.connect_local(w, cx) {
            return;
        }
        let (target, split, only) = match state.trim() {
            "split-cloud" => (Cloud, true, false),
            "split-mac" => (ThisMac, true, false),
            "only-cloud" => (Cloud, false, true),
            "only-mac" => (ThisMac, false, true),
            "mac" => (ThisMac, false, false),
            _ => (Cloud, false, false),
        };
        self.split = split;
        if only {
            for (host, view) in self.hosts() {
                view.update(cx, |v, _| v.parked = host != target);
            }
        }
        self.focus(target, w, cx);
    }
    fn state_path() -> std::path::PathBuf {
        target::support().join("window-host")
    }
    fn remember(&self, cx: &App) {
        if self.local.is_some() {
            let prefix = if self.split {
                "split-"
            } else if self.hosts().any(|(_, v)| v.read(cx).parked) {
                "only-"
            } else {
                ""
            };
            let host = match self.active {
                Cloud => "cloud",
                ThisMac => "mac",
            };
            let _ = fs::write(Self::state_path(), format!("{prefix}{host}"));
        }
    }

    #[cfg(target_os = "macos")]
    fn connect_local(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.local.is_some() {
            return true;
        }
        let lock = match workspace::lock(ThisMac) {
            Ok(Some(lock)) => lock,
            result => {
                let msg = match result {
                    Err(e) => format!("Cannot open local workspace: {e}"),
                    _ => "Quit the older local window before opening This Mac".into(),
                };
                self.cloud.update(cx, |v, cx| {
                    v.error = Some(msg.into());
                    cx.notify();
                });
                return false;
            }
        };
        self.local_lock = Some(lock);
        let view = Self::connect(ThisMac, w, cx, Instant::now());
        view.update(cx, |v, cx| {
            let cloud = self.cloud.read(cx);
            v.strip = cloud.strip.clone();
            v.sidebar = cloud.sidebar.clone();
            if cloud.workspace.loaded {
                self.chrome = Some(Chrome::from(&cloud.settings));
            }
            if let Some(chrome) = self.chrome {
                chrome.apply(&mut v.settings);
            }
        });
        self.local = Some(view);
        true
    }

    pub(super) fn focus(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        if self.active == target {
            return;
        }
        let Some((_, next)) = self.hosts().find(|(t, _)| *t == target) else {
            return;
        };
        self.focused().update(cx, |v, cx| {
            v.apply_name(cx);
            v.foreground = false;
            v.panel = None;
            v.viewer = None;
            v.leader = None;
            v.reading = None;
            v.moving = None;
            v.table_drag = None;
            v.drag = None;
            v.sidebar_drag = false;
            v.unread_alerts.active = false;
            Selection::clear(cx);
        });
        self.active = target;
        next.update(cx, |v, cx| {
            v.parked = false;
            v.foreground = true;
            v.unread_alerts.active = w.is_window_active() && w.is_visible();
            v.refocus_needed = false;
            v.reveal_tab(v.current);
            v.refocus(w, cx);
        });
        self.remember(cx);
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    fn start_on(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        let cold = target == ThisMac && self.local.is_none();
        if target == ThisMac && !self.connect_local(w, cx) {
            return;
        }
        let reuse = cold || self.hosts().any(|(t, v)| t == target && v.read(cx).parked);
        self.focus(target, w, cx);
        self.focused().update(cx, |v, cx| {
            v.workspace.new_chat = true;
            if !reuse && v.workspace.loaded && !v.initial {
                v.workspace.new_chat = false;
                v.new_chat(cx);
            } else {
                v.open_requested_chat(cx);
            }
            v.refocus(w, cx);
        });
    }

    pub(super) fn click_tab(
        &mut self,
        target: Target,
        anchor: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, view)) = self.hosts().find(|(h, _)| *h == target) else {
            return;
        };
        let Some(index) = view
            .read(cx)
            .tabs
            .iter()
            .position(|tab| tab.tree.contains(anchor))
        else {
            return;
        };
        let rename = self.active == target && view.read(cx).current == index;
        self.focus(target, w, cx);
        view.update(cx, |v, cx| {
            v.apply_name(cx);
            if rename {
                v.rename(cx);
            } else {
                v.select(index);
            }
            v.refocus(w, cx);
        });
    }
    fn tabs(&self, cx: &App) -> Vec<(Target, usize)> {
        self.hosts()
            .flat_map(|(h, view)| {
                view.read(cx)
                    .visible_tabs()
                    .into_iter()
                    .map(move |i| (h, i))
            })
            .collect()
    }
    fn jump(&mut self, number: usize, w: &mut Window, cx: &mut Context<Self>) {
        let entries = if self.focused().read(cx).settings.sidebar_mode {
            self.sidebar_entries(cx)
        } else {
            self.tabs(cx)
                .into_iter()
                .map(|(h, i)| (h, rail::Entry::Tab(i)))
                .collect()
        };
        let Some((host, entry)) = (if number == 0 {
            entries.last()
        } else {
            entries.get(number - 1)
        }) else {
            return;
        };
        self.focus(*host, w, cx);
        self.focused()
            .update(cx, |v, cx| v.open_entry(entry, w, cx));
    }
    fn cycle(&mut self, prev: bool, w: &mut Window, cx: &mut Context<Self>) {
        let here = (self.active, self.focused().read(cx).current);
        if let Some((host, index)) = neighbor_tab(&self.tabs(cx), here, prev) {
            self.focus(host, w, cx);
            self.focused().update(cx, |v, cx| {
                v.select(index);
                v.refocus(w, cx);
            });
        }
    }
}
fn neighbor_tab(
    tabs: &[(Target, usize)],
    here: (Target, usize),
    prev: bool,
) -> Option<(Target, usize)> {
    if prev {
        tabs.iter().rev().find(|&&next| next < here).or(tabs.last())
    } else {
        tabs.iter().find(|&&next| next > here).or(tabs.first())
    }
    .copied()
}

impl Preview {
    // Wait until restore before opening a fresh chat. A destination's saved
    // draft or running agent is never replaced by a source workspace's data.
    pub(super) fn open_requested_chat(&mut self, cx: &mut Context<Self>) {
        if !self.workspace.loaded
            || self.initial
            || self.workspace.quitting
            || !std::mem::take(&mut self.workspace.new_chat)
        {
            return;
        }
        if !self.sole_blank(cx) {
            self.new_chat(cx);
        }
        self.refocus_needed = true;
        cx.notify();
    }

    pub(super) fn sole_blank(&self, cx: &App) -> bool {
        self.tabs.len() == 1
            && matches!(self.tabs[0].tree, Layout::Pane(_))
            && self.panes[&self.tabs[0].focus].blank(cx)
    }
    pub(super) fn park_tab(&self, w: &Window, cx: &mut App) {
        let source = self.target;
        self.navigate(w, cx, move |d, w, cx| {
            if d.active != source || !d.focused().read(cx).sole_blank(cx) {
                return;
            }
            if let Some((other, _)) = d.hosts().find(|(t, v)| *t != source && !v.read(cx).parked) {
                d.focused().update(cx, |v, _| v.parked = true);
                d.split = false;
                d.focus(other, w, cx);
            }
        });
    }

    // The initiating Preview may still be borrowed by a menu or keyboard
    // handler. Defer window navigation, never the choice of execution target.
    pub(super) fn navigate(
        &self,
        w: &Window,
        cx: &mut App,
        f: impl FnOnce(&mut Desktop, &mut Window, &mut Context<Desktop>) + 'static,
    ) {
        let root = self.desktop.clone();
        w.defer(cx, move |w, cx| {
            let _ = root.update(cx, |d, cx| f(d, w, cx));
        });
    }
    #[cfg(target_os = "macos")]
    pub(super) fn start_on(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, move |d, w, cx| d.start_on(target, w, cx));
    }
    #[cfg(target_os = "macos")]
    pub(super) fn toggle_hosts(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, |d, w, cx| {
            if !d.connect_local(w, cx) {
                return;
            }
            d.split = !d.split;
            if d.split {
                for (_, host) in d.hosts() {
                    host.update(cx, |v, _| v.parked = false);
                }
            }
            d.remember(cx);
            cx.notify();
        });
    }
    pub(super) fn cycle_tabs(&mut self, prev: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, move |d, w, cx| d.cycle(prev, w, cx));
    }
    pub(super) fn jump_tab(&mut self, number: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, move |d, w, cx| d.jump(number, w, cx));
    }
}

impl Render for Desktop {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let front = self.focused();
        let visible = front.read(cx);
        let chrome = Chrome::from(&visible.settings);
        if self.local.is_some()
            && (self.chrome.is_none() || visible.user_layout_changed)
            && visible.workspace.loaded
        {
            self.chrome = Some(chrome);
        }
        // An inactive host may finish restoring an actual chat or receive a
        // phone placement. A closed placeholder must never hide real work.
        for (target, view) in self.hosts() {
            let has_peer = self.hosts().any(|(t, v)| t != target && !v.read(cx).parked);
            view.update(cx, |v, cx| {
                if let Some(chrome) = self.chrome
                    && Chrome::from(&v.settings) != chrome
                {
                    let sidebar_changed = v.settings.sidebar_mode != chrome.sidebar;
                    if v.settings.zoom_steps != chrome.zoom {
                        for pane in v.panes.values() {
                            pane.scroll.remeasure();
                        }
                    }
                    chrome.apply(&mut v.settings);
                    if sidebar_changed {
                        v.sync_alerts(cx);
                    }
                }
                if v.parked && !v.sole_blank(cx) {
                    v.parked = false;
                }
                v.has_peer = has_peer;
                v.user_layout_changed = false;
                v.split_hosts = self.split;
            });
        }
        let mut root = front.update(cx, |v, cx| v.frame(w, cx));
        let area = front.read(cx).content_area(w);
        let mut regions = vec![];
        let mut handles = vec![];
        if self.split {
            Layout::pair(Layout::Pane(0), Layout::Pane(1), true, self.ratio).arrange(
                area,
                &mut regions,
                &mut handles,
            );
        } else {
            regions.push((0, area));
        }
        for (host, view) in self.hosts() {
            if !self.split && host != self.active {
                continue;
            }
            let rect = regions[usize::from(self.split && host.is_mac())].1;
            let layer = view.update(cx, |v, cx| {
                v.bounds = Some(rect);
                if !v.foreground {
                    v.follow_stream(w, cx);
                }
                v.surface(w, cx)
            });
            root = root.child(layer);
        }
        if let Some(handle) = handles.first() {
            let line = handle.line;
            let mut grab = line;
            grab.min[0] -= 3.;
            grab.max[0] += 3.;
            let divider = if self.active == Cloud { ThisMac } else { Cloud };
            let peer = regions[usize::from(divider.is_mac())].1;
            let overlay = front.read(cx).panel.is_some() || front.read(cx).viewer.is_some();
            root = root
                .child(at(line).bg(rgb(0x606060)))
                .child(at(grab).cursor(CursorStyle::ResizeLeftRight).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|d, _, _, cx| {
                        d.dragging = true;
                        cx.stop_propagation();
                    }),
                ))
                .capture_any_mouse_down(cx.listener(move |d, e: &MouseDownEvent, w, cx| {
                    let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
                    if !overlay
                        && (peer.min[0]..peer.max[0]).contains(&x)
                        && (peer.min[1]..peer.max[1]).contains(&y)
                        && !(grab.min[0]..grab.max[0]).contains(&x)
                    {
                        d.focus(divider, w, cx);
                    }
                }))
                .on_mouse_move(cx.listener(move |d, e: &MouseMoveEvent, _, cx| {
                    if d.dragging && e.pressed_button == Some(MouseButton::Left) {
                        d.ratio = ((f32::from(e.position.x) - area.min[0]) / area.size()[0])
                            .clamp(0.2, 0.8);
                        cx.notify();
                    } else {
                        d.dragging = false;
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|d, _, _, _| d.dragging = false),
                );
        }
        root = if front.read(cx).settings.sidebar_mode {
            root.child(self.sidebar(w, cx))
        } else {
            root.child(self.strip(w, cx))
        };
        front.update(cx, |v, cx| v.overlays(root, w, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Chrome, Cloud, Preferences, ThisMac, neighbor_tab};
    #[test]
    fn tab_shortcuts_cross_hosts_without_aliasing_local_indices() {
        let tabs = [(Cloud, 0), (Cloud, 3), (ThisMac, 0), (ThisMac, 2)];
        assert_eq!(neighbor_tab(&tabs, (Cloud, 3), false), Some((ThisMac, 0)));
        assert_eq!(neighbor_tab(&tabs, (ThisMac, 0), true), Some((Cloud, 3)));
        assert_eq!(neighbor_tab(&tabs, (ThisMac, 2), false), Some((Cloud, 0)));
        assert_eq!(neighbor_tab(&tabs, (Cloud, 0), true), Some((ThisMac, 2)));
        assert_eq!(neighbor_tab(&tabs, (ThisMac, 1), true), Some((ThisMac, 0)));
        assert!(neighbor_tab(&[], (Cloud, 0), true).is_none());
    }
    #[test]
    fn window_layout_does_not_copy_projects_or_provider_choices() {
        let mut left = Preferences::default();
        left.folder = "/cloud".into();
        left.model = "model-cloud".into();
        left.sidebar_mode = true;
        let mut right = Preferences::default();
        right.folder = "/mac".into();
        right.model = "model-mac".into();
        Chrome::from(&left).apply(&mut right);
        assert_eq!(right.folder, "/mac");
        assert_eq!(&*right.model, "model-mac");
        assert!(right.sidebar_mode);
    }
}
