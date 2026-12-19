use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    os::unix::{
        ffi::OsStrExt,
        fs::{OpenOptionsExt, PermissionsExt},
    },
    time::{Duration, Instant},
};

mod journal;

// Only fingerprints, UTC days and dollar amounts belong in the cache. In particular,
// a hit must not depend on retaining a transcript, project path or provider handle.
type Key = [u8; 16];

fn key(parts: &[&[u8]]) -> Key {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize()[..16].try_into().unwrap()
}

fn reference(source: &str, id: &str) -> Key {
    key(&[source.as_bytes(), id.as_bytes()])
}

fn day(time: Option<i64>) -> Option<i64> {
    const DAY: i64 = 86_400_000;
    time.filter(|t| (1..253_402_300_800_000).contains(t))
        .map(|t| t / DAY * DAY)
}

fn cache() -> Result<Connection> {
    let path = crate::home().join("import-spend-v1.db");
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    if file.metadata()?.permissions().mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, name BLOB UNIQUE, stamp TEXT);
         CREATE TABLE IF NOT EXISTS journals(id INTEGER PRIMARY KEY,
            file INTEGER REFERENCES files ON DELETE CASCADE, source TEXT, external BLOB, handle BLOB, fork INTEGER);
         CREATE INDEX IF NOT EXISTS by_file ON journals(file);
         CREATE TABLE IF NOT EXISTS calls(journal INTEGER REFERENCES journals ON DELETE CASCADE,
            bill BLOB, day INTEGER, usd REAL, local INTEGER, PRIMARY KEY(journal,bill)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS summary(id INTEGER PRIMARY KEY, prices BLOB, owners BLOB, result TEXT)",
    )?;
    Ok(db)
}

#[derive(Default)]
struct Totals {
    days: BTreeMap<i64, [f64; PROVIDERS.len()]>,
    undated: f64,
    unpriced: u64,
}

impl Totals {
    fn add(&mut self, source: &str, date: Option<i64>, usd: f64) {
        if usd == 0. {
            return;
        }
        if let Some(date) = date {
            let index = PROVIDERS.iter().position(|p| *p == source).unwrap();
            self.days.entry(date).or_default()[index] += usd;
        } else {
            self.undated += usd;
        }
    }

    fn value(self) -> Value {
        let mut total = self.undated;
        let days: Vec<_> = self
            .days
            .into_iter()
            .map(|(day, amounts)| {
                total += amounts.iter().sum::<f64>();
                let mut row = json!({"day":day});
                for (provider, amount) in PROVIDERS.iter().zip(amounts) {
                    row[*provider] = amount.into();
                }
                row
            })
            .collect();
        json!({"days":days,"total":total,"unpriced":self.unpriced,"undated":self.undated})
    }
}

#[derive(Default)]
struct Owner {
    date: Option<i64>,
    cost: f64,
    priced: f64,
    unpriced: u64,
    last: Option<Key>,
}

#[derive(Default)]
struct Owners {
    by_ref: HashMap<Key, usize>,
    agents: Vec<Owner>,
}

impl Owners {
    fn read(store: &Store) -> Result<(Self, Key)> {
        let mut entries: Vec<_> = store.meta.iter().collect();
        entries.sort_unstable_by_key(|(name, _)| *name);
        let mut ids = HashMap::new();
        let mut owners = Self::default();
        let mut version = Sha256::new();
        for (alias, meta) in entries {
            let meta = &store.meta[&meta.key];
            let Some(cost) = meta.cost_usd else { continue };
            let (source, id) = alias.split_once(':').unwrap();
            let alias = reference(source, id);
            let date = match day(Some(meta.updated)) {
                Some(day) => Some(day),
                None => day(timestamp(&store.db, &meta.created)?),
            };
            let index = *ids.entry(&meta.id).or_insert_with(|| {
                owners.agents.push(Owner {
                    cost,
                    date,
                    ..Owner::default()
                });
                owners.agents.len() - 1
            });
            owners.by_ref.insert(alias, index);
            version.update(alias);
            version.update((index as u64).to_le_bytes());
            version.update(cost.to_le_bytes());
            version.update(date.unwrap_or(-1).to_le_bytes());
        }
        Ok((owners, version.finalize()[..16].try_into().unwrap()))
    }

