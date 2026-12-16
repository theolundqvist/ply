//! Local banners for open, unread conversations. Unlike phone push, this
//! works while using another app or tab and doesn't need an APNs provider.
use super::*;
use std::time::{Duration, Instant};
#[path = "../../shared/waiting.rs"]
mod waiting;

#[derive(Default)]
pub(super) struct Alerts {
    baseline: Option<i64>,
    pending: BTreeMap<String, Wait>,
}
struct Wait {
    seq: i64,
    since: Instant,
    sent: bool,
    local_wait: bool,
}
impl Wait {
    fn due(&mut self, now: Instant, minutes: u8, waiting: Option<bool>) -> bool {
        if self.sent
            || !waiting.unwrap_or(self.local_wait)
            || minutes == 0
            || now.duration_since(self.since) <= Duration::from_secs(u64::from(minutes) * 60)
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

impl Alerts {
    pub fn needs_baseline(&self, minutes: u8) -> bool {
        cfg!(target_os = "macos") && minutes != 0 && self.baseline.is_none()
    }
    pub fn clear(&mut self, cx: &App) {
        for (agent, wait) in &self.pending {
            if wait.sent {
                cx.dismiss_system_notification(&tag(agent)).detach();
            }
        }
        *self = Self::default();
    }
}

impl Preview {
    pub(super) fn notify_waits(&mut self, data: &Value, cx: &App) {
        let minutes = self.settings.notification_minutes;
        if !cfg!(target_os = "macos") || minutes == 0 {
            return;
        }
        // Don't announce a backlog on launch or when first switching on.
        let Some(start) = self
            .alerts
            .baseline
            .or_else(|| data["read_baseline"].as_i64())
        else {
            return;
        };
        self.alerts.baseline = Some(start);
        let now = Instant::now();
        let mut previous = std::mem::take(&mut self.alerts.pending);
        for pane in self.panes.values() {
            let agent = &pane.agent;
            if agent.is_empty()
                || pane.parent.is_some()
                || pane.state != "idle"
                || pane.pending()
                || !pane.queued.is_empty()
            {
                continue;
            }
            let Some(seq) = pane.history.edits.last_reply else {
                continue;
            };
            if seq <= start || !self.workspace.reads.unread(agent, seq) {
                continue;
            }
            let mut wait = if previous.get(agent).is_some_and(|w| w.seq == seq) {
                previous.remove(agent).unwrap()
            } else {
                Wait {
                    seq,
                    since: now,
                    sent: false,
                    local_wait: pane
                        .last_reply
                        .as_deref()
                        .is_some_and(|text| waiting::fallback(text) == "waiting_user"),
                }
            };
            // Require a matching successful host notice; an older result may
            // still be in the observer cache during the first poll of a turn.
            let inferred = self
                .jev_status
                .then_some(pane.indicator.state == "waiting_user");
            if self.indicators[agent]["notice"] == seq && wait.due(now, minutes, inferred) {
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
        for (agent, wait) in previous {
            if wait.sent {
                cx.dismiss_system_notification(&tag(&agent)).detach();
            }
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
            if !v.panes.values().any(|p| p.agent == agent) {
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
    use super::{Duration, Instant, Wait};
    #[test]
    fn delay_can_change_and_each_reply_only_fires_once() {
        let since = Instant::now();
        let mut wait = Wait {
            seq: 12,
            local_wait: true,
            since,
            sent: false,
        };
        assert!(!wait.due(since + Duration::from_secs(60), 1, None));
        assert!(!wait.due(since + Duration::from_secs(61), 2, None));
        assert!(!wait.due(since + Duration::from_secs(61), 0, None));
        assert!(!wait.due(since + Duration::from_secs(61), 1, Some(false)));
        assert!(wait.due(since + Duration::from_secs(61), 1, None));
        assert!(!wait.due(since + Duration::from_secs(150), 1, Some(true)));
    }
}
