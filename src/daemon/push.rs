//! The phone's SSH connection goes away in the background. Keep only the
//! latest successful turn per root/device; no polling through session history.
use super::*;
use curl::easy::{Easy, HttpVersion, List};
use std::sync::atomic::AtomicI64;

const MINUTE: i64 = 60_000;
static LAST_INPUT: AtomicI64 = AtomicI64::new(0);

// A fresh subscription (or daemon restart) gets a minute for the Mac to
// report. Any active Mac suppresses delivery; sleep/disconnect ages out.
pub(super) fn activity(q: &Value, response: &mut Value) {
    if LAST_INPUT.load(Ordering::Relaxed) != 0 {
        response["report_activity"] = true.into();
        if q["recent_input"] == true {
            LAST_INPUT.store(now(), Ordering::Relaxed);
        }
    }
}

#[derive(serde::Deserialize)]
struct Provider {
    topic: String,
    production: bool,
}

fn provider() -> Option<Provider> {
    let config: Provider =
        serde_json::from_slice(&fs::read(home().join("apns.json")).ok()?).ok()?;
    (!config.topic.is_empty()
        && config.topic.len() <= 255
        && config
            .topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && home().join("apns.pem").is_file())
    .then_some(config)
}

pub(super) fn settings(db: &mut Connection, q: &Value) -> Result<Value> {
    configure(db, q, provider().as_ref())
}

fn configure(db: &mut Connection, q: &Value, provider: Option<&Provider>) -> Result<Value> {
    let device = q["device"]
        .as_str()
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid installation ID")?;
    let available = provider.is_some_and(|p| q["topic"] == p.topic);
    match q["action"].as_str() {
        Some("disable") => {
            db.execute("DELETE FROM ios_devices WHERE device=?", [device])?;
        }
        Some("enable") => {
            let topic = &provider
                .filter(|_| available)
                .ok_or("Configure APNs for this app on the Ply host first.")?
                .topic;
            let token = q["token"]
                .as_str()
                .filter(|s| {
                    (32..=512).contains(&s.len())
                        && s.len() % 2 == 0
                        && s.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .ok_or("Invalid APNs device token")?;
            let minutes = q["minutes"]
                .as_i64()
                .filter(|n| (1..=60).contains(n))
                .ok_or("Choose 1–60 minutes")?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Reinstall with the same APNs token must not receive duplicates.
            tx.execute(
                "DELETE FROM ios_devices WHERE token=? AND device<>?",
                (token, device),
            )?;
            tx.execute("INSERT INTO ios_devices(device,token,minutes,topic) VALUES(?,?,?,?)
                ON CONFLICT(device) DO UPDATE SET token=excluded.token, minutes=excluded.minutes, topic=excluded.topic",
                (device,token,minutes,topic))?;
            tx.commit()?;
        }
        Some("status") => (),
        _ => return Err("Expected notification action".into()),
    }
    let minutes: Option<i64> = db
        .query_row(
            "SELECT minutes FROM ios_devices WHERE device=?",
            [device],
            |r| r.get(0),
        )
        .optional()?;
    Ok(json!({"available":available, "minutes":minutes}))
}

pub(super) fn queue(db: &Connection, agent: &str, end: i64) -> Result<()> {
    db.prepare_cached(
        "INSERT OR REPLACE INTO ios_waits(device,agent,end_seq,since)
        SELECT device,?1,?2,?3 FROM ios_devices WHERE EXISTS(
            SELECT 1 FROM agents WHERE id=?1 AND parent IS NULL)",
    )?
    .execute((agent, end, now()))?;
    Ok(())
}

struct Wait {
    device: String,
    agent: String,
    end: i64,
    token: String,
    minutes: i64,
}

enum Outcome {
    Sent,
    Retry,
    InvalidToken,
    Rejected,
}

fn send(provider: &Provider, wait: &Wait) -> Result<Outcome> {
    let host = if provider.production {
        "api.push.apple.com"
    } else {
        "api.sandbox.push.apple.com"
    };
    let mut http = Easy::new();
    http.url(&format!("https://{host}/3/device/{}", wait.token))?;
    http.http_version(HttpVersion::V2)?;
    http.ssl_cert(home().join("apns.pem"))?;
    http.timeout(Duration::from_secs(10))?;
    let mut headers = List::new();
    headers.append(&format!("apns-topic: {}", provider.topic))?;
    headers.append("apns-push-type: alert")?;
    headers.append("apns-expiration: 0")?;
    headers.append(&format!("apns-collapse-id: ply-{}", wait.end))?;
    headers.append("Content-Type: application/json")?;
    http.http_headers(headers)?;
    // No transcript, title, paths or server address on the lock screen.
    let body = json!({"aps":{"alert":{"title":"Waiting for you","body":"An agent needs your input."},"sound":"default"},
        "device":wait.device,"agent":wait.agent});
    http.post_fields_copy(body.to_string().as_bytes())?;
    http.write_function(|data| Ok(data.len()))?;
    http.perform()?;
    let code = http.response_code()?;
    if code != 200 {
        eprintln!("APNs returned HTTP {code}");
    }
    Ok(match code {
        200 => Outcome::Sent,
        410 => Outcome::InvalidToken,
        429 | 500..=599 => Outcome::Retry,
        _ => Outcome::Rejected,
    })
}

fn current(db: &Connection, w: &Wait) -> Result<bool> {
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM agents a WHERE a.id=?1 AND a.state='idle' AND a.parent IS NULL
        AND ?2=(SELECT max(seq) FROM events WHERE agent=?1 AND kind IN ('assistant','error','end'))
        AND NOT EXISTS(SELECT 1 FROM inbox WHERE agent=?1 AND state IN ('pending','running'))",
        )?
        .exists((&w.agent, w.end))?)
}