    fn totals(mut self, db: &Connection) -> Result<Value> {
        // Sort on disk rather than holding all historical request IDs in memory.
        // The same reply can occur in an archive, a fork and a Paseo copy.
        let mut query = db.prepare(
            "SELECT c.bill,c.day,c.usd,j.source,j.external,j.handle,
                    CASE WHEN c.local AND NOT j.fork THEN j.external END AS origin
             FROM calls c JOIN journals j ON j.id=c.journal
             ORDER BY c.bill,origin DESC,c.usd IS NULL,c.usd DESC,c.day IS NULL,c.journal",
        )?;
        let mut rows = query.query([])?;
        let mut totals = Totals::default();
        let mut previous: Option<(Key, Option<Key>)> = None;
        while let Some(row) = rows.next()? {
            let bill: Key = row.get(0)?;
            let usd: Option<f64> = row.get(2)?;
            // Locally generated entry IDs need only be unique within an independent
            // session. Forks can repeat those entries but must not hide a second root.
            let origin: Option<Key> = row.get(6)?;
            let first = previous
                .is_none_or(|(last, root)| last != bill || (origin.is_some() && origin != root));
            if first {
                if let Some(usd) = usd {
                    totals.add(row.get_ref(3)?.as_str()?, row.get(1)?, usd);
                } else {
                    totals.unpriced += 1;
                }
                previous = Some((bill, origin));
            }
            if !self.by_ref.is_empty() {
                let external = row.get_ref(4)?.as_blob()?;
                let handle = row.get_ref(5)?.as_blob()?;
                if let Some(&index) = self
                    .by_ref
                    .get(external)
                    .or_else(|| self.by_ref.get(handle))
                {
                    let owner = &mut self.agents[index];
                    if owner.last != Some(bill) {
                        owner.last = Some(bill);
                        owner.priced += usd.unwrap_or_default();
                        owner.unpriced += u64::from(first && usd.is_none());
                    }
                }
            }
        }
        // A Paseo total covers its native provider, not an additional inference.
        for owner in self.agents {
            if (owner.unpriced > 0 || owner.priced == 0.) && owner.cost > owner.priced {
                totals.add("paseo", owner.date, owner.cost - owner.priced);
                totals.unpriced -= owner.unpriced;
            }
        }
        Ok(totals.value())
    }
}

struct Scan<'a> {
    db: &'a Connection,
    prices: Value,
    archives: Option<Result<archive::Api>>,
    changed: bool,
    errors: usize,
    files: usize,
    scanned: usize,
    sent: Instant,
}

impl Scan<'_> {
    fn file(
        &mut self,
        source: &str,
        path: &Path,
        conversation: Option<(&str, &agy::Conversation)>,
    ) -> Result<()> {
        self.scanned += 1;
        let signature = || match conversation {
            Some((_, item)) => agy::signature(item),
            None => stamp(path),
        };
        let Ok(version) = signature() else {
            self.errors += 1;
            return Ok(());
        };
        let name = key(&[source.as_bytes(), path.as_os_str().as_bytes()]);
        let existing: Option<i64> = self
            .db
            .prepare_cached("SELECT id FROM files WHERE name=? AND stamp=?")?
            .query_row(params![name, version], |r| r.get(0))
            .optional()?;
        let file = if let Some(id) = existing {
            id
        } else {
            self.changed = true;
            self.db
                .prepare_cached("DELETE FROM files WHERE name=?")?
                .execute([name])?;
            self.db
                .prepare_cached("INSERT INTO files(name) VALUES(?)")?
                .execute([name])?;
            let id = self.db.last_insert_rowid();
            let mut reader = journal::Reader::new(self.db, &self.prices, id);
            let result = if let Some((external, item)) = conversation {
                reader.agy(path, external, item.steps)
            } else if source == "omp" && path.extension().is_none_or(|x| x != "jsonl") {
                match self.archives.get_or_insert_with(archive::Api::load) {
                    Ok(api) => reader.archive(api, path),
                    Err(e) => Err(e.to_string().into()),
                }
            } else {
                fs::File::open(path)
                    .map_err(Into::into)
                    .and_then(|f| reader.jsonl(source, path, f))
            };
            if let Err(e) = result {
                if conversation.is_none() && e.is::<rusqlite::Error>() {
                    return Err(e);
                }
                reader.errors += 1;
            }
            // Partial reads are useful now but never become cache hits.
            if reader.errors == 0 && signature().ok().as_ref() == Some(&version) {
                self.db
                    .prepare_cached("UPDATE files SET stamp=? WHERE id=?")?
                    .execute(params![version, id])?;
            } else {
                self.errors += reader.errors.max(1);
            }
            id
        };
        self.db
            .prepare_cached("INSERT INTO live VALUES(?)")?
            .execute([file])?;
        Ok(())
    }

    fn progress(&mut self, publish: &mut impl FnMut(Value)) {
        if self.sent.elapsed() >= Duration::from_millis(200) {
            self.sent = Instant::now();
            publish(json!({"files":self.files,"scanned":self.scanned,"errors":self.errors}));
        }
    }
}

