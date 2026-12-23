use super::*;
use Action::*;
use commands::{COMMANDS, Command};

pub const OS: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else {
    OperatingSystem::Linux
};

pub fn command(action: Action) -> &'static Command {
    COMMANDS
        .iter()
        .find(|c| c.action == action)
        .expect("registered command")
}

impl Command {
    pub fn default_keys(&self, prefs: &Preferences) -> &'static str {
        if prefs.sidebar_mode {
            match self.action {
                New => return "⌘N",
                Split(true) => return "⌘D",
                Split(false) => return "⌘⇧D",
                _ => {}
            }
        }
        match self.keys {
            "⌘K" if !cfg!(target_os = "macos") => "Ctrl+Shift+P",
            "⌘S" if !cfg!(target_os = "macos") => "Ctrl+S",
            "Settings" | "Update now" | "Restart and resume agents" | "" => "None",
            keys => keys,
        }
    }
    pub fn hint(&self, prefs: &Preferences) -> String {
        prefs
            .shortcuts
            .get(self.id)
            .and_then(|s| {
                s.split_whitespace()
                    .map(|part| {
                        Keystroke::parse_with_os(part, OS).map(|k| k.display(OS).to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .ok()
            })
            .map(|parts| parts.join(" "))
            .unwrap_or_else(|| match self.default_keys(prefs) {
                "None" => self.keys.into(),
                keys => keys.into(),
            })
    }
}

pub fn modifier(s: &Keystroke) -> bool {
    matches!(
        s.key.as_str(),
        "cmd" | "shift" | "ctrl" | "alt" | "fn" | "super"
    )
}

pub fn primary(m: Modifiers) -> bool {
    m.platform || (!cfg!(target_os = "macos") && m.control)
}

// Parse only explicit shortcut notation; leave ordinary command searches alone.
pub fn query(text: &str) -> Option<(Option<Keystroke>, Keystroke)> {
    let normalized = text
        .to_lowercase()
        .replace('⌘', "cmd+")
        .replace('⌃', "ctrl+")
        .replace('⌥', "alt+")
        .replace('⇧', "shift+");
    let (first, rest) = parse_stroke(normalized.trim())?;
    if !first.modifiers.modified() && !function_key(&first.key) {
        return None;
    }
    if rest.is_empty() {
        return Some((None, first));
    }
    let (second, tail) = parse_stroke(rest)?;
    tail.is_empty().then_some((Some(first), second))
}

fn function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .is_some_and(|n| n.parse::<u8>().is_ok())
}

fn parse_stroke(mut rest: &str) -> Option<(Keystroke, &str)> {
    let mut modifiers = Modifiers::default();
    while let Some((name, tail)) = rest.split_once(['+', '-']) {
        match name.trim() {
            "cmd" | "command" | "super" => modifiers.platform = true,
            "ctrl" | "control" => modifiers.control = true,
            "alt" | "opt" | "option" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "fn" => modifiers.function = true,
            _ => break,
        }
        rest = tail.trim();
    }
    let (rest, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if rest.is_empty() {
        return None;
    }
    let key = match rest {
        "return" | "↵" => "enter",
        "plus" => "+",
        "minus" | "−" => "-",
        "comma" => ",",
        key => key,
    };
    Some((
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: None,
        },
        tail.trim(),
    ))
}

// GPUI folds Shift+digit into punctuation on macOS. Ask AppKit for the
// unshifted key instead of assuming a US keyboard layout.
#[cfg(target_os = "macos")]
pub fn shifted_digit(s: &Keystroke) -> Option<Keystroke> {
    use objc2_app_kit::{NSApplication, NSEventModifierFlags as Flags, NSEventType};
    if !s.modifiers.platform || s.modifiers.shift || s.modifiers.alt {
        return None;
    }
    let app = NSApplication::sharedApplication(objc2::MainThreadMarker::new()?);
    let event = app.currentEvent()?;
    if event.r#type() != NSEventType::KeyDown || !event.modifierFlags().contains(Flags::Shift) {
        return None;
    }
    let key = event
        .charactersByApplyingModifiers(Flags::Command)?
        .to_string();
    if !matches!(key.as_bytes(), [b'0'..=b'9']) {
        return None;
    }
    let mut stroke = s.clone();
    stroke.key = key;
    stroke.modifiers.shift = true;
    Some(stroke)
}

