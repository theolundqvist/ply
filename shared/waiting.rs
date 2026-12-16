// Shared by the host and the desktop when Jev is disabled or unavailable.
pub(crate) fn fallback(reply: &str) -> &'static str {
    let text = reply.to_lowercase();
    if text.trim_end_matches(['*', ' ', '\n']).ends_with('?')
        || [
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