pub(super) fn scan(mut progress: impl FnMut(Value)) -> Result<Value> {
    let (home, paseo) = roots(None)?;
    let cache = cache()?;
    let previous: Option<String> = cache
        .query_row("SELECT result FROM summary WHERE id=1", [], |row| {
            row.get(0)
        })
        .optional()?;
    if let Some(raw) = previous.as_deref() {
        progress(serde_json::from_str(raw)?);
    }
    let mut store = Store::new(cache)?;
    let metadata = store.paseo(&paseo.join("agents"));
    let journals = [
        ("omp", omp::files(&mut store, &home, &paseo, None)?),
        (
            "claude",
            native::journals(&mut store, "claude", &home, None, false),
        ),
        (
            "codex",
            native::journals(&mut store, "codex", &home, None, false),
        ),
    ];
    let accounts = agy::accounts(&mut store, &home, None, false)?;
    let files = metadata
        + journals.iter().map(|(_, files)| files.len()).sum::<usize>()
        + accounts.iter().map(|a| a.items.len()).sum::<usize>();
    let errors = store.report.errors.len();
    progress(json!({"files":files,"scanned":metadata,"errors":errors}));
    let (owners, owner_key) = Owners::read(&store)?;
    let raw: Option<String> = crate::db()?
        .query_row("SELECT value FROM settings WHERE key='pricing'", [], |r| {
            r.get(0)
        })
        .optional()?;
    let raw = raw.as_deref().unwrap_or("null");
    let price_key = key(&[raw.as_bytes()]);
    let db = store.db.unchecked_transaction()?;
    db.execute("CREATE TEMP TABLE live(id INTEGER PRIMARY KEY)", [])?;
    let current = db
        .prepare("SELECT 1 FROM summary WHERE prices=?")?
        .exists([price_key])?;
    if !current {
        db.execute("DELETE FROM files", [])?;
    }
    let mut scan = Scan {
        db: &db,
        prices: serde_json::from_str(raw)?,
        archives: None,
        changed: !current,
        errors,
        files,
        scanned: metadata,
        sent: Instant::now(),
    };
    for (source, paths) in journals {
        for path in paths {
            scan.file(source, &path, None)?;
            scan.progress(&mut progress);
        }
    }
    for account in accounts {
        for (id, item) in account.items {
            if let Some(path) = &item.file {
                scan.file("agy", path, Some((&id, &item)))?;
            } else {
                scan.scanned += 1;
                scan.errors += usize::from(item.steps != Some(0));
            }
            scan.progress(&mut progress);
        }
    }
    scan.changed |= db.execute("DELETE FROM files WHERE id NOT IN live", [])? != 0;
    let unchanged = !scan.changed
        && db
            .prepare("SELECT 1 FROM summary WHERE owners=?")?
            .exists([owner_key])?;
    let mut result = if let Some(raw) = previous.as_deref().filter(|_| unchanged) {
        serde_json::from_str(raw)?
    } else {
        owners.totals(&db)?
    };
    result["files"] = scan.files.into();
    result["scanned"] = scan.scanned.into();
    result["errors"] = scan.errors.into();
    let encoded = result.to_string();
    if !unchanged || previous.as_ref() != Some(&encoded) {
        db.execute(
            "INSERT OR REPLACE INTO summary VALUES(1,?,?,?)",
            params![price_key, owner_key, encoded],
        )?;
    }
    db.commit()?;
    Ok(result)
}
