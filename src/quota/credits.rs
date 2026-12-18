//! Optional local OMP credit router. The durable opt-in is model-specific;
//! installing, restarting or losing the router never authorizes a fallback.
use crate::{Connection, Result, Value, home, json, now};
use std::{
    fs,
    io::Read,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
};

const ASTRA: &str = "openai-codex/gpt-6.3-astra";

pub(crate) fn router(model: &str) -> Result<Option<PathBuf>> {
    if !model.starts_with("openai-codex/") {
        return Ok(None);
    }
    let dir = home().join("codex-credits");
    // Test installation, not liveness. A stopped service must not send a
    // request back through the ordinary, unrestricted gateway.
    Ok(dir.try_exists()?.then(|| dir.join("gateway.sock")))
}

fn snapshot(dir: &Path) -> Option<Value> {
    if !fs::metadata(dir.join("gateway.sock"))
        .ok()?
        .file_type()
        .is_socket()
    {
        return None;
    }
    let file = fs::File::open(dir.join("snapshot.json")).ok()?;
    let data: Value = serde_json::from_reader(file.take(65536)).ok()?;
    let age = now().checked_sub(data["sampled"].as_i64()?)?;
    if !(0..=2 * super::INTERVAL).contains(&age) {
        return None;
    }
    data["balances"]
        .as_object()?
        .values()
        .any(|v| v.as_f64().is_some_and(|n| n >= 0.))
        .then_some(data)
}

pub(super) fn append(result: &mut Value) {
    let dir = home().join("codex-credits");
    if !dir.is_dir() {
        return;
    }
    let data = snapshot(&dir);
    let enabled = fs::read(dir.join("allow-astra")).is_ok_and(|v| v == ASTRA.as_bytes());
    result["codexCredits"] = json!({"enabled":enabled, "available":data.is_some()});
    let Some(data) = data else { return };
    result["codexCredits"]["sampled"] = data["sampled"].clone();
    for account in result["accounts"].as_array_mut().into_iter().flatten() {
        if account["provider"] == "codex"
            && let Some(id) = account["id"].as_str()
        {
            account["creditBalance"] = json!(data["balances"][id].as_f64().filter(|n| *n >= 0.));
        }
    }
}

fn set(dir: &Path, q: &Value) -> Result<()> {
    if !dir.is_dir() {
        return Err("Codex credit routing is not installed".into());
    }
    let path = dir.join("allow-astra");
    if q["enabled"].as_bool().ok_or("Choose on or off")? {
        if q["confirm"] != true {
            return Err("Confirm paid Astra usage first".into());
        }
        if snapshot(dir).is_none() {
            return Err("Codex credit balances unavailable".into());
        }
        fs::write(path, ASTRA)?;
    } else if let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    Ok(())
}

pub fn toggle(c: &Connection, q: &Value) -> Result<Value> {
    set(&home().join("codex-credits"), q)?;
    super::refresh(); // Wake other Usage views polling by quota tick.
    super::report(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credit_opt_in_requires_confirmation_and_fresh_balances_but_off_always_works() {
        let dir = std::env::temp_dir().join(format!("ply-credit-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let _sock = std::os::unix::net::UnixListener::bind(dir.join("gateway.sock")).unwrap();
        let file = dir.join("snapshot.json");
        let allow = dir.join("allow-astra");
        let on = json!({"enabled":true,"confirm":true});
        for time in [0, now() + 100_000] {
            fs::write(
                &file,
                json!({"sampled":time,"balances":{"a":34.}}).to_string(),
            )
            .unwrap();
            assert!(set(&dir, &on).is_err());
        }
        fs::write(
            &file,
            json!({"sampled":now(),"balances":{"a":34.}}).to_string(),
        )
        .unwrap();
        assert!(set(&dir, &json!({"enabled":true})).is_err());
        assert!(!allow.exists());
        set(&dir, &on).unwrap();
        assert_eq!(fs::read_to_string(&allow).unwrap(), ASTRA);
        fs::remove_file(file).unwrap();
        for _ in 0..2 {
            set(&dir, &json!({"enabled":false})).unwrap();
        }
        assert!(!allow.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
