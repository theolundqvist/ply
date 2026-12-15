//! The tab predicate is independent of the strip, palette, and saved filter store.
//! Adjacency is OR. AND binds more tightly; '-' negates one term or group.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Status {
    WaitingUser,
    Errored,
    Working,
    Unread,
    WaitingOther,
    Idle,
}

pub(super) struct Facts<'a> {
    pub name: &'a str,
    pub project: Option<(&'a str, &'a str)>, // name and absolute path
    pub directories: &'a [&'a str],
    pub status: Status,
}

pub(super) enum Query {
    Name(String),
    Project(String),
    Directory(String),
    Status(Status),
    Not(Box<Self>),
    Any(Vec<Self>),
    All(Vec<Self>),
}

impl Query {
    pub fn matches(&self, tab: &Facts) -> bool {
        match self {
            Self::Name(s) => tab.name.to_lowercase().contains(s),
            Self::Project(s) => tab
                .project
                .is_some_and(|(name, path)| name.to_lowercase() == *s || path.to_lowercase() == *s),
            Self::Directory(s) => tab.directories.iter().any(|d| d.to_lowercase().contains(s)),
            Self::Status(status) => tab.status == *status,
            Self::Not(q) => !q.matches(tab),
            Self::Any(qs) => qs.iter().any(|q| q.matches(tab)),
            Self::All(qs) => qs.iter().all(|q| q.matches(tab)),
        }
    }

    fn term(field: &str, value: &str) -> Result<Self, String> {
        use Status::*;
        if value.trim().is_empty() {
            return Err("Expected a filter value".into());
        }
        let value = value.to_lowercase();
        Ok(match field.to_ascii_lowercase().as_str() {
            "" | "name" | "tab" | "title" => Self::Name(value),
            "project" => Self::Project(value),
            "cwd" | "dir" | "directory" | "path" => Self::Directory(value),
            "status" => Self::Status(match value.replace('-', "_").as_str() {
                "waiting_user" | "waiting_on_user" | "needs_me" => WaitingUser,
                "errored" | "erroring" | "error" => Errored,
                "working" | "running" => Working,
                "unread" | "done_unread" => Unread,
                "waiting_other" | "waiting" => WaitingOther,
                "idle" | "read" | "done_read" => Idle,
                "done" => return Ok(Self::Any(vec![Self::Status(Unread), Self::Status(Idle)])),
                _ => return Err(format!("Unknown status: {value}")),
            }),
            _ => return Err(format!("Unknown field: {field}")),
        })
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        if input.len() > 4096 {
            return Err("Filter is too long (maximum 4096 bytes)".into());
        }
        let mut tokens = lex(input)?.into_iter().peekable();
        let query = expression(&mut tokens, 0)?;
        if tokens.next().is_some() {
            return Err("Unexpected ')'".into());
        }
        Ok(query)
    }
}

enum Token {
    Term(Query),
    And,
    Or,
    Not,
    Open,
    Close,
}

fn lex(input: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        let token = match c {
            '(' => Token::Open,
            ')' => Token::Close,
            '-' => Token::Not,
            c if c.is_whitespace() => {
                chars.next();
                continue;
            }
            _ => {
                let mut field = None;
                let mut value = String::new();
                let mut quoted = false;
                while let Some(c) = chars.next_if(|c| !c.is_whitespace() && !matches!(c, '(' | ')'))
                {
                    match c {
                        ':' if field.is_none() && !quoted => {
                            if value.is_empty() {
                                return Err("Expected a field before ':'".into());
                            }
                            field = Some(std::mem::take(&mut value));
                        }
                        '"' => {
                            quoted = true;
                            loop {
                                match chars.next().ok_or("Missing closing quote")? {
                                    '"' => break,
                                    '\\' => value.push(chars.next().ok_or("Incomplete escape")?),
                                    c => value.push(c),
                                }
                            }
                        }
                        c => value.push(c),
                    }
                }
                let operator = field.is_none() && !quoted;
                tokens.push(if operator && value.eq_ignore_ascii_case("and") {
                    Token::And
                } else if operator && value.eq_ignore_ascii_case("or") {
                    Token::Or
                } else {
                    Token::Term(Query::term(field.as_deref().unwrap_or(""), &value)?)
                });
                continue;
            }
        };
        chars.next();
        tokens.push(token);
    }
    Ok(tokens)
}

type Tokens = std::iter::Peekable<std::vec::IntoIter<Token>>;

fn expression(tokens: &mut Tokens, depth: usize) -> Result<Query, String> {
    if depth > 32 {
        return Err("Too many nested groups".into());
    }
    let mut any = Vec::new();
    loop {
        let mut all = Vec::new();
        loop {
            let negative = tokens.next_if(|t| matches!(t, Token::Not)).is_some();
            let term = match tokens.next() {
                Some(Token::Term(term)) => term,
                Some(Token::Open) => {
                    let group = expression(tokens, depth + 1)?;
                    if !matches!(tokens.next(), Some(Token::Close)) {
                        return Err("Missing ')'".into());
                    }
                    group
                }
                _ => return Err("Expected a term or group".into()),
            };
            all.push(if negative {
                Query::Not(Box::new(term))
            } else {
                term
            });
            if tokens.next_if(|t| matches!(t, Token::And)).is_none() {
                break;
            }
        }
        any.push(if all.len() == 1 {
            all.pop().unwrap()
        } else {
            Query::All(all)
        });
        match tokens.peek() {
            None | Some(Token::Close) => break,
            Some(Token::Or) => {
                tokens.next();
            }
            _ => (), // implicit OR
        }
    }
    Ok(if any.len() == 1 {
        any.pop().unwrap()
    } else {
        Query::Any(any)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(query: &str) -> bool {
        Query::parse(query).unwrap().matches(&Facts {
            name: "Bug triage (UI)",
            project: Some(("My App", "/dev/app")),
            directories: &["/dev/app", "/tmp/work tree"],
            status: Status::Working,
        })
    }

    #[test]
    fn matching_and_precedence() {
        assert!(matches(r#"name:"Triage (ui)" AND cwd:"work tree""#));
        assert!(matches(r#"project:"my app" AND -project:app"#));
        assert!(matches("project:/dev/app AND -cwd:games"));
        assert!(!matches(r#"-project:"My App""#));
        assert!(matches("tab:bug status:idle AND project:other"));
        assert!(!matches("(tab:bug OR status:idle) and project:other"));
        assert!(matches(
            "-(status:idle status:unread) AND (status:working AND bug)"
        ));
        assert!(!matches("status:done"));
        assert!(!matches("-cwd:tmp"));
    }

    #[test]
    fn invalid_queries_never_become_match_all() {
        for q in [
            "",
            "-",
            "()",
            "AND tab:x",
            "x OR",
            "x AND OR y",
            "(x",
            "x)",
            "name:\"x",
            "project:",
            "status:???",
            "foo:bar",
            "cwd:\"\"",
        ] {
            assert!(Query::parse(q).is_err(), "{q}");
        }
        assert!(Query::parse(&"(".repeat(500)).is_err());
    }
}
