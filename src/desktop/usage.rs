use crate::{Connection, OptionalExtension, Result, Value, catalog::route, json, runtime};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

// Folding a long chat takes seconds, so connections share finished ledgers by
// database and agent, tagged with the pricing they used.
type Folded = HashMap<(String, String), (i64, Ledger)>;
static FOLDED: LazyLock<Mutex<Folded>> = LazyLock::new(Default::default);
static FOLDING: AtomicBool = AtomicBool::new(false);

// Price unseen chats off the request path. A later poll picks up the result.
fn fold(path: &str, cold: Vec<Value>) {
    if FOLDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let path = path.to_owned();
    std::thread::spawn(move || {
        match Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
            Ok(db) => {
                for chat in cold {
                    if let Err(e) = Usage::default().rows(&db, &[chat], true, None) {
                        eprintln!("folding usage: {e}");
                    }
                }
            }
            Err(e) => eprintln!("folding usage: {e}"),
        }
        FOLDING.store(false, Ordering::Release);
    });
}

// A bridge polls repeatedly; fold the imported prefix once and only append new live replies.
#[derive(Default)]
pub struct Usage {
    agents: HashMap<String, Ledger>,
    descendants: Vec<Descendant>,
    pricing: Value,
    version: i64,
    waiting: bool,
}

struct Descendant {
    root: String,
    id: String,
    model: String,
    last: i64,
}

#[derive(Clone, Default)]
struct Ledger {
    model: String,
    last: i64,
    metered: bool,
    groups: BTreeMap<Option<String>, Totals>,
    imported: Option<Imported>,
}

#[derive(Clone)]
struct Imported {
    source: String,
    external: String,
    version: Version,
}

#[derive(Clone, Default, PartialEq)]
struct Version {
    reply: i64,
    usage: i64,
    aggregate_at: Option<i64>,
    before: Option<i64>,
    paseo: Option<f64>,
}

impl Version {
    fn through(&self) -> i64 {
        self.reply.max(self.usage)
    }
}

#[derive(Clone)]
struct Totals {
    last: i64,
    tokens: Option<u64>,
    counts: [Option<u64>; 4],
    parts: Option<[f64; 4]>,
    priced: f64,
    unpriced: u64,
    missing_history: bool,
}

const EMPTY: Totals = Totals {
    last: 0,
    tokens: Some(0),
    counts: [Some(0); 4],
    parts: Some([0.; 4]),
    priced: 0.,
    unpriced: 0,
    missing_history: false,
};

fn provider_model(model: &str) -> Option<(&str, &str)> {
    let (provider, id) = route(model).split_once('/')?;
    Some((
        match provider {
            p if crate::registry::agy_profile(p) => "antigravity-cli",
            _ => provider,
        },
        id,
    ))
}

pub(crate) fn qualified_model<'a>(source: &str, provider: &str, model: &'a str) -> Cow<'a, str> {
    let provider = match (provider, source) {
        ("", _) if route(model).contains('/') => "",
        ("", "claude") => "anthropic",
        ("", "codex") => "openai-codex",
        ("", _) if model.starts_with("claude-") => "anthropic",
        ("", _) if model.starts_with("gpt-") => "openai",
        _ => provider,
    };
    if provider.is_empty()
        || route(model) != model
        || model.split_once('/').is_some_and(|(p, _)| p == provider)
    {
        Cow::Borrowed(model)
    } else {
        Cow::Owned(format!("{provider}/{model}"))
    }
}

