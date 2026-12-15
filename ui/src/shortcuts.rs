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

// Parse only explicit shortcut notation; leave ordinary command searches alone.
pub fn query(text: &str) -> Option<Keystroke> {
    let normalized = text
        .to_lowercase()
        .replace('⌘', "cmd+")
        .replace('⌃', "ctrl+")
        .replace('⌥', "alt+")
        .replace('⇧', "shift+");
    let mut rest = normalized.trim();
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
    if !modifiers.modified() || rest.is_empty() || rest.contains(char::is_whitespace) {
        return None;
    }
    let key = match rest {
        "return" | "↵" => "enter",
        "plus" => "+",
        "minus" | "−" => "-",
        "comma" => ",",
        key => key,
    };
    Some(Keystroke {
        modifiers,
        key: key.into(),
        key_char: None,
    })
}

pub fn shortcut_info(s: &Keystroke) -> String {
    let m = s.modifiers;
    let plain = primary(m) && !m.shift && !m.alt;
    match s.key.as_str() {
        "b" if m.control && !m.shift && !m.alt => "Pane shortcut prefix".into(),
        "b" if plain => "Bind shortcut in Commands".into(),
        "a" if plain => "Select all".into(),
        "x" if plain => "Cut".into(),
        "c" if plain => "Copy selection".into(),
        n if plain && matches!(n.as_bytes(), [b'1'..=b'9']) => format!("Switch to tab {n}"),
        _ => "No command assigned".into(),
    }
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
    fn shortcut_queries_resolve_current_bindings_not_stale_hints() {
        let mut p = prefs();
        let lookup = |p: &Preferences, q| p.binding(&super::query(q).unwrap());
        assert!(lookup(&p, "cmd+u").is_none());
        assert!(lookup(&p, "ctrl+u") == Some(Jump(false)));
        assert!(lookup(&p, "Shift + Command + T") == Some(Terminal));
        assert!(lookup(&p, "⌘⇧T") == Some(Terminal));
        assert!(lookup(&p, "cmd++") == Some(ZoomIn));
        assert!(lookup(&p, "cmd+-") == Some(ZoomOut));
        assert!(super::query("move-tab").is_none());
        assert!(super::query("cmd+").is_none());
        p.rebind(command(New), &key("cmd-u")).unwrap();
        assert!(lookup(&p, "CMD+U") == Some(New));
        assert!(lookup(&p, "cmd+t").is_none());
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
