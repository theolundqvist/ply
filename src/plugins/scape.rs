use super::*;
use ply_plugin::{column, row, text};

pub(super) fn draft(input: Request) -> Result<View> {
    let id = input.state["resource"]
        .as_str()
        .ok_or("Missing Scape draft ID")?;
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
    {
        return Err("Invalid Scape draft ID".into());
    }
    let code = format!(
        r#"const id = '{id}';
const activity = (await scape.drafts.activity({{ids:[id]}})).activities[0];
const draft = (await scape.drafts.get({{ids:[id]}})).drafts[0];
const status = activity?.sentAt ? 'Sent' : activity?.deletedAt ? 'Deleted' : activity?.sendState === 'idle' ? 'Draft' : activity?.sendState ?? (draft ? 'Draft' : 'Not found');
JSON.stringify({{status, sent:activity?.sentAt, subject:draft?.subject, to:draft?.to.map(r=>r.email).join(', '), body:draft?.bodyText}})"#
    );
    let result = crate::hub::handle(&[
        "scape-staging".into(),
        "evaluate".into(),
        json!({"description":"Read the linked Scape draft and its delivery status", "code":code})
            .to_string(),
    ])?;
    let data: Value = serde_json::from_str(result.as_str().ok_or("Invalid Scape response")?)?;
    let status = data["status"].as_str().ok_or("Missing draft status")?;
    let mut root = column().gap(12).pad(14).child(
        row()
            .gap(10)
            .child(text(status).color("accent").bold().grow())
            .child(text("Refresh").color("muted").on_click("refresh")),
    );
    if let Some(sent) = data["sent"].as_str() {
        root = root.child(text(sent).color("muted"));
    }
    if let Some(subject) = data["subject"].as_str() {
        root = root.child(text(subject).size(20).bold());
    }
    if let Some(to) = data["to"].as_str().filter(|s| !s.is_empty()) {
        root = root.child(text(format!("To: {to}")).color("muted"));
    }
    if let Some(body) = data["body"].as_str() {
        let mut rest = body;
        while !rest.is_empty() {
            let (part, tail) = rest.split_at(rest.floor_char_boundary(8192));
            root = root.child(text(part));
            rest = tail;
        }
    }
    Ok(View::new("Scape draft", root).state(input.state))
}
