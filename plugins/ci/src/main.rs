mod data;
use data::{Stats, Status, WINDOW, Watch, clock, duration, percentile};
use ply_plugin::{Node, Request, View, column, json, row, serve, text};
use std::{
    env, io,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const RED: &str = "#FF786F";
const GREEN: &str = "#50D7A0";
const AMBER: &str = "#E9B669";
const RUNS: &str = "https://github.com/scape-app/scape/actions/runs";
const STEP: i64 = 180;

impl Status {
    fn color(self) -> &'static str {
        match self {
            Self::Red => RED,
            Self::Green => GREEN,
            Self::Unknown => AMBER,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Unknown => "Unknown",
        }
    }
    fn bar(self) -> &'static str {
        match self {
            Self::Red => "#E3615E",
            Self::Green => "#37BF8B",
            Self::Unknown => "#606570",
        }
    }
}

fn small(s: impl Into<String>) -> Node {
    text(s).size(12).color("muted")
}
fn card(id: &str) -> Node {
    column().id(id).bg("surface").pad(12).gap(8)
}
fn run_link(s: impl Into<String>, id: u64) -> Node {
    text(s)
        .size(12)
        .color("accent")
        .link(format!("{RUNS}/{id}"))
}

fn timeline(w: &Watch, now: i64, selected: Option<i64>) -> Node {
    let (green, known) = w.uptime(now);
    let percentage = if known == 0 {
        "—".to_string()
    } else {
        format!("{:.1}%", green as f64 * 100.0 / known as f64)
    };
    let mut bars = row().gap(4);
    for h in 0..3 {
        let mut hour = row().gap(1).grow();
        for i in 0..20 {
            let t = now - WINDOW + (20 * h + i) * STEP + STEP / 2;
            let status = w.at(t).map_or(Status::Unknown, |e| e.state);
            let active = selected.is_some_and(|s| (s - t).abs() < STEP / 2);
            hour = hour.child(
                column()
                    .grow()
                    .bg(if active { "foreground" } else { status.bar() })
                    .child(text("\u{200b}").size(20))
                    .on_click(format!("at:{t}")),
            );
        }
        bars = bars.child(hour);
    }
    let mut panel = card("uptime")
        .child(
            row()
                .child(text("Uptime").bold().grow())
                .child(small("Last 3 hours")),
        )
        .child(
            row()
                .gap(10)
                .child(text(percentage).size(26).bold())
                .child(small(if known == WINDOW {
                    format!("{} green", duration(green))
                } else {
                    format!("{} observed", duration(known))
                })),
        )
        .child(bars)
        .child(
            row()
                .children((0..3).map(|h| small(clock(now - WINDOW + h * 3600)).grow()))
                .child(small("Now")),
        );
    if let Some(t) = selected {
        let event = w.at(t);
        let status = event.map_or(Status::Unknown, |e| e.state);
        let mut focus = row()
            .gap(8)
            .child(small(clock(t)))
            .child(text(status.label()).color(status.color()).bold().size(12));
        if let Some(e) = event {
            focus = focus.child(if let Some(id) = e.run {
                run_link(&e.sha, id)
            } else {
                small(&e.sha)
            });
        }
        panel = panel.child(
            focus
                .child(text("").grow())
                .child(small("Clear").on_click("clear")),
        );
    } else {
        panel = panel.child(
            row()
                .gap(10)
                .child(small("● Green").color(GREEN))
                .child(small("● Red").color(RED))
                .child(small("● Unknown").grow())
                .child(small("3 min / bar")),
        );
    }
    panel
}

fn timing_row(label: &str, data: &[i64]) -> Node {
    row()
        .gap(6)
        .child(
            column()
                .grow()
                .child(text(label).bold())
                .child(small(format!("{} samples", data.len()))),
        )
        .children([50, 90].map(|p| {
            column()
                .grow()
                .child(small(format!("p{p}")))
                .child(text(percentile(data, p)).size(17).bold())
        }))
}

