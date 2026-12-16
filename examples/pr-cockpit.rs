use curl::easy::Easy;
use ply_plugin::{Value, View, column, serve, text};
use std::{io, time::Duration};

fn inbox() -> Result<Value, Box<dyn std::error::Error>> {
    let port = std::env::var("COCKPIT_PORT").map_or(Ok(4820), |p| p.parse::<u16>())?;
    let mut http = Easy::new();
    http.url(&format!("http://127.0.0.1:{port}/api/inbox"))?;
    http.proxy("")?;
    http.timeout(Duration::from_secs(3))?;
    http.fail_on_error(true)?;
    let mut data = Vec::new();
    {
        let mut transfer = http.transfer();
        transfer.write_function(|chunk| {
            if data.len() + chunk.len() > 8 * 1024 * 1024 {
                return Ok(0);
            }
            data.extend_from_slice(chunk);
            Ok(chunk.len())
        })?;
        transfer.perform()?;
    }
    Ok(serde_json::from_slice(&data)?)
}

fn group(pr: &Value) -> usize {
    if pr["markedMerging"] == true || pr["autoMergeEnabled"] == true {
        1
    } else if pr["readyForReview"] == true {
        0
    } else {
        2
    }
}

fn main() -> io::Result<()> {
    serve(|_| {
        let data = inbox().map_err(|e| format!("Cockpit inbox unavailable: {e}"))?;
        let prs = data["prs"].as_array().ok_or("Missing Cockpit inbox")?;
        let mut root = column().pad(6).gap(8);
        if prs.is_empty() {
            root = root.child(text("Inbox empty").color("muted"));
        }
        for (i, label) in ["Ready for review", "Merging", "In progress"]
            .iter()
            .enumerate()
        {
            let group = prs.iter().filter(|pr| group(pr) == i);
            let count = group.clone().count();
            if count == 0 {
                continue;
            }
            root = root.child(
                text(format!("{label} · {count}"))
                    .size(15)
                    .bold()
                    .pad(6)
                    .color(if i == 0 { "accent" } else { "muted" }),
            );
            for pr in group {
                let repo = pr["repo"].as_str().ok_or("Missing repository")?;
                let number = pr["number"].as_u64().ok_or("Missing PR number")?;
                let title = pr["title"].as_str().ok_or("Missing PR title")?;
                let key = format!("{repo}#{number}");
                let mut status = vec![key.clone()];
                if pr["isDraft"] == true {
                    status.push("Draft".into());
                }
                if pr["approvedForSafeMerge"] == true {
                    status.push("Approved for safe merge".into());
                }
                if let Some(ci) = pr["ciStatus"].as_str() {
                    status.push(format!("CI {}", ci.to_lowercase()));
                }
                if let Some(n) = pr["unresolvedCount"].as_u64().filter(|&n| n > 0) {
                    status.push(format!("{n} unresolved"));
                }
                root = root.child(
                    column()
                        .id(key)
                        .bg("surface")
                        .pad(12)
                        .gap(6)
                        .grow()
                        .child(text(title).size(16).bold())
                        .child(text(status.join(" · ")).size(13).color("muted"))
                        .link(format!("https://github.com/{repo}/pull/{number}")),
                );
            }
        }
        Ok(View::new("PR Cockpit", root))
    })
}