fn deliver(
    db: &Connection,
    provider: &Provider,
    time: i64,
    last_input: &AtomicI64,
    mut notify: impl FnMut(&Provider, &Wait) -> Result<Outcome>,
) -> Result<()> {
    let away = || time - last_input.load(Ordering::Relaxed) >= MINUTE;
    if !away() {
        return Ok(());
    }
    let due = db.prepare_cached(
        "SELECT w.device,w.agent,w.end_seq,d.token,d.minutes FROM ios_waits w
         JOIN ios_devices d USING(device) WHERE w.since+d.minutes*60000<? AND w.retry<=? AND d.topic=?
         ORDER BY w.since LIMIT 16",
    )?.query_map((time, time, &provider.topic), |r| {
        Ok(Wait {
            device: r.get(0)?, agent: r.get(1)?, end: r.get(2)?, token: r.get(3)?, minutes: r.get(4)?,
        })
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    for w in due {
        if !away() || STOP.load(Ordering::Relaxed) {
            break;
        }
        let key = (&w.device, &w.agent, w.end);
        if current(db, &w)? && states::waiting_for_user(db, &w.agent)? {
            // Inference can take seconds. Recheck activity, turn and subscription
            // outside any long-lived read transaction right before delivery.
            if !away() {
                break;
            }
            if !db
                .prepare_cached(
                    "SELECT 1 FROM ios_waits JOIN ios_devices USING(device)
                WHERE device=? AND agent=? AND end_seq=? AND token=? AND minutes=? AND topic=?",
                )?
                .exists((
                    &w.device,
                    &w.agent,
                    w.end,
                    &w.token,
                    w.minutes,
                    &provider.topic,
                ))?
            {
                continue;
            }
            if current(db, &w)? {
                match notify(provider, &w).unwrap_or_else(|_| {
                    eprintln!("APNs request failed; check the certificate and network");
                    Outcome::Retry
                }) {
                    Outcome::Retry => {
                        db.execute(
                            "UPDATE ios_waits SET retry=?4 WHERE device=?1 AND agent=?2 AND end_seq=?3",
                            (&w.device,&w.agent,w.end,time+MINUTE),
                        )?;
                        continue;
                    }
                    Outcome::InvalidToken => {
                        db.execute(
                            "DELETE FROM ios_devices WHERE device=? AND token=?",
                            (&w.device, &w.token),
                        )?;
                    }
                    Outcome::Sent | Outcome::Rejected => (),
                }
            }
        }
        db.execute(
            "DELETE FROM ios_waits WHERE device=? AND agent=? AND end_seq=?",
            key,
        )?;
    }
    Ok(())
}

fn tick(db: &Connection) -> Result<()> {
    let time = now();
    if !db
        .prepare_cached("SELECT 1 FROM ios_devices LIMIT 1")?
        .exists([])?
    {
        LAST_INPUT.store(0, Ordering::Relaxed);
        return Ok(());
    }
    LAST_INPUT
        .compare_exchange(0, time, Ordering::Relaxed, Ordering::Relaxed)
        .ok();
    if let Some(provider) = provider() {
        deliver(db, &provider, time, &LAST_INPUT, send)?;
    }
    Ok(())
}

pub(super) fn start() {
    if let Err(e) = thread::Builder::new()
        .name("ios notifications".into())
        .spawn(|| {
            let Ok(db) = db() else {
                eprintln!("Unable to open iOS notification database");
                return;
            };
            while !STOP.load(Ordering::Relaxed) {
                if let Err(e) = tick(&db) {
                    eprintln!("iOS notifications: {e}");
                }
                thread::sleep(Duration::from_secs(5));
            }
        })
    {
        eprintln!("Starting iOS notifications: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider() -> Provider {
        Provider {
            topic: "ply.test".into(),
            production: false,
        }
    }
    fn subscription(minutes: i64) -> Value {
        json!({"action":"enable", "device":"0".repeat(32), "token":"a".repeat(64), "topic":"ply.test", "minutes":minutes})
    }
    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        db.execute_batch("INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES('a','title','','','',1,1);").unwrap();
        db
    }
    fn finish_reply(db: &mut Connection, text: &str) -> i64 {
        let seq = emit(db, "a", "user", "help", None).unwrap();
        db.execute("INSERT INTO inbox VALUES(?,'a','queue','running')", [seq])
            .unwrap();
        db.execute("UPDATE agents SET state='running'", []).unwrap();
        emit(db, "a", "assistant", text, None).unwrap();
        finish(db, "a", seq, "idle", "").unwrap();
        db.query_row("SELECT max(since) FROM ios_waits", [], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .unwrap()
        .unwrap_or_default()
    }
    fn sent(db: &Connection, time: i64, input: i64) -> usize {
        let mut count = 0;
        deliver(db, &provider(), time, &AtomicI64::new(input), |_, w| {
            assert_eq!(w.agent, "a");
            count += 1;
            Ok(Outcome::Sent)
        })
        .unwrap();
        count
    }
    #[test]
    fn apns_transport_supports_http2() {
        assert!(curl::Version::get().feature_http2());
    }

    #[test]
    fn wait_and_idle_clocks_are_independent() {
        let mut db = fixture();
        assert_eq!(finish_reply(&mut db, "Historical?"), 0);
        configure(&mut db, &subscription(1), Some(&provider())).unwrap();
        assert_eq!(sent(&db, now() + MINUTE * 3, 0), 0);
        let t = finish_reply(&mut db, "Which version?");
        assert_eq!(sent(&db, t + MINUTE, 0), 0);
        assert_eq!(sent(&db, t + MINUTE + 1, t + 2), 0);
        assert_eq!(sent(&db, t + MINUTE + 2, t + 2), 1);
        assert_eq!(sent(&db, t + MINUTE * 5, 0), 0);
        let t = finish_reply(&mut db, "I need your approval.");
        configure(&mut db, &subscription(5), Some(&provider())).unwrap();
        assert_eq!(sent(&db, t + MINUTE * 2, 0), 0);
        assert_eq!(sent(&db, t + MINUTE * 5 + 1, 0), 1);
    }
    #[test]
    fn no_alerts_for_other_waits_resumed_turns_children_or_disabled_devices() {
        let mut db = fixture();
        configure(&mut db, &subscription(1), Some(&provider())).unwrap();
        for text in ["Done.", "Waiting for CI.", "NO_REPLY"] {
            let t = finish_reply(&mut db, text);
            assert_eq!(sent(&db, t + MINUTE + 1, 0), 0);
        }
        finish_reply(&mut db, "Allow?");
        let t = finish_reply(&mut db, "Done.");
        assert_eq!(sent(&db, t + MINUTE + 1, 0), 0);
        let t = finish_reply(&mut db, "Allow?");
        db.execute("UPDATE agents SET state='running'", []).unwrap();
        assert_eq!(sent(&db, t + MINUTE + 1, 0), 0);
        let t = finish_reply(&mut db, "Allow?");
        let mut q = subscription(1);
        q["action"] = "disable".into();
        configure(&mut db, &q, None).unwrap();
        configure(&mut db, &subscription(1), Some(&provider())).unwrap();
        assert_eq!(sent(&db, t + MINUTE + 1, 0), 0);
        db.execute("UPDATE agents SET parent='root'", []).unwrap();
        assert_eq!(finish_reply(&mut db, "Allow?"), 0);
    }
    #[test]
    fn validates_registration_and_retries_only_while_current() {
        let mut db = fixture();
        assert!(configure(&mut db, &subscription(1), None).is_err());
        for minutes in [0, 61] {
            assert!(configure(&mut db, &subscription(minutes), Some(&provider())).is_err());
        }
        let mut q = subscription(1);
        q["token"] = "x".repeat(64).into();
        assert!(configure(&mut db, &q, Some(&provider())).is_err());
        let result = configure(&mut db, &subscription(1), Some(&provider())).unwrap();
        assert_eq!(result, json!({"available":true,"minutes":1}));
        let t = finish_reply(&mut db, "Allow?") + MINUTE + 1;
        deliver(&db, &provider(), t, &AtomicI64::new(0), |_, _| {
            Ok(Outcome::Retry)
        })
        .unwrap();
        assert_eq!(sent(&db, t + 1, 0), 0);
        assert_eq!(sent(&db, t + MINUTE, 0), 1);
    }
}
