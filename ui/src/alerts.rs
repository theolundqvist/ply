//! Dock badge and opt-in system notifications for chats with unread replies.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Alerts {
    // Frames stop while the window is hidden, so follow activation events.
    pub active: bool,
    // Launch time. Replies from before it are not news.
    pub started: i64,
    badge: usize,
    // Latest reply observed per chat. Only a newer one notifies.
    notices: BTreeMap<String, i64>,
    posted: BTreeSet<String>,
    listening: bool,
}

impl Alerts {
    fn advance(&mut self, id: &str, notice: i64, updated: i64) -> bool {
        match self.notices.get_mut(id) {
            Some(seen) => notice > std::mem::replace(seen, notice),
            // A new chat can reply before it is first observed.
            None => {
                self.notices.insert(id.into(), notice);
                updated > self.started
            }
        }
    }

    // Returns the unread chats and those whose reply arrived since the last
    // scan. The chat on screen counts as read: its pane marks it once drawn.
    fn scan<'a>(
        &mut self,
        chats: impl Iterator<Item = (&'a str, Option<i64>, i64)>,
        reads: &indicator::Reads,
        watching: Option<&str>,
    ) -> (BTreeSet<&'a str>, Vec<&'a str>) {
        let (mut unread, mut fresh) = (BTreeSet::new(), Vec::new());
        for (id, notice, updated) in chats {
            let newer = notice.is_some_and(|n| self.advance(id, n, updated));
            // Judge by the last reply seen. A snapshot can omit a chat's
            // indicator, which doesn't make the chat read.
            let Some(&notice) = self.notices.get(id) else {
                continue;
            };
            if reads.unread(id, notice) && watching != Some(id) && unread.insert(id) && newer {
                fresh.push(id);
            }
        }
        (unread, fresh)
    }
}

impl Preview {
    // The chat whose replies the user is reading as they arrive.
    pub(super) fn watching(&self, active: bool) -> Option<&str> {
        let pane = &self.panes[&self.tabs[self.current].focus];
        (active
            && self.panel.is_none()
            && self.viewer.is_none()
            && pane.is_chat()
            && pane.at_bottom())
        .then_some(pane.agent.as_str())
    }

    fn chat(&self, id: &str) -> Option<(SharedString, Indicator)> {
        if let Some(pane) = self.panes.values().find(|p| p.agent == id) {
            return Some((pane.title.clone(), self.pane_indicator(pane)));
        }
        let row = self.session_row(id)?;
        let title = live::s(&row["title"]).to_owned();
        Some((title.into(), self.session_indicator(row)))
    }

    pub(super) fn sync_alerts(&mut self, cx: &mut Context<Self>) {
        let mut alerts = std::mem::take(&mut self.alerts);
        // Same chats as the sidebar, regardless of the active filter.
        let open = self.panes.values().map(|p| p.agent.as_str());
        let rest = live::rows(&self.sessions)
            .iter()
            .filter(|r| r["parent"].is_null())
            .map(|r| live::s(&r["id"]));
        let chats = open.chain(rest).filter(|id| !id.is_empty()).map(|id| {
            let info = &self.indicators[id];
            let updated = info["updated"].as_i64().unwrap_or_default();
            (id, info["notice"].as_i64(), updated)
        });
        let watching = self.watching(alerts.active);
        let (unread, fresh) = alerts.scan(chats, &self.workspace.reads, watching);
        if alerts.badge != unread.len() {
            alerts.badge = unread.len();
            badge(alerts.badge);
        }
        alerts.posted.retain(|id| {
            let keep = unread.contains(id.as_str());
            if !keep {
                cx.dismiss_system_notification(id).detach();
            }
            keep
        });
        if self.settings.notify {
            for id in fresh {
                let Some((title, indicator)) = self.chat(id) else {
                    continue;
                };
                let title = if title.is_empty() {
                    "Ply".into()
                } else {
                    title
                };
                alerts.posted.insert(id.to_owned());
                // The chat is the tag: a newer reply replaces its notification.
                cx.show_system_notification(SystemNotification {
                    tag: id.to_owned().into(),
                    title,
                    body: indicator.alert().into(),
                    actions: vec![],
                });
            }
        }
        self.alerts = alerts;
    }

