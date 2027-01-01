//! Files the user fills in for an agent. The agent names a path, the user enters
//! the contents in an app or a terminal, and only the outcome reaches the chat.
//! Contents must never enter sessions.db, a command line, an error or a log.
use crate::*;
use rusqlite::TransactionBehavior;
use std::{
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Mutex,
};

mod dotenv;
mod terminal;
pub(crate) use terminal::fill as fill_from_terminal;

pub(crate) const HELP: &str = "ply file request PATH [--env NAME...] [--note TEXT] [--replace]

Ask the user to fill in a file without showing you the contents. Use it for keys, long pastes and uploads.
Returns at once. The request waits in this chat, on any Ply client, until the user answers; no client has to be open.
You are woken with the outcome, never the contents. End your turn if nothing else is left to do.

  --env NAME...   Ask for these variables and merge them into a dotenv file. Other lines stay as they are.
  (no --env)      The user pastes text or picks any file, saved as PATH.
  --note TEXT     One line on what is needed and where to find it.
  --replace       Allow replacing an existing file. Not needed with --env.

New files are readable by this account only. The contents stay out of the chat, not out of reach: don't print the file.
Example: ply file request .env --env STRIPE_SECRET_KEY --note 'Test key from dashboard.stripe.com/test/apikeys'";

const TEXT_LIMIT: usize = 8 * 1024 * 1024;
const SENDER: &str = "file-request";

fn valid_name(name: &str) -> bool {
    name.len() <= 128
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

struct Ask {
    path: String,
    names: Vec<String>,
    note: String,
    replace: bool,
}

fn parse(args: &[String]) -> Result<Ask> {
    let mut ask = Ask {
        path: String::new(),
        names: vec![],
        note: String::new(),
        replace: false,
    };
    let mut env = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--env" => env = true,
            "--replace" => (ask.replace, env) = (true, false),
            "--note" => {
                env = false;
                ask.note = args.next().ok_or("--note needs text")?.trim().to_owned();
            }
            flag if flag.starts_with("--") => return Err(format!("Unknown option {flag}").into()),
            name if env => {
                // A pasted KEY=value would already be in the conversation.
                if !valid_name(name) {
                    return Err("--env takes variable names only, like STRIPE_SECRET_KEY".into());
                }
                if !ask.names.iter().any(|n| n == name) {
                    ask.names.push(name.to_owned());
                }
            }
            path if ask.path.is_empty() => ask.path = path.to_owned(),
            _ => return Err(HELP.into()),
        }
    }
    if ask.path.is_empty() {
        return Err(HELP.into());
    }
    if ask.names.is_empty() && env {
        return Err("--env needs at least one variable name".into());
    }
    if ask.names.len() > 32 {
        return Err("Ask for at most 32 variables at a time".into());
    }
    if ask.note.chars().count() > 300 || ask.note.chars().any(char::is_control) {
        return Err("Use one line of at most 300 characters for --note".into());
    }
    Ok(ask)
}

// Follow an existing link to the real file, so it is updated rather than replaced.
fn locate(path: &Path) -> Result<PathBuf> {
    if let Ok(real) = fs::canonicalize(path) {
        if !real.is_file() {
            return Err(format!("Expected a file path: {}", path.display()).into());
        }
        return Ok(real);
    }
    if path.is_symlink() {
        return Err(format!("Broken link: {}", path.display()).into());
    }
    let name = path.file_name().ok_or("Expected a file path")?;
    let dir = path.parent().ok_or("Expected a file path")?;
    let dir = fs::canonicalize(dir)
        .ok()
        .filter(|dir| dir.is_dir())
        .ok_or_else(|| format!("Missing directory: {}", dir.display()))?;
    Ok(dir.join(name))
}

// Secrets in a tracked or unignored file are one `git add` away from a leak.
fn unignored(path: &Path) -> bool {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["check-ignore", "-q", "--"])
        .arg(name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.code() == Some(1))
}

