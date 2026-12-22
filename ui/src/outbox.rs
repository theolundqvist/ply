use super::*;
use crate::target::Target;
use attachments::Attachment;
use std::{
    collections::VecDeque,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Outbox(VecDeque<Message>);

struct Message {
    echo: Queued,
    request: Value,
    files: Vec<Attachment>,
    // None while the bridge owns the attempt, including across reconnects.
    ready: Option<Instant>,
    delay: Duration,
    error: Option<String>,
}

impl Message {
    fn draft(&self) -> (String, Vec<Attachment>) {
        let text = self.echo.body.as_deref().unwrap_or_default();
        (text.to_owned(), self.files.clone())
    }

    fn retry(&mut self, error: String) {
        self.error = Some(error);
        self.ready = Some(Instant::now() + self.delay);
        self.delay = (self.delay * 2).min(Duration::from_secs(10));
    }
}

impl Queued {
    // Parse on first display, never in the send path. Keep the same block through
    // the receipt and queue label changes; it is not a published transcript event.
    pub(super) fn block(&self) -> Option<&Block> {
        let body = self.body.as_deref()?;
        Some(
            self.parsed
                .get_or_init(|| Box::new(Block::new("user", body))),
        )
    }

    // Don't flash a label on a normal fast handoff. Pauses, server updates
    // and messages already waiting on another device are visible immediately.
    pub(super) fn transient(&self) -> bool {
        self.submitted
            .is_some_and(|t| t.elapsed() < Duration::from_millis(350))
    }

    // The server owns queue membership. Preserve full local text when it only
    // returns a truncated preview; request bodies only for unseen remote sends.
    pub(super) fn reconcile(
        queued: &mut Vec<Self>,
        waiting: &[Value],
        ids: &[Value],
        running_events: Option<&[Value]>,
        mut load: impl FnMut(i64),
    ) {
        let messages = waiting
            .iter()
            .enumerate()
            .map(|(i, line)| (live::s(line), ids.get(i).and_then(Value::as_i64)));
        if queued.len() == waiting.len()
            && queued
                .iter()
                .zip(messages.clone())
                .all(|(m, (text, seq))| m.seq == seq && m.preview.as_deref() == Some(text))
        {
            return;
        }
        let mut previous = std::mem::take(queued);
        queued.extend(messages.map(|(text, seq)| {
            let mut item = Self::default();
            if let Some(seq) = seq {
                if let Some(old) = previous.iter_mut().find(|m| m.seq == Some(seq)) {
                    item = std::mem::take(old);
                } else {
                    load(seq);
                }
            }
            item.seq = seq;
            item.preview = Some(text.to_owned().into());
            item
        }));

        // The worker claims a pending input in one transaction, then writes its
        // delivery in another. In between, it is in neither the queue nor the
        // transcript. Keep the local bubble until the published user row replaces
        // it. Delivery has a later sequence than the receipt, never the same one.
        let Some(events) = running_events else { return };
        let mut delivered = events
            .iter()
            .filter(|e| e["kind"] == "user" && e["sender"].is_null())
            .filter_map(|e| e["seq"].as_i64());
        for mut item in previous {
            // Entries still listed by the server were moved out of previous above.
            let Some(seq) = item.seq else { continue };
            if delivered.any(|delivery| delivery > seq) || item.submitted.is_none() {
                continue;
            }
            item.preview = None;
            let position = queued.partition_point(|m| m.seq < Some(seq));
            queued.insert(position, item);
        }
    }
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn echo(&self, index: usize) -> Option<&Queued> {
        self.0.get(index).map(|m| &m.echo)
    }

    pub fn slow(&self) -> bool {
        self.0
            .front()
            .is_some_and(|m| m.error.is_none() && !m.echo.transient())
    }

    pub fn push(&mut self, request: Value, files: Vec<Attachment>) {
        let submitted = Instant::now();
        let text = request["args"]
            .as_array()
            .and_then(|a| a.last())
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.0.push_back(Message {
            echo: Queued {
                body: Some(text.to_owned().into()),
                submitted: Some(submitted),
                ..Default::default()
            },
            request,
            files,
            ready: Some(submitted),
            delay: Duration::from_millis(500),
            error: None,
        });
    }

    pub fn pump(&mut self, target: Target, tx: &Sender<remote::Request>, id: usize, agent: &str) {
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
        // A receipt key covers the uploaded paths too. Never upload again once
        // the complete mutation has reached the daemon.
        let files = if m.request["attachments"].is_array() {
            &[]
        } else {
            m.files.as_slice()
        };
        match remote::send(target, tx, id, m.request.clone(), files) {
            Ok(()) => m.ready = None,
            Err(e) => m.retry(e),
        }
    }

    pub fn receive(
        &mut self,
        request: Value,
        reply: Value,
        queued: &mut Vec<Queued>,
    ) -> Option<String> {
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
            // The serial bridge delivers the receipt before the next snapshot. Move
            // (don't copy) the echo across that gap. The real queue can reuse its
            // body by receipt sequence, even for two identical messages in a row.
            let mut echo = self.0.pop_front()?.echo;
            echo.seq = data["seq"].as_i64();
            queued.push(echo);
            return Some(id.to_owned());
        }
        if request["attachments"].is_array() {
            m.request = request;
        }
        m.retry(
            reply["error"]
                .as_str()
                .unwrap_or("Missing delivery receipt")
                .to_owned(),
        );
        None
    }

    // A healthy handoff settles within moments; a failed one may retry forever.
    pub fn sending(&self) -> bool {
        self.0.front().is_some_and(|m| m.error.is_none())
    }

    pub fn files(&self) -> impl Iterator<Item = &Attachment> {
        self.0.iter().flat_map(|m| &m.files)
    }

    // Messages the server has not accepted, oldest first.
    pub fn unsent(&self) -> impl Iterator<Item = (String, Vec<Attachment>)> + '_ {
        self.0.iter().map(Message::draft)
    }

    pub fn status(&self, id: usize, cx: &mut Context<Preview>) -> Option<Div> {
        let m = self.0.front()?;
        let error = m.error.as_ref()?;
        let accent = crate::Theme::current(cx).accent();
        let label = format!("Retrying: {error}");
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
                .when(m.ready.is_some(), |d| {
                    d.child(
                        div()
                            .id(("edit-send", id))
                            .flex_none()
                            .cursor_pointer()
                            .text_color(rgb(accent))
                            .child("Edit message")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let pane = v.panes.get_mut(&id).unwrap();
                                let queue = &mut pane.outbox.0;
                                if queue.front().is_some_and(|head| {
                                    head.ready.is_some() && head.request["key"] == key
                                }) {
                                    let message = queue.pop_front().unwrap();
                                    pane.input.update(cx, |field, cx| {
                                        let current = (field.value().into(), field.files.clone());
                                        let (text, files) =
                                            attachments::join([message.draft(), current]);
                                        let end = text.len();
                                        field.restore(text, end..end, false, files, cx)
                                    });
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
    use super::{Attachment, Duration, Instant, Outbox, Queued, Target, attachments, json, remote};
    use std::sync::mpsc;

    #[test]
    fn rapid_submits_spawn_once_and_wait_for_matching_receipts() {
        let (tx, rx) = mpsc::channel();
        let mut queue = Outbox::default();
        let mut queued = Vec::new();
        for key in ["first", "second"] {
            queue.push(json!({"op":"spawn","key":key,"args":["--",key]}), vec![]);
            queue.pump(Target::Cloud, &tx, 7, "");
        }
        let (id, first) = rx.try_recv().unwrap();
        assert_eq!(id, 7);
        assert_eq!(first["op"], "spawn");
        assert!(rx.try_recv().is_err());
        let receipt = |key: &str| {
            let seq = if key == "first" { 10 } else { 11 };
            json!({"ok":{"accepted":true,"key":key,"id":"agent","seq":seq}})
        };
        assert_eq!(queue.len(), 2);
        let second_block = queue.echo(1).unwrap().block().unwrap();
        assert!(second_block.user && !second_block.published());
        let rendered = std::ptr::from_ref(second_block);
        assert_eq!(queue.echo(0).unwrap().body.as_deref(), Some("first"));
        assert_eq!(queue.echo(1).unwrap().body.as_deref(), Some("second"));
        assert!(
            queue
                .receive(first.clone(), receipt("second"), &mut queued)
                .is_none()
        );
        queue.0[0].ready = Some(Instant::now());
        queue.pump(Target::Cloud, &tx, 7, "");
        assert_eq!(rx.try_recv().unwrap().1, first);
        let agent = queue
            .receive(first.clone(), receipt("first"), &mut queued)
            .unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].seq, Some(10));
        assert_eq!(queued[0].body.as_deref(), Some("first"));
        assert_eq!(queue.echo(0).unwrap().body.as_deref(), Some("second"));
        queue.pump(Target::Cloud, &tx, 7, &agent);
        let (_, second) = rx.try_recv().unwrap();
        assert_eq!(
            second,
            json!({"op":"send","key":"second","args":["agent","--steer","--","second"]})
        );
        assert!(
            queue
                .receive(first, receipt("first"), &mut queued)
                .is_none()
        );
        assert_eq!(
            queue.receive(second, receipt("second"), &mut queued),
            Some(agent)
        );
        assert!(queue.is_empty());
        assert_eq!(queued.len(), 2);
        assert_eq!(queued[1].seq, Some(11));
        assert_eq!(std::ptr::from_ref(queued[1].block().unwrap()), rendered);

        // The first message is now in the transcript. The second remains queued
        // alongside an identical message sent from a different device.
        let mut fetched = vec![];
        let same = json!("Queued · second");
        Queued::reconcile(
            &mut queued,
            &[same.clone(), same],
            &[json!(11), json!(12)],
            Some(&[json!({"kind":"user","seq":13})]),
            |seq| fetched.push(seq),
        );
        assert_eq!(fetched, [12]);
        assert_eq!(queued.len(), 2);
        assert_eq!(queued[0].body.as_deref(), Some("second"));
        assert_eq!(std::ptr::from_ref(queued[0].block().unwrap()), rendered);
        assert!(queued[0].submitted.is_some());
        assert!(!queued[1].transient());
        assert!(queued[1].block().is_none());
        Queued::reconcile(&mut queued, &[], &[], None, |_| unreachable!());
        assert!(queued.is_empty());
    }

    #[test]
    fn rejected_messages_come_back_whole_with_their_files() {
        let attach = |body: &str| {
            let start = body.find("[a.png]").unwrap();
            let span = start..start + "[a.png]".len();
            Attachment::recover(
                Target::ThisMac,
                remote::key().unwrap(),
                span,
                "a.png".into(),
            )
            .unwrap()
        };
        let (tx, rx) = mpsc::channel();
        let mut outbox = Outbox::default();
        let first = "see [a.png] först";
        outbox.push(
            json!({"op":"spawn","key":"a","args":["--",first]}),
            vec![attach(first)],
        );
        outbox.push(
            json!({"op":"spawn","key":"b","args":["--","second"]}),
            vec![],
        );
        // An uploaded request that the server then refused still owns its files.
        outbox.0[0].request["attachments"] = json!([{"path":"/x"}]);
        outbox.pump(Target::ThisMac, &tx, 7, "");
        let (_, request) = rx.try_recv().unwrap();
        let refused = json!({"error":"not a working directory: /gone"});
        assert!(outbox.sending());
        assert_eq!(outbox.receive(request, refused, &mut vec![]), None);
        assert!(!outbox.sending(), "a stuck message must not block saving");

        let typed = "then [a.png]";
        let current = (typed.to_owned(), vec![attach(typed)]);
        let (text, files) = attachments::join(outbox.unsent().chain([current]));
        let [a, b] = [files[0].marker(0), files[1].marker(1)];
        assert_eq!(text, format!("see {a} först\n\nsecond\n\nthen {b}"));
        assert_eq!(text[files[0].span.clone()], a);
        assert_eq!(text[files[1].span.clone()], b);
    }

    #[test]
    fn new_tab_keeps_its_first_bubble_between_claim_and_delivery() {
        let (tx, rx) = mpsc::channel();
        let mut outbox = Outbox::default();
        let mut queued = vec![];
        outbox.push(json!({"op":"spawn","key":"a","args":["--","hey"]}), vec![]);
        outbox.pump(Target::ThisMac, &tx, 7, "");
        let (_, request) = rx.try_recv().unwrap();
        let receipt = json!({"ok":{"accepted":true,"key":"a","id":"new","seq":10}});
        outbox.receive(request, receipt, &mut queued).unwrap();
        // The worker has claimed the inbox entry, but hasn't published delivery yet.
        for _ in 0..2 {
            Queued::reconcile(&mut queued, &[], &[], Some(&[]), |_| unreachable!());
            assert_eq!(queued.len(), 1, "empty frame while starting the new chat");
            assert_eq!(queued[0].body.as_deref(), Some("hey"));
        }
        // A second send may already be queued while the first is starting.
        let waiting = [json!("Queued · hey")];
        let ids = [json!(11)];
        Queued::reconcile(&mut queued, &waiting, &ids, Some(&[]), |seq| {
            assert_eq!(seq, 11)
        });
        assert_eq!(
            queued.iter().map(|m| m.seq).collect::<Vec<_>>(),
            [Some(10), Some(11)]
        );
        let events = [json!({"kind":"user","seq":12,"body":"hey"})];
        Queued::reconcile(
            &mut queued,
            &waiting,
            &ids,
            Some(&events),
            |_| unreachable!(),
        );
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].seq, Some(11));
        Queued::reconcile(&mut queued, &[], &[], None, |_| unreachable!());
        assert!(queued.is_empty());
    }

    #[test]
    fn retries_reuse_uploaded_paths_and_back_off_without_giving_up() {
        let (tx, rx) = mpsc::channel();
        let mut queue = Outbox::default();
        let mut queued = Vec::new();
        queue.push(
            json!({"op":"send","key":"k","args":["a","--","hi"]}),
            vec![],
        );
        queue.pump(Target::Cloud, &tx, 1, "a");
        let (_, mut request) = rx.try_recv().unwrap();
        request["attachments"] = json!([{"path":"/uploaded"}]);
        for _ in 0..20 {
            assert!(
                queue
                    .receive(request.clone(), json!({"error":"busy"}), &mut queued)
                    .is_none()
            );
            queue.pump(Target::Cloud, &tx, 1, "a");
            assert!(rx.try_recv().is_err());
            queue.0[0].ready = Some(Instant::now());
            queue.pump(Target::Cloud, &tx, 1, "a");
            assert_eq!(rx.try_recv().unwrap().1, request);
        }
        assert!(queued.is_empty());
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.echo(0).unwrap().body.as_deref(), Some("hi"));
        assert_eq!(queue.0[0].delay, Duration::from_secs(10));
        queue.receive(
            request,
            json!({"ok":{"accepted":true,"id":"a","key":"k"}}),
            &mut queued,
        );
        assert!(queue.is_empty());
    }
}
