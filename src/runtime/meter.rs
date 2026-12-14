use crate::{home, now};
use serde_json::{Value, json};
use std::{fs, io};

pub(super) struct Meter {
    rates: Value,
    last: Value,
    totals: [u64; 5],
    cost: Option<f64>,
    started: i64,
    steps: usize,
}

const COUNTERS: [&str; 5] = ["input", "output", "cached", "cache_write", "reasoning"];

impl Meter {
    pub fn new() -> Self {
        let rates = match fs::read(home().join("pricing.json")) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).unwrap_or_else(|e| json!({"error":e.to_string()}))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(e) => json!({"error":e.to_string()}),
        };
        Self {
            rates,
            last: Value::Null,
            totals: [0; 5],
            cost: Some(0.0),
            started: now(),
            steps: 0,
        }
    }

    pub fn start(&mut self, time: i64) {
        self.started = time;
    }

    pub fn record(&mut self, usage: Value) {
        let mut tokens = [0; 5];
        for (i, key) in COUNTERS.iter().enumerate() {
            tokens[i] = usage[*key].as_u64().unwrap_or_default();
            self.totals[i] += tokens[i];
        }
        let model = usage["model"].as_str().unwrap_or_default();
        let rates = &self.rates[model];
        let [input, output, cached, written, _] = tokens;
        let uncached = input.saturating_sub(cached + written);
        for (key, n) in [
            ("input", uncached),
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
        self.last = usage;
        self.steps += 1;
    }

    pub fn report(&self, model: &str) -> Value {
        let mut totals = json!({});
        for (key, value) in COUNTERS.iter().zip(self.totals) {
            totals[*key] = value.into();
        }
        let mut report = json!({"model":model, "last":self.last, "total":totals, "steps":self.steps,
            "elapsed_ms":now().saturating_sub(self.started)});
        if let Some(window) = self.rates[model]["context"].as_u64() {
            report["context_window"] = window.into();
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
