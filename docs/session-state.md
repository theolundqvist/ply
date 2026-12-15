# Session state evaluation

These are development samples from one host, not a held-out benchmark. The examples lean heavily toward PR and CI work. No transcripts are checked in.

## Replies

I selected 44 assistant messages from recent Ply turns and imported conversations and labeled them before running `typesafe/jev-latest`. The question was what the agent still needed, not whether the overall project was finished. For example, reporting a recovered build failure counts as done, and asking for authorization counts as waiting on the user even if the question is followed by a status report.

| Expected | Jev correct | Miss |
| --- | ---: | --- |
| Done | 20/20 | |
| Waiting on user | 9/10 | A handoff mentioned outstanding human approval through another agent. Jev called it done. |
| Waiting on something else | 14/14 | |

A first-pass keyword baseline matched 23/44. In priority order it looked for question marks or approval phrases, then `wait`, `pending`, `monitor` or `still running`, then `failed` or `error`, otherwise done. It confused reports about earlier failures and other agents' monitors with current blockers. This baseline is not the shipped fallback. The sample didn't measure the accuracy of detecting failures reported only in prose.

## Shell traces

I replayed 38 completed shell commands lasting over a minute as in-flight commands just before their recorded end times, matching starts and ends by agent, call ID and command index. The local rules recognized 30 waits, mostly `job wait` and `pr-cockpit listen`. Only nine commands crossed five minutes. The eight left as working included installs, tests, pushes and searches. These are command-level estimates: a composite command can include both a wait and a build, and the trace doesn't reveal the currently executing subcommand. The 30-second grace period is a heuristic, not a measured optimum.

## Rechecking

`cargo test states::tests` runs offline checks for parallel calls, steering, retries, terminal states, caching and new work arriving during inference. `cargo test states::tests::reply_eval -- --ignored --nocapture` runs an opt-in Jev check with 11 synthetic replies, including unresolved failures. It uses the configured gateway, not the session database.