pub(crate) fn create(c: &mut Connection, q: &Value, args: &[String]) -> Result<Value> {
    let caller = q["caller"]
        .as_str()
        .ok_or("ply file request needs a Ply agent to answer to")?;
    let agent = agents::resolve(c, caller)?;
    let ask = parse(args)?;
    let base = Path::new(q["cwd"].as_str().ok_or("Missing working directory")?);
    let path = match ask.path.strip_prefix("~/") {
        Some(rest) => Path::new(&user_home()?).join(rest),
        None => base.join(&ask.path),
    };
    let path = locate(&path)?;
    let env = !ask.names.is_empty();
    if !env && !ask.replace && path.exists() {
        return Err(format!(
            "{} already exists. Use --replace to let the user replace it.",
            path.display()
        )
        .into());
    }
    let text = path
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or("Expected a plain UTF-8 path")?;
    let names = serde_json::to_string(&ask.names)?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let waiting: Option<String> = tx
        .query_row(
            "SELECT id FROM file_requests WHERE agent=? AND path=? AND names=? AND replace=? AND state='pending'",
            params![agent, text, names, ask.replace],
            |r| r.get(0),
        )
        .optional()?;
    let id = match waiting {
        Some(id) => {
            tx.execute(
                "UPDATE file_requests SET note=? WHERE id=?",
                (&ask.note, &id),
            )?;
            id
        }
        None => {
            let id = id()[..8].to_owned();
            tx.execute(
                "INSERT INTO file_requests(id,agent,path,names,note,replace,created) VALUES(?,?,?,?,?,?,?)",
                params![id, agent, text, names, ask.note, ask.replace, now()],
            )?;
            id
        }
    };
    // The sidebar and phone only refresh a chat's state when its activity moves.
    tx.execute("UPDATE agents SET updated=? WHERE id=?", (now(), &agent))?;
    tx.commit()?;
    daemon::wake();
    let mut answer = json!({"id":id,"path":text,"state":"pending"});
    if env && unignored(&path) {
        answer["warning"] = "Git does not ignore this file. Add it to .gitignore.".into();
    }
    Ok(answer)
}

const FIELDS: &str = "r.id,r.agent,a.title,r.path,r.names,r.note,r.replace,r.created";

fn request(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let names: Value = serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default();
    Ok(json!({
        "id":row.get::<_, String>(0)?, "agent":row.get::<_, String>(1)?, "title":row.get::<_, String>(2)?,
        "path":row.get::<_, String>(3)?, "env":names, "note":row.get::<_, String>(5)?,
        "replace":row.get::<_, bool>(6)?, "created":row.get::<_, i64>(7)?,
    }))
}

pub(crate) fn list(c: &Connection) -> Result<Value> {
    let mut stmt = c.prepare(&format!(
        "SELECT {FIELDS} FROM file_requests r JOIN agents a ON a.id=r.agent
         WHERE r.state='pending' AND a.state NOT IN ('killed','killing') ORDER BY r.created"
    ))?;
    let rows = stmt.query_map([], request)?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
}

// Requests for the open chats, including those their subagents made.
pub(crate) fn open(c: &Connection, opened: &str) -> Result<Value> {
    let mut stmt = c.prepare_cached(&format!(
        "SELECT {FIELDS},v.chat FROM file_request_chats v JOIN file_requests r ON r.id=v.request
         JOIN agents a ON a.id=r.agent WHERE v.chat IN (SELECT key FROM json_each(?)) ORDER BY r.created"
    ))?;
    let mut out = json!({});
    let mut rows = stmt.query([opened])?;
    while let Some(row) = rows.next()? {
        let chat: String = row.get(8)?;
        let mut item = request(row)?;
        if item["agent"] == chat {
            item["title"] = Value::Null;
        }
        match out[&chat].as_array_mut() {
            Some(items) => items.push(item),
            None => out[&chat] = json!([item]),
        }
    }
    Ok(out)
}

