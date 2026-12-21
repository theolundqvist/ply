pub(crate) mod ranking;
use super::usage;
use crate::{Connection, Result, Value, catalog::route, runtime};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// Keep the replay marker columns in the same positions as runtime::history. Discard
// inline media and signed provider messages before deserializing each row.
const EVENTS: &str = "SELECT e.seq,coalesce(u.seq,e.seq),coalesce(u.kind,e.kind),
    coalesce(u.body,CASE WHEN e.kind='assistant' THEN json_extract(e.data,'$.source_text') END,e.body),
    CASE WHEN e.kind IN ('shell','end','error') THEN NULL
         WHEN e.kind='delivery' THEN json_remove(u.data,'$.attachments','$.message.content')
         WHEN e.kind IN ('user','tool','tool_result','assistant') THEN
            json_remove(e.data,'$.attachments','$.media','$.content','$.rawOutput','$.native.content','$.calls','$.source_text')
         ELSE e.data END,e.time,
    CASE WHEN e.kind IN ('compaction','reset_boundary') THEN
        CASE WHEN e.key IS NULL THEN json_extract(e.data,'$.keep_from')
             WHEN e.kind='reset_boundary' THEN json_extract(e.data,'$.plyAfter')
             ELSE coalesce(json_extract(e.data,'$.plyKeep'),json_extract(e.data,'$.firstKeptEntryId')) END END,
    e.key IS NOT NULL, e.key IS ('i:'||?1||':agy:usage'),
    CASE WHEN e.kind='assistant' THEN length(CAST(json_extract(e.data,'$.calls') AS BLOB)) END,
    CASE WHEN e.kind IN ('delivery','user') THEN json_type(coalesce(u.data,e.data),'$.attachments[0]') IS NOT NULL END
    FROM events e LEFT JOIN events u ON u.seq=CASE WHEN e.kind='delivery' THEN json_extract(e.data,'$.seq') END AND u.agent=e.agent
    WHERE e.agent=?1 AND e.kind IN ('delivery','user','assistant','usage','import_usage','import_cost','context',
        'shell','tool','tool_call','tool_result','message','branch_summary','custom_message','compaction','reset_boundary','session','end','error')
    AND (e.kind!='session' OR e.key IS NULL)
    AND (e.kind!='assistant' OR json_extract(e.data,'$.fragment') IS NOT 1)
    AND (e.kind!='user' OR NOT EXISTS (SELECT 1 FROM inbox WHERE seq=e.seq)) ORDER BY e.seq";

const SYSTEM: usize = 0;
const USER: usize = 1;
const ASSISTANT: usize = 2;
const CALLS: usize = 3;
const OUTPUTS: usize = 4;
type Mix = [u64; 5];

#[derive(Serialize)]
struct Context {
    system: u64,
    user: u64,
    assistant: u64,
    calls: u64,
    outputs: u64,
    total_only: u64,
}

// Keep inferred overhead fixed. Round cumulative shares so the split sums to the measured window.
fn estimate(mut mix: Mix, budget: u64, overhead: u64) -> Context {
    let total = mix.iter().sum::<u64>();
    if total > 0 {
        let overhead = overhead.min(budget);
        let mut used = 0;
        let mut assigned = 0;
        for n in &mut mix {
            used += *n;
            let end = (u128::from(used) * u128::from(budget - overhead) / u128::from(total)) as u64;
            *n = end - assigned;
            assigned = end;
        }
        mix[SYSTEM] += overhead;
    }
    let [system, user, assistant, calls, outputs] = mix;
    Context {
        system,
        user,
        assistant,
        calls,
        outputs,
        total_only: if total == 0 { budget } else { 0 },
    }
}

struct Entry {
    role: usize,
    original: u64,
    text: u64,
    calls: u64,
    hidden: bool,
}

impl Entry {
    fn remove(&self, mix: &mut Mix) {
        if !self.hidden {
            mix[self.role] -= self.text;
            mix[CALLS] -= self.calls;
        }
    }

