use crate::{Connection, Result, Value, catalog::route, json, runtime};
use std::collections::{BTreeMap, HashMap};

// The bridge keeps one connection open. Only fold newly appended replies, even
// when the directory is visible and every poll asks for every agent.
#[derive(Default)]
pub struct Usage {
    agents: HashMap<String, Ledger>,
    pricing: Value,
    version: i64,
}

#[derive(Default)]
struct Ledger {
    model: String,
    last: i64,
    groups: BTreeMap<Option<String>, Totals>,
}

struct Totals {
    last: i64,
    tokens: Option<u64>,
    counts: [Option<u64>; 4],
    priced: [f64; 4],
    unpriced: u64,
}

const EMPTY: Totals = Totals {
    last: 0,
    tokens: Some(0),
    counts: [Some(0); 4],
    priced: [0.; 4],
    unpriced: 0,
};

fn provider_model(model: &str) -> Option<(&str, &str)> {
    let (provider, id) = route(model).split_once('/')?;
    Some((
        match provider {
            "agy2" => "antigravity-cli",
            _ => provider,
        },
        id,
    ))
}

fn capacity(pricing: &Value, model: &str) -> Option<u64> {
    let (provider, id) = provider_model(model)?;
    pricing[provider][id]["capacity"]
        .as_u64()
        .or_else(|| match (provider, id) {
            ("openai", "gpt-6.3-astra" | "gpt-6.2-sol") => Some(272_000),
            _ => runtime::capacity(model),
        })
}

fn estimate(
    pricing: &Value,
    model: &str,
    counts: [Option<u64>; 4],
    one_hour: u64,
) -> Option<[f64; 4]> {
    let [Some(input), Some(cached), Some(output), Some(written)] = counts else {
        return None;
    };
    let uncached = input.checked_sub(cached)?.checked_sub(written)?;
    let (provider, id) = provider_model(model)?;
    let api = if provider == "openai-codex" {
        "openai"
    } else {
        provider
    };
    let cost = &pricing[api][id]["cost"];
    let [fresh, read, generated, write] = crate::catalog::api_rates(model, cost, input)?;
    Some(
        [
            fresh * uncached as f64,
            read * cached as f64,
            generated * output as f64,
            write * written.checked_sub(one_hour)? as f64 + 2. * fresh * one_hour as f64,
        ]
        .map(|amount| amount / 1e6),
    )
}

impl Totals {
    fn add(&mut self, seq: i64, model: &str, u: &Value, pricing: &Value) {
        let mut input = u["input"].as_u64();
        let cached = u.get("cached").unwrap_or(&u["cacheRead"]).as_u64();
        let written = u.get("cache_write").unwrap_or(&u["cacheWrite"]).as_u64();
        // OMP imports use raw pi usage; Plywake input already includes both cache buckets.
        if u.get("cacheRead").is_some() {
            input = input.and_then(|n| Some(n + cached? + written?));
        }
        let counts = [input, cached, u["output"].as_u64(), written];
        self.last = seq;
        self.tokens = input;
        for (total, count) in self.counts.iter_mut().zip(counts) {
            *total = total.zip(count).map(|(a, b)| a + b);
        }
        let one_hour = u["cttl"]["ephemeral1h"].as_u64().unwrap_or_default();
        if let Some(usd) = estimate(pricing, model, counts, one_hour) {
            for (total, amount) in self.priced.iter_mut().zip(usd) {
                *total += amount;
            }
        } else {
            self.unpriced += 1;
        }
    }

    fn row(&self, agent: &str, cron: Option<&str>, capacity: Option<u64>) -> Value {
        let [input, cached, output, written] = self.counts;
        let [fresh, read, generated, write] = self.priced;
        let priced = fresh + read + generated + write;
        json!({"agent":agent,"cron":cron,"last":self.last,"tokens":self.tokens,"capacity":capacity,
            "input":input,"cached":cached,"output":output,"written":written,
            "uncached_usd":fresh+write,"cached_usd":read,"output_usd":generated,"written_usd":write,
            "usd":(self.unpriced == 0).then_some(priced),"priced_usd":priced,"unpriced_calls":self.unpriced})
    }
}

impl Usage {
    pub(super) fn rows(
        &mut self,
        db: &Connection,
        sessions: &[Value],
        refresh: bool,
    ) -> Result<Option<Value>> {
        if !refresh
            && sessions.iter().all(|s| {
                self.agents
                    .get(s["id"].as_str().unwrap())
                    .is_some_and(|a| a.model == s["model"].as_str().unwrap())
            })
        {
            return Ok(None);
        }
        let mut catalog =
            db.prepare_cached("SELECT rowid,value FROM settings WHERE key='pricing' AND rowid<>?")?;
        if let Some(row) = catalog.query([self.version])?.next()? {
            self.pricing = serde_json::from_slice(row.get_ref(1)?.as_bytes()?)?;
            self.version = row.get(0)?;
            self.agents.clear();
        }
        let mut stmt = db.prepare_cached(
            "SELECT e.seq,coalesce(json_extract(e.data,'$.usage.model'),
                json_extract(e.data,'$.provider')||'/'||json_extract(e.data,'$.model'),
                json_extract(e.data,'$.native.provider')||'/'||json_extract(e.data,'$.native.model'),
                json_extract(e.data,'$.model')),
                CASE WHEN json_type(e.data,'$.native.usage.cttl')='object' AND json_type(e.data,'$.usage')='object'
                  THEN json_set(json_extract(e.data,'$.usage'),'$.cttl',json_extract(e.data,'$.native.usage.cttl'))
                  ELSE coalesce(json_extract(e.data,'$.usage'),json_extract(e.data,'$.native.usage')) END,
                (SELECT CASE WHEN json_extract(u.data,'$.sender') LIKE 'schedule:%'
                    THEN substr(json_extract(u.data,'$.sender'),10) END
                 FROM events d JOIN events u ON u.seq=json_extract(d.data,'$.seq')
                 WHERE d.agent=e.agent AND d.kind='delivery' AND d.seq<e.seq ORDER BY d.seq DESC LIMIT 1)
             FROM events e WHERE e.agent=? AND e.kind='assistant' AND e.seq>? ORDER BY e.seq",
        )?;
        let mut result = Vec::with_capacity(sessions.len());
        for session in sessions {
            let id = session["id"].as_str().unwrap();
            let model = session["model"].as_str().unwrap();
            let ledger = match self.agents.get_mut(id) {
                Some(ledger) => ledger,
                None => self.agents.entry(id.to_owned()).or_default(),
            };
            if ledger.model != model {
                model.clone_into(&mut ledger.model);
            }
            let mut rows = stmt.query((id, ledger.last))?;
            while let Some(row) = rows.next()? {
                let seq = row.get(0)?;
                let route = row.get_ref(1)?.as_str_or_null()?.unwrap_or_default();
                let usage = row
                    .get_ref(2)?
                    .as_bytes_or_null()?
                    .map(serde_json::from_slice)
                    .transpose()?
                    .unwrap_or(Value::Null);
                ledger.groups.entry(row.get(3)?).or_insert(EMPTY).add(
                    seq,
                    route,
                    &usage,
                    &self.pricing,
                );
                ledger.last = seq;
            }
            let capacity = capacity(&self.pricing, model);
            if ledger.groups.is_empty() {
                result.push(EMPTY.row(id, None, capacity));
            }
            for (cron, totals) in &ledger.groups {
                result.push(totals.row(id, cron.as_deref(), capacity));
            }
        }
        Ok(Some(Value::Array(result)))
    }
}
