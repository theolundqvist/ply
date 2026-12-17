use crate::{Result, costs, daemon, provider};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

// Only the first substantive human message (or the creator's brief) can name a
// session. Never send attachments, working directory, instructions or history.
pub(super) fn start(db: &Connection, agent: &str, seq: i64) {
    let model =
        std::env::var("PLY_TITLE_MODEL").unwrap_or_else(|_| "anthropic/claude-haiku-4-5".into());
    if model.is_empty() {
        return;
    }
    let Ok(Some(prompt)) = db
        .query_row(
            "SELECT substr(e.body,1,1600) FROM agents a JOIN events e ON e.seq=?2 AND e.agent=a.id
         WHERE a.id=?1 AND a.title_source='auto' AND a.source IS NULL AND e.seq=(
             SELECT seq FROM events WHERE agent=a.id AND kind='user' AND trim(body)<>''
             AND json_extract(data,'$.compact') IS NULL
             AND (json_extract(data,'$.sender') IS NULL OR json_extract(data,'$.sender')=a.creator)
             ORDER BY seq LIMIT 1)",
            (agent, seq),
            |r| r.get::<_, String>(0),
        )
        .optional()
    else {
        return;
    };
    let agent = agent.to_owned();
    // Do not join the turn's tool scope: even a stalled gateway must not delay a reply.
    let _ = std::thread::Builder::new()
        .name("session-title".into())
        .spawn(move || {
            if let Err(e) = generate(&agent, &model, &prompt) {
                eprintln!("session title {agent}: {e}");
            }
        });
}

fn generate(agent: &str, model: &str, prompt: &str) -> Result<()> {
    let response = provider::session_title(model, prompt);
    let db = daemon::worker_db()?;
    let reply = response.as_ref().unwrap_or(&Value::Null);
    let usage = json!({"input":reply["usage"]["prompt_tokens"],"output":reply["usage"]["completion_tokens"]});
    let title = parse(&reply["choices"][0]);
    costs::auxiliary(&db, "session_title", model, &usage, title.is_none());
    response?;
    let title = title.ok_or("invalid title")?;
    // A rename made while the model was running always wins.
    if db.execute(
        "UPDATE agents SET title=?, title_source='generated' WHERE id=? AND title_source='auto'",
        (&title, agent),
    )? != 0
    {
        daemon::wake();
    }
    Ok(())
}

fn parse(choice: &Value) -> Option<String> {
    let text = choice["message"]["content"].as_str()?.trim();
    let title = text.to_uppercase();
    (choice["finish_reason"] == "stop"
        && title.chars().count() <= 32
        && title.split_whitespace().count() <= 2
        && title.chars().any(char::is_alphanumeric)
        && title
            .chars()
            .all(|c| c.is_alphanumeric() || " -_+#.&".contains(c)))
    .then_some(title)
}