pub(super) fn capacity(pricing: &Value, model: &str) -> Option<u64> {
    let (provider, id) = provider_model(model)?;
    pricing[provider][id]["capacity"]
        .as_u64()
        .or_else(|| runtime::capacity(model))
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
    if input == 0 && output == 0 {
        return Some([0.; 4]);
    }
    let (provider, id) = provider_model(model)?;
    let api = if provider == "openai-codex" {
        "openai"
    } else {
        provider
    };
    let cost = &pricing[api][id]["cost"];
    let [fresh, read, generated, write] =
        crate::catalog::api_rates(model, cost, input).or_else(|| {
            if api == provider {
                return None;
            }
            crate::catalog::api_rates(model, &pricing[provider][id]["cost"], input)
        })?;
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

pub(super) fn counts(u: &Value) -> [Option<u64>; 4] {
    if u["tokensMissing"] == true {
        return [None; 4];
    }
    if let Some(input) = u["input_tokens"].as_u64() {
        if u.get("cached_input_tokens").is_some() || u.get("cache_write_input_tokens").is_some() {
            return [
                Some(input),
                Some(u["cached_input_tokens"].as_u64().unwrap_or_default()),
                u["output_tokens"].as_u64(),
                Some(u["cache_write_input_tokens"].as_u64().unwrap_or_default()),
            ];
        }
        let cached = u["cache_read_input_tokens"].as_u64().unwrap_or_default();
        let creation = &u["cache_creation"];
        let written = u["cache_creation_input_tokens"].as_u64().or_else(|| {
            creation["ephemeral_5m_input_tokens"]
                .as_u64()
                .unwrap_or_default()
                .checked_add(
                    creation["ephemeral_1h_input_tokens"]
                        .as_u64()
                        .unwrap_or_default(),
                )
        });
        return [
            input
                .checked_add(cached)
                .and_then(|n| n.checked_add(written?)),
            Some(cached),
            u["output_tokens"].as_u64(),
            written,
        ];
    }
    let mut input = u["input"].as_u64();
    let mut output = u["output"].as_u64();
    let mut cached = u.get("cached").unwrap_or(&u["cacheRead"]).as_u64();
    let written = u.get("cache_write").unwrap_or(&u["cacheWrite"]).as_u64();
    // OMP and Claude report fresh input; normalized Ply and Codex input includes both caches.
    if u.get("cacheRead").is_some() || u.get("cacheWrite").is_some() {
        let extra = &u["orchestration"];
        cached =
            cached.and_then(|n| n.checked_add(extra["cacheRead"].as_u64().unwrap_or_default()));
        input = input.and_then(|n| {
            n.checked_add(cached?)?
                .checked_add(written?)?
                .checked_add(extra["input"].as_u64().unwrap_or_default())
        });
        output = output.and_then(|n| n.checked_add(extra["output"].as_u64().unwrap_or_default()));
    }
    [input, cached, output, written]
}

fn recorded(u: &Value) -> Option<(f64, Option<[f64; 4]>)> {
    let cost = &u["cost"];
    if !cost.is_object() {
        return u["usd"].as_f64().filter(|n| *n > 0.).map(|n| (n, None));
    }
    let parts = ["input", "cacheRead", "output", "cacheWrite"]
        .map(|k| cost[k].as_f64().filter(|n| *n >= 0.));
    let parts = match parts {
        [Some(i), Some(r), Some(o), Some(w)] => Some([i, r, o, w]),
        _ => None,
    };
    let sum = parts.map(|p| p.iter().sum::<f64>());
    let total = [u["usd"].as_f64(), cost["total"].as_f64(), sum]
        .into_iter()
        .flatten()
        .find(|n| *n > 0.)?;
    Some((
        total,
        parts.filter(|_| sum.is_some_and(|s| (s - total).abs() <= 1e-9 * total)),
    ))
}

pub(super) fn charge(
    pricing: &Value,
    model: &str,
    u: &Value,
    counts: [Option<u64>; 4],
) -> Option<(f64, Option<[f64; 4]>)> {
    recorded(u)
        .or_else(|| {
            let one_hour = u["cttl"]["ephemeral1h"]
                .as_u64()
                .or_else(|| u["cache_creation"]["ephemeral_1h_input_tokens"].as_u64())
                .unwrap_or_default();
            let parts = estimate(pricing, model, counts, one_hour)?;
            Some((parts.iter().sum(), Some(parts)))
        })
        .or_else(|| {
            u["request_usd"]
                .as_f64()
                .or_else(|| u["gateway_estimate_usd"].as_f64())
                .filter(|n| *n > 0.)
                .map(|n| (n, None))
        })
}

pub(crate) fn estimate_call(pricing: &Value, model: &str, usage: &Value) -> Option<f64> {
    charge(pricing, model, usage, counts(usage)).map(|(usd, _)| usd)
}

impl Totals {
    fn add(&mut self, seq: i64, model: &str, u: &Value, pricing: &Value) {
        let counts = counts(u);
        let billed = charge(pricing, model, u, counts);
        if u["failed"] == true && counts == [None; 4] && billed.is_none() {
            return;
        }
        if seq > self.last && !u["handoff"].is_i64() {
            self.last = seq;
            self.tokens = if u["agy_turn_ms"].is_number() {
                runtime::context_input(u)
            } else {
                u["contextTokens"].as_u64().or(counts[0])
            };
        }
        for (total, count) in self.counts.iter_mut().zip(counts) {
            *total = total.and_then(|n| n.checked_add(count?));
        }
        if let Some((price, parts)) = billed {
            self.priced += price;
            self.parts = self.parts.zip(parts).map(|(mut totals, parts)| {
                for (total, amount) in totals.iter_mut().zip(parts) {
                    *total += amount;
                }
                totals
            });
        } else {
            self.unpriced += 1;
        }
    }

    fn row(&self, agent: &str, cron: Option<&str>, capacity: Option<u64>) -> Value {
        let [input, cached, output, written] = self.counts;
        let complete = self.unpriced == 0 && !self.missing_history;
        json!({"agent":agent,"cron":cron,"last":self.last,"tokens":self.tokens,"capacity":capacity,
            "input":input,"cached":cached,"output":output,"written":written,
            "uncached_usd":self.parts.map(|p|p[0]+p[3]),"cached_usd":self.parts.map(|p|p[1]),
            "output_usd":self.parts.map(|p|p[2]),"written_usd":self.parts.map(|p|p[3]),
            "usd":complete.then_some(self.priced),"priced_usd":self.priced,
            "unpriced_calls":self.unpriced,"missing_history":self.missing_history})
    }
}

impl Imported {
    fn totals(&self, db: &Connection, id: &str, pricing: &Value) -> Result<Totals> {
        let mut totals = EMPTY;
        let v = &self.version;
        if self.source == "agy" {
            let usage = if v.aggregate_at.is_some() {
                let raw: String = db.prepare_cached(
                    "SELECT json_extract(data,'$.usage') FROM events WHERE key='i:'||?1||':agy:usage'
                     AND agent=?1 AND kind='import_usage'",
                )?.query_row([id], |r| r.get(0))?;
                Some(serde_json::from_str(&raw)?)
            } else {
                let (profile, native): (Option<String>, bool) = if v.before.is_some() {
                    db.prepare_cached(
                        "SELECT json_extract(data,'$.profile'),body<>'' FROM events INDEXED BY native_sessions WHERE agent=?1
                         AND kind='session' AND key IS NULL AND body IN (?2,'')
                         AND json_extract(data,'$.imported')=1 ORDER BY seq LIMIT 1",
                    )?
                    .query_row((id, &self.external), |r| Ok((r.get(0)?, r.get(1)?)))?
                } else {
                    (None, false)
                };
                super::agy_usage::imported(
                    &self.external,
                    v.before.unwrap_or(i64::MAX),
                    profile.as_deref(),
                    native,
                )?
            };
            if let Some(usage) = usage {
                let models = usage["by_model"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(&usage));
                for u in models {
                    totals.add(0, u["model"].as_str().unwrap_or_default(), u, pricing);
                }
                totals.missing_history = totals.unpriced > 0;
                totals.unpriced = 0;
            } else if v.reply > 0 {
                totals.missing_history = true;
                totals.counts = [None; 4];
            }
            // A whole-conversation token sum is not the last prompt's context size.
            totals.last = v.through();
            totals.tokens = None;
        } else {
            self.replies(db, id, pricing, &mut totals)?;
        }
        if let Some(usd) = v.paseo.filter(|n| *n > totals.priced)
            && (totals.missing_history || totals.unpriced > 0 || totals.priced == 0.)
        {
            totals.priced = usd;
            totals.parts = None;
            totals.unpriced = 0;
            totals.missing_history = false;
        }
        Ok(totals)
    }

    fn replies(
        &self,
        db: &Connection,
        id: &str,
        pricing: &Value,
        totals: &mut Totals,
    ) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT seq,coalesce(json_extract(data,'$.usage.model'),json_extract(data,'$.model')),
                json_extract(data,'$.provider'),
                json_extract(data,'$.usage'),coalesce(json_extract(data,'$.id'),json_extract(data,'$.requestId')),
                coalesce(json_extract(data,'$.auxiliary'),0)
             FROM (SELECT seq,data FROM events WHERE agent=?1 AND kind='assistant' AND key IS NOT NULL AND ?2
                   UNION ALL SELECT seq,data FROM events WHERE agent=?1 AND kind='import_usage'
                   UNION ALL SELECT seq,json_set(data,'$.auxiliary',1) FROM events
                     WHERE agent=?1 AND kind IN ('compaction','reset_boundary','context')
                     AND kind='compaction' AND key IS NOT NULL AND json_type(data,'$.usage')='object')
             ORDER BY seq DESC",
        )?;
        let codex = self.source == "codex";
        let mut rows = stmt.query((id, !codex || self.version.usage == 0))?;
        let mut seen = HashSet::new();
        while let Some(row) = rows.next()? {
            let model = row.get_ref(1)?.as_str_or_null()?.unwrap_or_default();
            if model == "<synthetic>" {
                continue;
            }
            // Claude streams several journal entries for the same message; the last has final usage.
            if self.source == "claude"
                && let Some(message) = row.get_ref(4)?.as_str_or_null()?.filter(|s| !s.is_empty())
                && !seen.insert(message.to_owned())
            {
                continue;
            }
            let usage = row
                .get_ref(3)?
                .as_bytes_or_null()?
                .map(serde_json::from_slice)
                .transpose()?
                .unwrap_or(Value::Null);
            if codex && usage.is_null() {
                continue;
            }
            let provider = row.get_ref(2)?.as_str_or_null()?.unwrap_or_default();
            let model = qualified_model(&self.source, provider, model);
            let seq = if row.get::<_, bool>(5)? {
                0
            } else {
                row.get(0)?
            };
            totals.add(seq, &model, &usage, pricing);
        }
        if codex && self.version.reply > 0 && totals.last == 0 {
            totals.missing_history = true;
            totals.counts = [None; 4];
            totals.tokens = None;
            totals.last = self.version.reply;
        }
        Ok(())
    }
}