pub fn tab_label(index: usize) -> String {
    match index {
        9..=17 => format!("⌥{}", index - 8),
        _ => (index + 1).to_string(),
    }
}

// One-based tab number, with zero reserved for the last tab.
pub fn tab_number(s: &Keystroke) -> Option<usize> {
    let m = s.modifiers;
    if !primary(m) || m.shift || (m.platform && m.control) {
        return None;
    }
    match s.key.as_bytes() {
        [b'0'] if !m.alt => Some(0),
        [d @ b'1'..=b'9'] => Some(usize::from(d - b'0') + if m.alt { 9 } else { 0 }),
        _ => None,
    }
}

pub fn shortcut_info(s: &Keystroke, sidebar_mode: bool) -> String {
    let target = if sidebar_mode { "sidebar chat" } else { "tab" };
    match tab_number(s) {
        Some(0) => return format!("Switch to last {target}"),
        Some(n) => return format!("Switch to {target} {n}"),
        None => {}
    }
    let m = s.modifiers;
    let plain = primary(m) && !m.shift && !m.alt;
    match s.key.as_str() {
        "b" if plain => "Bind shortcut in Commands".into(),
        "a" if plain => "Select all".into(),
        "x" if plain => "Cut".into(),
        "c" if plain => "Copy selection".into(),
        _ => "No command assigned".into(),
    }
}

// Keep the default lookup independent of focus so capture can also check for conflicts.
fn pane_prefix(s: &Keystroke) -> bool {
    s.key == "b" && s.modifiers == Modifiers::control()
}

fn default_action(sidebar_mode: bool, prefix: Option<&Keystroke>, s: &Keystroke) -> Option<Action> {
    if let Some(first) = prefix {
        if !pane_prefix(first) {
            return None;
        }
        return Some(match s.key.as_str() {
            "z" => Zoom,
            "," => Rename,
            "c" => New,
            "space" | " " => Columns,
            "{" | "[" | "k" => Swap(true),
            "}" | "]" | "j" => Swap(false),
            _ => return None,
        });
    }
    let m = s.modifiers;
    let key = s.key.as_str();
    if m.alt || (m.platform && m.control) {
        return None;
    }
    let cmd = primary(m);
    let plain_cmd = cmd && !m.shift;
    Some(match key {
        "k" if m.platform && !m.shift => Show(Page::Commands),
        "p" if m.control && m.shift => Show(Page::Commands),
        "," if plain_cmd => Show(Page::Settings),
        "f" if plain_cmd => Show(Page::Find),
        "s" if plain_cmd => Show(Page::Sessions),
        "q" if plain_cmd => Quit,
        "+" | "=" | "plus" | "add" if cmd => ZoomIn,
        "-" | "_" | "minus" | "subtract" if cmd => ZoomOut,
        "0" if cmd && m.shift => ResetZoom,
        _ if cmd && s.key_char.as_deref() == Some("+") => ZoomIn,
        "h" | "l" if m.control && m.shift => Switch(key == "h"),
        "tab" if m.control => Recent(!m.shift),
        "t" if cmd && m.shift => Terminal,
        "t" if cmd => New,
        "w" if plain_cmd => Close,
        "z" if cmd && !m.shift => UndoClose,
        "n" if sidebar_mode && plain_cmd => New,
        "d" if sidebar_mode && cmd => Split(!m.shift),
        "n" if !sidebar_mode && cmd => Split(!m.shift),
        "h" | "j" | "k" | "l" if m.control || m.platform && m.shift => Direction(
            match key {
                "h" => "h",
                "j" => "j",
                "k" => "k",
                _ => "l",
            },
            m.platform && m.shift,
        ),
        "v" if plain_cmd => Paste,
        "c" if m.control && !m.shift => Stop,
        "u" | "d" if m.control && !m.shift => Jump(key == "d"),
        "enter" if !m.modified() => Send,
        _ => return None,
    })
}