pub(crate) fn waiting(c: &Connection, agent: &str) -> Result<bool> {
    Ok(
        c.prepare_cached("SELECT 1 FROM file_request_chats WHERE chat=?")?
            .exists([agent])?,
    )
}

struct Pending {
    id: String,
    agent: String,
    path: PathBuf,
    names: Vec<String>,
    replace: bool,
}

fn pending(c: &Connection, q: &Value) -> Result<Pending> {
    let id = q["id"].as_str().ok_or("Missing request ID")?;
    let (agent, path, names, replace, state): (String, String, String, bool, String) = c
        .query_row(
            "SELECT agent,path,names,replace,state FROM file_requests WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
        .ok_or("Unknown file request")?;
    match state.as_str() {
        "pending" => Ok(Pending {
            id: id.to_owned(),
            agent,
            path: path.into(),
            names: serde_json::from_str(&names)?,
            replace,
        }),
        "done" => Err("This file was already saved".into()),
        "declined" => Err("This request was already declined".into()),
        _ => Err("The agent withdrew this request".into()),
    }
}

fn settle(c: &mut Connection, ask: &Pending, state: &str, message: &str) -> Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE file_requests SET state=?,ended=? WHERE id=? AND state='pending'",
        (state, now(), &ask.id),
    )?;
    // The file is already in place, so a chat closed meanwhile only loses the notice.
    let open = tx
        .prepare_cached("SELECT 1 FROM agents WHERE id=? AND state NOT IN ('killed','killing')")?
        .exists([&ask.agent])?;
    if open && !message.is_empty() {
        enqueue(
            &tx,
            &ask.agent,
            message,
            "steer",
            &format!("request:{}", ask.id),
            Some(SENDER),
        )?;
    }
    tx.commit()?;
    daemon::dispatch();
    Ok(())
}

/// A private file beside the destination, removed unless it is moved into place.
struct Draft(PathBuf);
impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Draft {
    fn write(dir: &Path, mode: u32, source: &mut dyn io::Read) -> Result<(Self, u64)> {
        let draft = Self(dir.join(format!(".ply-{}", id())));
        let mut file = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&draft.0)
            .map_err(|e| format!("Could not write in {}: {e}", dir.display()))?;
        let size = io::copy(source, &mut file)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        Ok((draft, size))
    }

    fn publish(self, target: &Path, replace: bool) -> Result<()> {
        if !replace {
            // Unlike a rename, a link never overwrites a file that appeared meanwhile.
            match fs::hard_link(&self.0, target) {
                Ok(()) => return Ok(()),
                // Some filesystems have no hard links.
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists && !target.exists() => (),
                Err(_) => {
                    return Err(
                        format!("{} exists now. It was not changed.", target.display()).into(),
                    );
                }
            }
        }
        fs::rename(&self.0, target)
            .map_err(|e| format!("Could not save {}: {e}", target.display()).into())
    }
}

// Only a finished upload, never another path the client could name.
fn upload(q: &Value) -> Result<Option<PathBuf>> {
    let Some(path) = q["upload"].as_str() else {
        return Ok(None);
    };
    let path = PathBuf::from(path);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(".");
    if path.parent() != Some(home().join("media").as_path())
        || name.starts_with('.')
        || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
    {
        return Err("Upload the file again".into());
    }
    Ok(Some(path))
}

