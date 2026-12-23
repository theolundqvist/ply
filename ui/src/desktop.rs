//! One window. Each host owns an immutable connection, tabs and workspace.
//! The desktop only composes them: focus, keyboard navigation and an optional
//! divider. No foreign pane, directory, draft or session enters a host snapshot.
use super::*;
use Target::{Cloud, ThisMac};
use std::{fs, time::Instant};

// A per-Mac choice, never part of either daemon's synced settings. Only an
// explicit choice of the other host opens a second connection. In particular,
// an SSH failure, an old instance.lock or a new login must not enable Local.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum HostMode {
    Single(Target),
    Picker(Target),
    Together(Target, bool), // focused host, side by side
}
impl HostMode {
    fn parse(value: &str) -> Self {
        match value.trim() {
            "only-mac" => Self::Single(ThisMac), // also the --local-only installer
            "tabs-mac" => Self::Picker(ThisMac),
            "tabs-cloud" => Self::Picker(Cloud),
            // Preserve a previously opened two-host workspace on upgrade.
            "cloud" => Self::Together(Cloud, false),
            "mac" => Self::Together(ThisMac, false),
            "split-cloud" => Self::Together(Cloud, true),
            "split-mac" => Self::Together(ThisMac, true),
            _ => Self::Single(Cloud),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Single(Cloud) => "only-cloud",
            Self::Single(ThisMac) => "only-mac",
            Self::Picker(Cloud) => "tabs-cloud",
            Self::Picker(ThisMac) => "tabs-mac",
            Self::Together(Cloud, false) => "cloud",
            Self::Together(ThisMac, false) => "mac",
            Self::Together(Cloud, true) => "split-cloud",
            Self::Together(ThisMac, true) => "split-mac",
        }
    }
    fn path() -> std::path::PathBuf {
        target::support().join("window-host")
    }
    pub(super) fn load() -> Self {
        if cfg!(target_os = "macos") {
            Self::parse(&fs::read_to_string(Self::path()).unwrap_or_default())
        } else {
            Self::Single(Cloud)
        }
    }
    pub(super) fn first(self) -> Target {
        match self {
            Self::Single(t) | Self::Picker(t) => t,
            Self::Together(..) => Cloud,
        }
    }
    fn save(self) -> std::io::Result<()> {
        let path = Self::path();
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        use std::io::Write;
        file.write_all(self.name().as_bytes())?;
        file.persist(path)?;
        Ok(())
    }
}

pub(super) struct Desktop {
    views: BTreeMap<Target, Entity<Preview>>,
    host_tabs: bool,
    // Do not race a previous version of the desktop still saving local chats.
    #[cfg(target_os = "macos")]
    local_lock: Option<fs::File>,
    pub(super) active: Target,
    split: bool,
    ratio: f32,
    dragging: bool,
    appearance: appearance::Shared,
    pub(super) shutdown: workspace::Shutdown,
    recent: Recent,
}

