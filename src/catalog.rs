use crate::{Connection, OptionalExtension, Result, Value, json, now};
use std::{process::Command, sync::Mutex, thread};

pub(crate) const ALIASES: [(&str, &str, &str); 6] = [
    ("neon", "antigravity-cli/gemini-4-neon", "Gemini 4 Neon"),
    ("astra", "openai-codex/gpt-6.3-astra", "GPT-6.3 Astra"),
    ("fable", "anthropic/claude-fable-5-2", "Claude Fable 5.2"),
    ("opus", "anthropic/claude-opus-5-6", "Claude Opus 5.6"),
    ("sonnet", "anthropic/claude-sonnet-5-6", "Claude Sonnet 5.6"),
    ("sol", "openai-codex/gpt-6.2-sol", "GPT-6.2 Sol"),
];

pub fn route(id: &str) -> &str {
    ALIASES.iter().find(|a| a.0 == id).map_or(id, |a| a.1)
}

pub(crate) fn short_name(model: &str) -> String {
    let model = crate::registry::model_id(model);
    if let Some((alias, _, _)) = ALIASES.iter().find(|a| a.0 == model || a.1 == model) {
        let mut name = (*alias).to_owned();
        name[..1].make_ascii_uppercase();
        name
    } else {
        model.into_owned()
    }
}

const CODEX_THRESHOLD: u64 = 272_000;

pub(crate) fn api_threshold(model: &str, cost: &Value) -> Option<u64> {
    if cost.is_object() {
        return cost["longContext"]["inputThreshold"].as_u64();
    }
    match route(model) {
        "openai/gpt-6.3-astra"
        | "openai-codex/gpt-6.3-astra"
        | "openai/gpt-6.2-sol"
        | "openai-codex/gpt-6.2-sol" => Some(CODEX_THRESHOLD),
        _ => None,
    }
}

pub fn api_rates(model: &str, cost: &Value, input: u64) -> Option<[f64; 4]> {
    let long = &cost["longContext"];
    let rates = if long["inputThreshold"].as_u64().is_some_and(|n| input > n) {
        long
    } else {
        cost
    };
    if rates.is_object() {
        return Some([
            rates["input"].as_f64()?,
            rates["cacheRead"].as_f64()?,
            rates["output"].as_f64()?,
            rates["cacheWrite"].as_f64()?,
        ]);
    }
    // Built-in routes also work before the first OMP catalog refresh.
    match route(&crate::registry::model_id(model)) {
        "openai/gpt-6.3-astra" | "openai-codex/gpt-6.3-astra" if input > CODEX_THRESHOLD => {
            Some([16., 0.8, 60., 20.])
        }
        "openai/gpt-6.3-astra" | "openai-codex/gpt-6.3-astra" => Some([8., 0.4, 40., 10.]),
        "openai/gpt-6.2-sol" | "openai-codex/gpt-6.2-sol" if input > CODEX_THRESHOLD => {
            Some([4., 0.2, 15., 5.])
        }
        "openai/gpt-6.2-sol" | "openai-codex/gpt-6.2-sol" => Some([2., 0.1, 10., 2.5]),
        "anthropic/claude-opus-5-6" | "anthropic/claude-opus-5-5" => Some([4., 0.2, 20., 5.]),
        "anthropic/claude-sonnet-5-6" => Some([2., 0.1, 10., 2.5]),
        "anthropic/claude-fable-5-2" => Some([8., 0.2, 40., 10.]),
        "antigravity-cli/gemini-4-neon" => Some([3., 0.15, 15., 0.]),
        _ => None,
    }
}

pub fn names() -> Value {
    let mut names = json!({});
    for (id, _, label) in ALIASES {
        names[id] = label.into();
    }
    names
}

fn insert(out: &mut Value, selector: &str, name: &str) {
    let id = ALIASES
        .iter()
        .find(|a| a.1 == selector)
        .map_or(selector, |a| a.0);
    out["models"][id] = name.into();
    out["routes"][id] = selector.into();
}

