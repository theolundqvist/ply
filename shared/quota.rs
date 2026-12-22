pub const INTERVAL: i64 = 300_000;
pub const MAX_GAP: i64 = 3 * INTERVAL;

pub fn expired(fetched: i64, reset: Option<i64>, now: i64) -> bool {
    reset.is_some_and(|t| fetched < t && t <= now)
}

pub fn stale(fetched: i64, reset: Option<i64>, now: i64) -> bool {
    now - fetched > MAX_GAP || expired(fetched, reset, now)
}
