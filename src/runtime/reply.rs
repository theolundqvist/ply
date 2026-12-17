use super::{Connection, Result, Value, emit, json};

const OPEN: &str = "<reply>";
const CLOSE: &str = "</reply>";
const STOP: &str = "<stop/>";

#[derive(Default)]
pub(super) struct Parser {
    reply: bool,
    fence: Option<(u8, usize)>,
    continuation: bool,
    stopped: bool,
}

impl Parser {
    fn control(&mut self, line: &str) -> bool {
        let text = line.trim_end();
        if text.is_empty() {
            return false;
        }
        self.stopped = false;
        let code = text.trim_start_matches(' ');
        if text.len() - code.len() > 3 {
            return false;
        }
        if let Some(&c @ (b'`' | b'~')) = code.as_bytes().first() {
            let count = code.bytes().take_while(|&b| b == c).count();
            match self.fence {
                None if count >= 3 => self.fence = Some((c, count)),
                Some((start, len)) if c == start && count >= len && count == code.len() => {
                    self.fence = None
                }
                _ => (),
            }
        }
        if self.fence.is_some() {
            return false;
        }
        match code {
            OPEN if !self.reply => self.reply = true,
            CLOSE if self.reply => self.reply = false,
            STOP => self.stopped = true,
            _ => return false,
        }
        true
    }

    // Only the ambiguous prefix of an unfinished control or fence line needs buffering.
    pub(super) fn feed<'a>(
        &mut self,
        text: &'a str,
        finished: bool,
        mut send: impl FnMut(&'static str, &'a str) -> Result<()>,
    ) -> Result<usize> {
        let mut start = 0;
        let mut end = 0;
        for line in text.split_inclusive('\n') {
            let complete = finished || line.ends_with('\n');
            if !self.continuation {
                if !complete {
                    let rest = line.trim_start_matches(' ');
                    if line.len() - rest.len() <= 3
                        && (rest.starts_with(['`', '~'])
                            || [OPEN, CLOSE, STOP]
                                .iter()
                                .any(|tag| tag.starts_with(rest.trim_end())))
                    {
                        break;
                    }
                }
                let phase = self.phase();
                if self.control(line) {
                    if start < end {
                        send(phase, &text[start..end])?;
                    }
                    start = end + line.len();
                }
            } else if !line.trim().is_empty() {
                self.stopped = false;
            }
            self.continuation = !complete;
            end += line.len();
        }
        if start < end {
            send(self.phase(), &text[start..end])?;
        }
        Ok(end)
    }

    fn phase(&self) -> &'static str {
        if self.reply { "reply" } else { "progress" }
    }
}

pub(super) fn publish(
    db: &Connection,
    agent: &str,
    body: &str,
    data: &mut Value,
) -> Result<Option<i64>> {
    let mut parser = Parser::default();
    let mut parts = Vec::new();
    parser.feed(body, true, |phase, text| {
        if !text.trim().is_empty() {
            parts.push((phase, text.trim_matches(['\r', '\n'])));
        }
        Ok(())
    })?;
    if parser.stopped {
        data["explicit_stop"] = true.into();
    }
    let no_calls = data["calls"].as_array().is_none_or(Vec::is_empty);
    if parts.is_empty() && no_calls {
        data["quiet"] = true.into();
        if parser.stopped {
            return Ok(None);
        }
    }
    // Only classify a plain final message. Explicit replies keep surrounding progress separate.
    let plain_answer = parser.stopped && no_calls && parts.len() == 1;
    let (phase, text) = parts.pop().unwrap_or(("progress", ""));
    data["reply_phase"] = if plain_answer || data["refused"] == true {
        "reply"
    } else {
        phase
    }
    .into();
    if parts.is_empty() {
        return emit(db, agent, "assistant", text, Some(data)).map(Some);
    }
    // One provider message owns the tool calls, signed history and usage, even with several visible rows.
    let tx = db.unchecked_transaction()?;
    for (phase, part) in parts {
        emit(
            &tx,
            agent,
            "assistant",
            part,
            Some(&json!({"fragment":true,"reply_phase":phase,"model":data["model"]})),
        )?;
    }
    data["source_text"] = body.into();
    let seq = emit(&tx, agent, "assistant", text, Some(data))?;
    tx.commit()?;
    crate::daemon::wake();
    Ok(Some(seq))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_controls_survive_every_split_and_preserve_markdown() {
        let reply = "Literal `<stop/>` and `</reply>`.\n\n````xml\n```\n<stop/>\n</reply>\n````\n~~~\n<reply>\n~~~\n    <stop/>\n";
        let input = format!(
            "Looking\n<reply>\r\n{reply}</reply>\nTesting\n<reply>\nDone\n</reply>\n<stop/>"
        );
        for (split, _) in input.char_indices() {
            let mut parser = Parser::default();
            let mut runs: Vec<(&str, String)> = Vec::new();
            let mut send = |phase: &'static str, text: &str| {
                if let Some((prior, body)) = runs.last_mut()
                    && *prior == phase
                {
                    body.push_str(text);
                } else {
                    runs.push((phase, text.to_owned()));
                }
                Ok(())
            };
            let used = parser.feed(&input[..split], false, &mut send).unwrap();
            parser.feed(&input[used..], true, send).unwrap();
            assert!(parser.stopped);
            assert_eq!(
                runs,
                [
                    ("progress", "Looking\n".into()),
                    ("reply", reply.into()),
                    ("progress", "Testing\n".into()),
                    ("reply", "Done\n".into())
                ],
                "split {split}"
            );
        }
        for literal in [
            "`<stop/>`",
            "Write <stop/>",
            "    <stop/>",
            "```\n<stop/>\n```",
            "~~~xml\n<stop/>\n~~~",
            "<stop/> now",
        ] {
            let mut parser = Parser::default();
            let mut displayed = String::new();
            parser
                .feed(literal, true, |_, text| {
                    displayed.push_str(text);
                    Ok(())
                })
                .unwrap();
            assert_eq!(displayed, literal);
            assert!(!parser.stopped);
        }
    }
}