fn render(req: Request) -> Result<View, String> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("Missing HOME")?);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;
    let watch = Watch::load(&home.join(".paseo/plugin-data/staging-ci-watch"))?;
    let mut stats = serde_json::from_value::<Stats>(req.state["stats"].clone()).unwrap_or_default();
    let mut tried = req.state["tried"].as_i64().unwrap_or_default();
    let mut details = req.state["details"].as_bool().unwrap_or(false);
    let mut selected = req.state["at"].as_i64();
    let action = req.action.as_deref().unwrap_or_default();
    match action {
        "details" => details = !details,
        "clear" => selected = None,
        _ => {
            if let Some(t) = action.strip_prefix("at:").and_then(|s| s.parse().ok()) {
                selected = Some(t)
            }
        }
    }
    if tried > now || now - tried >= 60 || action == "refresh" {
        tried = now;
        if let Some(s) = Stats::fetch(now) {
            stats = s;
        }
    }
    let plot_end = now - now % 60;
    selected = selected.filter(|t| *t > plot_end - WINDOW && *t <= plot_end);
    let stale = now - watch.updated > 240;
    let status = if stale { Status::Unknown } else { watch.status };
    let mut heading = column()
        .gap(4)
        .id("status")
        .child(
            row()
                .gap(8)
                .child(small("SCAPE   /   STAGING").bold().grow())
                .child(small("↻  Refresh").color("accent").on_click("refresh")),
        )
        .child(
            row()
                .gap(10)
                .child(
                    text(format!("● {}", status.label()))
                        .color(status.color())
                        .size(28)
                        .bold()
                        .grow(),
                )
                .child(text(&watch.sha).color("accent").link(format!(
                    "https://github.com/scape-app/scape/commit/{}",
                    watch.sha
                ))),
        )
        .child(small(format!(
            "Release gate  ·  checked {} UTC",
            clock(watch.updated)
        )));
    if stale {
        heading = heading.child(
            text("Monitor stale · last verdict is not live")
                .color(AMBER)
                .size(12),
        );
    }
    if !stale
        && status != Status::Unknown
        && let Some(since) = watch
            .history
            .iter()
            .rev()
            .take_while(|e| e.state == status)
            .last()
    {
        heading = heading.child(small(format!(
            "{} since {} UTC",
            status.label(),
            clock(since.at)
        )));
    }
    let mut root = column()
        .pad(12)
        .gap(12)
        .child(heading)
        .child(timeline(&watch, plot_end, selected));
    let gate: Vec<_> = stats
        .gate
        .iter()
        .filter(|r| r.0 > now - WINDOW)
        .map(|r| r.1)
        .collect();
    let prs: Vec<_> = stats
        .prs
        .iter()
        .filter(|r| r.0 > now - WINDOW)
        .map(|r| r.1)
        .collect();
    let mut times = card("times")
        .child(
            row().child(text("CI duration").bold().grow()).child(
                small(if details { "Less  −" } else { "Details  +" })
                    .color("accent")
                    .on_click("details"),
            ),
        )
        .child(timing_row("PR CI", &prs))
        .child(timing_row("Staging", &gate));
    if stats.fetched < tried {
        times = times.child(
            text(if stats.fetched == 0 {
                "Timing data unavailable".to_owned()
            } else {
                format!("Stale timings · last updated {} UTC", clock(stats.fetched))
            })
            .color(AMBER)
            .size(12),
        );
    } else {
        times = times.child(small(format!(
            "Last 3 hours  ·  updated {} UTC",
            clock(stats.fetched)
        )));
    }
    if details {
        times=times.child(small("PR CI · First queue entry to last finish of successful Core, Backend and Desktop runs launched together for the same PR head. First attempts only."))
          .child(small("Staging · Release candidate workflow wall time, including queue and red verdicts. The workflow can succeed while the gate is red."))
          .child(small("Nearest-rank percentiles. Latest 30 cached runs per series, completed in the past 3 hours. Uptime uses exact observed verdict transitions, not the sampled bars."));
    }
    root = root.child(times);
    if !stale && !watch.failures.is_empty() {
        root = root.child(
            row()
                .id("failed")
                .child(text("Failed jobs").bold().grow())
                .child(small(format!("{} jobs", watch.failures.len()))),
        );
        for (name, run, id) in &watch.failures {
            root = root.child(
                row()
                    .id(format!("job-{id}"))
                    .gap(7)
                    .child(text("●").size(10).color(RED))
                    .child(text(name).truncate().grow().size(13))
                    .child(small("↗").color("accent"))
                    .link(format!("{RUNS}/{run}/job/{id}")),
            );
        }
    }
    if details {
        root = root.child(text("PR samples").id("pr-list").bold());
        for (end, elapsed, pr) in stats.prs.iter().filter(|r| r.0 > now - WINDOW) {
            root = root.child(
                row()
                    .id(format!("pr-{pr}-{end}"))
                    .gap(10)
                    .child(small(clock(*end)))
                    .child(text(format!("#{pr}")).size(13).color("accent").grow())
                    .child(small(duration(*elapsed)))
                    .link(format!("https://github.com/scape-app/scape/pull/{pr}")),
            );
        }
        root = root.child(text("Staging samples").id("run-list").bold());
        for (end, elapsed, run, sha) in stats.gate.iter().filter(|r| r.0 > now - WINDOW) {
            root = root.child(
                row()
                    .id(format!("run-{run}"))
                    .gap(10)
                    .child(small(clock(*end)))
                    .child(run_link(sha, *run).grow())
                    .child(small(duration(*elapsed))),
            );
        }
    }
    Ok(View::new(format!("CI · {}", status.label()), root)
        .state(json!({"details":details,"at":selected,"tried":tried,"stats":stats})))
}

fn main() -> io::Result<()> {
    serve(render)
}
