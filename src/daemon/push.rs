//! The phone's SSH connection goes away in the background. Keep only the
//! latest successful turn per root/device; no polling through session history.
use super::*;
#[path = "../../shared/ping.rs"]
mod message;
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
            let automatic = q["automatic"].as_bool().unwrap_or(false);
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Reinstall with the same APNs token must not receive duplicates.
            tx.execute(
                "DELETE FROM ios_devices WHERE token=? AND device<>?",
                (token, device),
            )?;
            tx.execute("INSERT INTO ios_devices(device,token,minutes,topic,automatic) VALUES(?,?,?,?,?)
                ON CONFLICT(device) DO UPDATE SET token=excluded.token, minutes=excluded.minutes, topic=excluded.topic,automatic=excluded.automatic",
                (device,token,minutes,topic,automatic))?;
            if !automatic {
                tx.execute("DELETE FROM ios_waits WHERE device=? AND NOT EXISTS(
                    SELECT 1 FROM agent_pings WHERE agent=ios_waits.agent AND turn=ios_waits.end_seq)",[device])?;
            }
            tx.commit()?;
        }
        Some("status") => (),
        _ => return Err("Expected notification action".into()),
    }
    let settings: Option<(i64, bool)> = db
        .query_row(
            "SELECT minutes,automatic FROM ios_devices WHERE device=?",
            [device],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(
        json!({"available":available, "minutes":settings.map(|s|s.0),"automatic":settings.is_some_and(|s|s.1)}),
    )
}

