//! Host-wide auxiliary inference, independent of session history and verdict cache eviction.
//! Keep the observer read-only on sessions.db. Never store prompts or answers here.
use crate::{Connection, Result, Value, home, json, now};
use std::time::Duration;

// TypeSafe System One: https://docs.typesafe.ai/llms-full.txt (answers are free).
const JEV_INPUT_PER_MILLION: f64 = 0.042;
const DAY: i64 = 86_400_000;

fn open() -> Result<Connection> {
    let db = Connection::open(home().join("costs.db"))?;
    db.busy_timeout(Duration::from_millis(250))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS calls(
        time INTEGER NOT NULL, billing TEXT NOT NULL, purpose TEXT NOT NULL, model TEXT NOT NULL,
        input INTEGER, output INTEGER, usd REAL, failed INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS calls_time ON calls(time)",
    )?;
    Ok(db)
}

fn record(
    billing: &str,
    purpose: &str,
    model: &str,
    input: Option<u64>,
    output: Option<u64>,
    usd: Option<f64>,
    failed: bool,
) {
    let write = || -> Result<()> {
        open()?.execute(
            "INSERT INTO calls VALUES(?,?,?,?,?,?,?,?)",
            (now(), billing, purpose, model, input, output, usd, failed),
        )?;
        Ok(())
    };
    if let Err(e) = write() {
        eprintln!("recording {purpose} cost: {e}");
    }
}

pub fn jev(purpose: &str, response: Option<&Value>) {
    let reply = response.unwrap_or(&Value::Null);
    let input = reply["usage"]["input_tokens"].as_u64();
    record(
        "jev_api",
        purpose,
        reply["model"].as_str().unwrap_or("jev-latest"),
        input,
        reply["usage"]["output_tokens"].as_u64(),
        input.map(|n| n as f64 * JEV_INPUT_PER_MILLION / 1e6),
        response.is_none(),
    );
}

pub fn compaction(db: &Connection, model: &str, usage: &Value, failed: bool) {
    let pricing = db
        .query_row("SELECT value FROM settings WHERE key='pricing'", [], |r| {
            r.get::<_, String>(0)
        })
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    record(
        "session_equivalent",
        "compaction",
        model,
        usage["input"].as_u64(),
        usage["output"].as_u64(),
        crate::desktop::estimate_call(&pricing, model, usage),
        failed,
    );
}

fn window(db: &Connection, since: i64) -> Result<Value> {
    let mut stmt = db.prepare("SELECT purpose,model,count(*),sum(input),sum(output),total(usd),count(*)-count(usd),sum(failed),billing
        FROM calls WHERE time>=? GROUP BY billing,purpose,model ORDER BY billing,purpose,model")?;
    let mut rows = stmt.query([since])?;
    let mut groups = vec![];
    let mut api = 0.;
    let mut missing = 0;
    while let Some(row) = rows.next()? {
        let purpose: String = row.get(0)?;
        let usd: f64 = row.get(5)?;
        let unpriced: i64 = row.get(6)?;
        let billing: String = row.get(8)?;
        if billing == "jev_api" {
            api += usd;
            missing += unpriced;
        }
        groups.push(json!({"purpose":purpose,"model":row.get::<_,String>(1)?,
            "billing":billing,
            "calls":row.get::<_,i64>(2)?,"input":row.get::<_,Option<i64>>(3)?,"output":row.get::<_,Option<i64>>(4)?,
            "priced_usd":usd,"unpriced_calls":unpriced,"failed":row.get::<_,i64>(7)?}));
    }
    Ok(json!({"jev_priced_usd":api,"jev_unpriced_calls":missing,"groups":groups}))
}

pub fn report(time: i64, lifetime: bool) -> Result<Value> {
    let mut db = open()?;
    let tx = db.transaction()?;
    let mut result = json!({"now":time,"jev_input_usd_per_million":JEV_INPUT_PER_MILLION,
        "24h":window(&tx,time-DAY)?,"7d":window(&tx,time-7*DAY)?});
    if lifetime {
        result["all"] = window(&tx, 0)?;
    }
    Ok(result)
}

#[test]
fn compaction_and_old_requests_do_not_inflate_jev_spend() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE calls(time,billing,purpose,model,input,output,usd,failed);
        INSERT INTO calls VALUES (10,'jev_api','status','jev',500,10,0.000021,0),
        (11,'jev_api','status','jev',NULL,NULL,NULL,1),
        (12,'session_equivalent','compaction','astra',10000,300,0.092,0);",
    )
    .unwrap();
    let recent = window(&db, 11).unwrap();
    assert_eq!(recent["jev_priced_usd"], 0.0);
    assert_eq!(recent["jev_unpriced_calls"], 1);
    assert_eq!(recent["groups"][0]["failed"], 1);
    assert_eq!(window(&db, 0).unwrap()["jev_priced_usd"], 0.000021);
}
