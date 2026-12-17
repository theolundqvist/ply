use serde::Deserialize;
use std::{fs, io, path::Path, time::Duration};

#[derive(Deserialize)]
pub struct Snapshot {
    pub updated: String,
    pub rows: Vec<Row>,
}
#[derive(Deserialize)]
pub struct Row {
    pub number: u32,
    pub repo: String,
    pub author: String,
    pub title: String,
    pub description: String,
    pub group: String,
    #[serde(default)]
    pub phase: String,
    pub status: String,
    pub ci: String,
    pub threads: Option<u32>,
    pub head: String,
    #[serde(default)]
    pub approval_head: String,
    pub url: String,
    #[serde(default)]
    pub idle_minutes: Option<u64>,
    #[serde(default)]
    pub held: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub deadline: String,
    #[serde(default)]
    pub due: bool,
}
pub const GROUPS: [(&str, &str); 15] = [
    ("Due", "Recheck now"),
    ("Ready", "Marked ready"),
    ("Draft", "Drafts"),
    ("Other", "Other PRs"),
    ("Urgent", "Staging blockers"),
    ("Product", "Product changes"),
    ("Fixes", "Bug fixes & error reporting"),
    ("CI", "CI improvements"),
    ("Hold", "On hold"),
    ("Approved", "Approved · with owners"),
    ("Triage", "New · checking evidence"),
    ("Inherited", "Earlier approvals & holds"),
    ("Superseded", "Superseded"),
    ("Parked", "Parked & drafts"),
    ("Team", "Teammates & automation"),
];
impl Snapshot {
    pub fn read(path: &Path) -> io::Result<(Self, bool)> {
        let file = fs::File::open(path)?;
        let stale = file
            .metadata()?
            .modified()?
            .elapsed()
            .map_or(true, |age| age > Duration::from_secs(150));
        let snapshot: Self = serde_json::from_reader(file)?;
        Ok((snapshot, stale))
    }
    pub fn count(&self, group: &str) -> usize {
        self.rows.iter().filter(|r| r.group == group).count()
    }
    pub fn decisions(&self) -> usize {
        self.rows.iter().filter(|r| r.tab() == 0).count()
    }
}
impl Row {
    pub fn quiet(&self) -> bool {
        self.phase != "Merged" && self.idle_minutes.is_some_and(|m| m >= 15)
    }
    pub fn tab(&self) -> usize {
        match self.phase.as_str() {
            "Ready" => 0,
            "Merging" => 1,
            "Working" => 3,
            "Held" => 4,
            "Drafts" => 6,
            _ => 2,
        }
    }
    pub fn needs_decision(&self) -> bool {
        matches!(self.phase.as_str(), "Ready" | "Open")
            && !self.held
            && !matches!(
                self.group.as_str(),
                "Hold" | "Superseded" | "Inherited" | "Approved" | "Draft"
            )
    }
}
