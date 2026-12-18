use super::{Connection, Result, Spend, Value, route, usage};
use crate::{OptionalExtension, json};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

// A live request emits one meter reading, even on failure. Its assistant event
// repeats the reading and may also be copied into a fork. Imports instead carry
// per-request usage on keyed events. Never assign undated history totals to a window.
// Match request_usage in schema.sql so SQLite can read the meter fields directly
// from the time range. Sequence, not time, decides which streamed copy wins.
const REQUESTS: &str = "SELECT kind,
        CASE WHEN kind='usage' THEN data ELSE json_extract(data,'$.usage') END,
        CASE WHEN kind!='usage' THEN json_extract(data,'$.model') END,
        CASE WHEN kind!='usage' THEN json_extract(data,'$.provider') END,
        CASE WHEN ?5='claude' THEN CASE WHEN kind!='usage' THEN
            coalesce(json_extract(data,'$.id'),json_extract(data,'$.requestId')) END END
    FROM events INDEXED BY request_usage
    WHERE agent=?1 AND time BETWEEN ?2 AND ?3
    AND (kind='usage' OR (key IS NOT NULL AND kind IN ('assistant','compaction','import_usage')
        AND (kind!='import_usage' OR key!='i:'||agent||':agy:usage') AND json_valid(data)))
    AND NOT (kind='assistant' AND ?4)
    ORDER BY seq DESC";

#[derive(Default, Serialize)]
struct Total {
    calls: usize,
    unpriced: usize,
    incomplete_tokens: usize,
    cached: u64,
    uncached: u64,
    output: u64,
    priced_usd: f64,
    cached_usd: f64,
    uncached_usd: f64,
    output_usd: f64,
    unsplit_usd: f64,
}

impl Total {
    fn add(&mut self, spend: Spend) {
        self.calls += 1;
        if let (Some(input), Some(cached), Some(output)) = (spend.input, spend.cached, spend.output)
        {
            self.cached = self.cached.saturating_add(cached);
            self.uncached = self.uncached.saturating_add(input.saturating_sub(cached));
            self.output = self.output.saturating_add(output);
        } else {
            self.incomplete_tokens += 1;
        }
        if let Some(usd) = spend.usd {
            self.priced_usd += usd;
            if let (Some(c), Some(u), Some(o)) =
                (spend.cached_usd, spend.uncached_usd, spend.output_usd)
            {
                self.cached_usd += c;
                self.uncached_usd += u;
                self.output_usd += o;
            } else {
                self.unsplit_usd += usd;
            }
        } else {
            self.unpriced += 1;
        }
    }
}

#[derive(Serialize)]
struct Agent {
    id: String,
    title: String,
    #[serde(flatten)]
    usage: Total,
}

#[derive(Serialize)]
struct Session {
    root: Agent,
    total: Total,
    subagents: Total,
    subagent_count: usize,
    top_subagents: Vec<Agent>,
}

fn agent(id: &str, title: &str) -> Agent {
    Agent {
        id: id.to_owned(),
        title: title.chars().take(120).collect(),
        usage: Total::default(),
    }
}

// An inactive ancestor may be outside the window. Follow parent, not creator:
// an independently spawned root must keep its own spend.
fn root(db: &Connection, mut current: Agent) -> Result<Agent> {
    let mut parent = db.prepare_cached(
        "SELECT p.id,p.title FROM agents a JOIN agents p ON a.parent=p.id WHERE a.id=?",
    )?;
    let mut seen = HashSet::new();
    while let Some(next) = parent
        .query_row([&current.id], |r| {
            Ok(agent(r.get_ref(0)?.as_str()?, r.get_ref(1)?.as_str()?))
        })
        .optional()?
    {
        if !seen.insert(current.id) {
            return Err("cycle in session parents".into());
        }
        current = next;
    }
    Ok(current)
}

