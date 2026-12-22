use super::{
    BTreeMap, Connection, INTERVAL, PathBuf, Reading, Recorder, Result, Value, WEEK, WINDOWS, env,
    freshness::{MAX_GAP, expired, stale},
    json,
};
use std::{collections::BTreeSet, fs, io};

fn millis(value: &Value) -> Option<i64> {
    value
        .as_f64()
        .filter(|&t| t > 0.0)
        .map(|t| (t * 1000.0).round() as i64)
}

pub(super) fn seed(rec: &mut Recorder<'_>, now: i64, errors: &mut Vec<String>) -> Result<()> {
    let Some(home) = env::var_os("HOME") else {
        return Ok(());
    };
    let dir = PathBuf::from(home).join(".paseo/usage-history");
    let c = rec.c;
    let mut tick = c.prepare("INSERT OR IGNORE INTO quota_ticks(time) VALUES(?)")?;
    for days in 0..=7 {
        let date: String = c.query_row(
            "SELECT date(?/1000,'unixepoch')",
            [now - days * 86_400_000],
            |r| r.get(0),
        )?;
        let data = match fs::read(dir.join(format!("{date}.jsonl"))) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                errors.push(format!("Could not read usage history for {date}"));
                continue;
            }
        };
        for line in data.split(|&b| b == b'\n') {
            let Ok(row) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let Some(time) = millis(&row["time"]) else {
                continue;
            };
            let Some(series) = row["series"].as_array() else {
                continue;
            };
            if !(now - WEEK..now).contains(&time)
                || series.len() != 3
                || !series.iter().all(Value::is_object)
                || tick.execute([time])? == 0
            {
                continue;
            }
            for (kind, accounts) in series.iter().enumerate() {
                for (id, value) in accounts.as_object().unwrap() {
                    if id.len() != 24 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                        continue;
                    }
                    let account = rec.account(WINDOWS[kind].0, id)?;
                    let double = kind == 0 && series[2].get(id).is_none();
                    rec.record(
                        time,
                        kind,
                        account,
                        Reading {
                            fetched: millis(&value["fetched"]).unwrap_or(0),
                            left: value["used"]
                                .as_f64()
                                .filter(|v| (0.0..=1.0).contains(v))
                                .map(|v| 1.0 - v),
                            reset: millis(&value["reset"]),
                            weight: if double { 2 } else { 1 },
                            disabled: false,
                        },
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Curve {
    credits: BTreeMap<i64, u32>,
    latest: BTreeMap<i64, (i64, Reading)>,
    points: Vec<Value>,
    resets: BTreeSet<i64>,
    signed_out: BTreeMap<i64, i64>,
    previous: Vec<(i64, std::ops::Range<i64>)>,
}

impl Curve {
    fn observe(&mut self, time: i64, num: i64, reading: Reading) {
        if let Some((_, before)) = self.latest.get(&num) {
            if (reading.left.is_none() && !reading.disabled) || reading.fetched < before.fetched {
                return;
            }
            if let Some(reset) = before.reset
                && reading.fetched > before.fetched
            {
                if expired(before.fetched, before.reset, reading.fetched) {
                    self.resets.insert(reset);
                } else if reading.fetched < reset
                    && before.left.is_some()
                    && reading.left > before.left
                {
                    self.resets.insert(reading.fetched);
                }
            }
        } else if let Some(reset) = reading.reset
            && reset <= reading.fetched
        {
            self.resets.insert(reset);
        }
        self.latest.insert(num, (time, reading));
    }

    fn point(&mut self, time: i64) {
        let mut total = None;
        for (num, (t, r)) in &self.latest {
            if r.disabled {
                continue;
            }
            let Some(left) = r
                .left
                .filter(|_| *t == time && !stale(r.fetched, r.reset, time))
            else {
                // A signed-out account leaves the total instead of ending the curve.
                if self.signed_out.get(num).is_some_and(|&t| t <= time)
                    || self
                        .previous
                        .iter()
                        .any(|(id, span)| id == num && span.contains(&time))
                {
                    continue;
                }
                total = None;
                break;
            };
            total = Some(total.unwrap_or(0.0) + left * r.weight as f64);
        }
        let last = self.points.last().filter(|p| !p[1].is_null());
        if total.is_none() && last.is_none() {
            return;
        }
        if total.is_some()
            && let Some(t) = last.and_then(|p| p[0].as_i64())
            && time - t > MAX_GAP
        {
            self.points.push(json!([t + INTERVAL, null]));
        }
        self.points.push(json!([time, total]));
    }

    fn finish(
        mut self,
        (provider, window): (&str, &str),
        active: &BTreeMap<i64, String>,
        sampled: i64,
        now: i64,
    ) -> Value {
        let mut accounts = Vec::with_capacity(self.latest.len());
        for (num, (time, r)) in self.latest {
            if let Some(reset) = r.reset
                && expired(r.fetched, r.reset, now)
            {
                self.resets.insert(reset);
            }
            let fetched = if r.fetched > 0 { r.fetched } else { time };
            accounts.push(
                json!({"id":active[&num],"left":r.left,"reset":r.reset,"weight":r.weight,"fetched":fetched,
                "resetCredits":self.credits.get(&num),"disabled":r.disabled,"stale":time != sampled || stale(r.fetched, r.reset, now)}),
            );
        }
        self.resets.retain(|&t| (now - WEEK..=now).contains(&t));
        let mut value = json!({"provider":provider,"window":window,"resets":self.resets});
        value["accounts"] = Value::Array(accounts);
        value["points"] = Value::Array(self.points);
        value
    }
}

pub(super) fn series(
    c: &Connection,
    active: &BTreeMap<i64, String>,
    sampled: i64,
    now: i64,
) -> Result<Vec<Value>> {
    if active.is_empty() {
        return Ok(Vec::new());
    }
    let mut curves: [Curve; WINDOWS.len()] = Default::default();
    let mut query = c.prepare(
        "SELECT account,signed_out,NULL FROM quota_identities WHERE signed_out IS NOT NULL
         UNION ALL SELECT s.account,s.signed_out,s.until FROM quota_sign_outs s
         JOIN quota_identities i ON i.account=s.account WHERE i.signed_out IS NOT s.signed_out",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let (num, start) = (row.get(0)?, row.get(1)?);
        for curve in &mut curves {
            if let Some(end) = row.get(2)? {
                curve.previous.push((num, start..end));
            } else {
                curve.signed_out.insert(num, start);
            }
        }
    }
    let mut stmt = c.prepare(
        "SELECT t.time,r.kind,r.account,r.fetched,r.remaining,r.reset,r.weight,r.disabled
         FROM quota_ticks t LEFT JOIN quota_readings r ON r.time=t.time AND r.kind<?1
         WHERE t.time>=?2 ORDER BY t.time",
    )?;
    let mut rows = stmt.query((WINDOWS.len(), now - WEEK))?;
    let mut last = None;
    while let Some(row) = rows.next()? {
        let time: i64 = row.get(0)?;
        if let Some(t) = last
            && t != time
        {
            for curve in &mut curves {
                curve.point(t);
            }
        }
        last = Some(time);
        let Some(num) = row.get::<_, Option<i64>>(2)? else {
            continue;
        };
        if !active.contains_key(&num) {
            continue;
        }
        let kind: usize = row.get(1)?;
        let reading = Reading {
            fetched: row.get(3)?,
            left: row.get(4)?,
            reset: row.get(5)?,
            weight: row.get(6)?,
            disabled: row.get(7)?,
        };
        if kind == 0 && reading.weight == 2 && reading.left.is_some() {
            curves[2].latest.remove(&num);
        }
        curves[kind].observe(time, num, reading);
    }
    let mut query = c.prepare("SELECT kind,account,available FROM quota_reset_credits")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(curve) = curves.get_mut(row.get::<_, usize>(0)?) {
            curve.credits.insert(row.get(1)?, row.get(2)?);
        }
    }
    let mut result = Vec::new();
    for (mut curve, window) in curves.into_iter().zip(WINDOWS) {
        if let Some(t) = last {
            curve.point(t);
        }
        if !curve.latest.is_empty() || !curve.points.is_empty() {
            result.push(curve.finish(window, active, sampled, now));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_signed_out_account_leaves_the_total() {
        let total = |signed_out: Option<i64>| {
            let mut curve = Curve::default();
            curve.signed_out.extend(signed_out.map(|t| (2, t)));
            for (time, accounts) in [(INTERVAL, 2), (2 * INTERVAL, 1)] {
                for num in 1..=accounts {
                    let reading = Reading {
                        fetched: time,
                        left: Some(0.5),
                        reset: None,
                        weight: 1,
                        disabled: false,
                    };
                    curve.observe(time, num, reading);
                }
                curve.point(time);
            }
            curve.points.iter().map(|p| p[1].as_f64()).collect::<Vec<_>>()
        };
        assert_eq!(total(Some(2 * INTERVAL)), [Some(1.0), Some(0.5)]);
        assert_eq!(total(None), [Some(1.0), None]);
    }
}
