use super::{Reading, Recorder, Result, Value, thread};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Duration,
};

type Sources = Vec<(String, Result<Value, &'static str>)>;

fn usage(name: &str) -> Result<Value, &'static str> {
    let mut cmd = if name == "omp" {
        crate::provider::omp_command()
    } else {
        crate::provider::agy_command(name)
    };
    let output =
        crate::process_group::output(cmd.args(["usage", "--json"]), Duration::from_secs(30))
            .map_err(|e| match e.kind() {
                io::ErrorKind::TimedOut => "timed out",
                io::ErrorKind::NotFound => "command not found",
                _ => "could not start",
            })?;
    if !output.status.success() {
        return Err(match output.status.code() {
            Some(124 | 137) => "timed out",
            Some(127) => "command not found",
            _ => "unavailable",
        });
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "invalid response")
}

pub(super) fn fetch() -> Sources {
    thread::scope(|s| {
        std::iter::once("omp".to_owned())
            .chain(crate::provider::agy_profiles())
            .map(|name| {
                s.spawn(move || {
                    let report = usage(&name);
                    (name, report)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|task| task.join().unwrap())
            .collect()
    })
}

pub(super) fn save(
    recorder: &mut Recorder<'_>,
    time: i64,
    sources: Sources,
    errors: &mut Vec<String>,
) -> Result<()> {
    // A successful login clears the live identity, not its absence from earlier samples.
    recorder.c.execute(
        "INSERT OR REPLACE INTO quota_sign_outs(account,signed_out,until)
         SELECT account,signed_out,?1 FROM quota_identities WHERE signed_out<?1",
        [time],
    )?;
    // Credits are a snapshot, not part of the historical capacity curve.
    recorder.c.execute("DELETE FROM quota_reset_credits", [])?;
    for (name, source) in sources {
        let reason = match source {
            Err(reason) => reason,
            Ok(value) => {
                let complete = if name == "omp" {
                    omp(recorder, time, &value)?
                } else {
                    agy(recorder, time, &name, &value)?
                };
                if complete {
                    continue;
                }
                "incomplete response"
            }
        };
        errors.push(format!("{} usage: {reason}", name.to_ascii_uppercase()));
    }
    Ok(())
}

fn identity(provider: &str, meta: &Value) -> Option<String> {
    let mut hash = Sha256::new().chain_update(provider);
    if let Some(text) = ["accountId", "email"]
        .into_iter()
        .find_map(|k| meta[k].as_str().filter(|s| !s.is_empty()))
    {
        hash.update(text);
    } else {
        let number = meta["credentialId"]
            .as_i64()
            .or_else(|| meta["id"].as_i64())?;
        hash.update(number.to_be_bytes());
    }
    let mut key = format!("{:x}", hash.finalize());
    key.truncate(24);
    Some(key)
}

fn reset_target(source: &Value, id: &str) -> Result<(u64, u32)> {
    let mut reports = source["reports"]
        .as_array()
        .ok_or("Missing usage reports")?
        .iter()
        .filter(|r| {
            r["provider"] == "openai-codex"
                && identity("openai-codex", &r["metadata"]).as_deref() == Some(id)
        });
    let report = reports
        .next()
        .ok_or("Codex account not found in current usage")?;
    if reports.next().is_some() {
        return Err("Multiple usage reports match this account".into());
    }
    let target = report["metadata"]["credentialId"]
        .as_u64()
        .ok_or("Missing Codex account number")?;
    Ok((target, reset_credits("codex", report, &Value::Null)))
}

pub fn reset(args: &[String]) -> Result<Value> {
    let (label, confirm) = match args {
        [label] => (label, false),
        [label, flag] if flag == "--confirm" => (label, true),
        _ => return Err("usage: ply quota reset \"Codex 01\" [--confirm]".into()),
    };
    let quota = crate::rpc(&serde_json::json!({"op":"quota"}))?;
    let mut accounts = quota["accounts"]
        .as_array()
        .ok_or("Missing quota accounts")?
        .iter()
        .filter(|a| {
            a["provider"] == "codex"
                && a["label"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(label))
        });
    let account = accounts
        .next()
        .ok_or("Use a Codex account label from ply quota")?;
    if accounts.next().is_some() || account["enabled"] != true {
        return Err("Choose a uniquely named, enabled Codex account".into());
    }
    let id = account["id"].as_str().ok_or("Missing account ID")?;
    if confirm {
        return crate::rpc(
            &serde_json::json!({"op":"quota-reset","id":id,"label":account["label"],"confirm":true}),
        );
    }
    let (_, available) = available_reset(id, label)?;
    Ok(
        serde_json::json!({"account":label,"available":available,"spent":0,"next":"Append --confirm to spend one saved reset"}),
    )
}

fn available_reset(id: &str, label: &str) -> Result<(u64, u32)> {
    let (target, available) = reset_target(&usage("omp")?, id)?;
    if available == 0 {
        return Err(format!("No saved reset available for {label}").into());
    }
    Ok((target, available))
}

pub fn spend_reset(c: &super::Connection, request: &Value) -> Result<Value> {
    static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = BUSY
        .try_lock()
        .map_err(|_| "A reset is already in progress")?;
    if request["confirm"] != true {
        return Err("Confirm the reset first".into());
    }
    let id = request["id"].as_str().ok_or("Missing account ID")?;
    let label = request["label"].as_str().ok_or("Missing account label")?;
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM quota_accounts
         WHERE id=? AND label=? AND provider='codex' AND enabled=1)",
        [id, label],
        |r| r.get::<_, bool>(0),
    )? {
        return Err("Account changed. Refresh usage before resetting.".into());
    }
    let (target, _) = available_reset(id, label)?;
    let result = crate::process_group::output(
        crate::provider::omp_command().args([
            "usage",
            "reset",
            &format!("openai-codex/{target}"),
            "--redact",
        ]),
        Duration::from_secs(60),
    );
    super::refresh();
    if !result.is_ok_and(|output| output.status.success()) {
        return Err("Reset not confirmed. Check the account balance before retrying.".into());
    }
    Ok(serde_json::json!({"account":label,"spent":1,"refreshRequested":true}))
}

fn omp_kind(provider: &str, limit: &Value) -> Option<usize> {
    match (provider, limit["id"].as_str()?) {
        ("claude", "anthropic:7d") => Some(0),
        ("claude", "anthropic:5h") => Some(2),
        ("claude", "anthropic:7d:fable") => Some(3),
        ("codex", key @ ("openai-codex:primary" | "openai-codex:secondary")) => {
            let window = &limit["window"];
            match (window["durationMs"].as_i64(), window["id"].as_str()) {
                (Some(18_000_000), _) | (_, Some("5h")) => Some(4),
                (Some(604_800_000), _) | (_, Some("7d")) => Some(1),
                (None, None) if key == "openai-codex:primary" => Some(1),
                _ => None,
            }
        }
        _ => None,
    }
}

fn fraction(left: Option<f64>) -> Option<f64> {
    left.filter(|v| (0.0..=1.0).contains(v))
}

fn reset_credits(provider: &str, report: &Value, limit: &Value) -> u32 {
    let credits = &report["resetCredits"];
    if provider == "codex" {
        return credits["availableCount"]
            .as_u64()
            .and_then(|n| n.try_into().ok())
            .unwrap_or(0);
    }
    // Claude grants can cover Fable and 5h without clearing the weekly limit.
    credits["credits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            c["status"] == "available"
                && c["clears"]
                    .as_array()
                    .is_some_and(|ids| ids.contains(&limit["id"]))
        })
        .filter_map(|c| u32::try_from(c["remainingCount"].as_u64()?).ok())
        .fold(0, u32::saturating_add)
}

