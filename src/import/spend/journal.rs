use super::*;
use crate::desktop::{agy_usage, estimate_call, usage::qualified_model};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use std::io::{BufRead, BufReader, Read};

const MAX_RECORD: u64 = 16 << 20;

// Skip prompts, tool bodies and attachments in the JSON reader, before allocation.
struct Fields<const ROOT: bool>(Value);

impl<'de, const ROOT: bool> Deserialize<'de> for Fields<ROOT> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_map(Self(Value::Null))
    }
}

impl<'de, const ROOT: bool> Visitor<'de> for Fields<ROOT> {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("journal record")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self, A::Error> {
        let mut fields = serde_json::Map::new();
        while let Some(k) = map.next_key::<&str>()? {
            let value = match k {
                "message" | "payload" if ROOT => map.next_value::<Fields<false>>()?.0,
                "type" | "role" | "id" | "session_id" | "sessionId" | "isSidechain"
                | "timestamp" | "uuid" | "requestId" | "responseId" | "model" | "modelId"
                | "resolvedModel" | "provider" | "purpose" | "usage" | "info"
                | "forked_from_id" | "parent_thread_id" => map.next_value()?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            fields.insert(k.into(), value);
        }
        Ok(Self(Value::Object(fields)))
    }
}

pub(super) struct Reader<'a> {
    db: &'a Connection,
    prices: &'a Value,
    file: i64,
    pub errors: usize,
}

impl<'a> Reader<'a> {
    pub fn new(db: &'a Connection, prices: &'a Value, file: i64) -> Self {
        Self {
            db,
            prices,
            file,
            errors: 0,
        }
    }

    fn start(&self, source: &str, external: &str, path: &Path, fork: bool) -> Result<i64> {
        self.db
            .prepare_cached(
                "INSERT INTO journals(file,source,external,handle,fork) VALUES(?,?,?,?,?)",
            )?
            .execute(params![
                self.file,
                source,
                reference(source, external),
                reference(source, &path.to_string_lossy()),
                fork
            ])?;
        Ok(self.db.last_insert_rowid())
    }

    fn charge(
        &self,
        journal: i64,
        bill: Key,
        time: Option<i64>,
        usd: Option<f64>,
        local: bool,
    ) -> Result<()> {
        // Claude can stream several revisions of a single response. Keep its final usage.
        self.db
            .prepare_cached(
                "INSERT INTO calls VALUES(?,?,?,?,?) ON CONFLICT(journal,bill) DO UPDATE SET
             day=coalesce(excluded.day,day),usd=excluded.usd WHERE excluded.usd IS NOT NULL",
            )?
            .execute(params![
                journal,
                bill,
                day(time),
                usd.filter(|x| x.is_finite() && *x >= 0.),
                local
            ])?;
        Ok(())
    }

    pub fn agy(&mut self, path: &Path, external: &str, steps: Option<i64>) -> Result<()> {
        let journal = self.start("agy", external, path, false)?;
        let mut step = 0u64;
        let complete = agy_usage::calls(path, i64::MAX, |time, model, counts| {
            step += 1;
            let bill = key(&[b"agy", external.as_bytes(), &step.to_le_bytes()]);
            let usage = agy_usage::usage(model, counts);
            self.charge(
                journal,
                bill,
                time,
                estimate_call(self.prices, model, &usage),
                false,
            )
        })?;
        if complete && step == 0 && steps.is_some_and(|n| n > 0) {
            self.charge(journal, reference("agy", external), None, None, false)?;
        }
        self.errors += usize::from(!complete);
        Ok(())
    }

    pub fn archive(&mut self, api: &archive::Api, path: &Path) -> Result<()> {
        let raw = omp::raw_archive(path);
        let mut archive = api.open(path, raw)?;
        let mut found = false;
        while let Some(member) = archive.next()? {
            let member = match omp::member_path(path, &member, raw) {
                Ok(Some(member)) => member,
                Ok(None) => continue,
                Err(_) => {
                    self.errors += 1;
                    continue;
                }
            };
            found = true;
            if let Err(e) = self.jsonl("omp", &member, &mut archive) {
                if e.is::<rusqlite::Error>() {
                    return Err(e);
                }
                self.errors += 1;
            }
        }
        if !found && self.errors == 0 {
            self.errors += 1;
        }
        Ok(())
    }

