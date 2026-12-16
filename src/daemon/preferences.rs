use super::*;
#[path = "../../shared/preferences.rs"]
mod wire;

fn saved(c: &Connection) -> Result<Option<Value>> {
    let data: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key='desktop_preferences'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    data.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}

pub(super) fn load(c: &Connection) -> Result<Value> {
    let saved = saved(c)?;
    let mut reply = json!({"chat_visibility_patch":true});
    if saved.is_none() {
        // Pre-migration workspaces already publish the catalog for iOS.
        let projects: Option<String> = c
            .query_row(
                "SELECT json_extract(state,'$.projects') FROM workspace
             WHERE id=1 AND json_valid(state) AND json_type(state,'$.projects')='object'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(s) = projects.filter(|s| s.len() <= wire::LIMIT) {
            reply["projects"] = serde_json::from_str(&s).unwrap_or_default();
        }
    }
    reply["saved"] = saved.unwrap_or_default();
    let path = home().join("extensions.json");
    if let Ok(file) = fs::File::open(path) {
        use std::io::Read;
        let mut bytes = vec![];
        if file
            .take(wire::LAYOUT_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() <= wire::LAYOUT_LIMIT
        {
            reply["extensions"] = serde_json::from_slice(&bytes).unwrap_or_default();
        }
    }
    Ok(reply)
}

pub(super) fn save(c: &mut Connection, mut q: Value) -> Result<Value> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Only the first import wins, even if two clients saw an empty daemon.
    let mut data = saved(&tx)?.unwrap_or_else(|| q["seed"].take());
    if !data.is_object() {
        return Err("Missing desktop preferences; reconnect to reload".into());
    }
    wire::apply(&mut data, &q["changes"])?;
    wire::validate(&data)?;
    tx.execute(
        "INSERT OR REPLACE INTO settings VALUES('desktop_preferences',?)",
        [data.to_string()],
    )?;
    tx.commit()?;
    Ok(data)
}
