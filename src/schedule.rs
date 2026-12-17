use crate::{
    agents::{Args, rows},
    *,
};
use rusqlite::TransactionBehavior;

struct Cron {
    masks: [u64; 5],
    either: bool,
}
impl Cron {
    fn parse(s: &str) -> Result<Self> {
        let parts = s.split_whitespace().collect::<Vec<_>>();
        if parts.len() != 5 {
            return Err("cron needs minute hour day month weekday".into());
        }
        let mut masks = [0; 5];
        for (i, (lo, hi)) in [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)]
            .into_iter()
            .enumerate()
        {
            for field in parts[i].split(',') {
                let (range, step) = field.split_once('/').unwrap_or((field, "1"));
                let step = step.parse::<usize>()?;
                if step == 0 {
                    return Err("zero cron step".into());
                }
                let (a, b) = if range == "*" {
                    (lo, hi)
                } else if let Some((a, b)) = range.split_once('-') {
                    (a.parse::<u32>()?, b.parse::<u32>()?)
                } else {
                    let n = range.parse::<u32>()?;
                    (n, if field.contains('/') { hi } else { n })
                };
                if a < lo || b > hi || a > b {
                    return Err(format!("invalid cron field: {field}").into());
                }
                for n in (a..=b).step_by(step) {
                    masks[i] |= 1u64 << if i == 4 && n == 7 { 0 } else { n };
                }
            }
        }
        Ok(Self {
            masks,
            either: !parts[2].starts_with('*') && !parts[4].starts_with('*'),
        })
    }
    fn next(&self, after: i64) -> Result<i64> {
        let mut time = (after / 60000 + 1) * 60;
        let end = time + 8 * 366 * 86400;
        while time < end {
            let mut local = std::mem::MaybeUninit::uninit();
            let stamp = time as libc::time_t;
            // localtime_r accounts for the host's daylight-saving transitions.
            let tm = unsafe {
                if libc::localtime_r(&stamp, local.as_mut_ptr()).is_null() {
                    return Err("invalid local time".into());
                }
                local.assume_init()
            };
            let hit = |i: usize, n: i32| self.masks[i] & (1u64 << n) != 0;
            let dom = hit(2, tm.tm_mday);
            let dow = hit(4, tm.tm_wday);
            if hit(3, tm.tm_mon + 1)
                && (if self.either { dom || dow } else { dom && dow })
                && hit(1, tm.tm_hour)
                && hit(0, tm.tm_min)
            {
                return Ok(time * 1000);
            }
            let rest = self.masks[0] >> (tm.tm_min + 1);
            time += 60
                * if rest == 0 {
                    60 - i64::from(tm.tm_min)
                } else {
                    i64::from(rest.trailing_zeros()) + 1
                };
        }
        Err("no valid cron date".into())
    }
}
fn interval(s: &str) -> Result<i64> {
    let (n, unit) = s
        .split_at_checked(s.len().saturating_sub(1))
        .ok_or("invalid interval")?;
    let factor = match unit {
        "s" => 1000,
        "m" => 60000,
        "h" => 3600000,
        "d" => 86400000,
        _ => return Err("use s, m, h or d".into()),
    };
    Ok(n.parse::<i64>()?
        .checked_mul(factor)
        .filter(|n| *n > 0)
        .ok_or("invalid interval")?)
}
pub fn list(c: &Connection, creator: Option<&str>) -> Result<Value> {
    rows(
        c,
        "SELECT * FROM automations WHERE ?1 IS NULL OR creator=?1 ORDER BY enabled DESC,next",
        [creator],
    )
}
pub fn change(
    c: &Connection,
    op: &str,
    a: &Args,
    caller: Option<&str>,
    cwd: &str,
) -> Result<Value> {
    if op != "schedule" {
        let prefix = a.first()?;
        if !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("expected automation ID".into());
        }
        let id: String = c
            .query_row(
                "SELECT min(id) FROM automations WHERE id GLOB ? HAVING count(*)=1",
                [format!("{prefix}*")],
                |r| r.get(0),
            )
            .optional()?
            .ok_or("missing or ambiguous automation")?;
        match op{"unschedule"=>{c.execute("DELETE FROM automations WHERE id=?",[&id])?;},"enable"=>{if c.execute("UPDATE automations SET enabled=1 WHERE id=? AND next IS NOT NULL AND NOT EXISTS(SELECT 1 FROM agents WHERE id IN (automations.owner,automations.target) AND state IN ('killing','killed'))",[&id])?==0{return Err("completed schedule or inactive agent".into())}},_=>{c.execute("UPDATE automations SET enabled=0 WHERE id=?",[&id])?;}}
        return Ok(json!({"id":id,"action":op}));
    }
    let cron = a.get("cron");
    let every = a.get("every").map(interval).transpose()?;
    let at = a.get("at").map(str::parse::<i64>).transpose()?;
    let t = now();
    let next = match (cron, every, at) {
        (Some(s), None, None) => Cron::parse(s)?.next(t)?,
        (None, Some(n), None) => t.checked_add(n).ok_or("interval overflow")?,
        (None, None, Some(at)) => at,
        _ => return Err("choose --cron, --every or --at".into()),
    };
    let target = a.get("agent").map(|x| agents::resolve(c, x)).transpose()?;
    let (model, effort) = if let Some(target) = &target {
        c.query_row(
            "SELECT model,effort FROM agents WHERE id=? AND state NOT IN ('killed','killing')",
            [target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
    } else {
        agents::selection(c, a, true)?
    };
    let id = id();
    c.execute("INSERT INTO automations(id,creator,owner,target,cwd,model,effort,prompt,cron,interval_ms,next) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![id,caller,caller.filter(|_|!a.has("detach")),target,cwd,model,effort,a.text(0)?,cron,every,next])?;
    Ok(json!({"id":id,"next":next}))
}
fn next_due(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        "SELECT coalesce(min(next),9223372036854775807) FROM automations WHERE enabled=1",
        [],
        |r| r.get(0),
    )?)
}
pub fn fire(c: &mut Connection) -> Result<i64> {
    let t = now();
    let first = next_due(c)?;
    if first > t {
        return Ok(first);
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let due = rows(
        &tx,
        "SELECT * FROM automations WHERE enabled=1 AND next<=? ORDER BY next",
        [t],
    )?;
    for job in due.as_array().unwrap() {
        let id = job["id"].as_str().unwrap();
        let date = job["next"].as_i64().unwrap();
        let key = format!("cron:{id}:{date}");
        let target = if let Some(target) = job["target"].as_str() {
            target.to_owned()
        } else {
            let cwd = job["cwd"].as_str().unwrap();
            if !std::path::Path::new(cwd).is_dir() {
                tx.execute("UPDATE automations SET enabled=0,error='Working directory unavailable' WHERE id=?",[id])?;
                continue;
            }
            let independent = job["owner"].is_null();
            let agent = agents::create(
                &tx,
                job["creator"].as_str(),
                cwd,
                job["model"].as_str().unwrap(),
                job["effort"].as_str().unwrap(),
                None,
                independent,
            )?;
            if independent {
                tx.execute("INSERT INTO background_roots VALUES(?)", [&agent])?;
            }
            agent
        };
        enqueue(
            &tx,
            &target,
            job["prompt"].as_str().unwrap(),
            "queue",
            &key,
            Some(&format!("schedule:{id}")),
        )?;
        // Missed ticks coalesce into one delivery, without drifting an interval's phase.
        let next = if let Some(s) = job["cron"].as_str() {
            Some(Cron::parse(s)?.next(t)?)
        } else {
            job["interval_ms"]
                .as_i64()
                .and_then(|n| t.checked_add(n - (t - date) % n))
        };
        tx.execute(
            "UPDATE automations SET next=?,last=?,enabled=?,error=NULL WHERE id=?",
            params![next, t, next.is_some(), id],
        )?;
    }
    tx.commit()?;
    next_due(c)
}