// A ping does not depend on the final answer or Jev. Rate-limit the request
// atomically, before fan-out to devices (including when the Mac has focus).
pub(super) fn ping(
    db: &mut Connection,
    agent: &str,
    time: i64,
    text: Option<&str>,
) -> Result<Value> {
    if text.is_some_and(|s| !message::valid(s)) {
        return Err("Use one line of 1–100 characters".into());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let turn: i64 = tx
        .query_row(
            "SELECT i.seq FROM inbox i JOIN agents a ON a.id=i.agent
        WHERE i.agent=? AND a.parent IS NULL AND a.state='running' AND i.state='running'",
            [agent],
            |r| r.get(0),
        )
        .optional()?
        .ok_or("Only running top-level agents can notify")?;
    if tx
        .prepare_cached("SELECT 1 FROM agent_pings WHERE agent=? AND (turn=? OR since>?)")?
        .exists((agent, turn, time - 5 * MINUTE))?
        || tx
            .prepare_cached("SELECT 1 FROM agent_pings WHERE since>? LIMIT 1 OFFSET 2")?
            .exists([time - 5 * MINUTE])?
    {
        return Ok(
            json!({"requested":false,"reason":"Already requested or rate limited. Do not retry."}),
        );
    }
    tx.execute("INSERT OR REPLACE INTO agent_pings(agent,turn,head,since,message) VALUES(?,?,(SELECT max(seq) FROM events),?,?)",(agent,turn,time,text.map(str::trim)))?;
    tx.execute(
        "INSERT INTO ping_inbox(id,agent,since,message)
        SELECT id,agent,since,message FROM agent_pings WHERE agent=?",
        [agent],
    )?;
    tx.execute("DELETE FROM ping_inbox WHERE id <= (SELECT id FROM ping_inbox ORDER BY id DESC LIMIT 1 OFFSET 100)", [])?;
    // end_seq is an events key: the turn's user event for a ping, the
    // successful end event for automatic alerts. They can never collide.
    tx.execute("INSERT OR REPLACE INTO ios_waits(device,agent,end_seq,since) SELECT device,?,?,? FROM ios_devices",(agent,turn,time))?;
    tx.commit()?;
    Ok(json!({"requested":true,"delivery":"subject to device settings and focus"}))
}

pub(super) fn queue(db: &Connection, agent: &str, turn: i64, end: i64) -> Result<()> {
    db.prepare_cached(
        "INSERT OR REPLACE INTO ios_waits(device,agent,end_seq,since)
        SELECT device,?1,?2,?3 FROM ios_devices WHERE automatic AND EXISTS(
            SELECT 1 FROM agents WHERE id=?1 AND parent IS NULL)
        AND NOT EXISTS(SELECT 1 FROM agent_pings WHERE agent=?1 AND turn=?4)",
    )?
    .execute((agent, end, now(), turn))?;
    Ok(())
}

struct Wait {
    device: String,
    agent: String,
    end: i64,
    token: String,
    minutes: i64,
    ping: Option<String>,
}

enum Outcome {
    Sent,
    Retry,
    InvalidToken,
    Rejected,
}

fn notification_title(db: &Connection, agent: &str) -> Result<String> {
    // Workspace tabs are [title, layout, focus, zoom]. Walk only layout leaves,
    // never draft text or unrelated workspace fields.
    let (name, tab): (String, Option<String>) = db.query_row(
        "SELECT title, (
        SELECT json_extract(t.value,'$[0]') FROM workspace w,
          json_each(w.state,'$.tabs') t, json_tree(t.value,'$[1]') leaf
        WHERE w.id=1 AND leaf.key='Pane' AND leaf.type='integer'
          AND json_extract(w.state,'$.panes.' || leaf.atom || '.agent')=?1 LIMIT 1
    ) FROM agents WHERE id=?1",
        [agent],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let clean = |s: &str| {
        s.trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(48)
            .collect::<String>()
    };
    let mut name = clean(&name);
    if name.is_empty() {
        name = "Ply".into();
    }
    if let Some(tab) = tab.map(|t| clean(&t)).filter(|t| !t.is_empty()) {
        name.push_str(&format!(" [{tab}]"));
    }
    Ok(name)
}

fn alert(title: &str, ping: Option<&str>) -> Value {
    let body = match ping {
        Some(text) if message::valid(text) => text,
        Some(_) => message::DEFAULT,
        None => "Waiting for your input.",
    };
    json!({"title":title,"body":body})
}

fn send(provider: &Provider, wait: &Wait, title: &str) -> Result<Outcome> {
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
    let alert = alert(title, wait.ping.as_deref());
    let body = json!({"aps":{"alert":alert,"sound":"default"},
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
    if w.ping.is_some() {
        return Ok(db
            .prepare_cached("SELECT 1 FROM active_pings WHERE agent=? AND turn=?")?
            .exists((&w.agent, w.end))?);
    }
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
        "SELECT w.device,w.agent,w.end_seq,d.token,d.minutes, (SELECT coalesce(message,'') FROM agent_pings WHERE agent=w.agent AND turn=w.end_seq) FROM ios_waits w
         JOIN ios_devices d USING(device) WHERE w.since+d.minutes*60000<? AND w.retry<=? AND d.topic=?
         ORDER BY w.since LIMIT 16",
    )?.query_map((time, time, &provider.topic), |r| {
        Ok(Wait {
            device: r.get(0)?, agent: r.get(1)?, end: r.get(2)?, token: r.get(3)?, minutes: r.get(4)?, ping:r.get(5)?,
        })
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    for w in due {
        if !away() || STOP.load(Ordering::Relaxed) {
            break;
        }
        let key = (&w.device, &w.agent, w.end);
        if current(db, &w)? && (w.ping.is_some() || states::waiting_for_user(db, &w.agent)?) {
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
        deliver(db, &provider, time, &LAST_INPUT, |provider, wait| {
            let title = notification_title(db, &wait.agent)?;
            send(provider, wait, &title)
        })?;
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
        json!({"action":"enable", "device":"0".repeat(32), "token":"a".repeat(64), "topic":"ply.test", "minutes":minutes,"automatic":true})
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
    fn iphone_preview_uses_the_matching_split_tab_not_the_transcript() {
        let db = fixture();
        assert_eq!(notification_title(&db, "a").unwrap(), "title");
        let state = json!({"tabs":[["Other",{"Pane":1},1,false],["Deploy",{"Split":{"first":{"Pane":2},"second":{"Pane":3}}},2,false]],
            "panes":{"1":{"agent":"x"},"2":{"agent":"y"},"3":{"agent":"a","draft":"private"}}});
        db.execute("INSERT INTO workspace VALUES(1,?)", [state.to_string()])
            .unwrap();
        let title = notification_title(&db, "a").unwrap();
        assert_eq!(
            alert(&title, Some("Build failed")),
            json!({"title":"title [Deploy]","body":"Build failed"})
        );
        assert_eq!(alert(&title, None)["body"], "Waiting for your input.");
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
    fn running(db: &Connection, agent: &str) -> i64 {
        let seq = emit(db, agent, "user", "help", None).unwrap();
        db.execute(
            "INSERT INTO inbox VALUES(?,?,'queue','running')",
            (seq, agent),
        )
        .unwrap();
        db.execute("UPDATE agents SET state='running' WHERE id=?", [agent])
            .unwrap();
        seq
    }

    #[test]
    fn explicit_only_by_default_even_without_a_question_or_final_reply() {
        let mut db = fixture();
        let mut q = subscription(1);
        q.as_object_mut().unwrap().remove("automatic");
        assert_eq!(
            configure(&mut db, &q, Some(&provider())).unwrap()["automatic"],
            false
        );
        assert_eq!(finish_reply(&mut db, "Can you approve?"), 0);
        let turn = running(&db, "a");
        let t = now();
        assert_eq!(
            ping(&mut db, "a", t, Some("Build failed")).unwrap()["requested"],
            true
        );
        assert_eq!(sent(&db, t + MINUTE, 0), 0);
        assert_eq!(sent(&db, t + MINUTE + 1, t + 100), 0);
        let mut count = 0;
        deliver(
            &db,
            &provider(),
            t + MINUTE + 101,
            &AtomicI64::new(t + 100),
            |_, w| {
                assert_eq!(w.ping.as_deref(), Some("Build failed"));
                count += 1;
                Ok(Outcome::Sent)
            },
        )
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            ping(&mut db, "a", t + 6 * MINUTE, None).unwrap()["requested"],
            false
        );
        configure(&mut db, &subscription(1), Some(&provider())).unwrap();
        emit(&db, "a", "assistant", "Could you approve?", None).unwrap();
        finish(&mut db, "a", turn, "idle", "").unwrap();
        assert_eq!(sent(&db, t + 7 * MINUTE, 0), 0);
    }

    #[test]
    fn desktop_ping_history_is_independent_of_delivery() {
        let mut db = fixture();
        let mut client = desktop::Client::default();
        let (socket, _peer) = UnixStream::pair().unwrap();
        let t = now();
        let turn = running(&db, "a");
        ping(&mut db, "a", t, Some("First")).unwrap();
        finish(&mut db, "a", turn, "idle", "").unwrap();
        running(&db, "a");
        ping(&mut db, "a", t + 6 * MINUTE, None).unwrap();
        let q = json!({"ping_version":"","opened":{}});
        let snap = desktop::snapshot(&db, &q, &mut client).unwrap();
        let rows = &snap["ping_inbox"];
        assert_eq!(rows[1]["message"], "First");
        assert_eq!(rows[0]["seen"], 0);
        let delta = json!({"ping_version":snap["ping_version"],"opened":{}});
        assert!(
            desktop::snapshot(&db, &delta, &mut client)
                .unwrap()
                .get("ping_inbox")
                .is_none()
        );
        for action in ["read", "delete"] {
            request(
                &mut db,
                &mut client,
                json!({"op":"desktop-ping","action":action,"id":rows[0]["id"]}),
                &socket,
            )
            .unwrap();
            let next = desktop::snapshot(&db, &delta, &mut client).unwrap();
            if action == "read" {
                assert_eq!(next["ping_inbox"][0]["seen"], 1);
            } else {
                assert_eq!(next["ping_inbox"], json!([rows[1]]));
            }
        }
        assert_eq!(
            ping(&mut db, "a", t + 7 * MINUTE, None).unwrap()["requested"],
            false
        );
    }

    #[test]
    fn ping_survives_finish_but_not_new_input_or_opt_out() {
        let mut db = fixture();
        configure(&mut db, &subscription(1), Some(&provider())).unwrap();
        let turn = running(&db, "a");
        let t = now();
        ping(&mut db, "a", t, None).unwrap();
        emit(&db, "a", "assistant", "Here it is.", None).unwrap();
        finish(&mut db, "a", turn, "idle", "").unwrap();
        assert_eq!(sent(&db, t + MINUTE + 1, 0), 1);
        let turn = running(&db, "a");
        assert_eq!(
            ping(&mut db, "a", t + MINUTE, None).unwrap()["requested"],
            false
        );
        assert_eq!(
            ping(&mut db, "a", t + 6 * MINUTE, None).unwrap()["requested"],
            true
        );
        finish(&mut db, "a", turn, "idle", "").unwrap();
        running(&db, "a");
        assert_eq!(sent(&db, t + 8 * MINUTE, 0), 0);
        ping(&mut db, "a", t + 12 * MINUTE, None).unwrap();
        let mut q = subscription(1);
        q["action"] = "disable".into();
        configure(&mut db, &q, None).unwrap();
        assert_eq!(sent(&db, t + 14 * MINUTE, 0), 0);
    }

    #[test]
    fn one_budget_across_roots_and_no_subagent_pings() {
        let mut db = fixture();
        let t = now();
        for id in ["b", "c", "d", "e", "f"] {
            db.execute("INSERT INTO agents(id,title,cwd,model,effort,created,updated) VALUES(?,'title','','','',1,1)",[id]).unwrap();
            running(&db, id);
        }
        db.execute("UPDATE agents SET parent='a' WHERE id='b'", [])
            .unwrap();
        assert!(ping(&mut db, "b", t, None).is_err());
        for id in ["c", "d", "e"] {
            assert_eq!(ping(&mut db, id, t, None).unwrap()["requested"], true);
        }
        assert_eq!(ping(&mut db, "f", t, None).unwrap()["requested"], false);
        assert_eq!(
            ping(&mut db, "f", t + 5 * MINUTE, None).unwrap()["requested"],
            true
        );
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
        assert_eq!(
            result,
            json!({"available":true,"minutes":1,"automatic":true})
        );
        let t = finish_reply(&mut db, "Allow?") + MINUTE + 1;
        deliver(&db, &provider(), t, &AtomicI64::new(0), |_, _| {
            Ok(Outcome::Retry)
        })
        .unwrap();
        assert_eq!(sent(&db, t + 1, 0), 0);
        assert_eq!(sent(&db, t + MINUTE, 0), 1);
    }
}
