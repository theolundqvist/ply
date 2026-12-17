pub const DEFAULT: &str = "Open Ply to see the message.";

pub fn valid(text: &str) -> bool {
    text.len() <= 400
        && !text.trim().is_empty()
        && text.chars().count() <= 100
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn concise_single_line() {
        assert!(super::valid(&"🔔".repeat(100)));
        for text in [" ", "one\ntwo", "foo\u{2028}bar", &"a".repeat(101)] {
            assert!(!super::valid(text));
        }
    }
}
