use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::ops::Range;
use vt100::Color;

fn urls(line: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    let mut offset = 0;
    std::iter::from_fn(move || {
        while let Some(at) = line[offset..].find("://") {
            let colon = offset + at;
            offset = colon + 3;
            let Some(scheme) = chat::bare_scheme(&line[..colon]) else {
                continue;
            };
            let start = colon - scheme.len();
            let rest = &line[start..];
            let end = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '\\')
                })
                .unwrap_or(rest.len());
            let mut url = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
                if url.ends_with(close) && url.matches(close).count() > url.matches(open).count() {
                    url = &url[..url.len() - 1];
                }
            }
            if url.len() > scheme.len() + 3
                && (scheme.starts_with("http")
                    || cockpit::is_pr(url)
                    || chat::chat_target(url).is_some())
            {
                offset = start + url.len();
                return Some((start..offset, url));
            }
        }
        None
    })
}

#[derive(Default)]
struct Responses(String);
impl vt100::Callbacks for Responses {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let arg = params.first().and_then(|v| v.first()).copied().unwrap_or(0);
        match (first, arg, c) {
            (None, 0, 'c') => self.0.push_str("\x1b[?1;2c"),
            (None, 5, 'n') => self.0.push_str("\x1b[0n"),
            (None, 6, 'n') => {
                let (y, x) = screen.cursor_position();
                self.0.push_str(&format!("\x1b[{};{}R", y + 1, x + 1));
            }
            _ => {}
        }
    }
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        if params == [b"11".as_slice(), b"?"] {
            self.0.push_str("\x1b]11;rgb:1c1c/1c1c/1c1c\x1b\\");
        }
    }
}
pub struct Terminal {
    pub job: String,
    pub owned: bool,
    pub closing: bool,
    parser: vt100::Parser<Responses>,
    replay: bool,
    cursor: u64,
    reading: bool,
    done: bool,
}
fn color(c: Color, default: u32) -> u32 {
    match c {
        Color::Default => default,
        Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Color::Idx(i) => match i {
            0..16 => [
                0x191919, 0xf78181, 0x88dba9, 0xf6c776, 0x79afff, 0xcd9cff, 0x72d8db, FG, DIM,
                0xff9b98, 0xb1efbe, 0xffe189, 0x99ccff, 0xd4adff, 0x98f1e7, 0xffffff,
            ][i as usize],
            16..232 => {
                let n = i - 16;
                let ch = |x: u8| if x == 0 { 0 } else { 55 + 40 * x };
                u32::from_be_bytes([0, ch(n / 36), ch(n / 6 % 6), ch(n % 6)])
            }
            _ => 0x010101 * (8 + 10 * u32::from(i - 232)),
        },
    }
}
impl Terminal {
    pub fn new(job: Option<String>) -> Self {
        Self {
            replay: job.is_some(),
            owned: job.is_none(),
            closing: false,
            job: job.unwrap_or_default(),
            parser: vt100::Parser::new_with_callbacks(36, 120, 10000, Responses::default()),
            cursor: 0,
            reading: false,
            done: false,
        }
    }
    pub fn request_read(&mut self, tx: &std::sync::mpsc::Sender<remote::Request>, id: usize) {
        if !self.done && !self.job.is_empty() && !self.reading {
            self.reading = tx
                .send((
                    id,
                    json!({"op":"job","args":["read",self.job,self.cursor.to_string()]}),
                ))
                .is_ok();
        }
    }
    pub fn reply(
        &mut self,
        r: &Value,
        id: usize,
        tx: &std::sync::mpsc::Sender<remote::Request>,
    ) -> Result<(), String> {
        if r["pty"] == true {
            self.job = live::s(&r["id"]).into();
        } else if let Some(cursor) = r["cursor"].as_u64() {
            self.reading = false;
            let bytes = STANDARD
                .decode(live::s(&r["base64"]))
                .map_err(|e| e.to_string())?;
            self.parser.process(&bytes);
            self.cursor = cursor;
            self.done = r["eof"] == true;
            let response = std::mem::take(&mut self.parser.callbacks_mut().0);
            if !self.done && !self.replay && !response.is_empty() {
                let _ = tx.send((id, json!({"op":"job","args":["input",self.job,response]})));
            }
            if self.replay && bytes.len() < 65533 {
                self.replay = false;
            }
        }
        if r["cursor"].is_null() || self.replay {
            self.request_read(tx, id);
        }
        Ok(())
    }
    pub fn failed(&mut self) {
        self.closing = false;
        self.reading = false;
    }
    pub fn replaying(&self) -> bool {
        self.replay && !self.done
    }
    pub fn active(&self) -> bool {
        !self.done
    }
    fn text(&self, key: &Keystroke) -> Option<String> {
        let k = key.key.as_str();
        let m = key.modifiers;
        if m.platform {
            return None;
        }
        if m.control && k.len() == 1 {
            let ch = k.as_bytes()[0];
            if ch.is_ascii_alphabetic() || b"[\\]^_".contains(&ch) {
                return Some(char::from(ch & 31).to_string());
            }
        }
        let text = match k {
            "enter" => "\r",
            "backspace" => "\x7f",
            "escape" => "\x1b",
            "tab" if m.shift => "\x1b[Z",
            "tab" => "\t",
            "space" => " ",
            "delete" => "\x1b[3~",
            "pageup" => "\x1b[5~",
            "pagedown" => "\x1b[6~",
            "up" | "down" | "left" | "right" | "home" | "end" => {
                let code = match k {
                    "up" => "A",
                    "down" => "B",
                    "right" => "C",
                    "left" => "D",
                    "home" => "H",
                    _ => "F",
                };
                return Some(format!(
                    "\x1b{}{code}",
                    if self.parser.screen().application_cursor() {
                        "O"
                    } else {
                        "["
                    }
                ));
            }
            _ => key
                .key_char
                .as_deref()
                .or_else(|| (k.chars().count() == 1).then_some(k))?,
        };
        Some(if m.alt {
            format!("\x1b{text}")
        } else {
            text.into()
        })
    }
    pub(super) fn miniature(&self, lines: usize) -> impl Iterator<Item = String> + '_ {
        let screen = self.parser.screen();
        let (height, width) = screen.size();
        screen
            .rows(0, width.min(88))
            .skip(usize::from(height).saturating_sub(lines))
    }

    pub fn render(
        &mut self,
        id: usize,
        r: Rect,
        (active, bar_scale): (bool, f32),
        tx: &std::sync::mpsc::Sender<remote::Request>,
        w: &Window,
        cx: &mut Context<Preview>,
    ) -> Div {
        let accent = crate::Theme::current(cx).accent();
        let ts = w.text_system();
        let face = font(chat::MONO);
        let font_size = unit(16.).to_pixels(w.rem_size());
        let row_height = f32::from(unit(ROW).to_pixels(w.rem_size()));
        let width = f32::from(
            ts.advance(ts.resolve_font(&face), font_size, 'M')
                .expect("terminal font")
                .width,
        );
        let [x, y] = r.size();
        let cols = ((x - f32::from(unit(16.).to_pixels(w.rem_size()))) / width).max(1.) as u16;
        let rows = ((y - row_height * bar_scale) / row_height).max(1.) as u16;
        if !self.job.is_empty() && !self.done && (rows, cols) != self.parser.screen().size() {
            self.parser.screen_mut().set_size(rows, cols);
            let _ = tx.send((
                id,
                json!({"op":"job","args":["resize",self.job,cols.to_string(),rows.to_string()]}),
            ));
        }
        let screen = self.parser.screen();
        let mut root = at(r)
            .overflow_hidden()
            .bg(rgb(BG))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    v.tabs[v.current].focus = id;
                    v.refocus(w, cx);
                }),
            )
            .on_scroll(cx.listener(move |v, e: &ScrollEvent, _, cx| {
                let term = v.panes.get_mut(&id).unwrap().term.as_mut().unwrap();
                let screen = term.parser.screen_mut();
                let delta = f32::from(e.delta.pixel_delta(px(row_height)).y);
                screen.set_scrollback(
                    screen
                        .scrollback()
                        .saturating_add_signed((delta / row_height).round() as isize),
                );
                cx.notify();
            }))
            .child(
                div()
                    .px(unit(8. * bar_scale))
                    .text_size(unit(14. * bar_scale))
                    .line_height(unit(ROW * bar_scale))
                    .cursor(CursorStyle::OpenHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &MouseDownEvent, _, _| {
                            v.begin_drag(id, e.position)
                        }),
                    )
                    .border_b_1()
                    .border_color(rgb(RULE))
                    .text_color(rgb(if active { accent } else { DIM }))
                    .h(unit(ROW * bar_scale))
                    .child(if self.done {
                        "Terminal · exited"
                    } else if self.job.is_empty() {
                        "Terminal · starting…"
                    } else {
                        "Terminal"
                    }),
            );
        let (height, cols) = screen.size();
        // Only soft wraps continue a URL. Click ranges use UTF-8 bytes, not terminal columns.
        let mut lines = screen.rows(0, cols);
        let mut logical = String::new();
        let mut ends = Vec::new();
        let mut links = Vec::new();
        let mut start = 0;
        let mut first = 0;
        let link_color = Theme::current(cx).0[4];
        for row in 0..height {
            if row == 0 || !screen.row_wrapped(row - 1) {
                logical.clear();
                ends.clear();
                first = row;
                start = 0;
                for (n, line) in lines.by_ref().enumerate() {
                    logical.push_str(&line);
                    ends.push(logical.len());
                    if !screen.row_wrapped(row + n as u16) {
                        break;
                    }
                }
                links.clear();
                links.extend(
                    urls(&logical).map(|(range, url)| (range, SharedString::from(url.to_owned()))),
                );
            }
            let end = ends[usize::from(row - first)];
            let mut spans = Vec::new();
            let mut targets = Vec::new();
            for (range, url) in &links {
                if range.start < end && range.end > start {
                    spans.push(range.start.saturating_sub(start)..range.end.min(end) - start);
                    targets.push(url.clone());
                }
            }
            start = end;
            let mut text = String::new();
            let mut runs = Vec::<TextRun>::new();
            for col in 0..cols {
                let cell = screen.cell(row, col).unwrap();
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = color(cell.fgcolor(), FG);
                let mut bg = color(cell.bgcolor(), BG);
                if cell.inverse()
                    ^ (active
                        && !self.done
                        && !screen.hide_cursor()
                        && screen.scrollback() == 0
                        && screen.cursor_position() == (row, col))
                {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let s = if cell.contents().is_empty() {
                    " "
                } else {
                    cell.contents()
                };
                let linked = spans.iter().any(|span| span.contains(&text.len()));
                text.push_str(s);
                let color = rgb(if linked { link_color } else { fg }).into();
                let background_color = (bg != BG).then(|| rgb(bg).into());
                if let Some(run) = runs.last_mut().filter(|r| {
                    r.color == color
                        && r.background_color == background_color
                        && r.underline.is_some() == linked
                }) {
                    run.len += s.len();
                } else {
                    runs.push(TextRun {
                        len: s.len(),
                        font: face.clone(),
                        color,
                        background_color,
                        underline: linked.then(|| UnderlineStyle {
                            thickness: px(1.),
                            ..Default::default()
                        }),
                        strikethrough: None,
                    });
                }
            }
            let body = StyledText::new(text).with_runs(runs);
            let body = if spans.is_empty() {
                body.into_any_element()
            } else {
                let view = cx.entity();
                InteractiveText::new(("terminal-link", usize::from(row)), body)
                    .on_click(spans, move |i, window, cx| {
                        cx.stop_propagation();
                        chat::open_link(&view, &targets[i], window, cx);
                    })
                    .into_any_element()
            };
            root = root.child(
                div()
                    .pl(unit(8.))
                    .h(unit(ROW))
                    .text_size(unit(16.))
                    .line_height(unit(ROW))
                    .whitespace_nowrap()
                    .child(body),
            );
        }
        root
    }
}
impl Preview {
    pub fn terminal(&mut self, job: Option<String>, cx: &mut Context<Self>) {
        if let Some(ref job) = job
            && let Some((&existing, _)) = self
                .panes
                .iter()
                .find(|(_, p)| p.term.as_ref().is_some_and(|t| t.job == *job))
        {
            self.focus_existing(existing);
            return;
        }
        let agent = self.panes[&self.tabs[self.current].focus].agent.clone();
        let id = self.split_pane(true, cx);
        if job.is_none() {
            let cwd = &self.tabs[self.current].cwd;
            let mut args = vec!["pty", "--detach", "--cwd", cwd];
            if !agent.is_empty() {
                args.extend(["--by", &agent]);
            }
            args.extend([
                "--",
                "sh",
                "-c",
                "export TERM=xterm-256color; exec \"${SHELL:-/bin/bash}\" -i",
            ]);
            let _ = self.tx.send((id, json!({"op":"job","args":args})));
        }
        let p = self.panes.get_mut(&id).unwrap();
        p.title = "Terminal".into();
        p.term = Some(Terminal::new(job));
        p.term.as_mut().unwrap().request_read(&self.tx, id);
    }
    pub fn terminal_key(&mut self, id: usize, key: &Keystroke) {
        if let Some(text) = self.panes[&id].term.as_ref().unwrap().text(key) {
            self.term_input(id, text, false);
        }
    }
    pub fn term_input(&mut self, id: usize, mut text: String, paste: bool) {
        let t = self.panes.get_mut(&id).unwrap().term.as_mut().unwrap();
        if t.job.is_empty() || t.done {
            return;
        }
        if paste && t.parser.screen().bracketed_paste() {
            text = format!("\x1b[200~{text}\x1b[201~");
        }
        t.parser.screen_mut().set_scrollback(0);
        for bytes in text.as_bytes().chunks(16384) {
            let _ = self.tx.send((
                id,
                json!({"op":"job","args":["input",t.job,"--base64",STANDARD.encode(bytes)]}),
            ));
        }
    }
}