    fn include(&self, mix: &mut Mix) {
        if !self.hidden {
            mix[self.role] += self.text;
            mix[CALLS] += self.calls;
        }
    }
}

#[derive(Default)]
struct Replay {
    visible: Mix,
    entries: BTreeMap<i64, Entry>,
    delivered: HashMap<i64, i64>,
    hidden: HashSet<i64>,
    summary: Option<i64>,
    media: bool,
}

impl Replay {
    fn push(&mut self, seq: i64, cursor: i64, data: &Value, role: usize, bytes: usize, calls: u64) {
        if seq != cursor {
            self.delivered.insert(seq, cursor);
        }
        let text = (bytes as u64).div_ceil(4);
        let entry = Entry {
            role,
            original: text,
            text,
            calls: calls.div_ceil(4),
            hidden: self.hidden.contains(&data["group"].as_i64().unwrap_or(seq)),
        };
        entry.include(&mut self.visible);
        self.entries.insert(cursor, entry);
    }

    fn edit(&mut self, op: &str, ids: &[Value], data: &Value) {
        // Drop/restore IDs are expanded to the whole exchange by `context`.
        for id in ids.iter().filter_map(Value::as_i64) {
            let Some(entry) = self.entries.get_mut(self.delivered.get(&id).unwrap_or(&id)) else {
                continue;
            };
            entry.remove(&mut self.visible);
            match op {
                "drop" => {
                    self.hidden.insert(id);
                    entry.hidden = true;
                }
                "restore" => {
                    self.hidden.remove(&id);
                    entry.hidden = false;
                    entry.text = entry.original;
                }
                "replace" => {
                    entry.text = (text(data, "text").len() as u64).div_ceil(4);
                }
                _ => (),
            }
            entry.include(&mut self.visible);
        }
    }

    fn boundary(&mut self, through: i64) {
        if let Some(seq) = self.summary.take()
            && let Some(entry) = self.entries.remove(&seq)
        {
            entry.remove(&mut self.visible);
        }
        while self
            .entries
            .first_key_value()
            .is_some_and(|(&k, _)| k <= through)
        {
            self.entries
                .pop_first()
                .unwrap()
                .1
                .remove(&mut self.visible);
        }
    }
}

#[derive(Clone, Copy, Default, Serialize)]
struct Spend {
    input: Option<u64>,
    cached: Option<u64>,
    written: Option<u64>,
    output: Option<u64>,
    usd: Option<f64>,
    uncached_usd: Option<f64>,
    cached_usd: Option<f64>,
    output_usd: Option<f64>,
}

impl Spend {
    fn new(pricing: &Value, model: &str, u: &Value) -> Self {
        let counts @ [input, cached, output, written] = usage::counts(u);
        let charge = usage::charge(pricing, model, u, counts);
        let parts = charge.and_then(|(_, parts)| parts);
        Self {
            input,
            cached,
            written,
            output,
            usd: charge.map(|(price, _)| price),
            uncached_usd: parts.map(|p| p[0] + p[3]),
            cached_usd: parts.map(|p| p[1]),
            output_usd: parts.map(|p| p[2]),
        }
    }

    fn add(self, other: Self) -> Self {
        let tokens = |a: Option<u64>, b: Option<u64>| a.and_then(|a| a.checked_add(b?));
        let cost = |a: Option<f64>, b: Option<f64>| a.zip(b).map(|(a, b)| a + b);
        Self {
            input: tokens(self.input, other.input),
            cached: tokens(self.cached, other.cached),
            written: tokens(self.written, other.written),
            output: tokens(self.output, other.output),
            usd: cost(self.usd, other.usd),
            uncached_usd: cost(self.uncached_usd, other.uncached_usd),
            cached_usd: cost(self.cached_usd, other.cached_usd),
            output_usd: cost(self.output_usd, other.output_usd),
        }
    }
}

#[derive(Serialize)]
struct Point {
    seq: i64,
    time: i64,
    kind: &'static str,
    aggregate: bool,
    model: String,
    capacity: Option<u64>,
    context: Option<Context>,
    #[serde(flatten)]
    spend: Spend,
}

