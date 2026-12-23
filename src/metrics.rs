//! Appends request timings and slow statements to `performance.jsonl`.
use crate::{Connection, Value, home, json, now};
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::Write,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const SLOW: Duration = Duration::from_millis(100);
const PERIOD: Duration = Duration::from_secs(600);
const LIMIT: u64 = 8 * 1024 * 1024;

struct Window {
    since: Instant,
    ops: HashMap<String, Vec<u32>>,
}

static WINDOW: LazyLock<Mutex<Window>> = LazyLock::new(|| {
    Mutex::new(Window {
        since: Instant::now(),
        ops: HashMap::new(),
    })
});
static FILE: Mutex<()> = Mutex::new(());

fn append(row: &Value) {
    let _guard = FILE.lock().unwrap();
    let path = home().join("performance.jsonl");
    if fs::metadata(&path).is_ok_and(|m| m.len() > LIMIT) {
        let _ = fs::rename(&path, home().join("performance.old.jsonl"));
    }
    if let Err(e) = fs::File::options()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{row}"))
    {
        eprintln!("performance log: {e}");
    }
}

pub fn watch(c: &Connection) {
    c.trace_v2(TraceEventCodes::SQLITE_TRACE_PROFILE, Some(statement));
}

thread_local! {
    // When this thread took the write lock, and the first statement it ran.
    static WRITING: RefCell<Option<(Instant, String)>> = const { RefCell::new(None) };
}

// The original text leaves out bound values.
fn brief(sql: &str) -> String {
    let mut sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    sql.truncate(sql.floor_char_boundary(600));
    sql
}

fn statement(event: TraceEvent<'_>) {
    let TraceEvent::Profile(statement, elapsed) = event else {
        return;
    };
    let sql = statement.sql();
    if elapsed >= SLOW {
        append(&json!({"time":now(),"ms":elapsed.as_millis() as u64,"sql":brief(&sql)}));
    }
    WRITING.with_borrow_mut(|writing| {
        if sql == "BEGIN IMMEDIATE" {
            *writing = Some((Instant::now(), String::new()));
        } else if sql == "COMMIT" || sql == "ROLLBACK" {
            if let Some((start, first)) = writing.take()
                && start.elapsed() >= SLOW
            {
                let held = start.elapsed().as_millis() as u64;
                append(&json!({"time":now(),"held_ms":held,
                    "commit_ms":elapsed.as_millis() as u64,"first":first}));
            }
        } else if let Some((_, first)) = writing
            && first.is_empty()
        {
            *first = brief(&sql);
        }
    });
}

pub fn request(op: &str, elapsed: Duration) {
    let mut window = WINDOW.lock().unwrap();
    window
        .ops
        .entry(op.to_owned())
        .or_default()
        .push(elapsed.as_millis() as u32);
    if window.since.elapsed() < PERIOD {
        return;
    }
    window.since = Instant::now();
    let ops = std::mem::take(&mut window.ops);
    drop(window);
    append(&json!({"time":now(),"requests":summary(ops)}));
}

fn summary(ops: HashMap<String, Vec<u32>>) -> Value {
    ops.into_iter()
        .map(|(op, mut ms)| {
            ms.sort_unstable();
            let at = |q: usize| ms[(ms.len() - 1) * q / 100];
            let row = json!({"count":ms.len(),"p50":at(50),"p95":at(95),"max":at(100)});
            (op, row)
        })
        .collect()
}

#[test]
fn summaries_report_the_tail() {
    let ops = HashMap::from([("transcript".to_owned(), (1..=100).rev().collect())]);
    assert_eq!(
        summary(ops),
        json!({"transcript":{"count":100,"p50":50,"p95":95,"max":100}})
    );
}
