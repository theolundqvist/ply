//! A tiny pane whose data and layout both come from compiled host Rust.
use plywake_plugin::{Value, View, column, json, row, serve, text};
use std::{io, process::Command};

fn main() -> io::Result<()> {
    serve(|request| {
        let mut running = request.state["running"].as_bool().unwrap_or(false);
        if request.action.as_deref() == Some("toggle") {
            running = !running;
        }
        let output = Command::new("agent")
            .args(["list", "--all", "--limit", "20"])
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("Session list unavailable".into());
        }
        let sessions: Vec<Value> =
            serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        let mut root = column().pad(8).gap(6).child(
            row()
                .gap(12)
                .child(text("Recent sessions").bold().grow())
                .child(
                    text(if running { "Show all" } else { "Running only" })
                        .color("accent")
                        .on_click("toggle"),
                ),
        );
        for session in sessions {
            let state = session["state"].as_str().unwrap_or_default();
            if !running || state == "running" {
                root = root.child(
                    row()
                        .gap(8)
                        .id(session["id"].as_str().unwrap_or_default())
                        .child(
                            text(session["title"].as_str().unwrap_or("Untitled"))
                                .grow()
                                .truncate(),
                        )
                        .child(text(state).color("muted")),
                );
            }
        }
        Ok(View::new("Sessions", root).state(json!({"running": running})))
    })
}
