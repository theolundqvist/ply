//! Dock badge and opt-in system notifications for chats with unread replies.
use super::notifications::unread_tag;
use super::*;
use crate::target::Target;
use std::collections::BTreeSet;

pub(super) fn enabled(prefs: &Preferences) -> bool {
    cfg!(target_os = "macos") && prefs.sidebar_mode && prefs.notify
}

// One Dock tile and one macOS permission prompt per app, but independent
// subscriptions and read cursors. A host can only replace its own contribution.
#[derive(Default, Clone, Copy)]
struct Center {
    cloud: usize,
    mac: usize,
    requested: bool,
}
impl Global for Center {}

impl Center {
    fn set_count(&mut self, target: Target, count: usize) -> Option<usize> {
        let slot = match target {
            Target::Cloud => &mut self.cloud,
            Target::ThisMac => &mut self.mac,
        };
        if *slot == count {
            return None;
        }
        *slot = count;
        Some(self.cloud + self.mac)
    }

    fn sync(target: Target, count: usize, cx: &mut App) {
        let mut center = cx.try_global::<Self>().copied().unwrap_or_default();
        if let Some(total) = center.set_count(target, count) {
            cx.set_global(center);
            badge(total);
        }
    }
}

#[derive(Default)]
pub(super) struct Alerts {
    // Frames stop while the window is hidden, so follow activation events.
    pub active: bool,
    // Daemon event head when the user opted in. Independent of read cursors:
    // count older unread replies, but never announce them on launch or re-enable.
    pub baseline: Option<i64>,
    // Latest reply observed per chat. Only a newer one notifies.
    notices: BTreeMap<String, i64>,
    posted: BTreeMap<String, i64>,
    confirmation: bool,
}

impl Alerts {
    pub fn posted(&self, id: &str, seq: i64) -> bool {
        self.posted.get(id) == Some(&seq)
    }

    fn dismiss(&mut self, target: Target, cx: &App) {
        self.baseline = None;
        for (id, _) in std::mem::take(&mut self.posted) {
            cx.dismiss_system_notification(&unread_tag(target, &id))
                .detach();
        }
        if std::mem::take(&mut self.confirmation) {
            cx.dismiss_system_notification(&notifications::tag(target, "notifications"))
                .detach();
        }
    }

    fn advance(&mut self, id: &str, notice: i64) -> bool {
        match self.notices.get_mut(id) {
            Some(seen) if notice <= *seen => return false,
            Some(seen) => *seen = notice,
            None => {
                self.notices.insert(id.into(), notice);
            }
        }
        self.baseline.is_some_and(|head| notice > head)
    }

    // Returns the unread chats and those whose reply arrived since the last
    // scan. Suppress banners while watching, but leave the badge and existing
    // notifications alone until the transcript's normal read dwell completes.
    fn scan<'a>(
        &mut self,
        chats: impl Iterator<Item = (&'a str, Option<i64>)>,
        reads: &indicator::Reads,
        watching: Option<&str>,
    ) -> (BTreeSet<&'a str>, Vec<&'a str>) {
        let (mut unread, mut fresh) = (BTreeSet::new(), Vec::new());
        for (id, notice) in chats {
            let newer = notice.is_some_and(|n| self.advance(id, n));
            // Judge by the last reply seen. A snapshot can omit a chat's
            // indicator, which doesn't make the chat read.
            let Some(&notice) = self.notices.get(id) else {
                continue;
            };
            if reads.unread(id, notice) && unread.insert(id) && newer && watching != Some(id) {
                fresh.push(id);
            }
        }
        (unread, fresh)
    }
}

impl Preview {
    fn watching(&self, active: bool) -> Option<&str> {
        let pane = &self.panes[&self.reading_focus(active)?];
        pane.at_bottom().then_some(pane.agent.as_str())
    }

    pub(super) fn chat(&self, id: &str) -> Option<(SharedString, Indicator)> {
        if let Some(pane) = self.panes.values().find(|p| p.agent == id) {
            return Some((
                self.settings.chat_label(&pane.title),
                self.pane_indicator(pane),
            ));
        }
        let row = self.session_row(id)?;
        let title = self
            .settings
            .chat_title(live::s(&row["title"]))
            .into_owned();
        Some((title.into(), self.session_indicator(row)))
    }