// Plain words only: the provider's error text never leaves the sampler.
fn sign_out_reason(cause: &str) -> &'static str {
    let cause = cause.to_ascii_lowercase();
    if cause.contains("expired") || cause.contains("invalid_grant") {
        "Sign-in expired"
    } else if cause.contains("revoked") {
        "Access revoked"
    } else {
        "Sign-in stopped working"
    }
}

fn who<'a>(meta: &'a Value, key: &str) -> Option<&'a str> {
    meta[key].as_str().filter(|s| !s.is_empty())
}

// An account is signed out when every credential for it was disabled; one working
// credential for the same account, by identity or email, keeps it signed in.
fn sign_outs(
    rec: &mut Recorder<'_>,
    time: i64,
    source: &Value,
    working: &BTreeSet<String>,
    emails: &BTreeSet<(&str, String)>,
) -> Result<()> {
    let Some(disabled) = source["disabledCredentials"].as_array() else {
        return Ok(());
    };
    rec.c.execute(
        "UPDATE quota_identities SET signed_out=NULL,reason=NULL",
        [],
    )?;
    let mut latest = BTreeMap::new();
    for entry in disabled {
        let vendor = match entry["provider"].as_str() {
            Some(v @ ("anthropic" | "openai-codex")) => v,
            _ => continue,
        };
        if entry["type"].as_str().is_some_and(|t| t != "oauth") {
            continue;
        }
        let email = who(entry, "email");
        let Some(id) = identity(vendor, entry).filter(|id| {
            !working.contains(id)
                && email.is_none_or(|e| !emails.contains(&(vendor, e.to_lowercase())))
        }) else {
            continue;
        };
        let Some(&num) = rec.accounts.get(&id) else {
            continue;
        };
        let at = entry["disabledAtMs"]
            .as_i64()
            .filter(|&t| t > 0)
            .unwrap_or(time);
        if latest.get(&num).is_none_or(|(t, _)| at > *t) {
            latest.insert(num, (at, entry));
        }
    }
    for (num, (at, entry)) in latest {
        rec.c.execute(
            "INSERT INTO quota_identities(account,email,org,signed_out,reason) VALUES(?,?,?,?,?)
             ON CONFLICT(account) DO UPDATE SET email=coalesce(excluded.email,email),
             org=coalesce(excluded.org,org),signed_out=excluded.signed_out,reason=excluded.reason",
            (
                num,
                who(entry, "email"),
                who(entry, "orgName"),
                at,
                sign_out_reason(entry["cause"].as_str().unwrap_or_default()),
            ),
        )?;
    }
    Ok(())
}

