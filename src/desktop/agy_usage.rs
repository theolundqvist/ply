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

pub(crate) fn from_file(path: &Path, before_ms: i64) -> Result<Option<Value>> {
    let Ok(db) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Ok(None);
    };
    db.busy_timeout(std::time::Duration::ZERO)?;
    // Planner steps mirror gen_metadata usage; checkpoints have their own billable responses.
    let Ok(mut steps) = db.prepare("SELECT metadata FROM steps WHERE step_type IN (15,23)") else {
        return Ok(None);
    };
    let Ok(mut generations) = db.prepare("SELECT data FROM gen_metadata WHERE idx=?") else {
        return Ok(None);
    };
    let mut rows = steps.query([])?;
    let mut models = std::collections::BTreeMap::new();
    while let Some(row) = rows.next()? {
        let Some((_, [created, usage, source])) =
            fields(row.get_ref(0)?.as_blob()?, [], [1, 9, 20])
        else {
            return Ok(None);
        };
        if usage.is_empty() {
            continue;
        }
        if before_ms != i64::MAX {
            let Some(([seconds, nanos], _)) = fields(created, [1, 2], []) else {
                return Ok(None);
            };
            if seconds == 0 {
                return Ok(None);
            }
            let time = seconds
                .saturating_mul(1000)
                .saturating_add(nanos / 1_000_000);
            if time >= before_ms as u64 {
                continue;
            }
        }
        let Some(([id, input, output, write, read], _)) = fields(usage, [1, 2, 3, 4, 5], []) else {
            return Ok(None);
        };
        if [input, read, write, output] == [0; 4] {
            continue;
        }
        if id == 0 {
            return Ok(None);
        }
        let totals = match models.entry(id) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let Some(([index], _)) = fields(source, [3], []) else {
                    return Ok(None);
                };
                let mut generation = generations.query([index])?;
                let Some(row) = generation.next()? else {
                    return Ok(None);
                };
                let Some(name) = response_model(row.get_ref(0)?.as_blob()?, id) else {
                    return Ok(None);
                };
                e.insert((format!("antigravity-cli/{name}"), [0u64; 4]))
            }
        };
        for (total, count) in totals.1.iter_mut().zip([input, read, write, output]) {
            *total = total.checked_add(count).ok_or("AGY usage overflow")?;
        }
    }
    let mut groups = Vec::with_capacity(models.len());
    for (model, [fresh, cached, cache_write, output]) in models.into_values() {
        let input = fresh
            .checked_add(cached)
            .and_then(|n| n.checked_add(cache_write))
            .ok_or("AGY usage overflow")?;
        groups.push(json!({"input":input,"cached":cached,"cache_write":cache_write,"output":output,"model":model}));
    }
    if groups.len() <= 1 {
        return Ok(groups.pop());
    }
    Ok(Some(json!({"by_model":groups})))
}
