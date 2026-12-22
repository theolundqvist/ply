//! Share presentation, not workspace or execution settings. Only these typed
//! fields cross the boundary; never clone or serialize an entire Preferences
//! object into the other connection. Per-chat overrides stay with the chat.
use super::*;

macro_rules! appearance {
    ($($name:ident: $ty:ty),+ $(,)?) => {
        #[derive(Clone, PartialEq)]
        pub(super) struct Look { $( $name: $ty, )+ }
        impl Look {
            pub(super) fn read(p: &Preferences) -> Self {
                Self { $( $name: p.$name.clone(), )+ }
            }
            pub(super) fn apply(&self, p: &mut Preferences) {
                $( p.$name.clone_from(&self.$name); )+
            }
            fn merge_edits(&mut self, before: &Self, after: &Self) {
                $( if before.$name != after.$name {self.$name.clone_from(&after.$name);} )+
            }
        }
    };
}

appearance! {
    sidebar_mode: bool, sidebar: u16, zoom_steps: i8,
    font_family: SharedString, font: u16, spacing: u16, chat_width: u16,
    colours: colours::Colours, title_case_chats: bool, emphasize_final_answers: bool,
    status_bar_scale: u16, status_bar: BTreeMap<extensions::Field, bool>,
    metrics: bool, context_ring: bool,
    show_live_activity: bool, collapsed_activity: activity::Collapsed,
    show_idle_status: Option<bool>, show_unread_divider: Option<bool>,
    show_latest_button: bool, tool_view: ToolView, collapse_updates: bool,
}

// A settings reply is not an edit. In particular a fresh Local daemon
// returning its defaults after Cloud restored must not reset the window.
pub(super) struct Changes {
    last: Look,
    edited_from: Option<Look>,
    received: bool,
}
impl Changes {
    pub fn new(p: &Preferences) -> Self {
        Self {
            last: Look::read(p),
            edited_from: None,
            received: false,
        }
    }
    pub fn receive(&mut self, p: &Preferences) {
        self.last = Look::read(p);
        self.received = true;
    }
    pub fn edit(&mut self, p: &Preferences) {
        let next = Look::read(p);
        if self.last != next {
            let before = std::mem::replace(&mut self.last, next);
            self.edited_from.get_or_insert(before);
        }
    }
    fn changed(&self) -> bool {
        self.received || self.edited_from.is_some()
    }
}

#[derive(Default)]
pub(super) struct Shared {
    current: Option<Look>,
    // Rebase just the fields edited locally during a delayed SSH connection.
    offline_base: Option<Look>,
}
impl Shared {
    fn reconcile(&mut self, cloud: &Changes, local: &Changes, online: bool) {
        if online && (cloud.received || self.current.is_none()) {
            let mut next = cloud.last.clone();
            if let (Some(base), Some(previous)) = (self.offline_base.take(), &self.current) {
                next.merge_edits(&base, previous);
            }
            self.current = Some(next);
        } else if self.current.is_none() {
            // Local may already have been edited before the first dual frame.
            self.current = Some(local.edited_from.as_ref().unwrap_or(&local.last).clone());
        }
        let current = self.current.as_mut().unwrap();
        for change in [cloud, local] {
            if let Some(before) = &change.edited_from {
                if !online && self.offline_base.is_none() {
                    self.offline_base = Some(current.clone());
                }
                current.merge_edits(before, &change.last);
            }
        }
    }
    pub fn sync(&mut self, cloud: &Entity<Preview>, local: &Entity<Preview>, cx: &mut App) {
        let a = &cloud.read(cx).preferences;
        let b = &local.read(cx).preferences;
        if !a.ready() && !b.ready() {
            return;
        }
        if self.current.is_some() && !a.appearance.changed() && !b.appearance.changed() {
            return;
        }
        self.reconcile(&a.appearance, &b.appearance, a.ready());
        let look = self.current.as_ref().unwrap();
        for view in [cloud, local] {
            view.update(cx, |v, cx| v.apply_appearance(look, cx));
        }
    }
}

impl Look {
    // Older daemons can't delete optional fields. When the source inherits a
    // layout default but the destination has an explicit override, store the
    // effective value there so the stale override cannot resurface offline.
    fn for_peer(&self, old: &Self) -> Self {
        let mut next = self.clone();
        if old.show_idle_status.is_some() && self.show_idle_status.is_none() {
            next.show_idle_status = Some(!self.sidebar_mode);
        }
        if old.show_unread_divider.is_some() && self.show_unread_divider.is_none() {
            next.show_unread_divider = Some(!self.sidebar_mode);
        }
        next
    }
}

