use crate::{Connection, Result, Value, json};
use rusqlite::OpenFlags;
use std::{
    env,
    path::{Path, PathBuf},
};

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Some(value);
        }
    }
    None
}

// Read selected protobuf fields without deserializing prompts or tool payloads.
fn fields<const N: usize, const B: usize>(
    mut bytes: &[u8],
    numbers: [u64; N],
    blobs: [u64; B],
) -> Option<([u64; N], [&[u8]; B])> {
    let mut values = [0; N];
    let mut parts = [&[][..]; B];
    while !bytes.is_empty() {
        let tag = varint(&mut bytes)?;
        let field = tag >> 3;
        let size = match tag & 7 {
            0 => {
                let value = varint(&mut bytes)?;
                if let Some(i) = numbers.iter().position(|&n| n == field) {
                    values[i] = value;
                }
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let (part, rest) = bytes.split_at_checked(size)?;
        if tag & 7 == 2
            && let Some(i) = blobs.iter().position(|&n| n == field)
        {
            parts[i] = part;
        }
        bytes = rest;
    }
    Some((values, parts))
}

fn response_model(data: &[u8], model: u64) -> Option<&str> {
    let (_, [chat]) = fields(data, [], [1])?;
    let ([id], [name]) = fields(chat, [3], [19])?;
    if id != model || name.is_empty() {
        return None;
    }
    let name = std::str::from_utf8(name).ok()?;
    Some(match name.rsplit_once('-') {
        Some((base, "low" | "medium" | "high" | "xhigh" | "max" | "none")) => base,
        _ => name,
    })
}

pub(super) fn imported(
    external: &str,
    before_ms: i64,
    profile: Option<&str>,
    native: bool,
) -> Result<Option<Value>> {
    if external.is_empty() || external.contains('/') || before_ms <= 0 {
        return Ok(None);
    }
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME missing")?).join(".gemini");
    let file = format!("conversations/{external}.db");
    if let Some(profile) = profile.filter(|p| crate::registry::agy_profile(p)) {
        let local = home
            .join(crate::provider::agy_directory(profile))
            .join(&file);
        if profile == "agy2" && native && (crate::provider::agy2_shared() || !local.is_file()) {
            return from_file(&home.join("antigravity-cli").join(file), before_ms);
        }
        return from_file(&local, before_ms);
    }
    for dir in ["antigravity-cli", "antigravity-cli-2"] {
        let path = home.join(dir).join(&file);
        if path.is_file() {
            return from_file(&path, before_ms);
        }
    }
    for profile in crate::provider::agy_profiles() {
        if !matches!(profile.as_str(), "agy" | "agy2") {
            let path = home
                .join(crate::provider::agy_directory(&profile))
                .join(&file);
            if path.is_file() {
                return from_file(&path, before_ms);
            }
        }
    }
    Ok(None)
}

fn from_file(path: &Path, before_ms: i64) -> Result<Option<Value>> {
    collect(path, before_ms, |_, _, _| Ok(()))
}

pub(crate) fn usage(model: &str, [input, cached, cache_write, output]: [u64; 4]) -> Value {
    json!({"input":input,"cached":cached,"cache_write":cache_write,"output":output,"model":model})
}

pub(crate) fn collect(
    path: &Path,
    before_ms: i64,
    mut receive: impl FnMut(Option<i64>, &str, [u64; 4]) -> Result<()>,
) -> Result<Option<Value>> {
    let mut models = std::collections::BTreeMap::<String, [u64; 4]>::new();
    let complete = calls(path, before_ms, |time, model, counts| {
        let totals = match models.get_mut(model) {
            Some(totals) => totals,
            None => models.entry(model.into()).or_default(),
        };
        for (total, count) in totals.iter_mut().zip(counts) {
            *total = total.checked_add(count).ok_or("AGY usage overflow")?;
        }
        receive(time, model, counts)
    })?;
    if !complete && models.is_empty() {
        return Ok(None);
    }
    let mut groups: Vec<_> = models
        .into_iter()
        .map(|(model, counts)| usage(&model, counts))
        .collect();
    if !complete {
        groups.push(json!({"tokensMissing":true}));
    }
    if groups.len() <= 1 {
        return Ok(groups.pop());
    }
    Ok(Some(json!({"by_model":groups})))
}

pub(crate) fn calls(
    path: &Path,
    before_ms: i64,
    mut receive: impl FnMut(Option<i64>, &str, [u64; 4]) -> Result<()>,
) -> Result<bool> {
    let Ok(db) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Ok(false);
    };
    db.busy_timeout(std::time::Duration::ZERO)?;
    // Planner steps mirror gen_metadata usage; checkpoints have their own billable responses.
    let sql = if db.column_exists(None, "steps", "idx").unwrap_or(false) {
        "SELECT metadata FROM steps WHERE step_type IN (15,23) ORDER BY idx"
    } else {
        "SELECT metadata FROM steps WHERE step_type IN (15,23)"
    };
    let Ok(mut steps) = db.prepare(sql) else {
        return Ok(false);
    };
    let mut generations = db.prepare("SELECT data FROM gen_metadata WHERE idx=?").ok();
    let mut rows = steps.query([])?;
    let mut names = std::collections::HashMap::<u64, String>::new();
    let mut complete = true;
    while let Some(row) = rows.next()? {
        let Some((_, [created, usage, source])) = row
            .get_ref(0)?
            .as_blob_or_null()?
            .and_then(|bytes| fields(bytes, [], [1, 9, 20]))
        else {
            complete = false;
            continue;
        };
        if usage.is_empty() {
            continue;
        }
        let time = fields(created, [1, 2], []).and_then(|([seconds, nanos], _)| {
            let ms = seconds.checked_mul(1000)?.checked_add(nanos / 1_000_000)?;
            i64::try_from(ms).ok().filter(|t| *t > 0)
        });
        if before_ms != i64::MAX {
            let Some(time) = time else {
                complete = false;
                continue;
            };
            if time >= before_ms {
                continue;
            }
        }
        let Some(([id, fresh, output, write, read], _)) = fields(usage, [1, 2, 3, 4, 5], []) else {
            complete = false;
            continue;
        };
        if [fresh, read, write, output] == [0; 4] {
            continue;
        }
        let input = fresh
            .checked_add(read)
            .and_then(|n| n.checked_add(write))
            .ok_or("AGY usage overflow")?;
        if id != 0
            && let std::collections::hash_map::Entry::Vacant(entry) = names.entry(id)
            && let Some(query) = &mut generations
            && let Some(([index], _)) = fields(source, [3], [])
            && let Some(row) = query.query([index])?.next()?
            && let Some(model) = response_model(row.get_ref(0)?.as_blob()?, id)
        {
            entry.insert(format!("antigravity-cli/{model}"));
        }
        let model = names.get(&id).map_or("", String::as_str);
        receive(time, model, [input, read, write, output])?;
    }
    Ok(complete)
}