fn omp(rec: &mut Recorder<'_>, time: i64, source: &Value) -> Result<bool> {
    let mut profiles = BTreeMap::new();
    let mut emails = BTreeSet::new();
    let mut complete = source["reports"].is_array();
    for key in ["reports", "accountsWithoutUsage"] {
        for entry in source[key].as_array().into_iter().flatten() {
            let (vendor, provider) = match entry["provider"].as_str() {
                Some("anthropic") => ("anthropic", "claude"),
                Some("openai-codex") => ("openai-codex", "codex"),
                _ => continue,
            };
            let meta = if key == "reports" {
                &entry["metadata"]
            } else if entry["type"].as_str().is_none_or(|t| t == "oauth") {
                entry
            } else {
                continue;
            };
            let Some(id) = identity(vendor, meta) else {
                complete = false;
                continue;
            };
            if let Some(email) = who(meta, "email") {
                emails.insert((vendor, email.to_lowercase()));
            }
            let fetched = entry["fetchedAt"].as_i64().unwrap_or(0);
            let profile = profiles
                .entry(id)
                .or_insert((provider, fetched, entry, meta));
            if fetched > profile.1 {
                *profile = (provider, fetched, entry, meta);
            }
        }
    }
    let working = profiles.keys().cloned().collect();
    sign_outs(rec, time, source, &working, &emails)?;
    if profiles.is_empty() {
        return Ok(false);
    }
    for (id, (provider, fetched, entry, meta)) in profiles {
        let num = rec.account(provider, &id)?;
        rec.c.execute(
            "INSERT INTO quota_identities(account,email,org) VALUES(?,?,?)
             ON CONFLICT(account) DO UPDATE SET email=coalesce(excluded.email,email),
             org=coalesce(excluded.org,org),signed_out=NULL,reason=NULL",
            (num, who(meta, "email"), who(meta, "orgName")),
        )?;
        let mut limits = [None; 5];
        for limit in entry["limits"].as_array().into_iter().flatten() {
            if let Some(kind) = omp_kind(provider, limit) {
                limits[kind] = Some(limit);
            }
        }
        let weekly = usize::from(provider == "codex");
        if limits[weekly].is_none() {
            complete = false;
            limits[weekly] = Some(&Value::Null);
        }
        let double = limits[2].is_none();
        for (kind, limit) in limits.into_iter().enumerate() {
            let Some(limit) = limit else { continue };
            let disabled = limit["disabled"] == true || limit["status"] == "disabled";
            let amount = &limit["amount"];
            let left = if disabled {
                None
            } else {
                fraction(amount["remainingFraction"].as_f64())
                    .or_else(|| fraction(amount["usedFraction"].as_f64()).map(|v| 1.0 - v))
            };
            let available = reset_credits(provider, entry, limit);
            if available > 0 && !disabled && left.is_some() {
                rec.c.execute(
                    "INSERT INTO quota_reset_credits(account,kind,available) VALUES(?,?,?)",
                    (num, kind, available),
                )?;
            }
            complete &= disabled || (left.is_some() && fetched > 0);
            rec.record(
                time,
                kind,
                num,
                Reading {
                    left,
                    fetched,
                    reset: limit["window"]["resetsAt"].as_i64().filter(|&t| t > 0),
                    weight: if kind == 0 && double { 2 } else { 1 },
                    disabled,
                },
            )?;
        }
    }
    Ok(complete)
}

