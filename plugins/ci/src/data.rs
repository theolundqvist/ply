use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command, thread, time::UNIX_EPOCH};

pub const WINDOW: i64 = 3 * 3600;
const REPO: &str = "scape-app/scape";
const GATE: &str = "release-candidate";
const LANES: [&str; 3] = ["core", "backend-ci", "desktop-ci"];

pub fn stamp(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.timestamp())
}

pub fn clock(t: i64) -> String {
    DateTime::from_timestamp(t, 0)
        .unwrap_or_default()
        .format("%H:%M")
        .to_string()
}

pub fn duration(seconds: i64) -> String {
    format!("{}m {:02}s", seconds / 60, seconds % 60)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Red,
    Green,
    Unknown,
}

#[derive(Debug)]
pub struct Change {
    pub at: i64,
    pub state: Status,
    pub sha: String,
    pub run: Option<u64>,
}

pub struct Watch {
    pub updated: i64,
    pub status: Status,
    pub sha: String,
    pub history: Vec<Change>,
    pub failures: Vec<(String, u64, u64)>,
}

fn short_sha(s: &str) -> String {
    if s.len() >= 8 && s.bytes().all(|c| c.is_ascii_hexdigit()) {
        s[..8].to_owned()
    } else {
        String::new()
    }
}

