//! Sets variables in a dotenv file and keeps every other byte.

fn assignment(line: &str) -> Option<(&str, &str)> {
    let (left, value) = line.split_once('=')?;
    let left = left.trim();
    let name = left
        .strip_prefix("export")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map_or(left, str::trim_start);
    super::valid_name(name).then_some((name, value))
}

fn closes(text: &str, quote: char) -> bool {
    let mut escaped = false;
    for c in text.chars() {
        if c == quote && !escaped {
            return true;
        }
        escaped = c == '\\' && !escaped && quote == '"';
    }
    false
}

// A quoted value can span lines. Treat an unfinished quote as one line.
fn length(lines: &[&str], value: &str) -> usize {
    let value = value.trim_start();
    let Some(quote) = value.chars().next().filter(|c| "\"'`".contains(*c)) else {
        return 1;
    };
    if closes(&value[1..], quote) {
        return 1;
    }
    lines[1..]
        .iter()
        .position(|line| closes(line, quote))
        .map_or(1, |i| i + 2)
}

fn quote(value: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"_-./:@%+,=".contains(&b);
    if value.bytes().all(safe) {
        return value.to_owned();
    }
    // Single quotes are literal in shells and dotenv parsers alike.
    if !value.contains('\'') {
        return format!("'{value}'");
    }
    let mut out = String::from('"');
    for c in value.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

pub(super) fn merge(old: &str, values: &[(&str, &str)]) -> String {
    let lines: Vec<&str> = old.split_inclusive('\n').collect();
    let mut out = String::with_capacity(old.len());
    let mut written = vec![false; values.len()];
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let Some((name, value)) = assignment(line) else {
            out.push_str(line);
            i += 1;
            continue;
        };
        let end = i + length(&lines[i..], value);
        match values.iter().position(|(n, _)| *n == name) {
            // Parsers disagree on which duplicate wins, so keep one.
            Some(at) if written[at] => (),
            Some(at) => {
                written[at] = true;
                let left = line.split_once('=').unwrap().0.trim_end();
                out.push_str(&format!("{left}={}\n", quote(values[at].1)));
            }
            None => out.extend(lines[i..end].iter().copied()),
        }
        i = end;
    }
    for ((name, value), _) in values.iter().zip(written).filter(|(_, done)| !done) {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("{name}={}\n", quote(value)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_replaces_whole_values_and_keeps_the_rest() {
        let old = "# keep\nA=1\nexport B = 'x\nA=inside\n'\n\nC=3 # note\nA=again\nLAST=z";
        assert_eq!(
            merge(old, &[("A", "new"), ("B", "y z"), ("D", "4")]),
            "# keep\nA=new\nexport B='y z'\n\nC=3 # note\nLAST=z\nD=4\n"
        );
        // Text inside another variable's value is not an assignment.
        let nested = "KEY=\"a\nA=1\nb\"\n";
        assert_eq!(merge(nested, &[("A", "2")]), format!("{nested}A=2\n"));
        assert_eq!(merge("A='open\nB=2\n", &[("A", "1")]), "A=1\nB=2\n");
        assert_eq!(merge("", &[("A", "1")]), "A=1\n");
    }

    #[test]
    fn bash_reads_back_every_value() {
        for value in [
            "sk_test-1/2+3==",
            "two words # not a comment",
            "-----BEGIN KEY-----\nabc\n-----END KEY-----",
            "it's \"$HOME\" `id` \\ done",
            "~/x;y&z",
            "åäö",
        ] {
            let text = merge("", &[("VALUE", value)]);
            let out = std::process::Command::new("bash")
                .args(["-c", "eval \"$1\"; printf %s \"$VALUE\"", "-", &text])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), value);
        }
    }
}