fn agy(rec: &mut Recorder<'_>, time: i64, name: &str, source: &Value) -> Result<bool> {
    let Some(groups) = source["command"]["data"]["groups"].as_array() else {
        return Ok(false);
    };
    if source["status"] != "SUCCESS" {
        return Ok(false);
    }
    let num = rec.account(name, name)?;
    let mut complete = true;
    for (kind, key) in [(5, "gemini-weekly"), (6, "gemini-5h")] {
        let bucket = groups
            .iter()
            .flat_map(|g| g["buckets"].as_array().into_iter().flatten())
            .find(|b| b["id"] == key)
            .unwrap_or(&Value::Null);
        let disabled = bucket["disabled"] == true;
        let left = if disabled {
            None
        } else {
            fraction(bucket["remaining_fraction"].as_f64())
        };
        complete &= disabled || left.is_some();
        let reset = match bucket["reset_time"].as_str() {
            Some(stamp) if !disabled => rec.c.query_row(
                "SELECT CAST(round((julianday(?)-2440587.5)*86400000) AS INTEGER)",
                [stamp],
                |r| r.get(0),
            )?,
            _ => None,
        };
        rec.record(
            time,
            kind,
            num,
            Reading {
                fetched: time,
                left,
                reset,
                weight: 1,
                disabled,
            },
        )?;
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reject_unconfirmed_or_changed_reset_before_contacting_provider() -> Result<()> {
        let c = rusqlite::Connection::open_in_memory()?;
        c.execute_batch(crate::quota::SCHEMA)?;
        c.execute(
            "INSERT INTO quota_accounts(id,provider,label) VALUES('a','codex','New')",
            [],
        )?;
        let request = json!({"id":"a","label":"New"});
        assert_eq!(
            spend_reset(&c, &request).unwrap_err().to_string(),
            "Confirm the reset first"
        );
        let stale = json!({"id":"a","label":"Old","confirm":true});
        assert!(
            spend_reset(&c, &stale)
                .unwrap_err()
                .to_string()
                .contains("Account changed")
        );
        Ok(())
    }

    #[test]
    fn reset_requires_one_matching_codex_report() {
        let meta = json!({"accountId":"a","credentialId":42});
        let id = identity("openai-codex", &meta).unwrap();
        let report =
            json!({"provider":"openai-codex","metadata":meta,"resetCredits":{"availableCount":1}});
        let mut source = json!({"reports":[{"provider":"anthropic","metadata":meta},report]});
        assert_eq!(reset_target(&source, &id).unwrap(), (42, 1));
        assert!(reset_target(&source, "unknown").is_err());
        source["reports"].as_array_mut().unwrap().push(report);
        assert!(reset_target(&source, &id).is_err());
    }

    #[test]
    fn quota_reset_credits_follow_the_latest_report_and_window() -> Result<()> {
        let c = rusqlite::Connection::open_in_memory()?;
        c.execute_batch(crate::quota::SCHEMA)?;
        let mut recorder = Recorder::new(&c)?;
        let mut report = json!({"reports":[
            {"provider":"openai-codex","metadata":{"credentialId":1},"fetchedAt":100,
             "limits":[{"id":"openai-codex:primary","amount":{"remainingFraction":0.0}}],
             "resetCredits":{"availableCount":1}},
            {"provider":"anthropic","metadata":{"credentialId":2},"fetchedAt":100,
             "limits":[{"id":"anthropic:7d","amount":{"remainingFraction":0.5}},
                       {"id":"anthropic:7d:fable","amount":{"remainingFraction":0.2}}],
             "resetCredits":{"credits":[
                {"status":"available","remainingCount":2,"clears":["anthropic:7d:fable"]},
                {"status":"unavailable","remainingCount":1,"clears":["anthropic:7d:fable"]}]}}
        ]});
        for (time, expected) in [(100, vec![(1, 1), (3, 2)]), (101, vec![(3, 2)])] {
            c.execute("INSERT INTO quota_ticks(time) VALUES(?)", [time])?;
            save(
                &mut recorder,
                time,
                vec![("omp".into(), Ok(report.clone()))],
                &mut vec![],
            )?;
            let counts = c
                .prepare("SELECT kind,available FROM quota_reset_credits ORDER BY kind")?
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(counts, expected);
            report["reports"][0]["resetCredits"] = Value::Null;
        }
        Ok(())
    }

    #[test]
    fn accounts_are_signed_out_only_without_a_working_credential() -> Result<()> {
        type State = (Option<String>, Option<String>, Option<i64>, Option<String>);
        let c = rusqlite::Connection::open_in_memory()?;
        c.execute_batch(crate::quota::SCHEMA)?;
        let mut recorder = Recorder::new(&c)?;
        let limits = json!([{"id":"anthropic:7d","amount":{"remainingFraction":0.5}}]);
        let healthy = json!({"accountId":"a","email":"healthy@example.test"});
        let expired = json!({"accountId":"b","email":"expired@example.test"});
        let report = |meta: &Value| json!({"provider":"anthropic","metadata":meta,"fetchedAt":100,"limits":limits});
        let mut sample = |time: i64, source: Value| -> Result<()> {
            c.execute("INSERT INTO quota_ticks(time) VALUES(?)", [time])?;
            save(
                &mut recorder,
                time,
                vec![("omp".into(), Ok(source))],
                &mut vec![],
            )
        };
        sample(
            100,
            json!({"reports":[report(&healthy),report(&expired),report(&json!({"credentialId":9}))]}),
        )?;
        let gone = json!({"reports":[report(&healthy)],"disabledCredentials":[
            {"id":1,"provider":"anthropic","type":"oauth","accountId":"a","email":"healthy@example.test",
             "cause":"oauth refresh failed: Refresh token expired","disabledAtMs":120},
            {"id":2,"provider":"anthropic","type":"oauth","accountId":"b","email":"expired@example.test",
             "cause":"oauth refresh failed: 400 invalid_grant Refresh token expired","disabledAtMs":150},
            {"id":9,"provider":"anthropic","type":"oauth","orgName":"Example Org",
             "cause":"token revoked by provider","disabledAtMs":160},
            {"id":3,"provider":"anthropic","type":"oauth","accountId":"z","email":"unknown@example.test",
             "cause":"expired","disabledAtMs":170}
        ]});
        sample(200, gone)?;
        let state = |meta: Value| -> Result<State> {
            Ok(c.query_row(
                "SELECT email,org,signed_out,reason FROM quota_accounts
                 LEFT JOIN quota_identities ON account=num WHERE id=?",
                [identity("anthropic", &meta).unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?)
        };
        let email = |s: &str| Some(s.to_owned());
        assert_eq!(
            state(healthy.clone())?,
            (email("healthy@example.test"), None, None, None)
        );
        let signed_out = (
            email("expired@example.test"),
            None,
            Some(150),
            email("Sign-in expired"),
        );
        assert_eq!(state(expired.clone())?, signed_out);
        assert_eq!(
            state(json!({"credentialId":9}))?,
            (
                None,
                email("Example Org"),
                Some(160),
                email("Access revoked")
            )
        );
        let accounts: i64 = c.query_row("SELECT count(*) FROM quota_accounts", [], |r| r.get(0))?;
        assert_eq!(accounts, 3);
        let active = c
            .prepare("SELECT num,id FROM quota_accounts")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let points = |at| -> Result<Value> {
            Ok(crate::quota::history::series(&c, &active, at, at)?[0]["points"].take())
        };
        let before = points(200)?;
        assert!(before[1][1].is_number());
        sample(300, json!({"reports":[report(&healthy)]}))?;
        assert_eq!(state(expired.clone())?, signed_out);
        sample(
            400,
            json!({"reports":[report(&expired)],"disabledCredentials":[]}),
        )?;
        assert_eq!(
            &points(400)?.as_array().unwrap()[..2],
            before.as_array().unwrap()
        );
        assert_eq!(
            state(expired)?,
            (email("expired@example.test"), None, None, None)
        );
        Ok(())
    }
}
