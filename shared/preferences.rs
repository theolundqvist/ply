//! The desktop owns the typed schema. The daemon stores data only, and merges
//! independent edits so a stale laptop can't replace another laptop's catalog.
use serde_json::{Value, json};

pub const LIMIT: usize = 4 * 1024 * 1024;
pub const LAYOUT_LIMIT: usize = 64 * 1024;
pub const MAPS: &[&str] = &[
    "shortcuts",
    "projects",
    "filters",
    "status_bar",
    "chat_visibility",
];

pub fn apply(target: &mut Value, changes: &Value) -> Result<(), &'static str> {
    for (field, change) in changes.as_object().ok_or("Expected preference changes")? {
        if MAPS.contains(&field.as_str()) {
            let entries = change.as_object().ok_or("Expected a preference map")?;
            if target[field].is_null() {
                target[field] = json!({});
            }
            let map = target[field]
                .as_object_mut()
                .ok_or("Invalid preference map")?;
            for (key, value) in entries {
                if value.is_null() {
                    map.remove(key);
                } else {
                    map.insert(key.clone(), value.clone());
                }
            }
        } else {
            target[field] = change.clone();
        }
    }
    Ok(())
}

pub fn validate(data: &Value) -> Result<(), &'static str> {
    if !data.is_object()
        || data.to_string().len() > LIMIT
        || !data["model"].is_string()
        || !data["effort"].is_string()
        || !data["folder"].is_string()
        || data
            .get("font_family")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.len() <= 256))
        || !data["font"]
            .as_u64()
            .is_some_and(|n| (1..=256).contains(&n))
        || !data["spacing"]
            .as_u64()
            .is_some_and(|n| (50..=1000).contains(&n))
        || data.get("sidebar_mode").is_some_and(|v| !v.is_boolean())
        || data
            .get("sidebar")
            .is_some_and(|v| !matches!(v.as_u64(), Some(140..=480)))
        || data
            .get("status_bar_scale")
            .is_some_and(|v| !v.as_u64().is_some_and(|n| (50..=300).contains(&n)))
        || data.get("tool_view").is_some_and(|v| {
            !matches!(
                v.as_str(),
                Some("Full" | "Inputs" | "Calls" | "Grouped" | "Quiet")
            )
        })
        || data
            .get("emphasize_final_answers")
            .is_some_and(|v| !v.is_boolean())
        || data
            .get("center_zoomed_chat")
            .is_some_and(|v| !v.is_boolean())
        || data
            .get("chat_width")
            .is_some_and(|v| !matches!(v.as_u64(), Some(0 | 400..=4000)))
        || [
            "title_case_chats",
            "show_live_activity",
            "show_latest_button",
            "mark_read_immediately",
            "show_idle_status",
            "show_unread_divider",
            "context_ring",
        ]
        .iter()
        .any(|key| data.get(*key).is_some_and(|v| !v.is_boolean()))
        || data
            .get("collapsed_activity")
            .is_some_and(|v| !v["subagents"].is_boolean() || !v["tools"].is_boolean())
        || data.get("pr_all_sessions").is_some_and(|v| !v.is_boolean())
        || data.get("notify").is_some_and(|v| !v.is_boolean())
        || data
            .get("automatic_notifications")
            .is_some_and(|v| !v.is_boolean())
        || data
            .get("notification_minutes")
            .is_some_and(|v| !matches!(v.as_u64(), Some(0 | 1 | 2 | 5 | 10 | 255)))
        || data
            .get("collapse_updates")
            .is_some_and(|v| !v.is_boolean())
        || !data["reopen"].is_boolean()
        || !data["metrics"].is_boolean()
        || data.get("favorites").is_some_and(|v| {
            !v.as_array()
                .is_some_and(|items| items.iter().all(Value::is_string))
        })
        || data.get("colours").is_some_and(|v| {
            !v.as_array().is_some_and(|items| {
                items.len() == 5
                    && items
                        .iter()
                        .all(|n| n.as_u64().is_some_and(|n| n <= 0xffffff))
            })
        })
        || data
            .get("zoom_steps")
            .is_some_and(|v| !v.as_i64().is_some_and(|n| (-4..=10).contains(&n)))
        || data.get("session_groups").is_some_and(|v| {
            ["order", "closed"].iter().any(|k| {
                !v[*k]
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
        })
        || data["extensions"].to_string().len() > LAYOUT_LIMIT
    {
        return Err("Invalid or oversized desktop preferences");
    }
    for &field in MAPS {
        if field == "chat_visibility" && data.get(field).is_none() {
            continue;
        }
        let map = data[field].as_object().ok_or("Invalid preference map")?;
        if map.len() > 4096
            || map.iter().any(|(key, v)| {
                key.len() > 4096
                    || match field {
                        "shortcuts" => !v.as_str().is_some_and(|s| {
                            s.len() <= 128 && (1..=2).contains(&s.split_whitespace().count())
                        }),
                        "projects" => {
                            !key.starts_with('/')
                                || !v["name"].is_string()
                                || !v["icon"].is_string()
                                || (!v["logo"].is_null()
                                    && !v["logo"].as_str().is_some_and(|s| s.len() <= 64 * 1024))
                        }
                        "status_bar" => !v.is_boolean(),
                        "chat_visibility" => {
                            key.is_empty()
                                || !matches!(
                                    v.as_str(),
                                    Some(
                                        "Full"
                                            | "Inputs"
                                            | "Calls"
                                            | "Grouped"
                                            | "Quiet"
                                            | "Answers"
                                    )
                                )
                        }
                        _ => !v.is_string(),
                    }
            })
        {
            return Err("Invalid desktop preference entry");
        }
    }
    Ok(())
}