    pub(super) fn sync_alerts(&mut self, cx: &mut Context<Self>) {
        if !self.host_tabs && !self.foreground {
            Center::sync(self.target, 0, cx);
            self.unread_alerts.dismiss(self.target, cx);
            return;
        }
        if !self.settings.sidebar_mode {
            self.history_at = None;
            self.history_requested = false;
            self.history_index = Default::default();
            let alerts = &mut self.unread_alerts;
            Center::sync(self.target, 0, cx);
            alerts.dismiss(self.target, cx);
            alerts.notices.clear();
            return;
        }
        if !cfg!(target_os = "macos") {
            return;
        }
        if enabled(&self.settings) {
            if !cx
                .try_global::<Center>()
                .is_some_and(|center| center.requested)
            {
                self.enable_notifications(false, cx);
            }
        } else if self.unread_alerts.baseline.is_some() {
            self.unread_alerts.dismiss(self.target, cx);
        }
        let mut alerts = std::mem::take(&mut self.unread_alerts);
        // Same chats as the sidebar, regardless of the active filter.
        let open = self.panes.values().map(|p| p.agent.as_str());
        let rest = self.history_index.roots().map(|r| live::s(&r["id"]));
        let chats = open.chain(rest).filter(|id| !id.is_empty()).map(|id| {
            let info = &self.indicators[id];
            let row = self.session_row(id).unwrap_or(&Value::Null);
            (id, rail::notice(row, info))
        });
        let watching = self.watching(alerts.active);
        let (unread, fresh) = alerts.scan(chats, &self.workspace.reads, watching);
        Center::sync(self.target, unread.len(), cx);
        alerts.posted.retain(|id, _| {
            let keep = enabled(&self.settings) && unread.contains(id.as_str());
            if !keep {
                cx.dismiss_system_notification(&unread_tag(self.target, id))
                    .detach();
            }
            keep
        });
        if enabled(&self.settings) {
            for id in fresh {
                let seq = alerts.notices[id];
                // An explicit ping or an already posted inferred wait wins.
                if self.alerts.announced(id, seq) {
                    continue;
                }
                let Some((title, indicator)) = self.chat(id) else {
                    continue;
                };
                let title = if title.is_empty() { "Ply" } else { &title };
                alerts.posted.insert(id.to_owned(), seq);
                // A newer reply replaces only this host's chat notification.
                cx.show_system_notification(SystemNotification {
                    tag: unread_tag(self.target, id),
                    title: notifications::title(self.target, title),
                    body: indicator.alert().into(),
                    actions: vec![],
                });
            }
        }
        self.unread_alerts = alerts;
    }

