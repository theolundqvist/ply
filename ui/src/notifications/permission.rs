#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum Permission {
    #[default]
    Unknown,
    Checking,
    Allowed,
    Ask,
    Denied,
    Quiet,
    Unavailable,
}

impl Permission {
    pub(crate) fn label(self, enabled: bool) -> &'static str {
        if !enabled {
            return "Off";
        }
        match self {
            Self::Unknown | Self::Checking => "Checking…",
            Self::Allowed => "On",
            Self::Ask => "Permission needed",
            Self::Denied => "Blocked by macOS",
            Self::Quiet => "Banners off in macOS",
            Self::Unavailable => "Permission unavailable",
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Permission;
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError};
    use objc2_user_notifications::{
        UNAlertStyle, UNAuthorizationOptions, UNAuthorizationStatus, UNNotificationSetting,
        UNNotificationSettings, UNUserNotificationCenter,
    };
    use std::ptr::NonNull;

    fn read(sender: async_channel::Sender<Permission>) {
        let callback = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: UserNotifications supplies a live settings object for this callback.
            let settings = unsafe { settings.as_ref() };
            let status = match settings.authorizationStatus() {
                UNAuthorizationStatus::NotDetermined => Permission::Ask,
                UNAuthorizationStatus::Denied => Permission::Denied,
                UNAuthorizationStatus::Authorized
                    if settings.alertSetting() != UNNotificationSetting::Disabled
                        && settings.alertStyle() != UNAlertStyle::None =>
                {
                    Permission::Allowed
                }
                UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional => {
                    Permission::Quiet
                }
                _ => Permission::Unavailable,
            };
            let _ = sender.try_send(status);
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .getNotificationSettingsWithCompletionHandler(&callback);
    }

    pub(super) fn check(prompt: bool, sender: async_channel::Sender<Permission>) {
        // UserNotifications aborts outside a bundle (e.g. cargo run).
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            let _ = sender.try_send(Permission::Unavailable);
        } else if prompt {
            let callback = RcBlock::new(move |_: Bool, error: *mut NSError| {
                if error.is_null() {
                    read(sender.clone());
                } else {
                    let _ = sender.try_send(Permission::Unavailable);
                }
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                    &callback,
                );
        } else {
            read(sender);
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn check(prompt: bool) -> async_channel::Receiver<Permission> {
    let (tx, rx) = async_channel::bounded(1);
    mac::check(prompt, tx);
    rx
}

#[cfg(test)]
mod tests {
    use super::Permission::*;
    #[test]
    fn enabled_does_not_claim_delivery_when_macos_blocks_it() {
        assert_eq!(Allowed.label(true), "On");
        assert_eq!(Denied.label(false), "Off");
        for state in [Ask, Denied, Quiet, Unknown, Checking, Unavailable] {
            assert_ne!(state.label(true), "On");
        }
    }
}
