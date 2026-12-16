use ply_plugin::*;
use pr_triage::{GROUPS, Row, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeSet, env, io, path::PathBuf};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Pane {
    tab: usize,
    notice: String,
    compact: bool,
    folded: BTreeSet<String>,
    details: BTreeSet<String>,
}
fn toggle(set: &mut BTreeSet<String>, id: &str) {
    if !set.remove(id) {
        set.insert(id.to_owned());
    }
}
fn eligible(r: &Row) -> bool {
    !r.held
        && r.needs_decision()
        && r.repo == "scape-app/scape"
        && r.author == "Macludde"
        && r.approval_head.len() == 40
        && r.approval_head.bytes().all(|c| c.is_ascii_hexdigit())
        && r.head.len() == 8
        && r.approval_head.starts_with(&r.head)
}
fn key(r: &Row) -> String {
    format!("{}-{}", r.number, r.approval_head)
}
fn receipts() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap()).join(".local/share/pr-triage/approvals")
}
fn approved(r: &Row) -> bool {
    eligible(r) && receipts().join(key(r)).is_file()
}
fn send_approval(r: &Row) -> Result<(), String> {
    let dir = receipts();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(key(r));
    if path.exists() {
        return Ok(());
    }
    let message = format!(
        "[PR triage plugin · confirmed] Ludvig approves direction for scape-app/scape#{} at {}. Verify receipt in ~/.local/share/pr-triage/approvals/{} and current head, then route to the canonical owner for green CI, all reviews resolved, conflict-free normal staging merge. No rollout or flag approval.",
        r.number,
        r.approval_head,
        key(r)
    );
    let withdrawals = dir.with_file_name("withdrawn").join(key(r));
    let mut request_key = format!("pr-triage-{}", key(r));
    if withdrawals.is_dir() {
        let count = withdrawals.read_dir().map_err(|e| e.to_string())?.count();
        request_key.push_str(&format!("-renew-{count}"));
    }
    let receipt = deliver(&request_key, &message)?;
    std::fs::write(path, receipt)
        .map_err(|_| "Sent but could not save receipt. Check chat.".to_owned())
}
fn deliver(request_key: &str, message: &str) -> Result<Vec<u8>, String> {
    let session = std::fs::read_to_string(receipts().with_file_name("triage-session"))
        .map_err(|_| "Configure the triage-session file first.")?;
    let triage = session.trim();
    if triage.len() != 32 || !triage.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid triage session ID.".into());
    }
    let output = std::process::Command::new("ply")
        .args(["send", triage, "--key", request_key, "--", message])
        .output()
        .map_err(|e| e.to_string())?;
    let ack: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    if !output.status.success()
        || ack["accepted"] != true
        || (ack["id"] != triage && ack["id"] != triage[..8])
        || ack["seq"].as_u64().is_none()
    {
        return Err("Delivery not confirmed. Retry or use chat.".into());
    }
    Ok(output.stdout)
}
const TASKS: [(&str, &str, &str); 3] = [
    (
        "work",
        "Assign agent",
        "Find the canonical owner or assign a background agent to get this PR ready for review. Respect all existing holds.",
    ),
    (
        "release",
        "Hold: prod · 24h",
        "Hold for production release. Recheck within 24 hours, earlier if released.",
    ),
    (
        "review",
        "Hold: review · 4h",
        "Hold for review. Recheck within 4 hours.",
    ),
];
fn request_id(r: &Row) -> String {
    format!("{}-{}-{}", r.repo, r.number, r.head)
}
impl Pane {
    fn click(&mut self, action: &str, s: &Snapshot, stale: bool) {
        self.notice.clear();
        if action == "cancel" {
            return;
        }
        if let Some((task, id)) = action
            .strip_prefix("request:")
            .and_then(|a| a.split_once(':'))
        {
            let Some((_, _, what)) = TASKS.iter().find(|t| t.0 == task) else {
                return;
            };
            let Some(r) = s
                .rows
                .iter()
                .find(|r| !stale && r.phase == "Open" && !approved(r) && request_id(r) == id)
            else {
                self.notice = "PR changed. Refresh first.".into();
                return;
            };
            let message = format!(
                "[PR triage plugin · request] {}#{} (cached head {}). {} No merge, rollout or flag approval. Verify live status first.",
                r.repo, r.number, r.head, what
            );
            let minute = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                / 60;
            self.notice = match deliver(
                &format!("triage-{task}-{}-{minute}", id.replace('/', "-")),
                &message,
            ) {
                Ok(_) => format!("#{} request sent to triage", r.number),
                Err(e) => e,
            };
            return;
        }
        if let Some(k) = action.strip_prefix("approve:") {
            let Some(r) = s.rows.iter().find(|r| !stale && eligible(r) && key(r) == k) else {
                self.notice = "PR changed or stale. Refresh before approving.".into();
                return;
            };
            self.notice = match send_approval(r) {
                Ok(()) => format!("#{} approval sent · waiting for owner handoff", r.number),
                Err(msg) => msg,
            };
            return;
        }
        self.apply(action)
    }