impl Preferences {
    pub fn overridden(&self, action: Action) -> bool {
        !self.shortcuts.is_empty() && self.shortcuts.contains_key(command(action).id)
    }
    pub fn is_prefix(&self, s: &Keystroke) -> bool {
        if pane_prefix(s) {
            return true;
        }
        if self.shortcuts.is_empty() {
            return false;
        }
        let key = s.unparse(OS);
        self.shortcuts
            .values()
            .any(|v| v.split_once(' ').is_some_and(|(first, _)| first == key))
    }
    pub fn binding(&self, prefix: Option<&Keystroke>, s: &Keystroke) -> Option<Action> {
        if !self.shortcuts.is_empty() {
            let key = sequence(prefix, s);
            if let Some(c) = COMMANDS
                .iter()
                .find(|c| self.shortcuts.get(c.id) == Some(&key))
            {
                return Some(c.action);
            }
        }
        default_action(self.sidebar_mode, prefix, s).filter(|a| !self.overridden(*a))
    }
    pub fn validate_first(&self, c: &Command, s: &Keystroke, chord: bool) -> Result<(), String> {
        let m = s.modifiers;
        let key = s.key.as_str();
        if !(m.platform || m.control || m.alt || function_key(key)) {
            return Err("Include Command, Control or Alt, or use a function key".into());
        }
        if chord && pane_prefix(s) {
            return Ok(());
        }
        if primary(m) && !m.shift && !m.alt && matches!(key, "a" | "x" | "c" | "b")
            || tab_number(s).is_some()
            || !chord && self.is_prefix(s)
        {
            return Err("Reserved shortcut · try another".into());
        }
        self.check_conflict(c, None, s)
    }
    fn check_conflict(
        &self,
        c: &Command,
        prefix: Option<&Keystroke>,
        s: &Keystroke,
    ) -> Result<(), String> {
        if let Some(a) = self.binding(prefix, s)
            && a != c.action
        {
            return Err(format!(
                "Already used by {} · try another",
                command(a).label
            ));
        }
        Ok(())
    }
    pub fn rebind(
        &mut self,
        c: &Command,
        prefix: Option<&Keystroke>,
        s: &Keystroke,
    ) -> Result<(), String> {
        if prefix.is_none() && !s.modifiers.modified() && s.key == "backspace" {
            for other in COMMANDS {
                if other.id == c.id {
                    continue;
                }
                let Some(value) = self.shortcuts.get(other.id) else {
                    continue;
                };
                let mut keys = value
                    .split_whitespace()
                    .filter_map(|k| Keystroke::parse_with_os(k, OS).ok());
                let Some(first) = keys.next() else {
                    continue;
                };
                if default_action(self.sidebar_mode, None, &first) == Some(c.action)
                    || keys.next().is_some_and(|second| {
                        default_action(self.sidebar_mode, Some(&first), &second) == Some(c.action)
                    })
                {
                    return Err(format!("Default now used by {}", other.label));
                }
            }
            self.shortcuts.remove(c.id);
            return Ok(());
        }
        self.validate_first(c, prefix.unwrap_or(s), prefix.is_some())?;
        if prefix.is_some() {
            self.check_conflict(c, prefix, s)?;
        }
        self.shortcuts.insert(c.id.into(), sequence(prefix, s));
        Ok(())
    }
}