impl Usage {
    pub(super) fn rows(
        &mut self,
        db: &Connection,
        sessions: &[Value],
        refresh: bool,
        opened: Option<&str>,
    ) -> Result<Option<Value>> {
        let mut changed = refresh || self.waiting;
        if let Some(ids) = opened {
            let mut query = db.prepare_cached(
                "WITH RECURSIVE tree(root,id) AS (
                   SELECT a.parent,a.id FROM json_each(?1) j CROSS JOIN agents a ON a.parent=j.key
                   UNION SELECT t.root,a.id FROM tree t CROSS JOIN agents a ON a.parent=t.id)
                 SELECT t.root,t.id,a.model,max(
                    coalesce((SELECT max(seq) FROM events WHERE agent=t.id AND kind='assistant'),0),
                    CASE WHEN a.state='idle' THEN coalesce((SELECT max(seq) FROM events WHERE agent=t.id),0) ELSE 0 END,
                    CASE WHEN a.source IS NULL THEN 0 ELSE coalesce((SELECT max(seq) FROM events WHERE agent=t.id AND kind='import_usage'),0) END)
                 FROM tree t CROSS JOIN agents a ON a.id=t.id WHERE t.root<>t.id ORDER BY t.root,t.id")?;
            let mut rows = query.query([ids])?;
            let mut n = 0;
            while let Some(row) = rows.next()? {
                let root = row.get_ref(0)?.as_str()?;
                let id = row.get_ref(1)?.as_str()?;
                let model = row.get_ref(2)?.as_str()?;
                let last = row.get(3)?;
                if let Some(old) = self.descendants.get_mut(n)
                    && old.root == root
                    && old.id == id
                    && old.model == model
                {
                    changed |= old.last != last;
                    old.last = last;
                } else {
                    self.descendants.truncate(n);
                    self.descendants.push(Descendant {
                        root: root.into(),
                        id: id.into(),
                        model: model.into(),
                        last,
                    });
                    changed = true;
                }
                n += 1;
            }
            changed |= self.descendants.len() != n;
            self.descendants.truncate(n);
        }
        let agents = sessions
            .iter()
            .map(|s| (s["id"].as_str().unwrap(), s["model"].as_str().unwrap()))
            .chain(
                self.descendants
                    .iter()
                    .map(|child| (child.id.as_str(), child.model.as_str())),
            );
        for (id, model) in agents.clone() {
            let ledger = match self.agents.get_mut(id) {
                Some(ledger) => ledger,
                None => {
                    let imported = db.prepare_cached(
                        "SELECT source,external_id FROM agents WHERE id=? AND source IS NOT NULL",
                    )?.query_row([id], |r| Ok(Imported {
                        source: r.get(0)?, external: r.get(1)?, version: Version::default(),
                    })).optional()?;
                    changed = true;
                    self.agents.entry(id.to_owned()).or_insert(Ledger {
                        imported,
                        ..Ledger::default()
                    })
                }
            };
            if ledger.model != model {
                model.clone_into(&mut ledger.model);
                changed = true;
            }
            if let Some(imported) = &mut ledger.imported
                && ledger.last <= imported.version.through()
            {
                // For key IS NULL SQLite can otherwise walk every unkeyed event
                // in the database on every poll. Seek this agent's sessions instead.
                let version = db.prepare_cached(
                    "SELECT coalesce((SELECT seq FROM events WHERE agent=?1 AND kind='assistant'
                         AND key IS NOT NULL ORDER BY seq DESC LIMIT 1),0),
                        max(coalesce((SELECT max(seq) FROM events WHERE agent=?1 AND kind='import_usage'),0),
                            coalesce((SELECT max(seq) FROM events WHERE agent=?1 AND ?2='omp'
                                AND kind IN ('compaction','reset_boundary','context') AND kind='compaction'
                                AND key IS NOT NULL AND json_type(data,'$.usage')='object'),0)),
                        CASE WHEN ?2='agy' THEN (SELECT time FROM events WHERE key='i:'||?1||':agy:usage'
                         AND agent=?1 AND kind='import_usage') END,
                        CASE WHEN ?2='agy' THEN (SELECT time FROM events INDEXED BY native_sessions WHERE agent=?1 AND kind='session'
                         AND key IS NULL AND body IN (?3,'') AND json_extract(data,'$.imported')=1 ORDER BY seq LIMIT 1) END,
                        (SELECT json_extract(data,'$.usd') FROM events WHERE key='i:'||?1||':paseo:cost'
                         AND agent=?1 AND kind='import_cost')",
                )?.query_row((id, &imported.source, &imported.external), |r| Ok(Version {
                    reply:r.get(0)?, usage:r.get(1)?, aggregate_at:r.get(2)?, before:r.get(3)?, paseo:r.get(4)?,
                }))?;
                if version != imported.version {
                    imported.version = version;
                    ledger.groups.clear();
                    changed = true;
                }
            }
        }
        if !changed && let Some(ids) = opened {
            let mut pending = db.prepare_cached(
                "SELECT j.key,e.seq FROM json_each(?) j CROSS JOIN events e
                 WHERE e.seq=(SELECT max(seq) FROM events WHERE agent=j.key) AND e.kind='usage'",
            )?;
            let mut rows = pending.query([ids])?;
            while let Some(row) = rows.next()? {
                let seq: i64 = row.get(1)?;
                if self
                    .agents
                    .get(row.get_ref(0)?.as_str()?)
                    .is_some_and(|l| l.last < seq)
                {
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            return Ok(None);
        }
        let mut catalog =
            db.prepare_cached("SELECT rowid,value FROM settings WHERE key='pricing' AND rowid<>?")?;
        if let Some(row) = catalog.query([self.version])?.next()? {
            self.pricing = serde_json::from_slice(row.get_ref(1)?.as_bytes()?)?;
            self.version = row.get(0)?;
            for ledger in self.agents.values_mut() {
                ledger.last = 0;
                ledger.metered = false;
                ledger.groups.clear();
            }
        }
        // In-memory databases have no path to tell them apart.
        let path = db.path().filter(|p| !p.is_empty());
        if let Some(path) = path {
            let shared = FOLDED.lock().unwrap();
            let mut cold = Vec::new();
            for (id, model) in agents.clone() {
                let ledger = self.agents.get_mut(id).unwrap();
                if ledger.last > 0 || !ledger.groups.is_empty() {
                    continue;
                }
                let version = |l: &Ledger| l.imported.as_ref().map(|i| i.version.clone());
                match shared.get(&(path.to_owned(), id.to_owned())) {
                    Some((priced, done))
                        if *priced == self.version && version(done) == version(ledger) =>
                    {
                        ledger.last = done.last;
                        ledger.metered = done.metered;
                        ledger.groups = done.groups.clone();
                    }
                    _ => cold.push(json!({"id":id,"model":model})),
                }
            }
            drop(shared);
            self.waiting = opened.is_some() && !cold.is_empty();
            if self.waiting {
                fold(path, cold);
                return Ok(None);
            }
        }
        let mut stmt = db.prepare_cached(
            "SELECT e.seq,coalesce(json_extract(e.data,'$.usage.model'),
                json_extract(e.data,'$.provider')||'/'||json_extract(e.data,'$.model'),
                json_extract(e.data,'$.native.provider')||'/'||json_extract(e.data,'$.native.model'),
                json_extract(e.data,'$.model')),
                CASE WHEN e.kind='usage' THEN e.data
                  WHEN json_type(e.data,'$.native.usage.cttl')='object' AND json_type(e.data,'$.usage')='object'
                  THEN json_set(json_extract(e.data,'$.usage'),'$.cttl',json_extract(e.data,'$.native.usage.cttl'))
                  ELSE coalesce(json_extract(e.data,'$.usage'),json_extract(e.data,'$.native.usage')) END,
                (SELECT CASE WHEN json_extract(u.data,'$.sender') LIKE 'schedule:%'
                    THEN substr(json_extract(u.data,'$.sender'),10) END
                 FROM events d JOIN events u ON u.seq=json_extract(d.data,'$.seq')
                 WHERE d.agent=e.agent AND d.kind='delivery' AND d.seq<e.seq ORDER BY d.seq DESC LIMIT 1),
                e.kind,CASE WHEN e.kind='usage' AND json_type(e.data,'$.agy_turn_ms') IS NOT NULL
                  AND json_type(e.data,'$.handoff') IS NULL THEN
                  (SELECT p.kind='end' OR json_type(p.data,'$.handoff')='integer'
                   FROM events p WHERE p.agent=e.agent AND p.seq<e.seq ORDER BY p.seq DESC LIMIT 1)
                  ELSE 0 END
             FROM events e WHERE e.agent=?1 AND e.seq>?2 AND e.kind IN ('usage','assistant')
               AND json_extract(e.data,'$.fragment') IS NOT 1
             UNION ALL
             SELECT seq,json_extract(data,'$.usage.model'),json_extract(data,'$.usage'),NULL,kind,0
             FROM events WHERE agent=?1 AND seq>?2 AND kind IN ('compaction','reset_boundary','context')
                 AND kind='context' AND json_extract(data,'$.reason')='model_switch' ORDER BY 1",
        )?;
        let mut folded = HashSet::new();
        for (id, _) in agents {
            if !self.descendants.is_empty() && !folded.insert(id) {
                continue;
            }
            let ledger = self.agents.get_mut(id).unwrap();
            if ledger.groups.is_empty()
                && let Some(imported) = &ledger.imported
            {
                ledger
                    .groups
                    .insert(None, imported.totals(db, id, &self.pricing)?);
                ledger.last = imported.version.through();
                ledger.metered = false;
            }
            let before = ledger.last;
            let mut rows = stmt.query((id, ledger.last))?;
            while let Some(row) = rows.next()? {
                let seq = row.get(0)?;
                ledger.last = seq;
                let kind = row.get_ref(4)?.as_str()?;
                // Live usage is authoritative even when no assistant follows or a poll splits the pair.
                if kind == "assistant" && std::mem::take(&mut ledger.metered) {
                    continue;
                }
                let usage: Value = row
                    .get_ref(2)?
                    .as_bytes_or_null()?
                    .map(serde_json::from_slice)
                    .transpose()?
                    .unwrap_or(Value::Null);
                ledger.metered = kind == "usage" && usage["failed"] != true;
                let route = row.get_ref(1)?.as_str_or_null()?.unwrap_or_default();
                let legacy_cleanup = row.get::<_, Option<bool>>(5)? == Some(true);
                ledger.groups.entry(row.get(3)?).or_insert(EMPTY).add(
                    if legacy_cleanup { 0 } else { seq },
                    route,
                    &usage,
                    &self.pricing,
                );
            }
            if let Some(path) = path {
                let key = (path.to_owned(), id.to_owned());
                let mut shared = FOLDED.lock().unwrap();
                if before != ledger.last
                    || shared
                        .get(&key)
                        .is_none_or(|(priced, _)| *priced != self.version)
                {
                    shared.insert(key, (self.version, ledger.clone()));
                }
            }
        }
        let mut spend = HashMap::new();
        for child in &self.descendants {
            let sum = spend
                .entry(child.root.as_str())
                .or_insert((0., 0_u64, false));
            for totals in self.agents[&child.id].groups.values() {
                sum.0 += totals.priced;
                sum.1 += totals.unpriced;
                sum.2 |= totals.missing_history;
            }
        }
        let mut result = Vec::with_capacity(sessions.len());
        for session in sessions {
            let id = session["id"].as_str().unwrap();
            let ledger = &self.agents[id];
            let first = result.len();
            let capacity = capacity(&self.pricing, &ledger.model);
            if ledger.groups.is_empty() {
                result.push(EMPTY.row(id, None, capacity));
            }
            for (cron, totals) in &ledger.groups {
                result.push(totals.row(id, cron.as_deref(), capacity));
            }
            if let Some((priced, unpriced, missing)) = spend.get(id) {
                result[first]["subagents"] = json!({"priced_usd":priced,"unpriced_calls":unpriced,"missing_history":missing});
            }
        }
        Ok(Some(Value::Array(result)))
    }
}

