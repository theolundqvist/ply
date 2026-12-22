//! `omp auth-gateway serve` needs a separately configured auth broker. Its
//! stdio counterpart uses OMP's local login store, without a listener or bearer.
use super::{MISSING, executable};
use crate::{
    Result,
    provider::{check, pipe::Pipe},
};
use serde_json::Value;
use std::{
    cell::Cell,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

// A daemon turn has its own thread. Reuse OMP across the turn's tool calls,
// never across turns (the next turn should pick up a new login). One in-flight
// request per pipe, so cancellation can safely kill just that provider call.
thread_local! {
    static TURN: Cell<Option<Pipe<'static>>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
pub(crate) enum Request {
    Turn,
    Auxiliary(Duration),
}

pub(crate) fn post(frame: Vec<u8>, cancel: &AtomicBool, request: Request) -> Result<Value> {
    let mut cmd = Command::new(executable().ok_or(MISSING)?);
    cmd.args(["auth-gateway", "stdio"]);
    exchange(&mut cmd, frame, cancel, request)
}

fn exchange(
    cmd: &mut Command,
    frame: Vec<u8>,
    cancel: &AtomicBool,
    request: Request,
) -> Result<Value> {
    static IDLE: AtomicBool = AtomicBool::new(false);
    let start = Instant::now();
    let tick = |_: &mut Pipe<'_>| -> Result<()> {
        check(cancel)?;
        if let Request::Auxiliary(timeout) = request
            && start.elapsed() >= timeout
        {
            return Err("Local OMP request timed out".into());
        }
        Ok(())
    };
    check(cancel)?;
    let mut pipe = if matches!(request, Request::Turn)
        && let Some(pipe) = TURN.take()
    {
        pipe
    } else {
        let mut pipe = Pipe::spawn(cmd, &IDLE)?;
        let startup = "Could not start the local model gateway. In Ply, choose ⌘K → Add account to check for OMP 19.8.7 or later.";
        let hello = pipe
            .line_with(|p| {
                tick(p)?;
                if start.elapsed() >= Duration::from_secs(30) {
                    return Err(startup.into());
                }
                Ok(())
            })?
            .ok_or(startup)?;
        if serde_json::from_slice::<Value>(hello).map_err(|_| startup)?["ready"] != true {
            return Err(startup.into());
        }
        pipe
    };
    pipe.send_line(frame);
    let line = pipe
        .line_with(tick)?
        .ok_or("Local OMP closed before replying")?;
    if matches!(request, Request::Auxiliary(_)) && line.len() > 66_000 {
        return Err("Local OMP response too large".into());
    }
    let mut reply: Value = serde_json::from_slice(line)?;
    if reply["id"] != 1 {
        return Err("invalid gateway response id".into());
    }
    let code = reply["status"].as_u64().ok_or("invalid gateway status")?;
    if code != 200 {
        // Auxiliary failures can reach daemon.log. Like curl --fail, never
        // include the provider body (which may echo the prompt or a token).
        let message = if matches!(request, Request::Auxiliary(_)) {
            "auxiliary request failed".to_owned()
        } else if code == 401 {
            "Sign in on this Mac. In Ply, choose ⌘K → Add account.".to_owned()
        } else {
            crate::provider::gateway::failure(&reply["body"])
        };
        return Err(format!("OMP auth-gateway HTTP {code}: {message}").into());
    }
    if !reply["body"].is_object() {
        return Err("invalid gateway response body".into());
    }
    if matches!(request, Request::Turn) {
        TURN.set(Some(pipe));
    }
    Ok(reply["body"].take())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(body: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", body]);
        cmd
    }

    #[test]
    fn one_worker_per_turn_and_no_reuse_after_failure() {
        let cancel = AtomicBool::new(false);
        let mut cmd = script(
            r#"
            echo '{"ready":true}'
            read -r line && echo '{"id":1,"status":200,"body":{"message":"first"}}'
            read -r line && echo '{"id":1,"status":401,"body":{"error":{"message":"secret"}}}'
        "#,
        );
        let first = exchange(&mut cmd, b"{}".to_vec(), &cancel, Request::Turn).unwrap();
        assert_eq!(first["message"], "first");
        let second = exchange(&mut cmd, b"{}".to_vec(), &cancel, Request::Turn)
            .unwrap_err()
            .to_string();
        assert!(second.contains("Add account") && !second.contains("secret"));
        assert!(TURN.take().is_none());
    }

    #[test]
    fn auxiliary_errors_keep_provider_diagnostics_out_of_logs() {
        let mut cmd = script(
            r#"
            echo '{"ready":true}'
            read -r line && echo '{"id":1,"status":403,"body":{"error":{"message":"secret"}}}'
        "#,
        );
        let err = exchange(
            &mut cmd,
            b"{}".to_vec(),
            &AtomicBool::new(false),
            Request::Auxiliary(Duration::from_secs(5)),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("403") && !err.contains("secret"));
    }

    #[test]
    fn rejects_bad_frames_and_enforces_deadlines_even_during_startup() {
        let cancel = AtomicBool::new(false);
        for (body, expected) in [
            ("exit 1", "Add account"),
            (
                r#"echo '{"ready":true}'; read -r line; echo '{"id":2,"status":200,"body":{}}'"#,
                "response id",
            ),
            ("read -r line", "timed out"),
        ] {
            let err = exchange(
                &mut script(body),
                b"{}".to_vec(),
                &cancel,
                Request::Auxiliary(Duration::from_millis(200)),
            )
            .unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
        }
        assert!(TURN.take().is_none());
    }
}
