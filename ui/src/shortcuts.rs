use super::*;
use Action::*;
use commands::{COMMANDS, Command};

const OS: OperatingSystem = if cfg!(target_os = "macos") {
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
    pub fn default_keys(&self) -> &'static str {
        match self.keys {
            "⌘K" if !cfg!(target_os = "macos") => "Ctrl+Shift+P",
            "Settings" | "Update now" | "Restart and resume agents" | "" => "None",
            keys => keys,
        }
    }
    pub fn hint(&self, prefs: &Preferences) -> String {
        prefs
            .shortcuts
            .get(self.id)
            .and_then(|s| Keystroke::parse_with_os(s, OS).ok())
            .map(|s| s.display(OS).to_string())
            .unwrap_or_else(|| {
                if self.default_keys() == "None" {
                    self.keys.into()
                } else {
                    self.default_keys().into()
                }
            })
    }
}

pub fn primary(m: Modifiers) -> bool {
    m.platform || (!cfg!(target_os = "macos") && m.control)
}

// Keep the default lookup independent of focus so capture can also check for conflicts.
fn default_action(s: &Keystroke) -> Option<Action> {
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
        "q" if plain_cmd => Quit,
        "+" | "=" | "plus" | "add" if cmd => ZoomIn,
        "-" | "_" | "minus" | "subtract" if cmd => ZoomOut,
        "0" if plain_cmd => ResetZoom,
        _ if cmd && s.key_char.as_deref() == Some("+") => ZoomIn,
        "h" | "l" if m.control && m.shift => Switch(key == "h"),
        "t" if cmd && m.shift => Terminal,
        "t" if cmd => New,
        "w" if plain_cmd => Close,
        "z" if cmd && !m.shift => UndoClose,
        "n" if cmd => Split(!m.shift),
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
    pub fn binding(&self, s: &Keystroke) -> Option<Action> {
        if !self.shortcuts.is_empty() {
            let key = s.unparse(OS);
            if let Some(c) = COMMANDS
                .iter()
                .find(|c| self.shortcuts.get(c.id) == Some(&key))
            {
                return Some(c.action);
            }
        }
        default_action(s).filter(|a| !self.overridden(*a))
    }
    pub fn rebind(&mut self, c: &Command, s: &Keystroke) -> Result<(), String> {
        let m = s.modifiers;
        let key = s.key.as_str();
        if !m.modified() && key == "backspace" {
            for other_command in COMMANDS {
                if other_command.id != c.id
                    && let Some(value) = self.shortcuts.get(other_command.id)
                    && let Ok(other) = Keystroke::parse_with_os(value, OS)
                    && default_action(&other) == Some(c.action)
                {
                    return Err(format!("Default now used by {}", other_command.label));
                }
            }
            self.shortcuts.remove(c.id);
            return Ok(());
        }
        if !(m.platform
            || m.control
            || m.alt
            || key
                .strip_prefix('f')
                .is_some_and(|n| n.parse::<u8>().is_ok()))
        {
            return Err("Include Command, Control or Alt, or use a function key".into());
        }
        if primary(m)
            && !m.shift
            && !m.alt
            && (matches!(key, "a" | "x" | "c" | "b") || matches!(key.as_bytes(), [b'1'..=b'9']))
            || m.control && !m.shift && !m.alt && key == "b"
        {
            return Err("Reserved shortcut · try another".into());
        }
        if let Some(a) = self.binding(s)
            && a != c.action
        {
            return Err(format!(
                "Already used by {} · try another",
                command(a).label
            ));
        }
        self.shortcuts.insert(c.id.into(), s.unparse(OS));
        Ok(())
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
    fn overrides_replace_defaults_and_survive_reload() {
        let mut p = prefs();
        let old = key("cmd-t");
        let new = key("alt-cmd-t");
        assert!(p.binding(&old) == Some(New));
        p.rebind(command(New), &new).unwrap();
        let mut p: Preferences = serde_json::from_value(serde_json::to_value(p).unwrap()).unwrap();
        assert!(p.binding(&old).is_none());
        assert!(p.binding(&new) == Some(New));
        assert!(p.binding(&key("cmd-shift-t")) == Some(Terminal));
        assert_ne!(command(New).hint(&p), command(New).default_keys());
        p.rebind(command(New), &key("backspace")).unwrap();
        assert!(p.binding(&old) == Some(New));
        assert!(p.binding(&new).is_none());
    }
    #[test]
    fn conflicts_and_plain_text_do_not_replace_shortcuts() {
        let mut p = prefs();
        let fork = command(Fork);
        assert!(p.rebind(fork, &key("f")).is_err());
        assert!(p.rebind(fork, &key("cmd-t")).is_err());
        p.rebind(command(New), &key("f8")).unwrap();
        p.rebind(fork, &key("cmd-t")).unwrap();
        assert!(p.rebind(command(New), &key("backspace")).is_err());
        assert!(p.rebind(fork, &key("f8")).is_err());
        assert!(p.binding(&key("cmd-t")) == Some(Fork));
        assert!(p.binding(&key("f8")) == Some(New));
    }
}