fn plain(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

pub(crate) fn fill(c: &mut Connection, q: &Value) -> Result<Value> {
    // Two clients can answer at once, and two requests can name the same file.
    static FILLING: Mutex<()> = Mutex::new(());
    let _guard = FILLING.lock().unwrap_or_else(|e| e.into_inner());
    let upload = upload(q)?;
    // Never keep a second copy, also when saving fails.
    let _upload = upload.clone().map(Draft);
    let ask = pending(c, q)?;
    let target = locate(&ask.path)?;
    let dir = target.parent().ok_or("Expected a file path")?;
    let mode = fs::metadata(&target).map_or(0o600, |old| old.mode() & 0o777);
    let message = if ask.names.is_empty() {
        let (draft, size) = if let Some(path) = &upload {
            Draft::write(dir, mode, &mut fs::File::open(path)?)?
        } else {
            let text = q["text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Paste text or choose a file")?;
            if text.len() > TEXT_LIMIT {
                return Err("Paste at most 8 MB, or choose a file".into());
            }
            Draft::write(dir, mode, &mut text.as_bytes())?
        };
        draft.publish(&target, ask.replace)?;
        let from = match q["name"].as_str().filter(|_| upload.is_some()) {
            Some(name) => format!(" from the file named {:?}", plain(name, 120)),
            None => String::new(),
        };
        format!(
            "The user saved {}{from} ({size} bytes).",
            ask.path.display()
        )
    } else {
        let mut values = vec![];
        let mut skipped = vec![];
        for name in &ask.names {
            match q["env"][name].as_str().map(str::trim) {
                Some(value) if value.contains('\0') => {
                    return Err(format!("{name} contains a null character").into());
                }
                Some(value) if !value.is_empty() => values.push((name.as_str(), value)),
                _ => skipped.push(name.as_str()),
            }
        }
        if values.is_empty() {
            return Err("Enter at least one value".into());
        }
        let old = match fs::read(&target) {
            Ok(bytes) => Some(
                String::from_utf8(bytes)
                    .map_err(|_| format!("{} is not a text file", target.display()))?,
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let text = dotenv::merge(old.as_deref().unwrap_or_default(), &values);
        let (draft, _) = Draft::write(dir, mode, &mut text.as_bytes())?;
        draft.publish(&target, old.is_some())?;
        let set: Vec<_> = values.iter().map(|(name, _)| *name).collect();
        let mut text = format!("The user set {} in {}.", set.join(", "), ask.path.display());
        if !skipped.is_empty() {
            text.push_str(&format!(" Left blank: {}.", skipped.join(", ")));
        }
        text
    };
    settle(
        c,
        &ask,
        "done",
        &format!(
            "{message} The contents were not shown to you. Use the file without printing secrets."
        ),
    )?;
    Ok(json!({"id":ask.id,"path":ask.path,"state":"done"}))
}

pub(crate) fn decline(c: &mut Connection, q: &Value) -> Result<Value> {
    let ask = pending(c, q)?;
    let message = format!(
        "The user declined to fill in {}. Don't ask again without explaining why in chat.",
        ask.path.display()
    );
    settle(c, &ask, "declined", &message)?;
    Ok(json!({"id":ask.id,"state":"declined"}))
}

pub(crate) fn cancel(c: &mut Connection, args: &[String]) -> Result<Value> {
    let [id] = args else {
        return Err("Expected ply file cancel ID".into());
    };
    let ask = pending(c, &json!({"id":id}))?;
    settle(c, &ask, "cancelled", "")?;
    Ok(json!({"id":ask.id,"state":"cancelled"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn requests_name_variables_but_never_take_values() {
        let ask = parse(&words(".env --env A_KEY B2 A_KEY --note Why --replace")).unwrap();
        assert_eq!(
            (ask.path.as_str(), ask.note.as_str(), ask.replace),
            (".env", "Why", true)
        );
        assert_eq!(ask.names, ["A_KEY", "B2"]);
        assert_eq!(parse(&words("--env A --note x .env")).unwrap().path, ".env");
        for bad in [
            "",
            "--env A",
            ".env --env",
            ".env --env A=secret",
            ".env --env 1A",
            ".env other",
            ".env --value x",
        ] {
            let error = parse(&words(bad)).err().expect(bad).to_string();
            assert!(!error.contains("secret"), "{error}");
        }
    }
}
