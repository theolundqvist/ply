pub(crate) mod credits;
mod history;
mod providers;
pub use providers::{reset, spend_reset};

use crate::{Connection, Result, db, home, now};
use rusqlite::{OptionalExtension, Statement, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    env,
    path::PathBuf,
    sync::{
        OnceLock,
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::Duration,
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS quota_accounts(
 num INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, provider TEXT NOT NULL,
 label TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS quota_reset_credits(
 account INTEGER NOT NULL REFERENCES quota_accounts(num), kind INTEGER NOT NULL,
 available INTEGER NOT NULL, PRIMARY KEY(account,kind)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS quota_identities(
 account INTEGER PRIMARY KEY REFERENCES quota_accounts(num), email TEXT, org TEXT,
 signed_out INTEGER, reason TEXT
);
CREATE TABLE IF NOT EXISTS quota_ticks(time INTEGER PRIMARY KEY, errors TEXT);
CREATE TABLE IF NOT EXISTS quota_sign_outs(
 account INTEGER NOT NULL REFERENCES quota_accounts(num), signed_out INTEGER NOT NULL,
 until INTEGER NOT NULL REFERENCES quota_ticks(time) ON DELETE CASCADE,
 PRIMARY KEY(account,signed_out)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS quota_readings(
 time INTEGER NOT NULL REFERENCES quota_ticks(time) ON DELETE CASCADE,
 kind INTEGER NOT NULL, account INTEGER NOT NULL REFERENCES quota_accounts(num),
 fetched INTEGER NOT NULL, remaining REAL, reset INTEGER, weight INTEGER NOT NULL, disabled INTEGER NOT NULL,
 PRIMARY KEY(time,kind,account)
) WITHOUT ROWID;";

#[path = "../shared/quota.rs"]
mod freshness;
use freshness::INTERVAL;
const WEEK: i64 = 7 * 86_400_000;

// Persisted indices; the first three also match Paseo's daily files.
const WINDOWS: [(&str, &str); 7] = [
    ("claude", "weekly"),
    ("codex", "weekly"),
    ("claude", "5h"),
    ("claude", "fable"),
    ("codex", "5h"),
    ("gemini", "weekly"),
    ("gemini", "5h"),
];

struct Reading {
    fetched: i64,
    left: Option<f64>,
    reset: Option<i64>,
    weight: i64,
    disabled: bool,
}

struct Recorder<'a> {
    c: &'a Connection,
    accounts: HashMap<String, i64>,
    insert: Statement<'a>,
}

impl<'a> Recorder<'a> {
    fn new(c: &'a Connection) -> Result<Self> {
        let accounts = c
            .prepare("SELECT id,num FROM quota_accounts")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let insert = c.prepare("INSERT INTO quota_readings VALUES(?,?,?,?,?,?,?,?)")?;
        Ok(Self {
            c,
            accounts,
            insert,
        })
    }

    fn account(&mut self, provider: &str, id: &str) -> Result<i64> {
        if let Some(&num) = self.accounts.get(id) {
            return Ok(num);
        }
        self.c.execute(
            "INSERT INTO quota_accounts(id,provider,label)
             SELECT ?1,?2,CASE WHEN substr(?2,1,3)='agy' THEN upper(?2)
             ELSE (CASE ?2 WHEN 'claude' THEN 'Claude' ELSE 'Codex' END) || printf(' %02d',count(*)+1)
             END FROM quota_accounts WHERE provider=?2",
            (id, provider),
        )?;
        let num = self.c.last_insert_rowid();
        self.accounts.insert(id.to_owned(), num);
        Ok(num)
    }

    fn record(&mut self, time: i64, kind: usize, account: i64, r: Reading) -> Result<()> {
        self.insert.execute(params![
            time, kind, account, r.fetched, r.left, r.reset, r.weight, r.disabled
        ])?;
        Ok(())
    }
}

static WAKE: OnceLock<SyncSender<()>> = OnceLock::new();

pub fn refresh() {
    if let Some(sender) = WAKE.get() {
        let _ = sender.try_send(());
    }
}

pub(crate) fn agy_remaining(c: &Connection, profile: &str) -> Result<Option<f64>> {
    let time = now();
    Ok(c.prepare_cached(
        "WITH latest AS (
           SELECT r.kind,r.fetched,r.remaining,r.reset,r.disabled,max(r.time)
           FROM quota_readings r JOIN quota_accounts a ON a.num=r.account
           WHERE a.id=?1 AND r.kind IN (5,6) AND r.time>=?2
             AND (r.disabled OR r.remaining IS NOT NULL) GROUP BY r.kind)
         SELECT CASE WHEN (SELECT CAST(value AS INTEGER) FROM settings WHERE key='agy_exhausted:'||?1)
             >= max(?3,coalesce(max(fetched),0)) THEN 0.0 ELSE min(remaining) END
         FROM latest WHERE NOT disabled AND fetched>=?2 AND (reset IS NULL OR reset>?4)",
    )?
    .query_row((profile, time - 3 * INTERVAL, time - INTERVAL, time), |r| r.get(0))?)
}

pub(crate) fn agy_exhausted(c: &Connection, profile: &str) -> Result<()> {
    c.prepare_cached("INSERT OR REPLACE INTO settings VALUES('agy_exhausted:'||?,?)")?
        .execute((profile, now()))?;
    refresh();
    Ok(())
}

pub fn start() {
    let enabled = match env::var_os("PLY_QUOTA") {
        Some(value) => value == "1",
        None => {
            !cfg!(test)
                && env::var_os("HOME").is_some_and(|p| home() == PathBuf::from(p).join(".ply"))
        }
    };
    if !enabled {
        return;
    }
    let (wake, requests) = sync_channel(1);
    if WAKE.set(wake).is_err() {
        return;
    }
    thread::spawn(move || {
        let mut force = false;
        loop {
            let delay = match sample(force) {
                Ok(next) => (next - now()).clamp(0, INTERVAL),
                Err(e) => {
                    eprintln!("recording usage: {e}");
                    INTERVAL
                }
            };
            force = requests
                .recv_timeout(Duration::from_millis(delay as u64))
                .is_ok();
        }
    });
}

fn sample(force: bool) -> Result<i64> {
    let mut c = db()?;
    let last: Option<i64> = c.query_row("SELECT max(time) FROM quota_ticks", [], |r| r.get(0))?;
    let time = now();
    if let Some(t) = last
        && (t == time || !force && (0..INTERVAL).contains(&(time - t)))
    {
        return Ok(t + INTERVAL);
    }
    let sources = providers::fetch();
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM quota_ticks WHERE time<?", [time - WEEK])?;
    let mut recorder = Recorder::new(&tx)?;
    let mut errors = Vec::new();
    if last.is_none() {
        history::seed(&mut recorder, time, &mut errors)?;
    }
    tx.execute("INSERT INTO quota_ticks(time) VALUES(?)", [time])?;
    providers::save(&mut recorder, time, sources, &mut errors)?;
    drop(recorder);
    tx.execute(
        "UPDATE quota_ticks SET errors=? WHERE time=?",
        (serde_json::to_string(&errors)?, time),
    )?;
    tx.commit()?;
    Ok(time + INTERVAL)
}

pub fn report(c: &Connection) -> Result<Value> {
    let tx = c
        .is_autocommit()
        .then(|| c.unchecked_transaction())
        .transpose()?;
    let time = now();
    let latest: Option<(i64, String)> = c
        .query_row(
            "SELECT time,errors FROM quota_ticks WHERE errors IS NOT NULL ORDER BY time DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (sampled, errors) = match latest {
        Some((t, text)) => (t, serde_json::from_str::<Value>(&text)?),
        None => (0, json!([])),
    };
    let mut accounts = Vec::new();
    let mut active = BTreeMap::new();
    let mut stmt = c.prepare(
        "SELECT num,id,provider,label,enabled,email,org,signed_out,reason
         FROM quota_accounts LEFT JOIN quota_identities ON account=num ORDER BY num",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(1)?;
        let enabled = row.get::<_, bool>(4)?;
        let mut account = json!({"id":id,"provider":row.get::<_,String>(2)?,
            "label":row.get::<_,String>(3)?,"enabled":enabled});
        for (index, key) in [(5, "email"), (6, "org"), (8, "reason")] {
            if let Some(text) = row.get::<_, Option<String>>(index)? {
                account[key] = text.into();
            }
        }
        if let Some(time) = row.get::<_, Option<i64>>(7)? {
            account["signedOut"] = time.into();
        }
        accounts.push(account);
        if enabled {
            active.insert(row.get::<_, i64>(0)?, id);
        }
    }
    let series = history::series(c, &active, sampled, time)?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    let mut result = json!({"now":time,"sampled":sampled,"errors":errors});
    result["costs"] = crate::costs::report(time, false).unwrap_or_else(|e| {
        eprintln!("reading auxiliary costs: {e}");
        json!({"error":true})
    });
    result["accounts"] = Value::Array(accounts);
    result["series"] = Value::Array(series);
    credits::append(&mut result);
    Ok(result)
}