    // Touches the notification center, so only once opted in. `confirm` is
    // set when the user has just turned notifications on.
    pub(super) fn enable_notifications(
        &mut self,
        confirm: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        if !std::mem::replace(&mut self.alerts.listening, true) {
            let view = cx.weak_entity();
            let window = w.window_handle();
            cx.on_system_notification_response(move |response, cx| {
                cx.activate(true);
                let _ = window.update(cx, |_, w, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if this.chat(&response.tag).is_some() {
                            this.open(&response.tag, w, cx);
                        }
                    });
                });
            });
        }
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
                if granted {
                    cx.show_system_notification(SystemNotification {
                        tag: "notifications".into(),
                        title: "Notifications on".into(),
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

    pub(super) fn toggle_notify(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.settings.notify = !self.settings.notify;
        if self.settings.notify {
            self.enable_notifications(true, w, cx);
        } else {
            for id in std::mem::take(&mut self.alerts.posted) {
                cx.dismiss_system_notification(&id).detach();
            }
            cx.dismiss_system_notification("notifications").detach();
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
    use super::{Alerts, indicator::Reads};

    #[test]
    fn only_new_replies_to_unwatched_chats_notify() {
        let mut alerts = Alerts::default();
        alerts.started = 100;
        let mut reads = Reads::default();
        reads.baseline = Some(6);
        // (chat, latest reply, last activity)
        let mut scan = |chats: &[(&'static str, Option<i64>, i64)], reads: &Reads, watching| {
            let (unread, fresh) = alerts.scan(chats.iter().copied(), reads, watching);
            (unread.into_iter().collect::<Vec<_>>(), fresh)
        };

        // Launch: unread chats are counted but are not news.
        let launch = [("a", Some(9), 50), ("b", Some(5), 60), ("c", None, 0)];
        assert_eq!(scan(&launch, &reads, None), (vec!["a"], vec![]));

        // An open chat is also a sidebar session. Count and notify it once.
        let reply = [
            ("b", Some(11), 110),
            ("a", Some(9), 50),
            ("b", Some(11), 110),
        ];
        assert_eq!(scan(&reply, &reads, None), (vec!["a", "b"], vec!["b"]));
        assert_eq!(scan(&reply, &reads, None), (vec!["a", "b"], vec![]));

        // A reply read as it arrives is neither counted nor announced later.
        let watched = [("a", Some(12), 120), ("b", Some(11), 110)];
        assert_eq!(scan(&watched, &reads, Some("a")), (vec!["b"], vec![]));
        assert_eq!(scan(&watched, &reads, None), (vec!["a", "b"], vec![]));

        // A dropped indicator neither clears the chat nor replays its reply.
        let dropped = [("a", None, 0), ("b", Some(11), 110)];
        assert_eq!(scan(&dropped, &reads, None), (vec!["a", "b"], vec![]));
        assert_eq!(scan(&watched, &reads, None), (vec!["a", "b"], vec![]));

        // Reading clears a chat. Its next reply is news again.
        reads.mark("a", 12);
        assert_eq!(scan(&dropped, &reads, None), (vec!["b"], vec![]));
        let next = [("a", Some(13), 130), ("b", Some(11), 110)];
        assert_eq!(scan(&next, &reads, None), (vec!["a", "b"], vec!["a"]));

        // A chat started this session can reply before it is first seen.
        let spawned = [("d", Some(14), 140)];
        assert_eq!(scan(&spawned, &reads, None), (vec!["d"], vec!["d"]));
        assert_eq!(scan(&spawned, &reads, None), (vec!["d"], vec![]));
    }
}