fn sequence(prefix: Option<&Keystroke>, s: &Keystroke) -> String {
    match prefix {
        Some(first) => format!("{} {}", first.unparse(OS), s.unparse(OS)),
        None => s.unparse(OS),
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, Keystroke, Preferences, command, json};

    fn prefs() -> Preferences {
        serde_json::from_value(json!({"model":"astra", "effort":"high", "folder":"/", "font":18, "reopen":true, "metrics":true})).unwrap()
    }
    fn key(value: &'static str) -> Keystroke {
        Keystroke::parse(value).unwrap()
    }

    #[test]
    fn numbered_tabs_and_zoom_have_distinct_shortcuts() {
        let mut p = prefs();
        for (stroke, number) in [
            ("cmd-0", 0),
            ("cmd-9", 9),
            ("cmd-alt-1", 10),
            ("cmd-alt-3", 12),
            ("cmd-alt-9", 18),
        ] {
            let stroke = key(stroke);
            assert_eq!(super::tab_number(&stroke), Some(number));
            assert!(p.binding(None, &stroke).is_none());
            assert!(p.rebind(command(New), None, &stroke).is_err());
        }
        assert_eq!(super::tab_label(8), "9");
        assert_eq!(super::tab_label(11), "⌥3");
        assert_eq!(super::tab_label(18), "19");
        assert_eq!(super::tab_number(&key("cmd-shift-3")), None);
        assert_eq!(super::tab_number(&key("cmd-alt-0")), None);
        assert_eq!(super::tab_number(&key("cmd-shift-0")), None);
        assert!(p.binding(None, &key("cmd-shift-0")) == Some(ResetZoom));
    }

    #[test]
    fn sessions_shortcut_opens_the_picker_in_both_layouts_and_can_be_rebound() {
        let sessions = Show(super::Page::Sessions);
        let mut p = prefs();
        let hint = if cfg!(target_os = "macos") {
            "⌘S"
        } else {
            "Ctrl+S"
        };
        let (_, stroke) = super::query(hint).unwrap();
        for sidebar in [false, true] {
            p.sidebar_mode = sidebar;
            assert_eq!(command(sessions).hint(&p), hint);
            assert!(p.binding(None, &stroke) == Some(sessions));
            assert!(p.binding(None, &key("s")).is_none());
            assert!(p.binding(None, &key("cmd-shift-s")).is_none());
            assert!(p.rebind(command(Fork), None, &stroke).is_err());
        }
        p.rebind(command(sessions), None, &key("f8")).unwrap();
        assert!(p.binding(None, &stroke).is_none());
        assert!(p.binding(None, &key("f8")) == Some(sessions));
    }

    #[test]
    fn layout_switches_default_shortcuts_and_hints() {
        let mut p = prefs();
        for (sidebar, new, right, down) in [(false, "⌘T", "⌘N", "⌘⇧N"), (true, "⌘N", "⌘D", "⌘⇧D")]
        {
            p.sidebar_mode = sidebar;
            for (hint, action) in [(new, New), (right, Split(true)), (down, Split(false))] {
                let (_, stroke) = super::query(hint).unwrap();
                assert!(p.binding(None, &stroke) == Some(action));
                assert_eq!(command(action).hint(&p), hint);
                assert!(p.rebind(command(Fork), None, &stroke).is_err());
            }
            assert!(p.binding(None, &key("cmd-t")) == Some(New));
            assert!(p.binding(None, &key("cmd-shift-t")) == Some(Terminal));
        }
        assert!(p.binding(None, &key("cmd-shift-n")).is_none());
        p.sidebar_mode = false;
        assert!(p.binding(None, &key("cmd-d")).is_none());
    }

    #[test]
    fn custom_shortcuts_survive_layout_switches_and_override_both_sets_of_defaults() {
        let mut p = prefs();
        p.rebind(command(New), None, &key("f8")).unwrap();
        p.rebind(command(Split(true)), None, &key("f9")).unwrap();
        p.rebind(command(Fork), None, &key("cmd-n")).unwrap();
        let mut p: Preferences = serde_json::from_value(json!(p)).unwrap();
        for sidebar in [true, false] {
            p.sidebar_mode = sidebar;
            assert!(p.binding(None, &key("cmd-n")) == Some(Fork));
            assert!(p.binding(None, &key("f8")) == Some(New));
            assert!(p.binding(None, &key("f9")) == Some(Split(true)));
            assert!(p.binding(None, &key("cmd-t")).is_none());
            assert!(p.binding(None, &key("cmd-d")).is_none());
            assert_ne!(command(New).hint(&p), command(New).default_keys(&p));
            let conflict = if sidebar { New } else { Split(true) };
            assert!(
                p.rebind(command(conflict), None, &key("backspace"))
                    .is_err()
            );
        }
        p.rebind(command(New), None, &key("backspace")).unwrap();
        assert!(p.binding(None, &key("cmd-t")) == Some(New));
    }

    #[test]
    fn shortcut_queries_resolve_current_bindings_not_stale_hints() {
        let mut p = prefs();
        let lookup = |p: &Preferences, q| {
            let (prefix, key) = super::query(q).unwrap();
            p.binding(prefix.as_ref(), &key)
        };
        assert!(lookup(&p, "cmd+u").is_none());
        assert!(lookup(&p, "ctrl+u") == Some(Jump(false)));
        assert!(lookup(&p, "Shift + Command + T") == Some(Terminal));
        assert!(lookup(&p, "⌘⇧T") == Some(Terminal));
        assert!(lookup(&p, "cmd++") == Some(ZoomIn));
        assert!(lookup(&p, "cmd+-") == Some(ZoomOut));
        assert!(super::query("move-tab").is_none());
        assert!(super::query("cmd+").is_none());
        p.rebind(command(New), None, &key("cmd-u")).unwrap();
        assert!(lookup(&p, "CMD+U") == Some(New));
        assert!(lookup(&p, "cmd+t").is_none());
    }

    #[test]
    fn overrides_replace_defaults_and_survive_reload() {
        let mut p = prefs();
        let old = key("cmd-t");
        let new = key("alt-cmd-t");
        assert!(p.binding(None, &old) == Some(New));
        p.rebind(command(New), None, &new).unwrap();
        let mut p: Preferences = serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap();
        assert!(p.binding(None, &old).is_none());
        assert!(p.binding(None, &new) == Some(New));
        assert!(p.binding(None, &key("cmd-shift-t")) == Some(Terminal));
        assert_ne!(command(New).hint(&p), command(New).default_keys(&p));
        p.rebind(command(New), None, &key("backspace")).unwrap();
        assert!(p.binding(None, &old) == Some(New));
        assert!(p.binding(None, &new).is_none());
    }
    #[test]
    fn conflicts_and_plain_text_do_not_replace_shortcuts() {
        let mut p = prefs();
        let fork = command(Fork);
        assert!(p.rebind(fork, None, &key("f")).is_err());
        assert!(p.rebind(fork, None, &key("cmd-t")).is_err());
        p.rebind(command(New), None, &key("f8")).unwrap();
        p.rebind(fork, None, &key("cmd-t")).unwrap();
        assert!(p.rebind(command(New), None, &key("backspace")).is_err());
        assert!(p.rebind(fork, None, &key("f8")).is_err());
        assert!(p.binding(None, &key("cmd-t")) == Some(Fork));
        assert!(p.binding(None, &key("f8")) == Some(New));
    }
    #[test]
    fn pane_chords_round_trip_and_share_the_prefix_with_defaults() {
        let mut p = prefs();
        let first = key("ctrl-b");
        assert!(p.is_prefix(&first));
        assert!(p.rebind(command(Fork), None, &first).is_err());
        assert!(p.rebind(command(Fork), Some(&first), &key("z")).is_err());
        p.rebind(command(New), Some(&first), &key("b")).unwrap();
        let mut p: Preferences = serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap();
        let (prefix, second) = super::query("ctrl+b b").unwrap();
        assert!(p.binding(prefix.as_ref(), &second) == Some(New));
        assert!(p.binding(None, &second).is_none());
        assert!(p.binding(Some(&first), &key("z")) == Some(Zoom));
        assert!(p.binding(Some(&first), &key("c")).is_none());
        assert!(p.binding(None, &key("cmd-t")).is_none());
        assert!(command(New).hint(&p).contains(' '));
        assert!(p.rebind(command(Fork), Some(&first), &second).is_err());
        p.rebind(command(Fork), Some(&first), &key("c")).unwrap();
        assert!(p.rebind(command(New), None, &key("backspace")).is_err());
        p.rebind(command(Fork), None, &key("backspace")).unwrap();
        p.rebind(command(New), None, &key("backspace")).unwrap();
        assert!(p.binding(Some(&first), &key("c")) == Some(New));
        assert!(p.binding(Some(&first), &second).is_none());
    }

    #[test]
    fn custom_prefixes_cannot_shadow_single_shortcuts_or_plain_text() {
        let mut p = prefs();
        let fork = command(Fork);
        let second = key("ctrl-t");
        for first in [key("t"), key("cmd-t"), key("cmd-a")] {
            assert!(p.rebind(fork, Some(&first), &second).is_err());
        }
        let first = key("alt-g");
        p.rebind(fork, Some(&first), &second).unwrap();
        assert!(p.is_prefix(&first));
        assert!(p.rebind(command(New), None, &first).is_err());
        let (prefix, stroke) = super::query("alt+g ctrl+t").unwrap();
        assert!(p.binding(prefix.as_ref(), &stroke) == Some(Fork));
        p.rebind(fork, None, &key("backspace")).unwrap();
        assert!(!p.is_prefix(&first));
    }
}