    pub fn jsonl(&mut self, source: &str, path: &Path, input: impl Read) -> Result<()> {
        let mut reader = BufReader::with_capacity(64 * 1024, input);
        let mut buf = Vec::new();
        let mut line = 0;
        let mut state = Journal::default();
        if source == "omp" {
            let (header, _) =
                omp::header(&mut reader.by_ref().take(MAX_RECORD), &mut buf, &mut line)?;
            state.external = text(&header, "id").into();
            let fork = header["parentSession"].is_string()
                || header["forkTrigger"].is_string()
                || path.parent().is_some_and(|p| p.ends_with("omp-import"));
            state.id = self.start(source, &state.external, path, fork)?;
        }
        let mut invalid = false;
        loop {
            buf.clear();
            if reader
                .by_ref()
                .take(MAX_RECORD + 1)
                .read_until(b'\n', &mut buf)?
                == 0
            {
                break;
            }
            line += 1;
            if buf.len() as u64 > MAX_RECORD {
                if buf.last() != Some(&b'\n') {
                    reader.skip_until(b'\n')?;
                }
                invalid = true;
                continue;
            }
            if buf.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            if line > 1 && buf.iter().all(|&b| b == 0) {
                break;
            }
            let v = match omp::record::<Fields<true>>(&mut buf) {
                Ok(Fields(v)) => v,
                // Provider diagnostics can put non-object values in message or payload.
                Err(_) => match omp::record::<Value>(&mut buf) {
                    Ok(v) => v,
                    Err(_) => {
                        invalid = true;
                        continue;
                    }
                },
            };
            if state.id == 0 {
                let Some(external) = native::external_id(source, path, &v) else {
                    continue;
                };
                let fork = v["payload"]["forked_from_id"].is_string()
                    || v["payload"]["parent_thread_id"].is_string();
                state.id = self.start(source, &external, path, fork)?;
                state.external = external;
            }
            if source == "omp" && matches!(text(&v, "type"), "session" | "") {
                invalid = true;
                break;
            }
            state.entry(self, source, &v, line)?;
        }
        self.errors += usize::from(invalid || state.id == 0);
        Ok(())
    }
}

#[derive(Default)]
struct Journal {
    id: i64,
    external: String,
    model: String,
    totals: Option<[u64; 4]>,
    token_events: bool,
    compact_usage: Option<(bool, Value)>,
}

impl Journal {
    fn entry(&mut self, reader: &Reader, source: &str, v: &Value, line: usize) -> Result<()> {
        let kind = text(v, "type");
        if source == "omp" && omp::repeated_compaction(v, &mut self.compact_usage) {
            return Ok(());
        }
        let msg = if source == "codex" {
            &v["payload"]
        } else {
            &v["message"]
        };
        let current = match (source, kind) {
            ("omp", "model_change") if matches!(text(v, "role"), "" | "default") => {
                v["model"].as_str().unwrap_or(text(v, "modelId"))
            }
            ("omp", "session_init") => text(v, "resolvedModel"),
            _ => text(msg, "model"),
        };
        if current == "<synthetic>" {
            return Ok(());
        }
        if !current.is_empty() && current != self.model {
            current.clone_into(&mut self.model);
        }
        let item = match (source, kind) {
            ("omp", "message") if msg["role"] == "assistant" => msg,
            ("omp", "model_usage" | "compaction") if v["usage"].is_object() => v,
            ("claude", "assistant") => msg,
            ("codex", "response_item") if !self.token_events && msg["role"] == "assistant" => msg,
            ("codex", "event_msg") if msg["type"] == "token_count" => {
                let Some(usage) = native::codex_usage(&msg["info"], &mut self.totals) else {
                    return Ok(());
                };
                if !self.token_events {
                    // Rollouts either carry per-response usage or token-count events, not both charges.
                    reader
                        .db
                        .prepare_cached("DELETE FROM calls WHERE journal=?")?
                        .execute([self.id])?;
                    self.token_events = true;
                }
                let time = timestamp(reader.db, &v["timestamp"])?;
                let bill = if let Some(total) = self.totals {
                    key(&[
                        b"codex",
                        &time.unwrap_or_default().to_le_bytes(),
                        &total[0].to_le_bytes(),
                        &total[1].to_le_bytes(),
                        &total[2].to_le_bytes(),
                        &total[3].to_le_bytes(),
                    ])
                } else {
                    self.line_key(source, line)
                };
                let model = qualified_model(source, "", &self.model);
                return reader.charge(
                    self.id,
                    bill,
                    time,
                    estimate_call(reader.prices, &model, &usage),
                    true,
                );
            }
            _ => return Ok(()),
        };
        let usage = &item["usage"];
        let model = usage["model"]
            .as_str()
            .or_else(|| item["model"].as_str())
            .unwrap_or(&self.model);
        let model = qualified_model(source, text(item, "provider"), model);
        let usd = estimate_call(reader.prices, &model, usage);
        let time = match timestamp(reader.db, &item["timestamp"])? {
            Some(time) => Some(time),
            None => timestamp(reader.db, &v["timestamp"])?,
        };
        let response = [
            text(item, "responseId"),
            if source != "omp" {
                text(item, "id")
            } else {
                ""
            },
            text(item, "requestId"),
            text(v, "requestId"),
            text(v, "uuid"),
        ]
        .into_iter()
        .find(|id| !id.is_empty());
        let bill = if let Some(response) = response {
            key(&[b"response", response.as_bytes()])
        } else if source == "omp" && !text(v, "id").is_empty() {
            let id = text(v, "id").as_bytes();
            // OMP forks copy original entry IDs and timestamps into a new session.
            key(&[b"omp", id, &time.unwrap_or_default().to_le_bytes()])
        } else {
            self.line_key(source, line)
        };
        reader.charge(self.id, bill, time, usd, response.is_none())
    }

    fn line_key(&self, source: &str, line: usize) -> Key {
        key(&[
            source.as_bytes(),
            self.external.as_bytes(),
            &line.to_le_bytes(),
        ])
    }
}
