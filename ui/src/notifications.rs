//! Mac pings are independent of Jev, unread markers and transcript loading.
//! An explicit ping takes precedence over an inferred wait for the same turn.
use super::*;
use std::time::{Duration, Instant};
#[path = "../../shared/waiting.rs"]
mod waiting;

// Keep the original preferences wire format (0 is Off, 1..10 are minutes).
pub(super) const IMMEDIATE: u8 = u8::MAX;
pub(super) fn enabled(prefs: &Preferences) -> bool {
    cfg!(target_os = "macos") && prefs.notification_minutes != 0
}

#[derive(Default)]
pub(super) struct Alerts {
    baseline: Option<i64>,
    ping_baseline: Option<i64>,
    pending: BTreeMap<String, Wait>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Ping(i64),
    Reply(i64),
}
struct Wait {
    trigger: Trigger,
    since: Instant,
    sent: bool,
    seen: bool,
    local_wait: bool,
}
impl Wait {
    fn due(&mut self, now: Instant, minutes: u8, focused: bool, waiting: Option<bool>) -> bool {
        // A ping seen in the active conversation must never fire later when
        // switching tabs, even if the pane was scrolled up at the time.
        self.seen |= focused;
        let elapsed = now.saturating_duration_since(self.since);
        if self.sent
            || self.seen
            || !waiting.unwrap_or(self.local_wait)
            || minutes == 0
            || (minutes != IMMEDIATE && elapsed <= Duration::from_secs(u64::from(minutes) * 60))
        {
            return false;
        }
        self.sent = true;
        true
    }
}
fn tag(agent: &str) -> String {
    format!("ply-wait:{agent}")
}
fn dismiss(agent: &str, wait: &Wait, cx: &App) {
    if wait.sent {
        cx.dismiss_system_notification(&tag(agent)).detach();
    }
}
impl Alerts {
    pub fn needs_baseline(&self, prefs: &Preferences) -> bool {
        enabled(prefs) && prefs.automatic_notifications && self.baseline.is_none()
    }
    pub fn clear(&mut self, cx: &App) {
        for (agent, wait) in &self.pending {
            dismiss(agent, wait, cx);
        }
        *self = Self::default();
    }
    pub fn reset_inferred(&mut self, cx: &App) {
        self.baseline = None;
        self.pending.retain(|agent, wait| {
            if matches!(wait.trigger, Trigger::Ping(_)) {
                return true;
            }
            dismiss(agent, wait, cx);
            false
        });
    }
}