impl Preview {
    // Pass an argument vector, never a shell string. The job supervisor sets the
    // same PLY_AGENT and cwd as a command run by the originating agent.
    pub(super) fn host_command(
        &mut self,
        command: &'static registry::HostCommand,
        argv: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.tabs[self.current];
        let pane = &self.panes[&tab.focus];
        let cwd = pane.working_directory(tab).to_owned();
        let mut args = vec![
            "pty".to_owned(),
            "--detach".into(),
            "--cwd".into(),
            cwd.clone(),
        ];
        if !pane.agent.is_empty() {
            args.extend(["--by".into(), pane.agent.clone()]);
        }
        args.extend(["--".into(), "env".into(), "TERM=xterm-256color".into()]);
        args.extend(argv);
        let id = self.new_tab(command.name, cwd, cx);
        let p = self.panes.get_mut(&id).unwrap();
        p.title = command.name.into();
        p.term = Some(Terminal::new(None));
        let _ = self.tx.send((id, json!({"op":"job", "args":args})));
    }
}

#[::core::prelude::v1::test]
fn terminal_recognizes_valid_cockpit_links_and_keeps_web_urls() {
    let line = "see (prcockpit://pr/org/app/42), https://github.com/org/app/pull/1 and pr://org/app/2. prcockpit://bad notpr://org/app/3 (ply://chat/d2800a6f).";
    let links: Vec<_> = urls(line)
        .map(|(range, url)| {
            assert_eq!(&line[range], url);
            url
        })
        .collect();
    assert_eq!(
        links,
        [
            "prcockpit://pr/org/app/42",
            "https://github.com/org/app/pull/1",
            "pr://org/app/2",
            "ply://chat/d2800a6f"
        ]
    );
}