impl Point {
    fn main(&self) -> bool {
        matches!(self.kind, "inference" | "turn")
    }

    fn occupancy(&self) -> Option<u64> {
        let c = self.context.as_ref()?;
        Some(c.system + c.user + c.assistant + c.calls + c.outputs + c.total_only)
    }
}

#[derive(Serialize)]
struct Reset {
    seq: i64,
    time: i64,
    kind: &'static str,
    before: Option<u64>,
    after: Option<u64>,
    after_point: Option<usize>,
}

#[derive(Serialize)]
struct Tool {
    seq: i64,
    time: i64,
    point: Option<usize>,
    op: &'static str,
    count: Option<usize>,
}

#[derive(Default, Serialize)]
struct Episode {
    seq: i64,
    time: i64,
    point: Option<usize>,
    kind: &'static str,
    before: Option<u64>,
    after: Option<u64>,
    after_point: Option<usize>,
    edits: usize,
    calls: usize,
    requests: Vec<usize>,
    #[serde(flatten)]
    spend: Spend,
}

#[derive(Default, Serialize)]
struct Timeline {
    points: Vec<Point>,
    tools: Vec<Tool>,
    compactions: Vec<Episode>,
    resets: Vec<Reset>,
    imported_usd: Option<f64>,
    gaps: BTreeSet<&'static str>,
    #[serde(skip)]
    session: String,
    #[serde(skip)]
    private: bool,
    #[serde(skip)]
    turn_start: usize,
    #[serde(skip)]
    active: Option<Episode>,
    #[serde(skip)]
    last: Option<usize>,
    #[serde(skip)]
    overhead: HashMap<String, u64>,
}

impl Timeline {
    fn reset(&mut self, seq: i64, time: i64) {
        self.resets.push(Reset {
            seq,
            time,
            kind: "reset",
            before: self.last.take().and_then(|i| self.points[i].occupancy()),
            after: None,
            after_point: None,
        });
    }

    fn session(&mut self, seq: i64, time: i64, id: &str) {
        if id.is_empty() || self.session == id {
            return;
        }
        if !self.session.is_empty() {
            self.reset(seq, time);
        }
        id.clone_into(&mut self.session);
    }

    fn end(&mut self) {
        self.private = false;
        if let Some(mut episode) = self.active.take() {
            if episode.kind == "soft" && episode.after_point.is_none() {
                self.gaps
                    .insert("A requested summary has no committed compaction or recorded cost.");
            }
            let turn = &self.points[self.turn_start..];
            episode.calls = turn.len();
            episode.requests.extend(self.turn_start..self.points.len());
            episode.spend = turn
                .iter()
                .map(|p| p.spend)
                .reduce(Spend::add)
                .unwrap_or_default();
            if episode.kind == "manual" || episode.kind == "maintenance" {
                episode.point = turn
                    .iter()
                    .position(Point::main)
                    .map(|i| self.turn_start + i);
                episode.before = episode.point.and_then(|i| self.points[i].occupancy());
            }
            self.compactions.push(episode);
        }
        self.turn_start = self.points.len();
    }

    fn episode(&self, seq: i64, time: i64, kind: &'static str) -> Episode {
        Episode {
            seq,
            time,
            kind,
            point: self.last,
            before: self.last.and_then(|i| self.points[i].occupancy()),
            ..Episode::default()
        }
    }

    fn edit(&mut self, seq: i64, time: i64, op: &'static str, count: usize) {
        self.tools.push(Tool {
            seq,
            time,
            point: if self.private {
                self.points.len().checked_sub(1)
            } else {
                self.last
            },
            op,
            count: Some(count),
        });
        if self.active.is_none() && matches!(op, "drop" | "replace") {
            self.active = Some(self.episode(seq, time, "selective"));
        }
        if let Some(episode) = &mut self.active {
            episode.edits += 1;
            episode.after_point = Some(self.points.len());
        }
    }