impl Preview {
    fn apply_appearance(&mut self, look: &Look, cx: &mut Context<Self>) {
        let source = &mut self.preferences.appearance;
        source.received = false;
        source.edited_from = None;
        if &source.last == look {
            return;
        }
        let look = look.for_peer(&source.last);
        if source.last == look {
            return;
        }
        let sidebar = self.settings.sidebar_mode != look.sidebar_mode;
        let folds = self.settings.collapsed_activity;
        source.last = look.clone();
        look.apply(&mut self.settings);
        for pane in self.panes.values_mut() {
            if !look.show_live_activity {
                pane.live = Default::default();
            }
            for group in [activity::Group::Subagents, activity::Group::Tools] {
                if group.folded(folds) != group.folded(look.collapsed_activity) {
                    group.set(
                        &mut pane.collapsed_activity,
                        group.folded(look.collapsed_activity),
                    );
                }
            }
            pane.scroll.remeasure();
        }
        self.apply_tool_view();
        if sidebar {
            self.sync_alerts(cx);
        }
        // Flush through the normal field-wise, acknowledged preference writer.
        // Do not block quit waiting for a peer that has never been online.
        if self.preferences.ready()
            && let Err(e) = self.preferences.save(&self.settings, &self.tx)
        {
            self.error = Some(e.to_string().into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Changes, Look, Preferences, Shared, ToolView, extensions};
    #[test]
    fn local_defaults_and_late_acks_do_not_overwrite_cloud_appearance() {
        let mut cloud = Preferences::default();
        cloud.font = 14;
        cloud.font_family = "Example".into();
        cloud.spacing = 128;
        cloud.sidebar_mode = true;
        cloud.show_latest_button = false;
        cloud.colours.0[2] = 0x123456;
        cloud.context_ring = true;
        cloud.status_bar.insert(extensions::Field::Spend, false);
        cloud.choose_tool_view(ToolView::Answers);
        cloud.folder = "/private/cloud".into();
        cloud.model = "cloud-model".into();
        cloud.notify = true;
        cloud
            .chat_visibility
            .insert("same-id".into(), ToolView::Quiet);
        cloud.filters.insert("work".into(), "abc".into());
        let mut local = Preferences::default();
        local.folder = "/local".into();
        local
            .chat_visibility
            .insert("same-id".into(), ToolView::Full);
        let mut a = Changes::new(&cloud);
        let mut b = Changes::new(&local);
        let mut shared = Shared::default();
        shared.reconcile(&a, &b, false);
        a.receive(&cloud);
        shared.reconcile(&a, &b, true);
        a.received = false;
        b.receive(&local);
        shared.reconcile(&a, &b, true);
        shared.current.as_ref().unwrap().apply(&mut local);
        assert!(Look::read(&local) == Look::read(&cloud));
        assert_eq!(local.folder, "/local");
        assert_ne!(local.model, cloud.model);
        assert!(local.filters.is_empty() && !local.notify);
        assert!(local.visibility_for("same-id") == ToolView::Full);
        assert!(local.visibility_for("other") == ToolView::Answers);
        b = Changes::new(&local);
        local.font = 17;
        local.show_latest_button = true;
        b.edit(&local);
        shared.reconcile(&a, &b, true);
        shared.current.as_ref().unwrap().apply(&mut cloud);
        assert_eq!(cloud.font, 17);
        assert!(cloud.show_latest_button);
        assert!(cloud.visibility_for("same-id") == ToolView::Quiet);
    }
    #[test]
    fn inherited_defaults_replace_persisted_local_overrides() {
        let mut p = Preferences::default();
        p.show_unread_divider = Some(true);
        p.show_idle_status = Some(true);
        let mut cloud = Preferences::default();
        cloud.sidebar_mode = true;
        let look = Look::read(&cloud);
        let target = look.for_peer(&Look::read(&p));
        assert_eq!(target.show_idle_status, Some(false));
        assert_eq!(target.show_unread_divider, Some(false));
        assert!(target == look.for_peer(&target));
        assert!(look == look.for_peer(&look));
    }

    #[test]
    fn local_edit_before_first_dual_frame_survives_cloud_connection() {
        let mut p = Preferences::default();
        let mut local = Changes::new(&p);
        let mut cloud = Changes::new(&p);
        p.font = 22;
        local.edit(&p);
        let mut shared = Shared::default();
        shared.reconcile(&cloud, &local, false);
        let mut remote = Preferences::default();
        remote.font = 15;
        remote.spacing = 120;
        cloud.receive(&remote);
        shared.reconcile(&cloud, &Changes::new(&p), true);
        let look = shared.current.unwrap();
        assert_eq!(look.font, 22);
        assert_eq!(look.spacing, 120);
    }

    #[test]
    fn only_explicit_offline_edits_win_when_cloud_arrives() {
        let mut p = Preferences::default();
        let mut a = Changes::new(&p);
        let mut b = Changes::new(&p);
        let mut shared = Shared::default();
        shared.reconcile(&a, &b, false);
        p.show_latest_button = false;
        b.edit(&p);
        shared.reconcile(&a, &b, false);
        b = Changes::new(&p);
        let mut cloud = Preferences::default();
        cloud.font = 22;
        cloud.chat_width = 820;
        a.receive(&cloud);
        shared.reconcile(&a, &b, true);
        let look = shared.current.unwrap();
        assert!(!look.show_latest_button);
        assert_eq!(look.font, 22);
        assert_eq!(look.chat_width, 820);
    }
}
