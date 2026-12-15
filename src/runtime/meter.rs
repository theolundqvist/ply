use crate::{home, now};
use serde_json::{Value, json};
use std::{fs, io};

pub(super) struct Meter {
    rates: Value,
    pub(super) last: Value,
    totals: [Option<u64>; 5],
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
            totals: [Some(0); 5],
            cost: Some(0.0),
            started: now(),
            steps: 0,
        }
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
        if let Some(window) = self.rates[model]["context"]
            .as_u64()
            .or_else(|| catalog(model).map(|(window, _)| window))
        {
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
