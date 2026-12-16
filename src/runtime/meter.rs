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
}

const COUNTERS: [&str; 5] = ["input", "output", "cached", "cache_write", "reasoning"];

impl Meter {
    pub(super) fn reminder(&self, usage: &Value) -> Option<String> {
        let input = usage["input"].as_u64()?;
        if input >= self.hard {
            return Some(format!(
                "Hard context limit reached ({input}/{} tokens). Compact now with context list, replace and drop before continuing. Preserve user requests, decisions and open work.",
                self.hard
            ));
        }
        (input >= self.preferred * 9 / 10)
            .then(|| "do what is long term cheapest and best".to_owned())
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
        if let Some(reminder) = self.reminder(&self.last) {
            result["context_reminder"] = reminder.into();
        }
        result
    }

    pub fn record(&mut self, mut usage: Value) {
        let tokens = COUNTERS.map(|key| usage[key].as_u64());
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
        if let Some(fields) = usage.as_object_mut() {
            fields.remove("cttl");
        }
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
        if let Some(reminder) = self.reminder(&self.last) {
            report["last"]
                .as_object_mut()
                .unwrap()
                .remove("context_reminder");
            report["context_reminder"] = reminder.into();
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
