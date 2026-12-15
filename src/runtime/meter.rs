use crate::{home, now};
use serde_json::{Value, json};
use std::{fs, io};

pub(super) struct Meter {
    rates: Value,
    pub(super) last: Value,
    pub(super) writes_by_ttl: Value,
    totals: [Option<u64>; 5],
    window: Option<u64>,
    pub(super) preferred: u64,
    route_cost: Value,
    model: String,
    cost: Option<f64>,
    started: i64,
    steps: usize,
}

const COUNTERS: [&str; 5] = ["input", "output", "cached", "cache_write", "reasoning"];

// OMP 19.6.1 `models --json`, by the deployed provider, not the model name alone.
pub(super) fn catalog(model: &str) -> Option<(u64, &'static str)> {
    const CODEX: &str = "Codex subscription, no context surcharge. Only direct OpenAI API input above 272,000 tokens including cache costs 2× input/cache and 1.5× output";
    match crate::catalog::route(model) {
        "openai-codex/gpt-6.3-astra" => Some((922_000, CODEX)),
        "openai-codex/gpt-6.2-sol" => Some((500_000, CODEX)),
        "anthropic/claude-opus-5-5" | "anthropic/claude-fable-5-2" => {
            Some((1_000_000, "Anthropic: no context surcharge listed"))
        }
        "antigravity-cli/gemini-4-neon" | "agy2/gemini-4-neon" => {
            Some((1_048_576, "Antigravity: no context surcharge listed"))
        }
        _ => None,
    }
}

impl Meter {
    pub(super) fn near_limit(&self) -> bool {
        self.last["input"]
            .as_u64()
            .is_some_and(|n| n >= self.preferred * 9 / 10)
    }
    pub fn new(db: &rusqlite::Connection, model: &str) -> crate::Result<Self> {
        let rates = match fs::read(home().join("pricing.json")) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).unwrap_or_else(|e| json!({"error":e.to_string()}))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(e) => json!({"error":e.to_string()}),
        };
        let mut window = rates[model]["context"]
            .as_u64()
            .or_else(|| catalog(model).map(|v| v.0));
        let mut route_cost = Value::Null;
        if let Some((provider, id)) = crate::catalog::route(model).split_once('/') {
            let provider = if provider == "agy2" {
                "antigravity-cli"
            } else {
                provider
            };
            let raw:Option<String> = db.query_row("SELECT (SELECT m.value FROM settings s,json_each(s.value) p,json_each(p.value) m WHERE s.key='pricing' AND p.key=? AND m.key=?)", [provider,id], |row|row.get(0))?;
            if let Some(raw) = raw {
                let mut entry: Value = serde_json::from_str(&raw)?;
                window = window.or_else(|| entry["capacity"].as_u64());
                route_cost = entry["cost"].take();
            }
        }
        let preferred = u64::from(super::preferred_context(db)?) * 1000;
        Ok(Self {
            window,
            preferred: preferred.min(window.unwrap_or(u64::MAX)),
            model: model.into(),
            route_cost,
            rates,
            last: Value::Null,
            writes_by_ttl: Value::Null,
            totals: [Some(0); 5],
            cost: Some(0.0),
            started: now(),
            steps: 0,
        })
    }

    pub fn start(&mut self, time: i64) {
        self.started = time;
    }

    pub fn record(&mut self, usage: Value) {
        let tokens = COUNTERS.map(|key| usage[key].as_u64());
        for (total, count) in self.totals.iter_mut().zip(tokens) {
            *total = total.zip(count).map(|(sum, n)| sum + n);
        }
        if let [Some(input), Some(output), Some(cached), Some(written), _] = tokens {
            let model = usage["model"].as_str().unwrap_or_default();
            let rates = &self.rates[model];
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
        } else {
            self.cost = None;
        }
        self.writes_by_ttl = usage["cttl"].clone();
        self.last = usage;
        self.steps += 1;
    }

    fn remaining(&self) -> Option<u64> {
        Some(self.window?.saturating_sub(self.last["input"].as_u64()?))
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
            let [input, read, _, write] = crate::catalog::api_rates(
                &self.model,
                &self.route_cost,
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
        if !custom["input"].is_number()
            && crate::catalog::route(&self.model).starts_with("anthropic/")
        {
            price.push_str(", 5m write 1.25×, 1h write 2×");
        } else if let Some(write) = write.filter(|n| *n > 0.) {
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
            "last_cache_writes_by_ttl":self.writes_by_ttl,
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
        if self.near_limit() {
            report["context_reminder"]=format!("Compact redundant history toward <{} tokens. Keep all user messages, objectives, key facts and open work.",self.preferred/3).into();
        }
        if let Some(price) = self.cache_price() {
            report["cache_price"] = price.into();
        }
        if self.last.is_object() {
            report["last"]["cache_hit_ratio"] = self.hit_ratio().into();
            if !self.writes_by_ttl.is_null() {
                report["last"].as_object_mut().unwrap().remove("cttl");
                report["last"]["cache_writes_by_ttl"] = self.writes_by_ttl.clone();
            }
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