// Panes by last visit, newest last. Like an app switcher, the order holds still
// while the shortcut's modifier is down, so each press reaches one pane further.
#[derive(Default)]
struct Recent {
    order: Vec<(Target, usize)>,
    held: bool,
}
impl Recent {
    fn visit(&mut self, here: (Target, usize)) {
        if !self.held && self.order.last() != Some(&here) {
            self.order.retain(|p| *p != here);
            self.order.push(here);
        }
    }
    fn step(&self, here: (Target, usize), back: bool) -> Option<(Target, usize)> {
        let count = self.order.len();
        let at = self.order.iter().position(|p| *p == here)?;
        let next = self.order[(at + if back { count - 1 } else { 1 }) % count];
        (next != here).then_some(next)
    }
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
    pub(super) fn new(
        w: &mut Window,
        cx: &mut Context<Self>,
        start: Instant,
        mode: HostMode,
    ) -> Self {
        Self::watch_updates(cx);
        let first = mode.first();
        let host_tabs = !matches!(mode, HostMode::Single(_));
        let view = Self::connect(first, w, cx, start);
        view.update(cx, |v, _| {
            v.foreground = true;
            v.host_tabs = host_tabs;
        });
        let desktop = Self {
            views: BTreeMap::from([(first, view)]),
            host_tabs,
            #[cfg(target_os = "macos")]
            local_lock: None,
            active: first,
            split: false,
            ratio: 0.5,
            dragging: false,
            appearance: Default::default(),
            shutdown: Default::default(),
            recent: Default::default(),
        };
        Self::track_quit(w, cx);
        let handle = w.window_handle();
        notifications::listen(handle, cx);
        cx.observe_window_activation(w, |d, w, cx| {
            d.recent.held = false;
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
            if let HostMode::Together(target, split) = mode
                && desktop.connect_host(ThisMac, w, cx)
            {
                desktop.split = split;
                desktop.focus(target, w, cx);
            }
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

    pub(super) fn connected(&self) -> impl Iterator<Item = (Target, Entity<Preview>)> + use<> {
        [Cloud, ThisMac]
            .map(|t| self.views.get(&t).map(|view| (t, view.clone())))
            .into_iter()
            .flatten()
    }
    pub(super) fn hosts(&self) -> impl Iterator<Item = (Target, Entity<Preview>)> + use<> {
        let (enabled, active) = (self.host_tabs, self.active);
        self.connected()
            .filter(move |(t, _)| enabled || *t == active)
    }
    pub(super) fn focused(&self) -> Entity<Preview> {
        self.views[&self.active].clone()
    }

    fn mode(&self, cx: &App) -> HostMode {
        if !self.host_tabs {
            HostMode::Single(self.active)
        } else if self.views.len() == 1 || self.views.values().any(|v| v.read(cx).parked) {
            HostMode::Picker(self.active)
        } else {
            HostMode::Together(self.active, self.split)
        }
    }
    fn remember(&self, cx: &App) {
        if self.host_tabs {
            let _ = self.mode(cx).save();
        }
    }

    #[cfg(target_os = "macos")]
    fn toggle_host_tabs(&mut self, cx: &mut Context<Self>) {
        let next = if self.host_tabs {
            HostMode::Single(self.active)
        } else {
            HostMode::Picker(self.active)
        };
        if let Err(e) = next.save() {
            self.focused().update(cx, |v, cx| {
                v.error = Some(format!("Could not save tab settings: {e}").into());
                cx.notify();
            });
            return;
        }
        // Do not drop a live workspace under pending writes. Hidden work
        // finishes normally, joins the quit barrier and isn't reopened.
        self.host_tabs = !self.host_tabs;
        self.split = false;
        for view in self.views.values() {
            view.update(cx, |v, cx| {
                v.host_tabs = self.host_tabs;
                if !v.foreground {
                    if !self.host_tabs {
                        v.alerts.clear(cx);
                    }
                    v.sync_alerts(cx);
                }
            });
        }
        if self.host_tabs {
            self.remember(cx);
        }
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    fn connect_host(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.host_tabs {
            return false;
        }
        if self.views.contains_key(&target) {
            return true;
        }
        if target.is_mac() {
            self.local_lock = match workspace::lock(ThisMac) {
                Ok(Some(lock)) => Some(lock),
                other => {
                    let msg = match other {
                        Err(e) => format!("Cannot open local workspace: {e}"),
                        _ => "Quit the older local window before opening Local".into(),
                    };
                    self.focused().update(cx, |v, cx| {
                        v.error = Some(msg.into());
                        cx.notify();
                    });
                    return false;
                }
            };
        }
        let view = Self::connect(target, w, cx, Instant::now());
        view.update(cx, |v, cx| {
            let front = self.views[&self.active].read(cx);
            v.foreground = false;
            v.host_tabs = true;
            v.strip = front.strip.clone();
            v.sidebar = front.sidebar.clone();
        });
        self.views.insert(target, view);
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
        let cold = !self.views.contains_key(&target);
        if !self.connect_host(target, w, cx) {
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
    fn viewing(&self, cx: &App) -> (Target, usize) {
        let view = self.focused();
        let v = view.read(cx);
        (self.active, v.tabs[v.current].focus)
    }
    fn recent(&mut self, back: bool, w: &mut Window, cx: &mut Context<Self>) {
        let here = self.viewing(cx);
        self.recent.visit(here);
        let hosts: Vec<_> = self.hosts().collect();
        self.recent.order.retain(|(host, id)| {
            hosts.iter().any(|(h, v)| {
                let v = v.read(cx);
                h == host && !v.parked && v.tabs.iter().any(|t| t.tree.contains(*id))
            })
        });
        let Some((host, id)) = self.recent.step(here, back) else {
            return;
        };
        self.recent.held = w.modifiers().modified();
        self.focus(host, w, cx);
        self.focused().update(cx, |v, cx| {
            v.focus_existing(id);
            v.refocus(w, cx);
        });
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
            if !d.connect_host(Cloud, w, cx) || !d.connect_host(ThisMac, w, cx) {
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
    #[cfg(target_os = "macos")]
    pub(super) fn toggle_host_tabs(&self, w: &Window, cx: &mut App) {
        self.navigate(w, cx, |d, _, cx| d.toggle_host_tabs(cx));
    }
    pub(super) fn cycle_tabs(&mut self, prev: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, move |d, w, cx| d.cycle(prev, w, cx));
    }
    pub(super) fn cycle_recent(&mut self, back: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, move |d, w, cx| d.recent(back, w, cx));
    }
    pub(super) fn jump_tab(&mut self, number: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(w, cx, move |d, w, cx| d.jump(number, w, cx));
    }
}

impl Render for Desktop {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let here = self.viewing(cx);
        self.recent.visit(here);
        let front = self.focused();
        if self.host_tabs
            && let (Some(cloud), Some(local)) = (self.views.get(&Cloud), self.views.get(&ThisMac))
        {
            self.appearance.sync(cloud, local, cx);
        }
        // An inactive host may finish restoring an actual chat or receive a
        // phone placement. A closed placeholder must never hide real work.
        for (target, view) in self.hosts() {
            let has_peer = self.hosts().any(|(t, v)| t != target && !v.read(cx).parked);
            view.update(cx, |v, cx| {
                if v.parked && !v.sole_blank(cx) {
                    v.parked = false;
                }
                v.has_peer = has_peer;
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
        let root = root.on_modifiers_changed(cx.listener(|d, e: &ModifiersChangedEvent, _, cx| {
            if d.recent.held && !e.modifiers.modified() {
                d.recent.held = false;
                cx.notify();
            }
        }));
        front.update(cx, |v, cx| v.overlays(root, w, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Cloud, Recent, ThisMac, neighbor_tab};
    #[test]
    fn recent_panes_toggle_on_a_tap_and_go_further_back_while_held() {
        let (a, b, c) = ((Cloud, 1), (ThisMac, 1), (Cloud, 2));
        let mut recent = Recent::default();
        [a, b, c, c].into_iter().for_each(|p| recent.visit(p));
        // Separate taps alternate between the last two.
        assert_eq!(recent.step(c, true), Some(b));
        recent.visit(b);
        assert_eq!(recent.step(b, true), Some(c));
        recent.visit(c);
        // Rendering each stop while held must not reorder the list.
        recent.held = true;
        recent.visit(b);
        assert_eq!(recent.step(b, true), Some(a));
        recent.visit(a);
        assert_eq!(recent.step(a, true), Some(c));
        assert_eq!(recent.step(a, false), Some(b));
        // Letting go makes the chosen pane the newest.
        recent.held = false;
        recent.visit(a);
        assert_eq!(recent.order, [b, c, a]);
    }
    #[test]
    fn host_tabs_are_opt_in_and_keep_the_selected_execution_host() {
        use super::HostMode::{self, *};
        for value in ["", "broken", "only-cloud"] {
            assert_eq!(HostMode::parse(value), Single(Cloud));
        }
        assert_eq!(HostMode::parse("only-mac\n"), Single(ThisMac));
        for host in [Cloud, ThisMac] {
            for mode in [
                Single(host),
                Picker(host),
                Together(host, false),
                Together(host, true),
            ] {
                assert_eq!(HostMode::parse(mode.name()), mode);
            }
            assert_eq!(Picker(host).first(), host);
            assert_eq!(Single(host).first(), host);
        }
    }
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
}
