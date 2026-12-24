use crate::{home, now};
use serde_json::{Value, json};
use std::{fs, io};

pub(super) struct Meter {
    rates: Value,
    pub(super) last: Value,
    totals: [Option<u64>; 5],
    pub(super) window: Option<u64>,
    pub(super) preferred: u64,
    pub(super) hard: u64,
    pricing: Value,
    model: String,
    cost: Option<f64>,
    started: i64,
    steps: usize,
    active_turns: usize,
    early_advice: bool,
}

const COUNTERS: [&str; 5] = ["input", "output", "cached", "cache_write", "reasoning"];

impl Meter {
    fn api_cost(&self) -> &Value {
        let (provider, id) = crate::catalog::route(&self.model)
            .split_once('/')
            .unwrap_or_default();
        let provider = match provider {
            "openai-codex" => "openai",
            p if crate::registry::agy_profile(p) => "antigravity-cli",
            p => p,
        };
        &self.pricing[provider][id]["cost"]
    }

    fn threshold(&self) -> Option<u64> {
        crate::catalog::api_threshold(&self.model, self.api_cost())
    }

    pub(super) fn model_context(&self) -> String {
        let route = crate::catalog::route(&self.model);
        let mut text = format!("Model: {route}");
        if self.model != route {
            text.push_str(&format!(" ({})", self.model));
        }
        if let Some(limit) = self.threshold()
            && let Some(base) = crate::catalog::api_rates(&self.model, self.api_cost(), limit)
            && let Some(long) = crate::catalog::api_rates(&self.model, self.api_cost(), limit + 1)
            && base[..3].iter().all(|n| *n > 0.)
        {
            text.push_str(&format!(
                ". Above {limit} input tokens, API rates per turn: input {}×, cached reads {}×, output {}×.",
                long[0] / base[0], long[1] / base[1], long[2] / base[2]
            ));
        }
        text
    }

    pub(super) fn begin_turn(&mut self, fresh: bool) {
        self.active_turns = if fresh { 1 } else { self.active_turns + 1 };
    }

