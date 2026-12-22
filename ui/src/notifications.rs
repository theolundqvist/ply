//! Mac pings are independent of Jev, unread markers and transcript loading.
//! An explicit ping takes precedence over an inferred wait for the same turn.
use super::*;
use crate::target::Target;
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
                        tag: tag(v.target, "test"),
                        title: title(v.target, "Ply"),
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

// Both workspaces share a notification center. Include the host even on
// non-interactive banners so posting or dismissing one never affects the other.
pub(super) fn tag(target: Target, name: impl std::fmt::Display) -> SharedString {
    let host = if target.is_mac() { "mac" } else { "cloud" };
    format!("ply-{host}:{name}").into()
}

pub(super) fn unread_tag(target: Target, agent: &str) -> SharedString {
    tag(target, format_args!("unread:{agent}"))
}

pub(super) fn title(target: Target, text: &str) -> SharedString {
    if target.is_mac() {
        format!("Local · {text}").into()
    } else {
        text.to_owned().into()
    }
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
    posted_tag: Option<SharedString>,
    seen: bool,
    local_wait: bool,
}
impl Wait {
    fn due(
        &mut self,
        target: Target,
        agent: &str,
        focused: bool,
        waiting: Option<bool>,
    ) -> Option<SharedString> {
        // A ping seen in the active conversation must never fire later when
        // switching tabs, even if the pane was scrolled up at the time.
        self.seen |= focused;
        if self.posted_tag.is_some() || self.seen || !waiting.unwrap_or(self.local_wait) {
            return None;
        }
        let tag = tag(target, format_args!("wait:{agent}"));
        self.posted_tag = Some(tag.clone());
        Some(tag)
    }
    fn dismiss(&mut self, cx: &App) {
        if let Some(tag) = self.posted_tag.take() {
            cx.dismiss_system_notification(&tag).detach();
        }
    }
}
impl Alerts {
    pub fn announced(&self, agent: &str, seq: i64) -> bool {
        self.pending.get(agent).is_some_and(|wait| {
            wait.posted_tag.is_some()
                && (matches!(wait.trigger, Trigger::Ping(_)) || wait.trigger == Trigger::Reply(seq))
        })
    }
    pub fn needs_baseline(&self, prefs: &Preferences) -> bool {
        enabled(prefs) && prefs.automatic_notifications && self.baseline.is_none()
    }
    pub fn clear(&mut self, cx: &App) {
        for wait in self.pending.values_mut() {
            wait.dismiss(cx);
        }
        *self = Self::default();
    }
    pub fn reset_inferred(&mut self, cx: &App) {
        self.baseline = None;
        self.pending.retain(|_, wait| {
            if matches!(wait.trigger, Trigger::Ping(_)) {
                return true;
            }
            wait.dismiss(cx);
            false
        });
    }
}

impl Preview {
    pub(super) fn notify_waits(&mut self, data: &Value, active: bool, cx: &App) {
        if (!self.host_tabs && !self.foreground) || !enabled(&self.settings) {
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
                    posted_tag: None,
                    seen: false,
                    local_wait: true,
                });
            if let Some(tag) = wait.due(self.target, agent, focused(agent), Some(true)) {
                cx.show_system_notification(SystemNotification {
                    tag,
                    title: title(self.target, "Agent ping"),
                    body: row["message"]
                        .as_str()
                        .filter(|s| message::valid(s))
                        .unwrap_or(message::DEFAULT)
                        .to_owned()
                        .into(),
                    actions: vec![],
                });
            }
            if wait.seen {
                wait.dismiss(cx);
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
                        posted_tag: None,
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
                if let Some(tag) = wait.due(self.target, agent, focused(agent), waiting) {
                    previous.remove(agent);
                    cx.show_system_notification(SystemNotification {
                        tag,
                        title: title(self.target, "Waiting for you"),
                        body: "An agent needs your input.".into(),
                        actions: vec![],
                    });
                }
                self.alerts.pending.insert(agent.clone(), wait);
            }
        }
        for wait in previous.values_mut() {
            wait.dismiss(cx);
        }
    }

    pub(super) fn open_notification(
        &mut self,
        agent: &str,
        unread: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if unread && !alerts::enabled(&self.settings) {
            return;
        }
        cx.activate(true);
        w.activate_window();
        self.panel = None;
        self.viewer = None;
        self.open(agent, w, cx);
    }
}

fn destination(tag: &str) -> Option<(Target, &str, bool)> {
    // Never infer a host from the visible tab or the chat ID.
    let (host, rest) = tag.split_once(':')?;
    let target = match host {
        "ply-cloud" => Target::Cloud,
        "ply-mac" => Target::ThisMac,
        _ => return None,
    };
    let (kind, agent) = rest.split_once(':')?;
    let unread = match kind {
        "wait" => false,
        "unread" => true,
        _ => return None,
    };
    if agent.is_empty() || agent.len() > 128 || !agent.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((target, agent, unread))
}

pub(super) fn listen(handle: AnyWindowHandle, cx: &App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.on_system_notification_response(move |response, cx| {
        if let Some((target, agent, unread)) = destination(&response.tag) {
            crate::open_notification(handle, target, agent, unread, cx);
        }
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
    use super::{
        Target::{Cloud, ThisMac},
        Trigger, Wait, destination, tag, unread_tag,
    };

    #[test]
    fn banners_route_to_their_origin_even_with_identical_chat_ids() {
        for host in [Cloud, ThisMac] {
            let wait = ping().due(host, "aabb", false, None).unwrap();
            assert_eq!(destination(&wait), Some((host, "aabb", false)));
            let unread = unread_tag(host, "aabb");
            assert_eq!(destination(&unread), Some((host, "aabb", true)));
        }
        assert_ne!(tag(Cloud, "notifications"), tag(ThisMac, "notifications"));
        assert_eq!(super::title(Cloud, "Build").as_ref(), "Build");
        assert_eq!(super::title(ThisMac, "Build").as_ref(), "Local · Build");
    }

    #[test]
    fn unscoped_unknown_and_invalid_banners_do_not_open_a_chat() {
        for tag in [
            "ply-wait:deadbeef",
            "ply-unread:deadbeef",
            "ply-other:wait:deadbeef",
            "ply-cloud:test",
            "ply-mac:notifications",
            "ply-mac:other:aabb",
            "ply-mac:unread:",
            "ply-cloud:wait:aabb:ccdd",
            "ply-cloud:wait:xyz",
            &format!("ply-mac:wait:{}", "a".repeat(129)),
        ] {
            assert_eq!(destination(tag), None);
        }
    }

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
            posted_tag: None,
            seen: false,
        }
    }
    #[test]
    fn immediate_unless_viewing_this_chat() {
        let mut visible = ping();
        assert!(visible.due(Cloud, "aa", true, None).is_none());
        assert!(visible.due(Cloud, "aa", false, None).is_none());
        let mut hidden = ping();
        assert!(hidden.due(Cloud, "aa", false, None).is_some());
        assert!(hidden.due(Cloud, "aa", false, None).is_none());
    }
    #[test]
    fn inferred_wait_fires_once_when_status_changes() {
        let mut wait = Wait {
            trigger: Trigger::Reply(12),
            ..ping()
        };
        assert!(wait.due(Cloud, "aa", false, Some(false)).is_none());
        assert!(wait.due(Cloud, "aa", false, Some(true)).is_some());
        assert!(wait.due(Cloud, "aa", false, Some(true)).is_none());
    }
}