#[cfg(test)]
mod tests {
    use super::{EMPTY, Value, json};

    #[test]
    fn failed_tokenless_usage_preserves_context_totals_and_pricing() {
        let mut totals = EMPTY;
        let pricing = Value::Null;
        totals.add(
            10,
            "opus",
            &json!({
                "input": 188_047,
                "cached": 187_674,
                "output": 103,
                "cache_write": 369,
                "request_usd": 0.0425,
                "model": "opus",
            }),
            &pricing,
        );
        let priced_before = totals.priced;
        assert!(priced_before > 0.);
        totals.add(
            11,
            "opus",
            &json!({
                "cached_prefix_tokens": null,
                "context_window": 1_000_000,
                "failed": true,
                "model": "opus",
                "request_ms": 1307,
            }),
            &pricing,
        );
        totals.add(
            12,
            "neon",
            &json!({
                "agy_turn_ms": 4125,
                "context_used": 0,
                "context_window": 1_048_576,
                "failed": true,
                "model": "neon",
            }),
            &pricing,
        );
        assert_eq!(totals.last, 10);
        assert_eq!(totals.tokens, Some(188_047));
        assert_eq!(
            totals.counts,
            [Some(188_047), Some(187_674), Some(103), Some(369)]
        );
        assert_eq!(totals.unpriced, 0);
        assert!((totals.priced - priced_before).abs() < 1e-12);

        totals.add(
            13,
            "opus",
            &json!({
                "input": 190_000,
                "cached": 188_000,
                "output": 10,
                "cache_write": 0,
                "request_usd": 0.05,
                "failed": true,
                "model": "opus",
            }),
            &pricing,
        );
        assert_eq!(totals.last, 13);
        assert_eq!(totals.tokens, Some(190_000));
        assert!(totals.priced > priced_before);
    }
}