    pub(super) fn reminder(&mut self, usage: &Value) -> Option<String> {
        let input = super::context_input(usage)?;
        let elapsed = (now() - self.started).max(0) / 1000;
        if input >= self.hard {
            return Some(format!(
                "Hard context limit reached ({input}/{} tokens, {}s since delivery). Compact now with ply context list, replace and drop before continuing. Preserve user requests, decisions and open work.",
                self.hard, elapsed
            ));
        }
        let previous = if self.last["model"] == usage["model"] {
            super::context_input(&self.last).unwrap_or_default()
        } else {
            0
        };
        let advisory = self.preferred * 9 / 10;
        let first = self
            .threshold()
            .map_or(advisory, |limit| advisory.min(limit.min(250_000)));
        let crossed = |n| previous < n && input >= n;
        if input < 200_000 {
            self.early_advice = false;
        }
        let sustained = self.active_turns > 10
            && self.threshold().is_some()
            && (200_000..first).contains(&input)
            && !self.early_advice;
        if sustained
            || (!self.early_advice && crossed(first))
            || (first < advisory && crossed(self.preferred))
        {
            self.early_advice = input >= 200_000;
            let mut advice = format!("{elapsed}s since delivery. ");
            if self.active_turns > 10 {
                advice.push_str(&format!(
                    "{} consecutive turns. Sustained work often lasts longer than expected. ",
                    self.active_turns
                ));
            }
            advice.push_str("At a natural pause, batch substantial cuts to stale tool output. Keep working evidence; small edits can cost more than cached reads.");
            return Some(advice);
        }
        None
    }
    pub fn new(db: &rusqlite::Connection, model: &str) -> crate::Result<Self> {
        let rates = match fs::read(home().join("pricing.json")) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).unwrap_or_else(|e| json!({"error":e.to_string()}))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(e) => json!({"error":e.to_string()}),
        };
        let mut window = rates[model]["context"].as_u64();
        let mut pricing = Value::Null;
        if let Some((provider, id)) = crate::catalog::route(model).split_once('/') {
            let provider = if provider == "agy2" {
                "antigravity-cli"
            } else {
                provider
            };
            let mut query=db.prepare_cached("SELECT p.key,m.value FROM settings s,json_each(s.value) p,json_each(p.value) m WHERE s.key='pricing' AND (p.key=?1 OR (?1='openai-codex' AND p.key='openai')) AND m.key=?2")?;
            let mut rows = query.query((provider, id))?;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(0)?.as_str()?;
                let entry: Value = serde_json::from_slice(row.get_ref(1)?.as_bytes()?)?;
                if name == provider {
                    window = window.or_else(|| entry["capacity"].as_u64());
                }
                pricing[name][id] = entry;
            }
        }
        let window = window.or_else(|| super::capacity(model));
        let preferred = u64::from(super::preferred_context(db)?) * 1000;
        Ok(Self {
            window,
            preferred: preferred.min(window.unwrap_or(u64::MAX)),
            hard: super::hard_limit(db, window)?,
            model: model.into(),
            pricing,
            rates,
            last: Value::Null,
            totals: [Some(0); 5],
            cost: Some(0.0),
            started: now(),
            steps: 0,
            active_turns: 0,
            early_advice: false,
        })
    }

    pub fn start(&mut self, time: i64) {
        self.started = time;
    }

    pub(super) fn feedback(&self, usage: &mut Value, turn: &mut Option<f64>) {
        let cost = crate::desktop::estimate_call(&self.pricing, &self.model, usage);
        *turn = turn.zip(cost).map(|(sum, n)| sum + n);
        usage["request_usd"] = cost.into();
        usage["turn_usd"] = (*turn).into();
        if self.last["model"] == usage["model"]
            && self.last["failed"] != true
            && usage["request_ms"].is_number()
            && self.last["request_ms"].is_number()
            && let (Some(previous), Some(input), Some(cached)) = (
                self.last["cached"].as_u64(),
                usage["input"].as_u64(),
                usage["cached"].as_u64(),
            )
            && previous.min(input) > cached
        {
            usage["cache_notice"] = format!(
                "Cache reads {previous}→{cached}; {} uncached.",
                input - cached
            )
            .into();
        }
    }

    pub(super) fn brief(&self) -> Value {
        let mut result = json!({"input":self.last["input"],"cached":self.last["cached"]});
        for key in ["turn_usd", "request_usd"] {
            if key == "request_usd" && self.last[key] == self.last["turn_usd"] {
                continue;
            }
            if let Some(n) = self.last[key].as_f64() {
                result[key] = ((n * 1e6).round() / 1e6).into();
            } else if key == "turn_usd" {
                result[key] = Value::Null;
            }
        }
        if let Some(notice) = self.last["cache_notice"].as_str() {
            result["cache_notice"] = notice.into();
        }
        if let Some(reminder) = self.last["context_reminder"].as_str() {
            result["context_reminder"] = reminder.into();
        }
        result
    }

    pub(super) fn charge(&mut self, usage: &Value) {
        let tokens = COUNTERS.map(|key| usage[key].as_u64());
        if usage["failed"] == true && tokens == [None; 5] {
            return;
        }
        self.steps += 1;
        for (total, count) in self.totals.iter_mut().zip(tokens) {
            *total = total.zip(count).map(|(sum, n)| sum + n);
        }
        if let [Some(input), Some(output), Some(cached), Some(written), _] = tokens {
            let model = usage["model"].as_str().unwrap_or_default();
            let rates = &self.rates[model];
            if !rates.is_object() {
                self.cost = self
                    .cost
                    .zip(usage["request_usd"].as_f64())
                    .map(|(sum, n)| sum + n);
            } else {
                for (key, n) in [
                    ("input", input.saturating_sub(cached + written)),
                    ("output", output),
                    ("cached", cached),
                    ("cache_write", written),
                ] {
                    if n > 0 {
                        self.cost = self
                            .cost
                            .and_then(|total| Some(total + rates[key].as_f64()? * n as f64 / 1e6));
                    }
                }
            }
        } else {
            self.cost = None;
        }
    }

    pub fn record(&mut self, mut usage: Value) {
        if usage["failed"] == true && COUNTERS.iter().all(|key| usage[*key].is_null()) {
            return;
        }
        self.charge(&usage);
        if let Some(fields) = usage.as_object_mut() {
            fields.remove("cttl");
        }
        self.last = usage;
    }

    fn remaining(&self) -> Option<u64> {
        Some(
            self.window?
                .saturating_sub(super::context_input(&self.last)?),
        )
    }

    fn uncached(&self) -> Option<u64> {
        self.last["input"]
            .as_u64()?
            .checked_sub(self.last["cached"].as_u64()?)
    }

    fn total_uncached(&self) -> Option<u64> {
        self.totals[0]?.checked_sub(self.totals[2]?)
    }

    pub fn cache_price(&self) -> Option<String> {
        let custom = &self.rates[&self.model];
        let (input, read, write) = if custom["input"].is_number() {
            (
                custom["input"].as_f64()?,
                custom["cached"].as_f64()?,
                custom["cache_write"].as_f64(),
            )
        } else {
            let (provider, id) = crate::catalog::route(&self.model).split_once('/')?;
            let provider = if provider == "agy2" {
                "antigravity-cli"
            } else {
                provider
            };
            let [input, read, _, write] = crate::catalog::api_rates(
                &self.model,
                &self.pricing[provider][id]["cost"],
                self.last["input"].as_u64().unwrap_or_default(),
            )?;
            (input, read, Some(write))
        };
        if input <= 0. {
            return None;
        }
        let ratio = if read > 0. && (input / read).fract() == 0. && read < input {
            format!("1/{}", input / read)
        } else {
            format!("{}×", read / input)
        };
        let mut price = format!("read {ratio}");
        let route = crate::catalog::route(&self.model);
        if !custom["input"].is_number() && route.starts_with("openai-codex/") {
            price.push_str(" (Codex credits)");
        } else if !route.starts_with("anthropic/")
            && let Some(write) = write.filter(|n| *n > 0.)
        {
            price.push_str(&format!(", write {}×", write / input));
        }
        Some(format!("{price} vs fresh input"))
    }

    fn hit_ratio(&self) -> Option<f64> {
        let input = self.last["input"].as_u64()?;
        let cached = self.last["cached"].as_u64()?;
        (input > 0 && cached <= input).then(|| cached as f64 / input as f64)
    }

    pub fn snapshot(&self) -> Value {
        json!({"last_input":self.last["input"],"context_window":self.window,
            "remaining_at_last_request":self.remaining(),
            "cache_price":self.cache_price(),"last_cache_hit_ratio":self.hit_ratio(),
            "cache_read":self.last["cached"],"uncached_input":self.uncached(),
            "cache_write":self.last["cache_write"],"total_uncached_input":self.total_uncached()})
    }

    pub fn report(&self, model: &str) -> Value {
        let mut totals = json!({});
        for (key, value) in COUNTERS.iter().zip(self.totals) {
            totals[*key] = value.into();
        }
        totals["uncached_input"] = self.total_uncached().into();
        let mut report = json!({"model":model, "last":self.last, "total":totals, "steps":self.steps,
            "elapsed_ms":now().saturating_sub(self.started),"context_window":self.window,
            "remaining_at_last_request":self.remaining()});
        report["preferred_max_context"] = self.preferred.into();
        report["hard_context_limit"] = self.hard.into();
        if let Some(reminder) = report["last"]
            .as_object_mut()
            .and_then(|last| last.remove("context_reminder"))
        {
            report["context_reminder"] = reminder;
        }
        if let Some(price) = self.cache_price() {
            report["cache_price"] = price.into();
        }
        if self.last.is_object() {
            report["last"]["cache_hit_ratio"] = self.hit_ratio().into();
            report["last"]["uncached_input"] = self.uncached().into();
        }
        if self.steps > 0
            && let Some(cost) = self.cost
        {
            report["total_usd"] = cost.into();
        }
        if let Some(error) = self.rates.get("error") {
            report["pricing_error"] = error.clone();
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::Meter;
    use crate::{Connection, json};

    #[test]
    fn failed_tokenless_usage_does_not_wipe_meter_state() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        let mut meter = Meter::new(&db, "opus").unwrap();
        meter.record(json!({
            "input": 188_047,
            "output": 103,
            "cached": 187_674,
            "cache_write": 369,
            "reasoning": 0,
            "request_usd": 0.0425,
            "model": "opus",
        }));
        meter.record(json!({
            "cached_prefix_tokens": null,
            "context_window": 1_000_000,
            "failed": true,
            "model": "opus",
            "request_ms": 1307,
        }));
        let report = meter.report("opus");
        assert_eq!(report["steps"], 1);
        assert_eq!(report["last"]["input"], 188_047);
        assert_eq!(report["total"]["input"], 188_047);
        assert!((report["total_usd"].as_f64().unwrap() - 0.0425).abs() < 1e-9);
    }
}