pub(crate) fn report(db: &Connection, args: &[String], now: i64) -> Result<Value> {
    let window = args.first().map_or("24h", String::as_str);
    let provider = args.get(1).map_or("codex", String::as_str);
    let hours = match window {
        "5h" => 5,
        "24h" => 24,
        "7d" => 168,
        _ => 0,
    };
    if hours == 0 || !matches!(provider, "codex" | "all") || args.len() > 2 {
        return Err("usage: ply agent analytics --top [5h|24h|7d] [codex|all]".into());
    }
    let since = now - hours * 3_600_000;
    let db = db.unchecked_transaction()?;
    let pricing = db
        .query_row("SELECT value FROM settings WHERE key='pricing'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or(Value::Null);
    let mut sessions = BTreeMap::new();
    let mut models = BTreeMap::<String, Total>::new();
    let mut total = Total::default();
    let mut subagents = Total::default();
    let mut active = db.prepare(
        "SELECT id,title,coalesce(source,''),source IS 'codex' AND EXISTS(
        SELECT 1 FROM events WHERE agent=agents.id AND kind='import_usage')
        FROM agents INDEXED BY by_activity WHERE updated>=?",
    )?;
    let mut agents = active.query([since])?;
    let mut requests = db.prepare(REQUESTS)?;
    while let Some(row) = agents.next()? {
        let id = row.get_ref(0)?.as_str()?;
        let title = row.get_ref(1)?.as_str()?;
        let source = row.get_ref(2)?.as_str()?;
        let mut rows = requests.query((id, since, now, row.get::<_, bool>(3)?, source))?;
        let mut seen = HashSet::new();
        let root = root(&db, agent(id, title))?;
        let session = sessions.entry(root.id.clone()).or_insert_with(|| Session {
            root,
            total: Total::default(),
            subagents: Total::default(),
            subagent_count: 0,
            top_subagents: Vec::new(),
        });
        let mut own = agent(id, title);
        while let Some(row) = rows.next()? {
            let live = row.get_ref(0)?.as_str()? == "usage";
            let Some(raw) = row.get_ref(1)?.as_bytes_or_null()? else {
                continue;
            };
            let u: Value = serde_json::from_slice(raw)?;
            if !u.is_object() {
                continue;
            }
            let name = u["model"]
                .as_str()
                .or(row.get_ref(2)?.as_str_or_null()?)
                .unwrap_or_default();
            if name == "<synthetic>" {
                continue;
            }
            let model = usage::qualified_model(
                if live { "" } else { source },
                row.get_ref(3)?.as_str_or_null()?.unwrap_or_default(),
                name,
            );
            let model = route(&model);
            if provider == "codex" && !model.starts_with("openai-codex/") {
                continue;
            }
            if let Some(message) = row.get_ref(4)?.as_str_or_null()?.filter(|s| !s.is_empty())
                && !seen.insert(message.to_owned())
            {
                continue;
            }
            let spend = Spend::new(&pricing, model, &u);
            total.add(spend);
            models.entry(model.to_owned()).or_default().add(spend);
            session.total.add(spend);
            if session.root.id == id {
                session.root.usage.add(spend);
            } else {
                session.subagents.add(spend);
                subagents.add(spend);
                own.usage.add(spend);
            }
        }
        if own.usage.calls > 0 {
            session.subagent_count += 1;
            session.top_subagents.push(own);
        }
    }
    let mut sessions: Vec<_> = sessions
        .into_values()
        .filter(|s| s.total.calls > 0)
        .collect();
    let count = sessions.len();
    sessions.sort_by(|a, b| b.total.priced_usd.total_cmp(&a.total.priced_usd));
    sessions.truncate(50);
    for session in &mut sessions {
        session.top_subagents.sort_by(|a, b| {
            b.usage
                .priced_usd
                .total_cmp(&a.usage.priced_usd)
                .then_with(|| a.id.cmp(&b.id))
        });
        session.top_subagents.truncate(20);
    }
    Ok(
        json!({"since":since,"until":now,"provider":provider,"window":window,"session_count":count,
        "total":total,"subagents":subagents,"models":models,"sessions":sessions}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 10 * 86_400_000;

    fn fixture() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../../schema.sql"))?;
        for (id, parent, source) in [
            ("root", None, None),
            ("child", Some("root"), None),
            ("grandchild", Some("child"), Some("codex")),
            ("separate", None, Some("claude")),
        ] {
            db.execute("INSERT INTO agents(id,title,parent,creator,source,updated,created,model,effort,cwd)
                VALUES(?1,?1,?2,'root',?3,?4,0,'opus','','')",(id,parent,source,NOW))?;
        }
        Ok(db)
    }

    #[test]
    fn charges_requests_once_to_their_root_using_request_time_and_route() -> Result<()> {
        let db = fixture()?;
        let event = |agent: &str, kind: &str, key: Option<&str>, age: i64, data: Value| {
            db.execute(
                "INSERT INTO events(agent,kind,key,time,body,data) VALUES(?,?,?,?,'',?)",
                (agent, kind, key, NOW - age, data.to_string()),
            )
        };
        let call = json!({"model":"astra","input":1000,"cached":800,"output":100,"cache_write":0});
        event(
            "root",
            "usage",
            None,
            86_400_001,
            json!({"model":"astra","usd":20}),
        )?;
        event("child", "usage", None, 86_400_000, call.clone())?;
        event(
            "child",
            "assistant",
            None,
            86_400_000,
            json!({"usage":call}),
        )?;
        event("child", "usage", None, 0, json!({"model":"opus","usd":80}))?;
        event(
            "child",
            "usage",
            None,
            0,
            json!({"model":"astra","failed":true}),
        )?;
        event(
            "grandchild",
            "assistant",
            Some("copy"),
            0,
            json!({"model":"gpt-6.3-astra","usage":{"usd":7}}),
        )?;
        event(
            "grandchild",
            "import_usage",
            Some("meter"),
            0,
            json!({"model":"gpt-6.3-astra","usage":{"usd":7}}),
        )?;
        event("separate", "usage", None, 0, json!({"model":"sol","usd":6}))?;
        for (key, usd) in [("partial", 2), ("final", 5)] {
            event(
                "separate",
                "assistant",
                Some(key),
                0,
                json!({"model":"claude-x","id":"streamed","usage":{"usd":usd}}),
            )?;
        }
        db.execute("UPDATE agents SET updated=0 WHERE id='root'", [])?;
        let report24 = report(&db, &[], NOW)?;
        assert_eq!(report24["session_count"], 2);
        assert_eq!(report24["total"]["calls"], 4);
        let first = &report24["sessions"][0];
        assert_eq!(first["root"]["id"], "root");
        assert_eq!(first["root"]["calls"], 0);
        assert_eq!(first["subagent_count"], 2);
        assert_eq!(first["top_subagents"][0]["id"], "grandchild");
        assert_eq!(first["total"], report24["subagents"]);
        assert_eq!(first["total"]["unpriced"], 1);
        assert_eq!(first["total"]["uncached"], 200);
        assert_eq!(first["total"]["cached_usd"], 0.00032);
        assert!((first["total"]["priced_usd"].as_f64().unwrap() - 7.00592).abs() < 1e-10);
        let all = report(&db, &["5h".into(), "all".into()], NOW)?;
        assert_eq!(all["total"]["priced_usd"], 98.0);
        assert_eq!(all["sessions"][1]["root"]["priced_usd"], 11.0);
        assert!(report(&db, &["forever".into()], NOW).is_err());
        Ok(())
    }

    #[test]
    fn window_lookup_skips_old_requests_and_unrelated_transcript_rows() -> Result<()> {
        let db = fixture()?;
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000)
             INSERT INTO events(agent,kind,time,body,data)
             SELECT 'root','usage',0,'','{}' FROM n
             UNION ALL SELECT 'root','tool',100,'','{}' FROM n;",
        )?;
        db.execute(
            "INSERT INTO events(agent,kind,time,body,data,key) VALUES
             ('root','import_usage',100,'',?1,'i:root:agy:usage'),
             ('root','compaction',100,'',?1,'compact')",
            [json!({"usage":{"usd":2}}).to_string()],
        )?;
        let mut stmt = db.prepare(REQUESTS)?;
        let kinds = stmt
            .query_map(("root", 100, 100, false, ""), |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(kinds, ["compaction"]);
        // Bound work rather than wall time: a transcript or all-time meter scan
        // would have to visit at least 1,000 rows for this single reading.
        assert!(stmt.get_status(rusqlite::StatementStatus::VmStep) < 1000);
        Ok(())
    }

    #[test]
    fn clipping_leaderboards_does_not_clip_totals() -> Result<()> {
        let db = fixture()?;
        for i in 0..80 {
            let id = format!("a{i}");
            db.execute(
                "INSERT INTO agents(id,title,parent,updated,created,model,effort,cwd)
                        VALUES(?1,?1,?2,?3,0,'','','')",
                (&id, (i < 25).then_some("root"), NOW),
            )?;
            db.execute(
                "INSERT INTO events(agent,kind,time,body,data) VALUES(?,'usage',?,'',?)",
                (&id, NOW, json!({"model":"astra","usd":1}).to_string()),
            )?;
        }
        let data = report(&db, &["7d".into()], NOW)?;
        assert_eq!(data["total"]["priced_usd"], 80.0);
        assert_eq!(data["session_count"], 56);
        assert_eq!(data["sessions"].as_array().unwrap().len(), 50);
        let top = &data["sessions"][0];
        assert_eq!(top["subagent_count"], 25);
        assert_eq!(top["total"]["priced_usd"], 25.0);
        assert_eq!(top["top_subagents"].as_array().unwrap().len(), 20);
        Ok(())
    }
}
