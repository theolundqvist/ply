// Shared by the host and the desktop when Jev is disabled or unavailable.
pub(crate) fn fallback(reply: &str) -> &'static str {
    if reply.trim_end_matches(['*', ' ', '\n']).ends_with('?') {
        "waiting_user"
    } else {
        phrases(reply)
    }
}

// Session lists show unread replies instead of guessing from punctuation, so
// a trailing question mark alone doesn't mark a chat as waiting for the user.
pub(crate) fn phrases(reply: &str) -> &'static str {
    let text = reply.to_lowercase();
    if [
        "awaiting your",
        "need your approval",
        "waiting for your",
        "do you authorize",
        "ready for your approval",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        "waiting_user"
    } else if [
        "waiting for ",
        "waiting on ",
        "awaiting ",
        "monitoring the remaining",
        "ci is still running",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        "waiting_other"
    } else {
        "done"
    }
}