    fn record(
        &mut self,
        pricing: &Value,
        call: Call<'_>,
        mix: Option<Mix>,
        media: bool,
        replace: Option<usize>,
    ) -> usize {
        let Call {
            seq,
            time,
            kind,
            model,
            usage: u,
        } = call;
        let private = matches!(kind, "idle" | "handoff");
        if self.private != private {
            self.end();
            self.private = private;
        }
        let spend = Spend::new(pricing, &model, u);
        let budget = match kind {
            "turn" => runtime::context_input(u).or_else(|| u["contextTokens"].as_u64()),
            "inference" => u["contextTokens"]
                .as_u64()
                .or_else(|| u["context_used"].as_u64())
                .or(spend.input),
            _ => None,
        };
        let context = budget.map(|budget| {
            let mut overhead = 0;
            if let Some(mix) = mix
                && kind == "inference"
            {
                let key = route(&model);
                if let Some(&known) = self.overhead.get(key) {
                    overhead = known;
                } else if !media && mix[USER] > 0 && mix[ASSISTANT..] == [0; 3] {
                    overhead = budget.saturating_sub(mix[SYSTEM] + mix[USER]);
                    self.overhead.insert(key.to_owned(), overhead);
                }
            }
            estimate(mix.unwrap_or_default(), budget, overhead)
        });
        let capacity = u["context_window"]
            .as_u64()
            .or_else(|| usage::capacity(pricing, &model));
        let point = Point {
            seq,
            time,
            kind,
            aggregate: u["agy_turn_ms"].is_number(),
            model,
            capacity,
            context,
            spend,
        };
        if let Some(i) = replace {
            self.points[i] = point;
            return i;
        }
        let i = self.points.len();
        if point.main() {
            self.last = Some(i);
            if let Some(reset) = self.resets.last_mut()
                && reset.after_point.is_none()
            {
                reset.after_point = Some(i);
                reset.after = point.occupancy();
            }
        } else if kind == "soft"
            && let Some(episode) = &mut self.active
        {
            episode.point = Some(i);
        }
        self.points.push(point);
        i
    }

    fn finish(mut self) -> Result<Value> {
        self.end();
        let mut next = self
            .points
            .iter()
            .enumerate()
            .filter(|(_, p)| p.main())
            .peekable();
        for episode in &mut self.compactions {
            let Some(start) = episode.after_point else {
                continue;
            };
            while next.peek().is_some_and(|(i, _)| *i < start) {
                next.next();
            }
            episode.after_point = next.peek().map(|(i, _)| *i);
            if let Some(i) = episode.after_point {
                episode.after = episode.after.or_else(|| self.points[i].occupancy());
            }
        }
        for p in &self.points {
            if p.main() && p.context.is_none() {
                self.gaps.insert("Some context readings are unavailable.");
            }
            if p.spend.input.is_none() || p.spend.output.is_none() || p.spend.cached.is_none() {
                self.gaps.insert("Some token or cache counts are missing.");
            }
            if p.spend.usd.is_none() {
                self.gaps.insert("Some costs are unknown.");
            } else if p.spend.uncached_usd.is_none() {
                self.gaps.insert("Some costs have no breakdown.");
            }
        }
        // Backfilled usage can be appended at a later sequence number than its reply.
        if !self.points.is_sorted_by_key(|p| (p.time, p.seq)) {
            let mut order: Vec<_> = (0..self.points.len()).collect();
            order.sort_unstable_by_key(|&i| (self.points[i].time, self.points[i].seq));
            let mut position = vec![0; order.len()];
            for (new, old) in order.into_iter().enumerate() {
                position[old] = new;
            }
            for tool in &mut self.tools {
                tool.point = tool.point.map(|i| position[i]);
            }
            for reset in &mut self.resets {
                reset.after_point = reset.after_point.map(|i| position[i]);
            }
            for episode in &mut self.compactions {
                episode.point = episode.point.map(|i| position[i]);
                for index in &mut episode.requests {
                    *index = position[*index];
                }
                episode.after_point = episode.after_point.map(|i| position[i]);
            }
            self.points.sort_unstable_by_key(|p| (p.time, p.seq));
        }
        // Codex writes token counts after response items; AGY stores steps
        // separately from the transcript. Anchor unmatched markers by time.
        for tool in &mut self.tools {
            if tool.point.is_none() && !self.points.is_empty() {
                let i = self.points.partition_point(|p| p.time < tool.time);
                tool.point = Some(
                    if i == self.points.len()
                        || (i > 0
                            && self.points[i - 1].time.abs_diff(tool.time)
                                <= self.points[i].time.abs_diff(tool.time))
                    {
                        i - 1
                    } else {
                        i
                    },
                );
            }
        }
        for episode in &mut self.compactions {
            episode.point = episode.point.or(episode.after_point);
            if episode.kind == "imported" && episode.calls == 0 {
                self.gaps
                    .insert("Some imported compactions have no separate usage record.");
            }
        }
        Ok(serde_json::to_value(self)?)
    }
}

