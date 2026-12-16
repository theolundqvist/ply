use super::*;
use std::{
    sync::{
        Mutex,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
    time::Instant,
};

// Only the desktop asks for this. A slow or unavailable judge must never
// hold up a desktop poll, let alone the agent producing the events.
static LABELS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);
static REQUESTS: LazyLock<Option<SyncSender<Vec<String>>>> = LazyLock::new(|| {
    let (tx, rx) = sync_channel(1);
    thread::Builder::new()
        .name("session states".into())
        .spawn(move || worker(rx))
        .ok()?;
    Some(tx)
});

pub(crate) fn indicators(opened: &Value, visible: &[Value]) -> Value {
    let ids: Vec<_> = opened
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .cloned()
        .chain(
            visible
                .iter()
                .take(200)
                .filter_map(|v| v.as_str().map(str::to_owned)),
        )
        .collect();
    let mut result = json!({});
    if ids.is_empty() {
        return result;
    }
    if let Ok(guard) = LABELS.lock()
        && let Some(map) = guard.as_ref()
    {
        for id in &ids {
            if let Some(value) = map.get(id) {
                result[id] = value.clone();
            }
        }
    }
    if let Some(tx) = REQUESTS.as_ref() {
        let _ = tx.try_send(ids);
    }
    result
}

fn worker(rx: Receiver<Vec<String>>) {
    let Ok(db) = Connection::open_with_flags(
        home().join("sessions.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return;
    };
    let cache = cache_db();
    let mut retry = Instant::now();
    while let Ok(ids) = rx.recv() {
        let mut labels = HashMap::new();
        // Refresh everyone locally even on a cold cache. Limit each pass to
        // one network call, after all SQLite read transactions have closed.
        let mut missing = None;
        for id in ids {
            if labels.contains_key(&id) {
                continue;
            }
            let Ok(mut view) = snapshot(&db, Some(&id), 1, now()) else {
                continue;
            };
            let Some(mut row) = view.rows.pop() else {
                continue;
            };
            let label = view.replies.into_iter().next().and_then(|(key, reply)| {
                let label = cached_label(cache.as_ref(), &key);
                if label.is_none() && missing.is_none() {
                    missing = Some((key, reply));
                }
                label
            });
            resolve_label(&mut row, label.as_deref());
            let notice = row["reply_seq"]
                .as_i64()
                .or_else(|| crate::desktop::notice(&db, &id).ok());
            labels.insert(
                id,
                json!({"notice":notice,"state":row["state"],"runtime":row["runtime"],"updated":row["updated"]}),
            );
        }
        if let Ok(mut map) = LABELS.lock() {
            *map = Some(labels);
        }
        if let (Some((key, reply)), Some(cache)) = (missing, cache.as_ref())
            && Instant::now() >= retry
            && enabled(&db)
        {
            if let Some(label) = judge(&reply) {
                let _ = cache.execute("INSERT OR REPLACE INTO verdict VALUES(?,?)", (key, label));
            } else {
                retry = Instant::now() + Duration::from_secs(60);
            }
        }
        thread::sleep(Duration::from_millis(400));
    }
}