impl Watch {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let file =
            fs::File::open(dir.join("state.json")).map_err(|_| "Staging monitor unavailable")?;
        let updated = file
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .ok_or("Missing monitor timestamp")?
            .as_secs() as i64;
        let raw: Value = serde_json::from_reader(file).map_err(|_| "Invalid staging snapshot")?;
        let latest = raw["last_rc_sha"].as_str().unwrap_or_default();
        let status = match raw["last_rc_state"].as_str() {
            Some("success") => Status::Green,
            Some("failure" | "error") => Status::Red,
            _ => Status::Unknown,
        };
        // The workflow itself succeeds when it publishes a red verdict. Only the monitor
        // knows that verdict. Its state retains reds and its journal records recoveries.
        let mut history = Vec::new();
        let mut failures = Vec::new();
        for (sha, row) in raw["seen_rc"]
            .as_object()
            .ok_or("Missing staging history")?
        {
            let Some(at) = row["seen_at"].as_str().and_then(stamp) else {
                continue;
            };
            if !matches!(row["state"].as_str(), Some("failure" | "error")) {
                continue;
            }
            let run = row["target_url"]
                .as_str()
                .and_then(|s| s.strip_prefix("https://github.com/scape-app/scape/actions/runs/"))
                .and_then(|s| s.parse().ok());
            history.push(Change {
                at,
                state: Status::Red,
                sha: short_sha(sha),
                run,
            });
            if sha == latest && status == Status::Red {
                for j in row["failed_jobs"].as_array().into_iter().flatten() {
                    if let (Some(name), Some(r), Some(id)) = (
                        j["name"].as_str(),
                        j["run_id"].as_str().and_then(|s| s.parse().ok()),
                        j["job_id"].as_u64(),
                    ) {
                        failures.push((name.to_owned(), r, id));
                    }
                }
            }
        }
        if let Ok(log) = fs::read_to_string(dir.join("staging-ci-watch.log")) {
            for line in log.lines() {
                let Some((date, tail)) = line.split_once("] Staging recovered to GREEN on ") else {
                    continue;
                };
                if let Some(at) = date.strip_prefix('[').and_then(stamp) {
                    history.push(Change {
                        at,
                        state: Status::Green,
                        sha: short_sha(tail.split(':').next().unwrap_or("")),
                        run: None,
                    });
                }
            }
        } else {
            // Without the recovery journal consecutive failures say nothing about the time between them.
            history.clear();
        }
        history.sort_by_key(|e| e.at);
        // A missing transition has no known start time. Don't infer a healthy interval
        // from the file's modification time (it changes on every poll).
        if history.last().is_some_and(|e| e.state != status) {
            history.push(Change {
                at: updated,
                state: Status::Unknown,
                sha: String::new(),
                run: None,
            });
        }
        Ok(Self {
            updated,
            status,
            sha: short_sha(latest),
            history,
            failures,
        })
    }

    pub fn at(&self, t: i64) -> Option<&Change> {
        if t > self.updated + 240 {
            return None;
        }
        self.history.iter().rev().find(|e| e.at <= t)
    }

    pub fn uptime(&self, now: i64) -> (i64, i64) {
        let mut from = now - WINDOW;
        let mut state = self.at(from).map_or(Status::Unknown, |e| e.state);
        let end = now.min(self.updated + 240);
        let mut known = 0;
        let mut green = 0;
        for (at, next) in self
            .history
            .iter()
            .map(|e| (e.at, e.state))
            .filter(|(t, _)| *t > now - WINDOW && *t <= end)
            .chain(std::iter::once((end, Status::Unknown)))
        {
            if state != Status::Unknown {
                known += (at - from).max(0);
            }
            if state == Status::Green {
                green += (at - from).max(0);
            }
            from = at;
            state = next;
        }
        (green, known)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Stats {
    pub fetched: i64,
    pub gate: Vec<(i64, i64, u64, String)>,
    pub prs: Vec<(i64, i64, u64)>,
}

struct Run {
    id: u64,
    sha: String,
    start: i64,
    end: i64,
    pr: Option<u64>,
}

fn cached(workflow: &str, status: &str) -> Option<Vec<Run>> {
    // These two terminal filters never invoke Cockpit's active-run refresh.
    let branch = if workflow == GATE {
        "&branch=staging"
    } else {
        ""
    };
    let path = format!(".github/workflows/{workflow}.yml");
    let url = format!(
        "http://127.0.0.1:4820/api/agent/repo/{REPO}/runs?format=json&workflow={path}&status={status}{branch}"
    );
    let out = Command::new("/usr/bin/curl")
        .args(["-q", "--noproxy", "*", "--max-time", "2.5", "-fsS", &url])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(
        v["runs"]
            .as_array()?
            .iter()
            .filter_map(|r| {
                if r["repo"] != REPO || r["status"] != "completed" || r["workflowPath"] != path {
                    return None;
                }
                if workflow != GATE && (r["event"] != "pull_request" || r["attempt"] != 1) {
                    return None;
                }
                let start = stamp(r["createdAt"].as_str()?)?;
                let end = stamp(r["updatedAt"].as_str()?)?;
                (end > start).then_some(Run {
                    id: r["id"].as_u64()?,
                    sha: r["headSha"].as_str()?.to_owned(),
                    start,
                    end,
                    pr: r["prNumber"].as_u64(),
                })
            })
            .collect(),
    )
}

fn matched(lanes: [Vec<Run>; 3]) -> Vec<(i64, i64, u64)> {
    // Avoid joining distinct pushes or label-triggered runs for the same commit.
    let mut groups = BTreeMap::new();
    for (i, lane) in lanes.into_iter().enumerate() {
        for run in lane {
            let Some(pr) = run.pr else { continue };
            let times = groups.entry((pr, run.sha)).or_insert([None; 3]);
            if times[i].is_none() {
                times[i] = Some((run.start, run.end));
            }
        }
    }
    groups
        .into_iter()
        .filter_map(|((pr, _), times)| {
            let [Some(a), Some(b), Some(c)] = times else {
                return None;
            };
            let start = a.0.min(b.0).min(c.0);
            let end = a.1.max(b.1).max(c.1);
            (a.0.max(b.0).max(c.0) - start <= 30).then_some((end, end - start, pr))
        })
        .collect()
}

impl Stats {
    pub fn fetch(now: i64) -> Option<Self> {
        let lanes = LANES.map(|name| thread::spawn(move || cached(name, "succeeded")));
        let gates =
            ["succeeded", "failed"].map(|status| thread::spawn(move || cached(GATE, status)));
        let [a, b, c] = lanes.map(|h| h.join().ok().flatten());
        let [ok, fail] = gates.map(|h| h.join().ok().flatten());
        let mut gate: Vec<_> = ok?
            .into_iter()
            .chain(fail?)
            .filter(|r| r.end > now - WINDOW)
            .map(|r| (r.end, r.end - r.start, r.id, short_sha(&r.sha)))
            .collect();
        gate.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
        gate.dedup_by_key(|r| r.2);
        let mut prs = matched([a?, b?, c?]);
        prs.sort_unstable_by_key(|r| std::cmp::Reverse(r.0));
        Some(Self {
            fetched: now,
            gate,
            prs,
        })
    }
}

pub fn percentile(values: &[i64], p: usize) -> String {
    if values.is_empty() {
        return "—".to_string();
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    duration(sorted[(p * sorted.len()).div_ceil(100) - 1])
}