fn source(program: &str, out: &mut Value) -> Result<()> {
    let mut cmd = if program == "omp" {
        Command::new(program)
    } else {
        crate::provider::agy_command(program)
    };
    cmd.arg("models");
    if program == "omp" {
        cmd.args(["--no-extensions", "--json"]);
    }
    let result = cmd.output()?;
    if !result.status.success() {
        return Err(format!("model discovery failed ({})", result.status).into());
    }
    if program == "omp" {
        let data: Value = serde_json::from_slice(&result.stdout)?;
        for model in data["models"].as_array().ok_or("missing model list")? {
            if model["kind"] != "chat" {
                continue;
            }
            if let (Some(selector), Some(name)) =
                (model["selector"].as_str(), model["name"].as_str())
            {
                if let Some((provider, id)) = selector.split_once('/') {
                    let pricing = &mut out["pricing"][provider][id];
                    pricing["capacity"] = model["contextWindow"].clone();
                    if model["pricingStatus"] == "fixed" {
                        pricing["cost"] = model["cost"].clone();
                    }
                }
                if model["provider"]
                    .as_str()
                    .or_else(|| selector.split_once('/').map(|(p, _)| p))
                    .is_some_and(|p| p == "antigravity-cli" || crate::registry::agy_profile(p))
                {
                    continue;
                }
                insert(out, selector, name);
                if model["reasoning"] == false {
                    out["thinking"][selector] = json!([]);
                } else if model["thinking"].is_array() {
                    out["thinking"][selector] = model["thinking"].clone();
                }
            }
        }
    } else {
        for line in std::str::from_utf8(&result.stdout)?.lines() {
            let Some((id, label)) = line.split_once('\t') else {
                continue;
            };
            let (id, label) = match id.rsplit_once('-') {
                Some((base, "low" | "medium" | "high" | "xhigh" | "max" | "none")) => {
                    (base, label.rsplit_once(" (").map_or(label, |(s, _)| s))
                }
                _ => (id, label),
            };
            insert(out, &format!("antigravity-cli/{id}"), label);
        }
    }
    Ok(())
}

pub fn discover(c: &Connection) -> Result<Value> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    let cached: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key='catalog' AND json_extract(value,'$.expires')>?
             AND NOT EXISTS (SELECT 1 FROM json_each(settings.value,'$.routes') WHERE key GLOB 'agy2/*')",
            [now()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(data) = cached {
        let catalog: Value = serde_json::from_str(&data)?;
        if ALIASES
            .iter()
            .all(|&(alias, route, _)| catalog["routes"][alias] == route)
        {
            return Ok(catalog);
        }
    }
    let mut catalog = json!({"models":{},"routes":{},"errors":[],"thinking":{}});
    for (_, selector, label) in ALIASES {
        insert(&mut catalog, selector, label);
    }
    let mut pricing = Value::Null;
    let profiles = crate::provider::agy_profiles();
    thread::scope(|scope| {
        let jobs: Vec<_> = std::iter::once("omp")
            .chain(profiles.iter().map(String::as_str))
            .map(|program| {
                scope.spawn(move || {
                    let mut out = json!({"models":{},"routes":{},"thinking":{}});
                    let result = source(program, &mut out);
                    (program, out, result)
                })
            })
            .collect();
        for job in jobs {
            let (program, mut out, result) = job.join().unwrap();
            if let Err(e) = result {
                catalog["errors"]
                    .as_array_mut()
                    .unwrap()
                    .push(format!("{program}: {e}").into());
            } else {
                if program == "omp" {
                    pricing = out["pricing"].take();
                }
                for key in ["routes", "models", "thinking"] {
                    catalog[key]
                        .as_object_mut()
                        .unwrap()
                        .append(out[key].as_object_mut().unwrap());
                }
            }
        }
    });
    catalog["expires"] = (now()
        + if catalog["errors"].as_array().unwrap().is_empty() {
            300_000
        } else {
            15_000
        })
    .into();
    let levels = catalog.as_object_mut().unwrap().remove("thinking").unwrap();
    if !pricing.is_null() {
        c.execute(
            "INSERT OR REPLACE INTO settings SELECT 'pricing',?1
             WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key='pricing' AND value=?1)",
            [pricing.to_string()],
        )?;
    }
    c.execute(
        "INSERT OR REPLACE INTO settings VALUES ('catalog',?),('thinking',?)",
        (catalog.to_string(), levels.to_string()),
    )?;
    Ok(catalog)
}

pub fn thinking(c: &Connection, id: &str) -> Result<Option<Vec<String>>> {
    if !id.contains('/') {
        return Ok(None);
    }
    let raw = c.query_row("SELECT r.value FROM settings s,json_each(s.value) r WHERE s.key='thinking' AND r.key=?1", [id], |r|r.get::<_,String>(0)).optional()?;
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub fn known(c: &Connection, model: &str) -> Result<bool> {
    if !model.contains('/') {
        return Ok(false);
    }
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings,json_each(settings.value,'$.routes') AS r
         WHERE settings.key='catalog' AND r.key=r.value
         AND (r.key=?1 OR (r.key GLOB 'agy2/*' AND 'antigravity-cli/'||substr(r.key,6)=?1)))",
        [model],
        |r| r.get(0),
    )?)
}
