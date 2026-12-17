use super::*;
use attachments::Attachment;
use std::{
    collections::VecDeque,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Outbox(VecDeque<Message>);

struct Message {
    request: Value,
    files: Vec<Attachment>,
    // None while the bridge owns the attempt, including across reconnects.
    ready: Option<Instant>,
    delay: Duration,
    error: Option<String>,
}

impl Message {
    fn retry(&mut self, error: String) {
        self.error = Some(error);
        self.ready = Some(Instant::now() + self.delay);
        self.delay = (self.delay * 2).min(Duration::from_secs(10));
    }
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(&mut self, request: Value, files: Vec<Attachment>) {
        self.0.push_back(Message {
            request,
            files,
            ready: Some(Instant::now()),
            delay: Duration::from_millis(500),
            error: None,
        });
    }

    pub fn pump(&mut self, tx: &Sender<remote::Request>, id: usize, agent: &str) {
        let Some(m) = self.0.front_mut() else { return };
        if !m.ready.is_some_and(|at| at <= Instant::now()) {
            return;
        }
        // Follow-ups typed before the spawn receipt belong to the newly created agent.
        if m.request["op"] == "spawn" && !agent.is_empty() {
            let text = m.request["args"].as_array().unwrap().last().unwrap();
            m.request =
                json!({"op":"send","key":m.request["key"],"args":[agent,"--steer","--",text]});
        }
        match remote::send(tx, id, m.request.clone(), &m.files) {
            Ok(()) => m.ready = None,
            Err(e) => m.retry(e),
        }
    }

    pub fn receive(&mut self, request: Value, reply: Value) -> Option<String> {
        let m = self.0.front_mut()?;
        if m.ready.is_some() || request["key"] != m.request["key"] {
            return None;
        }
        let data = &reply["ok"];
        if data["accepted"] == true
            && data["key"] == request["key"]
            && let Some(id) = data["id"].as_str().filter(|s| !s.is_empty())
            && (request["op"] == "spawn" || request["args"][0] == id)
        {
            self.0.pop_front();
            return Some(id.to_owned());
        }
        // A receipt key covers the uploaded paths too. Never upload again once
        // the complete mutation has reached the daemon.
        if request["attachments"].is_array() {
            m.request = request;
            m.files.clear();
        }
        m.retry(
            reply["error"]
                .as_str()
                .unwrap_or("Missing delivery receipt")
                .to_owned(),
        );
        None
    }

    pub fn status(&self, id: usize, cx: &mut Context<Preview>) -> Option<Div> {
        let accent = crate::Theme::current(cx).accent();
        let m = self.0.front()?;
        let count = self.0.len();
        let label = match &m.error {
            Some(e) => format!("{count} queued · Retrying: {e}"),
            None => format!("{count} queued"),
        };
        let preview: String = m.request["args"]
            .as_array()?
            .last()?
            .as_str()?
            .trim()
            .chars()
            .take(80)
            .collect();
        let label = format!("{label} · {preview}");
        let key = m.request["key"].clone();
        Some(
            div()
                .flex()
                .flex_none()
                .px(unit(14.))
                .gap(unit(8.))
                .text_size(unit(13.))
                .text_color(rgb(DIM))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(label.replace(['\n', '\r'], " ")),
                )
                .when(m.error.is_some() && m.ready.is_some(), |d| {
                    d.child(
                        div()
                            .id(("discard-send", id))
                            .flex_none()
                            .cursor_pointer()
                            .text_color(rgb(accent))
                            .child("Discard first")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let queue = &mut v.panes.get_mut(&id).unwrap().outbox.0;
                                if queue.front().is_some_and(|head| {
                                    head.ready.is_some() && head.request["key"] == key
                                }) {
                                    queue.pop_front();
                                    cx.notify();
                                }
                            })),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, Outbox, json};
    use std::sync::mpsc;

    #[test]
    fn rapid_submits_spawn_once_and_wait_for_matching_receipts() {
        let (tx, rx) = mpsc::channel();
        let mut queue = Outbox::default();
        for key in ["first", "second"] {
            queue.push(json!({"op":"spawn","key":key,"args":["--",key]}), vec![]);
            queue.pump(&tx, 7, "");
        }
        let (id, first) = rx.try_recv().unwrap();
        assert_eq!(id, 7);
        assert_eq!(first["op"], "spawn");
        assert!(rx.try_recv().is_err());
        let receipt = |key: &str| json!({"ok":{"accepted":true,"key":key,"id":"agent"}});
        assert!(queue.receive(first.clone(), receipt("second")).is_none());
        queue.0[0].ready = Some(Instant::now());
        queue.pump(&tx, 7, "");
        assert_eq!(rx.try_recv().unwrap().1, first);
        let agent = queue.receive(first.clone(), receipt("first")).unwrap();
        queue.pump(&tx, 7, &agent);
        let (_, second) = rx.try_recv().unwrap();
        assert_eq!(
            second,
            json!({"op":"send","key":"second","args":["agent","--steer","--","second"]})
        );
        assert!(queue.receive(first, receipt("first")).is_none());
        assert_eq!(queue.receive(second, receipt("second")), Some(agent));
        assert!(queue.is_empty());
    }

    #[test]
    fn retries_reuse_uploaded_paths_and_back_off_without_giving_up() {
        let (tx, rx) = mpsc::channel();
        let mut queue = Outbox::default();
        queue.push(
            json!({"op":"send","key":"k","args":["a","--","hi"]}),
            vec![],
        );
        queue.pump(&tx, 1, "a");
        let (_, mut request) = rx.try_recv().unwrap();
        request["attachments"] = json!([{"path":"/uploaded"}]);
        for _ in 0..20 {
            assert!(
                queue
                    .receive(request.clone(), json!({"error":"busy"}))
                    .is_none()
            );
            queue.pump(&tx, 1, "a");
            assert!(rx.try_recv().is_err());
            queue.0[0].ready = Some(Instant::now());
            queue.pump(&tx, 1, "a");
            assert_eq!(rx.try_recv().unwrap().1, request);
        }
        assert_eq!(queue.0[0].delay, Duration::from_secs(10));
        queue.receive(request, json!({"ok":{"accepted":true,"id":"a","key":"k"}}));
        assert!(queue.is_empty());
    }
}