struct Call<'a> {
    seq: i64,
    time: i64,
    kind: &'static str,
    model: String,
    usage: &'a Value,
}

fn text<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or_default()
}

fn call_kind(u: &Value, handoff: Option<i64>, soft: bool) -> &'static str {
    match handoff.or_else(|| u["handoff"].as_i64()) {
        Some(n) if n < 0 => "idle",
        Some(n) if n > 0 => "handoff",
        _ if soft => "soft",
        _ if u["agy_turn_ms"].is_number() => "turn",
        _ => "inference",
    }
}

fn op(name: &str) -> Option<&'static str> {
    ["meter", "list", "read", "drop", "replace", "restore"]
        .into_iter()
        .find(|&s| s == name)
}

fn commands(command: &str, mut emit: impl FnMut(&'static str)) {
    // Only command positions count. In particular, never turn quoted prompts,
    // replacement text, or here-document bodies into tool calls.
    if !command.contains("context") {
        return;
    }
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0;
    for (i, c) in command.char_indices().chain([(command.len(), '\n')]) {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(q) = quote {
            if q == c {
                quote = None;
            }
        } else if matches!(c, '\'' | '"' | '`') {
            quote = Some(c);
        } else if matches!(c, ';' | '\n' | '|' | '&' | '(' | ')') {
            let part = &command[start..i];
            let mut words = part.split_ascii_whitespace();
            let mut binary = words.next();
            if matches!(binary, Some("ply" | "command")) {
                binary = words.next();
            }
            if binary == Some("context")
                && let Some(action) = words.next().and_then(op)
            {
                emit(action);
            }
            if part.contains("<<") {
                break;
            }
            start = i + c.len_utf8();
        }
    }
}

fn tool_call(body: &str, data: &Value, mut emit: impl FnMut(&'static str)) {
    if !body.contains("context") && data["rawInput"].is_null() {
        return;
    }
    let (name, args) = body.split_once(' ').unwrap_or((body, ""));
    let parsed;
    let input = if data["rawInput"].is_object() {
        &data["rawInput"]
    } else if let Ok(value) = serde_json::from_str::<Value>(args) {
        parsed = value;
        &parsed
    } else {
        commands(body, emit);
        return;
    };
    if name == "context" {
        if let Some(action) = ["op", "action", "operation"]
            .into_iter()
            .find_map(|k| op(text(input, k)))
        {
            emit(action);
        }
    } else {
        for command in input["commands"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(input))
        {
            if let Some(s) = command["command"]
                .as_str()
                .or_else(|| command["cmd"].as_str())
            {
                commands(s, &mut emit);
            }
        }
    }
}

pub(crate) fn session(db: &Connection, id: &str) -> Result<Value> {
    let (source, codex_usage, pricing): (String, bool, Option<String>) = db.query_row(
        "SELECT coalesce(source,''),source IS 'codex' AND EXISTS(SELECT 1 FROM events
            WHERE agent=?1 AND kind='import_usage'),(SELECT value FROM settings WHERE key='pricing')
         FROM agents WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let pricing = pricing
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or(Value::Null);
    let mut replay = Replay::default();
    let mut timeline = Timeline::default();
    let mut claude: HashMap<String, (usize, Option<Mix>)> = HashMap::new();
    let mut pending = None;
    let mut ended = false;
    let mut summary = false;
    let mut codex_prompt = None;
    let mut compact_call: Option<usize> = None;
    let mut imported_calls = 0;
    let mut imported_replies = false;
    let mut stmt = db.prepare_cached(EVENTS)?;
    let mut rows = stmt.query([id])?;
    loop {
        let row = rows.next()?;
        let kind = match row {
            Some(row) => row.get_ref(2)?.as_str()?,
            None => "",
        };
        // Live success stores usage twice. Keep failed/interrupted requests that
        // have a usage event but no assistant message.
        if kind != "assistant"
            && let Some((seq, time, u, after_end)) = pending.take()
        {
            let model = text(&u, "model").to_owned();
            let mut kind = call_kind(&u, None, std::mem::take(&mut summary));
            // Old Neon idle checks could stop without writing an assistant or a handoff tag.
            if after_end && kind == "turn" {
                kind = "idle";
            }
            let call = Call {
                seq,
                time,
                kind,
                model,
                usage: &u,
            };
            timeline.record(&pricing, call, Some(replay.visible), replay.media, None);
        }
        let Some(row) = row else { break };
        let cursor = row.get(0)?;
        let seq = row.get(1)?;
        let time = row.get(5)?;
        let imported = row.get::<_, bool>(7)?;
        let after_end = std::mem::replace(&mut ended, kind == "end" && !imported);
        let body = row.get_ref(3)?.as_bytes()?;
        let mut data = row
            .get_ref(4)?
            .as_bytes_or_null()?
            .map(serde_json::from_slice)
            .transpose()?
            .unwrap_or(Value::Null);
        let inactive = data["plyInactive"] == true;
        if inactive {
            timeline
                .gaps
                .insert("Inactive branches lack a reliable prompt breakdown.");
        }
        let mut bytes = body.len();
        let mut calls = 0;
        let role = match kind {
            "end" | "error" => {
                timeline.end();
                continue;
            }
            "usage" => {
                pending = Some((cursor, time, data, after_end && !imported));
                continue;
            }
            "session" => {
                if !inactive && !data["handoff"].is_i64() {
                    timeline.session(seq, time, std::str::from_utf8(body)?);
                }
                continue;
            }
            "import_cost" => {
                timeline.imported_usd = data["usd"].as_f64();
                continue;
            }
            "shell" | "tool_call" => {
                if !imported && (timeline.private || data["handoff"].is_i64()) {
                    continue;
                }
                let mut emit = |op: &'static str| {
                    // Live writes are recorded by `context` with the actual expanded IDs.
                    if imported || matches!(op, "meter" | "list" | "read") {
                        let point = if imported && (codex_usage || source == "agy") {
                            None
                        } else {
                            timeline.last
                        };
                        timeline.tools.push(Tool {
                            seq,
                            time,
                            point,
                            op,
                            count: None,
                        });
                    }
                };
                if kind == "shell" {
                    commands(std::str::from_utf8(body)?, &mut emit);
                    if !imported {
                        continue;
                    }
                } else {
                    tool_call(std::str::from_utf8(body)?, &data, &mut emit);
                }
                if imported && codex_usage {
                    codex_prompt.get_or_insert(replay.visible);
                }
                CALLS
            }
            "context" => {
                if let Some(op) = op(text(&data, "op"))
                    && let Some(ids) = data["ids"].as_array()
                {
                    timeline.edit(seq, time, op, ids.len());
                    replay.edit(op, ids, &data);
                }
                continue;
            }
            "compaction" | "reset_boundary" => {
                if !inactive {
                    codex_prompt = None;
                    replay.boundary(runtime::replay_start(db, id, row)?);
                }
                if kind == "reset_boundary" && source != "claude" {
                    if !inactive {
                        timeline.reset(seq, time);
                    }
                    compact_call = None;
                    continue;
                }
                let soft = !imported && data["keep_from"].is_number();
                let label = if soft { "soft" } else { "imported" };
                let mut episode = timeline.episode(seq, time, label);
                if inactive {
                    episode.before = None;
                } else {
                    episode.after_point = Some(timeline.points.len());
                }
                if soft {
                    summary = true;
                    timeline.active = Some(episode);
                } else {
                    episode.before = data["tokensBefore"]
                        .as_u64()
                        .or_else(|| data["compactMetadata"]["preTokens"].as_u64())
                        .or(episode.before);
                    episode.after = data["tokensAfter"]
                        .as_u64()
                        .or_else(|| data["compactMetadata"]["postTokens"].as_u64());
                    if let Some(i) = compact_call.take() {
                        episode.point = Some(i);
                        episode.calls = 1;
                        episode.requests.push(i);
                        episode.spend = timeline.points[i].spend;
                    }
                    let u = &data["usage"];
                    if u.is_object() {
                        let model = u["model"].as_str().unwrap_or_else(|| text(&data, "model"));
                        let model = usage::qualified_model(&source, text(&data, "provider"), model);
                        let call = Call {
                            seq,
                            time,
                            kind: "auxiliary",
                            model: model.into_owned(),
                            usage: u,
                        };
                        let i = timeline.record(&pricing, call, None, false, None);
                        imported_calls += 1;
                        timeline.turn_start = timeline.points.len();
                        let spend = timeline.points[i].spend;
                        episode.spend = if episode.calls == 0 {
                            spend
                        } else {
                            episode.spend.add(spend)
                        };
                        episode.point = Some(i);
                        episode.calls += 1;
                        episode.requests.push(i);
                    }
                    timeline.compactions.push(episode);
                }
                if kind == "reset_boundary" || inactive {
                    continue;
                }
                replay.summary = Some(cursor);
                if let Some(s) = data["plyReplacement"].as_str() {
                    bytes = s.len();
                }
                SYSTEM
            }
            "user" => {
                if timeline.private
                    || (timeline.turn_start == timeline.points.len()
                        && timeline
                            .active
                            .as_ref()
                            .is_some_and(|e| e.kind == "selective"))
                {
                    timeline.end();
                }
                match text(&data, "compact") {
                    "soft" => {
                        timeline.end();
                        timeline.active = Some(timeline.episode(cursor, time, "soft"));
                        continue;
                    }
                    label @ ("manual" | "maintenance") => {
                        timeline.end();
                        let label = if label == "manual" {
                            "manual"
                        } else {
                            "maintenance"
                        };
                        timeline.active = Some(timeline.episode(cursor, time, label));
                    }
                    _ => (),
                }
                replay.media |= row.get::<_, bool>(10)?;
                if data["isCompactSummary"] == true {
                    SYSTEM
                } else {
                    USER
                }
            }
            "assistant" | "import_usage" => {
                imported_replies |= imported;
                if row.get::<_, bool>(8)? {
                    if imported_calls == 0 && timeline.imported_usd.is_none() {
                        let usage = &data["usage"];
                        let models = usage["by_model"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or_else(|| std::slice::from_ref(usage));
                        timeline.imported_usd = models.iter().try_fold(0., |total, u| {
                            Some(total + Spend::new(&pricing, text(u, "model"), u).usd?)
                        });
                    }
                    continue;
                }
                let codex_item = imported && codex_usage && kind == "assistant";
                if codex_item {
                    codex_prompt.get_or_insert(replay.visible);
                }
                let mut u = data["usage"].take();
                let mut handoff = data["handoff"].as_i64();
                if let Some((_, _, metered, _)) = pending.take() {
                    handoff = handoff.or_else(|| metered["handoff"].as_i64());
                    if u.is_null() {
                        u = metered;
                    }
                }
                if u.is_null() && !imported {
                    u = data["native"]["usage"].take();
                }
                if u.is_object()
                    && u["cttl"].is_null()
                    && data["native"]["usage"]["cttl"].is_object()
                {
                    u["cttl"] = data["native"]["usage"]["cttl"].take();
                }
                let model = u["model"]
                    .as_str()
                    .or_else(|| data["model"].as_str())
                    .unwrap_or_else(|| text(&data["native"], "model"));
                if model == "<synthetic>" {
                    continue;
                }
                let soft = data["compact"] == "soft" || summary;
                summary = false;
                let mut call_kind = call_kind(&u, handoff, soft);
                let private = matches!(call_kind, "idle" | "handoff");
                if !imported && !inactive && !private && !soft {
                    timeline.session(seq, time, text(&data, "session"));
                }
                if !codex_item && (u.is_object() || private) {
                    let provider = data["provider"]
                        .as_str()
                        .unwrap_or_else(|| text(&data["native"], "provider"));
                    let model = if !imported && u["model"].is_string() {
                        model.to_owned()
                    } else {
                        usage::qualified_model(if imported { &source } else { "" }, provider, model)
                            .into_owned()
                    };
                    if inactive {
                        call_kind = "inactive";
                    } else if data["auxiliary"] == true {
                        call_kind = "auxiliary";
                    } else if imported
                        && source == "agy"
                        && call_kind == "inference"
                        && !u["contextTokens"].is_number()
                        && !u["context_used"].is_number()
                    {
                        call_kind = "step";
                    }
                    let mix = if inactive || (imported && source == "agy") {
                        None
                    } else if imported && codex_usage {
                        Some(codex_prompt.take().unwrap_or(replay.visible))
                    } else {
                        Some(replay.visible)
                    };
                    let call = Call {
                        seq,
                        time,
                        kind: call_kind,
                        model,
                        usage: &u,
                    };
                    // A streamed Claude reply can have several journal fragments.
                    // Its final usage belongs to the prompt preceding the first one.
                    let message = data["id"]
                        .as_str()
                        .or_else(|| data["requestId"].as_str())
                        .filter(|s| imported && source == "claude" && !s.is_empty());
                    let previous = message.and_then(|id| claude.get(id)).copied();
                    let mix = previous.map_or(mix, |(_, mix)| mix);
                    let i = timeline.record(
                        &pricing,
                        call,
                        mix,
                        replay.media,
                        previous.map(|(i, _)| i),
                    );
                    if imported {
                        imported_calls += 1;
                        timeline.turn_start = timeline.points.len();
                        if let Some(message) = message
                            && previous.is_none()
                        {
                            claude.insert(message.to_owned(), (i, mix));
                        }
                        if data["compact"] == true {
                            if let Some(episode) = timeline.compactions.last_mut()
                                && episode.kind == "imported"
                                && episode.after_point == Some(i)
                                && episode.calls == 0
                            {
                                episode.point = Some(i);
                                episode.calls = 1;
                                episode.requests.push(i);
                                episode.spend = timeline.points[i].spend;
                            } else {
                                compact_call = Some(i);
                            }
                        } else if timeline.points[i].main() {
                            compact_call = None;
                        }
                    }
                } else if !codex_item && !(imported && source == "agy") {
                    timeline.gaps.insert("Some replies have no usage record.");
                }
                if kind == "import_usage" || private || soft || data["quiet"] == true {
                    continue;
                }
                calls = row
                    .get::<_, Option<u64>>(9)?
                    .filter(|&n| n > 2)
                    .unwrap_or_default();
                ASSISTANT
            }
            "tool" | "tool_result"
                if data["handoff"].is_i64() || (!imported && timeline.private) =>
            {
                continue;
            }
            "tool" | "tool_result" => OUTPUTS,
            "message" if matches!(text(&data, "role"), "system" | "developer") => SYSTEM,
            "branch_summary" | "custom_message"
                if bytes != 0
                    && !matches!(
                        text(&data, "customType"),
                        "prewalk-plan" | "vibe-mode-context"
                    ) =>
            {
                SYSTEM
            }
            _ => continue,
        };
        if !inactive {
            replay.push(seq, cursor, &data, role, bytes, calls);
        }
    }
    drop(rows);
    if imported_replies && imported_calls == 0 {
        timeline
            .gaps
            .insert("Imported history has no per-request usage measurements.");
    }
    if source == "agy" && imported_calls > 0 {
        timeline
            .gaps
            .insert("Imported Antigravity steps do not identify the main conversation window.");
    }
    timeline.finish()
}