impl Preview {
    pub(super) fn notify_waits(&mut self, data: &Value, active: bool, cx: &App) {
        if !enabled(&self.settings) {
            return;
        }
        let minutes = self.settings.notification_minutes;
        let focus = &self.panes[&self.tabs[self.current].focus];
        let focused = |agent: &str| active && focus.is_chat() && focus.agent == agent;
        let now = Instant::now();
        let mut previous = std::mem::take(&mut self.alerts.pending);
        // Baseline new subscriptions without announcing the backlog. A ping
        // can also target a background root with no tab open yet.
        // An in-flight poll sent before enabling pings has no head.
        if let Some(head) = data["ping_head"].as_i64() {
            self.alerts.ping_baseline.get_or_insert(head);
        }
        let head = self.alerts.ping_baseline.unwrap_or(i64::MAX);
        let pings = live::rows(&data["pings"]);
        for row in pings {
            let (Some(id), Some(agent), Some(age)) = (
                row["id"].as_i64(),
                row["agent"].as_str(),
                row["age"].as_u64(),
            ) else {
                continue;
            };
            if id <= head || agent.is_empty() || agent.len() > 128 || age > 7_200_000 {
                continue;
            }
            let mut wait = previous
                .remove(agent)
                .filter(|w| w.trigger == Trigger::Ping(id))
                .unwrap_or(Wait {
                    trigger: Trigger::Ping(id),
                    since: now.checked_sub(Duration::from_millis(age)).unwrap_or(now),
                    sent: false,
                    seen: false,
                    local_wait: true,
                });
            if wait.due(now, minutes, focused(agent), Some(true)) {
                cx.show_system_notification(SystemNotification {
                    tag: tag(agent).into(),
                    title: "Agent ping".into(),
                    body: "Open Ply to see the message.".into(),
                    actions: vec![],
                });
            }
            if wait.seen && wait.sent {
                dismiss(agent, &wait, cx);
                wait.sent = false;
            }
            self.alerts.pending.insert(agent.to_owned(), wait);
        }
        if self.settings.automatic_notifications
            && let Some(start) = self
                .alerts
                .baseline
                .or_else(|| data["read_baseline"].as_i64())
        {
            self.alerts.baseline = Some(start);
            for pane in self.panes.values() {
                let agent = &pane.agent;
                if agent.is_empty()
                    || pane.parent.is_some()
                    || pane.state != "idle"
                    || pane.pending()
                    || !pane.queued.is_empty()
                    || pings.iter().any(|row| row["agent"] == *agent)
                {
                    continue;
                }
                let Some(seq) = pane.history.edits.last_reply else {
                    continue;
                };
                if seq <= start || !self.workspace.reads.unread(agent, seq) {
                    continue;
                }
                let mut wait = if previous
                    .get(agent)
                    .is_some_and(|w| w.trigger == Trigger::Reply(seq))
                {
                    previous.remove(agent).unwrap()
                } else {
                    Wait {
                        trigger: Trigger::Reply(seq),
                        since: now,
                        sent: false,
                        seen: false,
                        local_wait: pane
                            .last_reply
                            .as_deref()
                            .is_some_and(|text| waiting::fallback(text) == "waiting_user"),
                    }
                };
                let inferred = self
                    .jev_status
                    .then_some(pane.indicator.state == "waiting_user");
                let waiting = if self.indicators[agent]["notice"] == seq {
                    inferred
                } else {
                    Some(false)
                };
                if wait.due(now, minutes, focused(agent), waiting) {
                    previous.remove(agent);
                    cx.show_system_notification(SystemNotification {
                        tag: tag(agent).into(),
                        title: "Waiting for you".into(),
                        body: "An agent needs your input.".into(),
                        actions: vec![],
                    });
                }
                self.alerts.pending.insert(agent.clone(), wait);
            }
        }
        for (agent, wait) in previous {
            dismiss(&agent, &wait, cx);
        }
    }
}
pub(super) fn listen(handle: AnyWindowHandle, cx: &App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.on_system_notification_response(move |response, cx| {
        let Some(agent) = response.tag.strip_prefix("ply-wait:") else {
            return;
        };
        let Some(window) = handle.downcast::<Preview>() else {
            return;
        };
        let _ = window.update(cx, |v, w, cx| {
            if agent.is_empty()
                || agent.len() > 128
                || !agent.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return;
            }
            cx.activate(true);
            w.activate_window();
            v.panel = None;
            v.open(agent, w, cx);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::{Duration, IMMEDIATE, Instant, Trigger, Wait};
    fn ping(now: Instant) -> Wait {
        Wait {
            trigger: Trigger::Ping(12),
            since: now,
            local_wait: true,
            sent: false,
            seen: false,
        }
    }
    #[test]
    fn immediate_unless_viewing_this_chat() {
        let now = Instant::now();
        let mut visible = ping(now);
        assert!(!visible.due(now, IMMEDIATE, true, None));
        assert!(!visible.due(now + Duration::from_secs(90), IMMEDIATE, false, None));
        let mut hidden = ping(now);
        assert!(hidden.due(now, IMMEDIATE, false, None));
        assert!(!hidden.due(now, IMMEDIATE, false, None));
    }
    #[test]
    fn delay_can_change_and_each_reply_only_fires_once() {
        let since = Instant::now();
        let mut wait = Wait {
            trigger: Trigger::Reply(12),
            ..ping(since)
        };
        assert!(!wait.due(since + Duration::from_secs(60), 1, false, None));
        assert!(!wait.due(since + Duration::from_secs(61), 2, false, None));
        assert!(!wait.due(since + Duration::from_secs(61), 0, false, None));
        assert!(!wait.due(since + Duration::from_secs(61), 1, false, Some(false)));
        assert!(wait.due(since + Duration::from_secs(61), 1, false, None));
        assert!(!wait.due(since + Duration::from_secs(150), 1, false, Some(true)));
    }
}