    // Touches the notification center, so only once opted in. `confirm` is
    // set when the user has just turned notifications on.
    // Clicks are routed by `notifications::listen`, shared with agent pings.
    fn enable_notifications(&mut self, confirm: bool, cx: &mut Context<Self>) {
        cx.default_global::<Center>().requested = true;
        let granted = authorize();
        cx.spawn(async move |view, cx| {
            // macOS drops notifications posted before the user answers.
            let Ok(granted) = granted.recv().await else {
                return;
            };
            if !confirm {
                return;
            }
            let _ = view.update(cx, |this, cx| {
                if !enabled(&this.settings) {
                    return;
                }
                if granted {
                    this.unread_alerts.confirmation = true;
                    cx.show_system_notification(SystemNotification {
                        tag: notifications::tag(this.target, "notifications"),
                        title: notifications::title(this.target, "Notifications on"),
                        body: "Ply will tell you when a chat has an unread reply.".into(),
                        actions: vec![],
                    });
                } else {
                    this.error = Some("Allow Ply in System Settings → Notifications".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn toggle_notify(&mut self, cx: &mut Context<Self>) {
        if !self.settings.sidebar_mode {
            return;
        }
        self.settings.notify = !self.settings.notify;
        if enabled(&self.settings) {
            self.enable_notifications(true, cx);
        } else {
            self.unread_alerts.dismiss(self.target, cx);
        }
    }
}

// GPUI asks for alerts and sounds only, and macOS hides the Dock badge of an
// app whose notification permission lacks badges. Ask for all three first.
// The channel closes unanswered where notifications are unavailable.
#[cfg(target_os = "macos")]
fn authorize() -> async_channel::Receiver<bool> {
    use objc2_user_notifications::{UNAuthorizationOptions as Options, UNUserNotificationCenter};
    let (tx, rx) = async_channel::bounded(1);
    // The notification center aborts outside an app bundle.
    if objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .is_none()
    {
        return rx;
    }
    // The request can wait on the notification service. Keep it off the UI.
    std::thread::spawn(move || {
        let done = block2::RcBlock::new(
            move |granted: objc2::runtime::Bool, _: *mut objc2_foundation::NSError| {
                let _ = tx.try_send(granted.as_bool());
            },
        );
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                Options::Badge | Options::Alert | Options::Sound,
                &done,
            );
    });
    rx
}

#[cfg(not(target_os = "macos"))]
fn authorize() -> async_channel::Receiver<bool> {
    async_channel::bounded(1).1
}

#[cfg(target_os = "macos")]
fn badge(count: usize) {
    let Some(main) = objc2::MainThreadMarker::new() else {
        return;
    };
    let label = (count > 0).then(|| objc2_foundation::NSString::from_str(&count.to_string()));
    objc2_app_kit::NSApplication::sharedApplication(main)
        .dockTile()
        .setBadgeLabel(label.as_deref());
}

#[cfg(not(target_os = "macos"))]
fn badge(_: usize) {}

#[cfg(test)]
mod tests {
    use super::{
        Alerts, Center,
        Target::{Cloud, ThisMac},
        indicator::Reads,
    };

    #[test]
    fn dock_counts_both_hosts_and_clears_only_the_changed_host() {
        let mut center = Center::default();
        assert_eq!(center.set_count(Cloud, 2), Some(2));
        assert_eq!(center.set_count(ThisMac, 2), Some(4));
        assert_eq!(center.set_count(Cloud, 2), None);
        assert_eq!(center.set_count(Cloud, 0), Some(2));
        assert_eq!(center.set_count(ThisMac, 1), Some(1));
        assert_eq!(center.set_count(ThisMac, 0), Some(0));
    }

    #[test]
    fn unread_notifications_require_both_settings() {
        let mut prefs = super::Preferences::default();
        for (mode, notify) in [(false, false), (false, true), (true, false), (true, true)] {
            prefs.sidebar_mode = mode;
            prefs.notify = notify;
            assert_eq!(
                super::enabled(&prefs),
                cfg!(target_os = "macos") && mode && notify
            );
        }
    }

    #[test]
    fn resubscribing_does_not_notify_for_the_backlog() {
        let mut alerts = Alerts::default();
        let mut reads = Reads::default();
        reads.baseline = Some(1);
        let chats = [("old", Some(10))];
        let (unread, fresh) = alerts.scan(chats.into_iter(), &reads, None);
        assert_eq!(unread.len(), 1);
        assert!(fresh.is_empty());
        alerts.baseline = Some(15);
        let (unread, fresh) = alerts.scan(
            [("old", Some(12)), ("unseen", Some(15)), ("new", Some(16))].into_iter(),
            &reads,
            None,
        );
        assert_eq!(unread.len(), 3);
        assert_eq!(fresh, ["new"]);
    }

    #[test]
    fn only_new_replies_to_unwatched_chats_notify() {
        let mut alerts = Alerts::default();
        alerts.baseline = Some(10);
        let mut reads = Reads::default();
        reads.baseline = Some(6);
        // (chat, latest reply)
        let mut scan = |chats: &[(&'static str, Option<i64>)], reads: &Reads, watching| {
            let (unread, fresh) = alerts.scan(chats.iter().copied(), reads, watching);
            (unread.into_iter().collect::<Vec<_>>(), fresh)
        };

        // Launch: unread chats are counted but are not news.
        let launch = [("a", Some(9)), ("b", Some(5)), ("c", None)];
        assert_eq!(scan(&launch, &reads, None), (vec!["a"], vec![]));

        // An open chat is also a sidebar session. Count and notify it once.
        let reply = [("b", Some(11)), ("a", Some(9)), ("b", Some(11))];
        assert_eq!(scan(&reply, &reads, None), (vec!["a", "b"], vec!["b"]));
        assert_eq!(scan(&reply, &reads, None), (vec!["a", "b"], vec![]));

        // Watching suppresses the banner but does not bypass the read dwell.
        let watched = [("a", Some(12)), ("b", Some(11))];
        assert_eq!(scan(&watched, &reads, Some("a")), (vec!["a", "b"], vec![]));
        assert_eq!(scan(&watched, &reads, None), (vec!["a", "b"], vec![]));

        // A dropped indicator neither clears the chat nor replays its reply.
        let dropped = [("a", None), ("b", Some(11))];
        assert_eq!(scan(&dropped, &reads, None), (vec!["a", "b"], vec![]));
        assert_eq!(scan(&watched, &reads, None), (vec!["a", "b"], vec![]));

        // An older asynchronous result must not replay a notification.
        assert_eq!(scan(&reply, &reads, None), (vec!["a", "b"], vec![]));
        assert_eq!(scan(&watched, &reads, None), (vec!["a", "b"], vec![]));

        // Reading clears a chat. Its next reply is news again.
        reads.mark("a", 12);
        assert_eq!(scan(&dropped, &reads, None), (vec!["b"], vec![]));
        let next = [("a", Some(13)), ("b", Some(11))];
        assert_eq!(scan(&next, &reads, None), (vec!["a", "b"], vec!["a"]));

        // A chat started this session can reply before it is first seen.
        let spawned = [("d", Some(14))];
        assert_eq!(scan(&spawned, &reads, None), (vec!["d"], vec!["d"]));
        assert_eq!(scan(&spawned, &reads, None), (vec!["d"], vec![]));
    }
}
