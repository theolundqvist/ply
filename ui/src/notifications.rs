//! Mac pings are independent of Jev, unread markers and transcript loading.
//! An explicit ping takes precedence over an inferred wait for the same turn.
use super::*;
#[path = "../../shared/ping.rs"]
mod message;
mod permission;
#[path = "../../shared/waiting.rs"]
mod waiting;
pub(super) use permission::Permission;

#[derive(Default)]
pub(super) struct Authorization {
    pub status: Permission,
    #[cfg(target_os = "macos")]
    request: Option<Task<()>>,
}
impl Authorization {
    pub fn test(&mut self, cx: &mut Context<Preview>) {
        self.refresh(true, true, cx);
    }
    pub fn check(&mut self, prompt: bool, cx: &mut Context<Preview>) {
        self.refresh(prompt, false, cx);
    }
    #[cfg(target_os = "macos")]
    fn refresh(&mut self, prompt: bool, test: bool, cx: &mut Context<Preview>) {
        if !prompt && self.status == Permission::Checking {
            return;
        }
        self.status = Permission::Checking;
        let rx = permission::check(prompt);
        // Replacing this task cancels a stale check when the user asks to enable.
        self.request = Some(cx.spawn(async move |view, cx| {
            let status = rx.recv().await.unwrap_or(Permission::Unavailable);
            let _ = view.update(cx, |v, cx| {
                v.authorization.status = status;
                if test && status == Permission::Allowed && enabled(&v.settings) {
                    cx.show_system_notification(SystemNotification {
                        tag: "ply-test".into(),
                        title: "Ply".into(),
                        body: "Test notification — Mac banners are working.".into(),
                        actions: vec![],
                    });
                }
                cx.notify();
            });
        }));
    }
    #[cfg(not(target_os = "macos"))]
    fn refresh(&mut self, _: bool, _: bool, _: &mut Context<Preview>) {}
}

// Keep the original preferences wire format (any nonzero delay now means immediate).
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
    sent: bool,
    seen: bool,
    local_wait: bool,
}
impl Wait {
    fn due(&mut self, focused: bool, waiting: Option<bool>) -> bool {
        // A ping seen in the active conversation must never fire later when
        // switching tabs, even if the pane was scrolled up at the time.
        self.seen |= focused;
        if self.sent || self.seen || !waiting.unwrap_or(self.local_wait) {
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
    pub fn announced(&self, agent: &str, seq: i64) -> bool {
        self.pending.get(agent).is_some_and(|wait| {
            wait.sent
                && (matches!(wait.trigger, Trigger::Ping(_)) || wait.trigger == Trigger::Reply(seq))
        })
    }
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
        let focus = &self.panes[&self.tabs[self.current].focus];
        let focused = |agent: &str| active && focus.is_chat() && focus.agent == agent;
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
                    sent: false,
                    seen: false,
                    local_wait: true,
                });
            if wait.due(focused(agent), Some(true)) {
                cx.show_system_notification(SystemNotification {
                    tag: tag(agent).into(),
                    title: "Agent ping".into(),
                    body: row["message"]
                        .as_str()
                        .filter(|s| message::valid(s))
                        .unwrap_or(message::DEFAULT)
                        .to_owned()
                        .into(),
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
                if seq <= start
                    || !self.workspace.reads.unread(agent, seq)
                    || (alerts::enabled(&self.settings) && self.unread_alerts.posted(agent, seq))
                {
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
                if wait.due(focused(agent), waiting) {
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
        let unread = response.tag.strip_prefix("ply-unread:");
        let Some(agent) = unread.or_else(|| response.tag.strip_prefix("ply-wait:")) else {
            return;
        };
        let Some(window) = handle.downcast::<Preview>() else {
            return;
        };
        let _ = window.update(cx, |v, w, cx| {
            if (unread.is_some() && !alerts::enabled(&v.settings))
                || agent.is_empty()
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

pub(super) const PING_EDIT: usize = usize::MAX - 19;

#[derive(Default)]
pub(super) struct PingInbox {
    pub version: String,
    pub items: Vec<Value>,
    pending: usize,
}
impl PingInbox {
    pub fn unread(&self) -> usize {
        self.items.iter().filter(|r| r["seen"] == 0).count()
    }
    pub fn refresh(&mut self, data: &mut Value) {
        // Ignore snapshots queued before an optimistic edit on the same bridge.
        if self.pending == 0
            && let Some(version) = data["ping_version"].as_str()
        {
            self.version = version.to_owned();
            if let Value::Array(items) = data["ping_inbox"].take() {
                self.items = items;
            }
        }
    }
    pub fn ack(&mut self) {
        self.pending = self.pending.saturating_sub(1);
        self.version.clear();
    }
}
impl Preview {
    pub(super) fn edit_ping(&mut self, id: i64, delete: bool) {
        let inbox = &mut self.ping_inbox;
        let Some(i) = inbox.items.iter().position(|r| r["id"] == id) else {
            return;
        };
        if !delete && inbox.items[i]["seen"] == 1 {
            return;
        }
        let action = if delete { "delete" } else { "read" };
        if self
            .tx
            .send((
                PING_EDIT,
                json!({"op":"desktop-ping","action":action,"id":id}),
            ))
            .is_err()
        {
            self.error = Some("Bridge stopped".into());
            return;
        }
        inbox.pending += 1;
        if delete {
            inbox.items.remove(i);
        } else {
            inbox.items[i]["seen"] = 1.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Trigger, Wait};
    #[test]
    fn edits_ignore_stale_snapshots_until_acknowledged() {
        let mut inbox = super::PingInbox::default();
        let mut stale =
            serde_json::json!({"ping_version":"2:2:1","ping_inbox":[{"seen":0},{"seen":1}]});
        inbox.refresh(&mut stale.clone());
        assert_eq!(inbox.unread(), 1);
        inbox.pending = 1;
        inbox.items.remove(0);
        inbox.refresh(&mut stale);
        assert_eq!(inbox.unread(), 0);
        inbox.ack();
        assert!(inbox.version.is_empty());
        inbox.refresh(&mut stale);
        assert_eq!(inbox.unread(), 1);
    }
    fn ping() -> Wait {
        Wait {
            trigger: Trigger::Ping(12),
            local_wait: true,
            sent: false,
            seen: false,
        }
    }
    #[test]
    fn immediate_unless_viewing_this_chat() {
        let mut visible = ping();
        assert!(!visible.due(true, None));
        assert!(!visible.due(false, None));
        let mut hidden = ping();
        assert!(hidden.due(false, None));
        assert!(!hidden.due(false, None));
    }
    #[test]
    fn inferred_wait_fires_once_when_status_changes() {
        let mut wait = Wait {
            trigger: Trigger::Reply(12),
            ..ping()
        };
        assert!(!wait.due(false, Some(false)));
        assert!(wait.due(false, Some(true)));
        assert!(!wait.due(false, Some(true)));
    }
}