    fn apply(&mut self, action: &str) {
        match action {
            "decide" => self.tab = 0,
            "track" => self.tab = 1,
            "all" => self.tab = 2,
            "working" => self.tab = 3,
            "held" => self.tab = 4,
            "drafts" => self.tab = 6,
            "quiet" => self.tab = 5,
            "compact" => self.compact = !self.compact,
            _ => {
                if let Some(group) = action.strip_prefix("fold:") {
                    toggle(&mut self.folded, group)
                } else if let Some(id) = action.strip_prefix("details:") {
                    toggle(&mut self.details, id)
                }
            }
        }
    }
    fn visible(&self, r: &Row) -> bool {
        if self.tab == 5 {
            r.quiet()
        } else {
            self.tab == r.tab()
        }
    }
    fn render_row(&self, r: &Row, stale: bool) -> Node {
        let id = format!("{}-{}", r.repo, r.number);
        let action = format!("details:{id}");
        let open = self.details.contains(&id);
        let status = if r.threads.unwrap_or(0) > 0 && r.status == "Green" {
            "Review"
        } else {
            r.status.as_str()
        };
        let color = match status {
            "Green" => "#55C89A",
            "Failed" | "Conflict" => "#F3897C",
            "Running" | "Pending" => "#83B8FB",
            "Unknown" => "muted",
            _ => "#E3B66F",
        };
        let label = if r.repo.ends_with("/infrastructure") {
            format!("Infra #{}", r.number)
        } else if r.repo != "scape-app/scape" {
            format!(
                "{} #{}",
                r.repo.rsplit('/').next().unwrap_or(&r.repo),
                r.number
            )
        } else {
            format!("#{}", r.number)
        };
        let age = match r.idle_minutes {
            Some(m) if m >= 1440 => format!("{}d", m / 1440),
            Some(m) if m >= 60 => format!("{}h", m / 60),
            Some(m) => format!("{m}m"),
            None => String::new(),
        };
        let mut line = row()
            .gap(9)
            .child(text(label).size(13).color("accent").link(r.url.clone()))
            .child(
                text(r.title.clone())
                    .size(14)
                    .bold()
                    .grow()
                    .on_click(action.clone()),
            )
            .child(text(age).size(11).color("muted"))
            .child(text(status).color(color).size(12).on_click(action.clone()));
        let can = !stale && eligible(r);
        let sent = approved(r);
        if r.held {
            line = line.child(
                text(if r.due { "Due" } else { "Held" })
                    .size(12)
                    .color("#E3B66F"),
            );
        }
        if sent {
            line = line.child(text("Sent").size(12).color("muted"));
        } else if can {
            line = line.child(
                text("Approve")
                    .size(12)
                    .bold()
                    .color("accent")
                    .bg("surface")
                    .pad(5)
                    .on_click(format!("approve:{}", key(r))),
            );
        }
        let mut item = column().id(id).gap(4).pad(8).child(line);
        if r.held {
            let prefix = if r.due { "Recheck due" } else { "Recheck" };
            item = item.child(
                text(format!("{prefix} {} · {}", r.deadline, r.reason))
                    .size(12)
                    .color(if r.due { "#F3897C" } else { "#E3B66F" }),
            );
        }
        if !self.compact || open {
            let mut caption = r.description.clone();
            if r.threads.unwrap_or(0) > 0 {
                if !caption.is_empty() {
                    caption.push_str("  ·  ")
                };
                caption.push_str(&format!(
                    "{} open review thread{}",
                    r.threads.unwrap(),
                    if r.threads == Some(1) { "" } else { "s" }
                ));
            }
            if !caption.is_empty() {
                item = item.child(text(caption).size(13).color("muted").on_click(action));
            }
        }
        if open {
            let head = if r.head.is_empty() {
                "not cached"
            } else {
                &r.head
            };
            item = item.child(
                row()
                    .gap(10)
                    .child(
                        text(format!(
                            "{}  ·  {}  ·  CI {}",
                            r.author,
                            head,
                            r.ci.to_lowercase()
                        ))
                        .size(12)
                        .grow(),
                    )
                    .child(text("Open ↗").size(12).color("accent").link(r.url.clone())),
            );
            if !stale && r.phase == "Open" && !sent {
                let mut buttons = row().gap(9).pad(4);
                for (task, label, _) in TASKS {
                    buttons = buttons.child(
                        text(label)
                            .size(11)
                            .color("accent")
                            .on_click(format!("request:{task}:{}", request_id(r))),
                    );
                }
                item = item.child(buttons);
            }
        }
        item
    }
    fn view(&self, s: &Snapshot, stale: bool) -> View {
        let mut counts = [0; 7];
        for r in &s.rows {
            counts[r.tab()] += 1;
        }
        let mut tabs = row().gap(5).pad(3);
        for (i, caption, action) in [
            (0, "Ready", "decide"),
            (1, "Merging", "track"),
            (3, "Working", "working"),
            (4, "Held", "held"),
            (2, "Open", "all"),
            (6, "Drafts", "drafts"),
        ] {
            let label = text(format!("{caption} {}", counts[i]))
                .size(11)
                .on_click(action);
            tabs = tabs.child(if self.tab == i {
                label.bold().color("#55C89A")
            } else {
                label
            });
        }
        let mut root = column().gap(3).pad(4).child(tabs.id("tabs")).child(
            row()
                .id("stamp")
                .gap(8)
                .pad(6)
                .child(
                    text(format!(
                        "{}  ·  {}",
                        if stale { "STALE" } else { "Cockpit" },
                        s.updated
                            .split_once(' ')
                            .map_or(s.updated.as_str(), |(_, t)| t)
                    ))
                    .size(12)
                    .color(if stale { "#F3897C" } else { "muted" })
                    .grow(),
                )
                .child(
                    text(format!(
                        "15m+ · {}",
                        s.rows.iter().filter(|r| r.quiet()).count()
                    ))
                    .size(12)
                    .color(if self.tab == 5 { "#55C89A" } else { "accent" })
                    .on_click("quiet"),
                )
                .child(
                    text(if self.compact { "Expand" } else { "Compact" })
                        .size(12)
                        .on_click("compact"),
                ),
        );
        if !self.notice.is_empty() {
            root = root.child(
                text(self.notice.clone())
                    .size(12)
                    .id("notice")
                    .color("accent")
                    .pad(6)
                    .on_click("cancel"),
            );
        }
        if self.tab == 0 {
            root = root.child(
                text("For you · Marked ready in PR Cockpit")
                    .id("ready-info")
                    .size(12)
                    .pad(6)
                    .color("muted"),
            );
        }
        if self.tab == 5 {
            root = root.child(
                text("All open PRs with no update for at least 15 minutes")
                    .id("quiet-info")
                    .size(12)
                    .pad(6)
                    .color("muted"),
            );
        }
        let hint = match self.tab {
            3 => "PR activity within the last 30 minutes",
            4 => "Earliest recheck first · Expired holds return to Open for review",
            2 => "Click a title to assign an agent or request a hold",
            _ => "",
        };
        if !hint.is_empty() {
            root = root.child(text(hint).size(12).color("muted").pad(6).id("hint"));
        }
        let mut shown = 0;
        for (group, name) in GROUPS {
            let list: Vec<_> = s
                .rows
                .iter()
                .filter(|r| r.group == group && self.visible(r))
                .collect();
            if list.is_empty() {
                continue;
            }
            shown += list.len();
            let folded = self.folded.contains(&format!("{}:{group}", self.tab));
            let label = format!(
                "{}  {name}   {}",
                if folded { "▸" } else { "▾" },
                list.len()
            );
            root = root.child(
                row()
                    .id(format!("section-{group}"))
                    .pad(7)
                    .bg("surface")
                    .on_click(format!("fold:{}:{group}", self.tab))
                    .child(text(label).size(13).bold().color("foreground")),
            );
            if !folded {
                for r in list {
                    root = root.child(self.render_row(r, stale));
                }
            }
        }
        if shown == 0 {
            root = root.child(text("Nothing waiting here.").id("empty").pad(8));
        }
        root = root.child(
            text("Number opens Cockpit · Title shows details · Approve sends direction to triage")
                .id("help")
                .size(12)
                .color("muted")
                .pad(8),
        );
        View::new("PR triage", root).state(json!(self))
    }
}
fn main() -> io::Result<()> {
    let path = PathBuf::from(env::var_os("HOME").ok_or_else(|| io::Error::other("HOME not set"))?)
        .join(".local/share/pr-triage");
    let path = if path.join("plugin-snapshot.json").exists() {
        path.join("plugin-snapshot.json")
    } else {
        path.join("snapshot.json")
    };
    serve(move |req: Request| -> Result<View, String> {
        let mut pane: Pane = serde_json::from_value(req.state).unwrap_or_default();

        let (s, stale) =
            Snapshot::read(&path).map_err(|e| format!("Cannot read PR snapshot: {e}"))?;

        if let Some(a) = req.action {
            pane.click(&a, &s, stale);
        }
        Ok(pane.view(&s, stale))
    })
}
