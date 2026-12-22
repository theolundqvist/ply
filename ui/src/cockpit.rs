use super::*;
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

fn strip_origin<'a>(url: &'a str, origin: &str) -> Option<&'a str> {
    let (prefix, path) = url.split_at_checked(origin.len())?;
    prefix.eq_ignore_ascii_case(origin).then_some(path)
}

fn parts(url: &str) -> Option<(&str, &str, &str, &str)> {
    let native = strip_origin(url, "prcockpit://pr/").or_else(|| strip_origin(url, "pr://"));
    let path = native
        .or_else(|| strip_origin(url, "https://github.com/"))
        .or_else(|| strip_origin(url, "prcockpit://github.com/"))
        .or_else(|| strip_origin(url, "prcockpit://https://github.com/"))
        .or_else(|| strip_origin(url, "http://github.com/"))?;
    let (owner, rest) = path.split_once('/')?;
    let (repo, rest) = rest.split_once('/')?;
    let rest = if native.is_none() {
        rest.strip_prefix("pull/")?
    } else {
        rest
    };
    let (number, suffix) = rest.split_at(rest.find(['?', '#', '/']).unwrap_or(rest.len()));
    if owner.is_empty()
        || owner.len() > 39
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || matches!(repo, "" | "." | "..")
        || repo.len() > 100
        || !repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || number.starts_with('0')
        || number.len() > 10
        || number.is_empty()
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((owner, repo, number, suffix))
}

pub(super) fn is_pr(url: &str) -> bool {
    parts(url).is_some()
}

// Keep the original URL in chat and dashboard caches. Only intercept GitHub
// when the connected host has Cockpit installed at the time of the click.
fn target(url: &str, installed: bool) -> Option<String> {
    if !installed
        && strip_origin(url, "prcockpit://").is_none()
        && strip_origin(url, "pr://").is_none()
    {
        return None;
    }
    let (o, r, n, tail) = parts(url)?;
    // Cockpit parses GitHub subpages and fragments only on its GitHub URL route.
    if !tail.is_empty() && !tail.starts_with("?comment=") {
        return Some(format!("prcockpit://github.com/{o}/{r}/pull/{n}{tail}"));
    }
    Some(format!("prcockpit://pr/{o}/{r}/{n}{tail}"))
}

pub(super) fn open(view: &Entity<Preview>, url: &str, cx: &mut App) {
    if !view.read(cx).target.is_mac() && remote::loopback(url).is_some() {
        let url = url.to_owned();
        let work = cx
            .background_executor()
            .spawn(async move { remote::forward(url) });
        view.update(cx, |_, cx| {
            cx.spawn(async move |view, cx| {
                let result = work.await;
                let _ = view.update(cx, |v, cx| match result {
                    Ok(url) => cx.open_url(&url),
                    Err(e) => {
                        v.error = Some(format!("Could not open link: {e}").into());
                        cx.notify();
                    }
                });
            })
            .detach();
        });
        return;
    }
    #[cfg(feature = "plugins")]
    let installed = view.read(cx).plugin_catalog.installed("pr-cockpit");
    #[cfg(not(feature = "plugins"))]
    let installed = false;
    cx.open_url(target(url, installed).as_deref().unwrap_or(url));
}

fn load(keys: Vec<String>) -> Value {
    let port = std::env::var("COCKPIT_PORT")
        .ok()
        .or_else(|| {
            std::fs::read_to_string(
                std::path::PathBuf::from(std::env::var_os("HOME")?)
                    .join(".config/pr-cockpit/config"),
            )
            .ok()?
            .lines()
            .find_map(|s| {
                s.trim()
                    .trim_start_matches("export ")
                    .strip_prefix("COCKPIT_PORT=")
                    .map(|v| v.trim_matches(['\'', '"']).to_owned())
            })
        })
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(4820);
    let mut all = json!({});
    for chunk in keys.chunks(100) {
        let Ok(mut socket) = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)) else {
            break;
        };
        let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
        let query = chunk.join("%2C").replace('#', "%23").replace('/', "%2F");
        let mut data = String::new();
        if write!(socket,"GET /api/pr-states?keys={query} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").is_ok()&&socket.read_to_string(&mut data).is_ok()&&let Some((_,body))=data.split_once("\r\n\r\n")&&let Ok(mut v)=serde_json::from_str::<Value>(body)&&let Some(map)=v["states"].as_object_mut(){all.as_object_mut().unwrap().append(map);}
    }
    all
}
#[derive(Default)]
pub struct States(Value);
impl Global for States {}
#[derive(Clone, Copy)]
pub struct Badge {
    pub label: &'static str,
    ink: u32,
    tint: u32,
    dot: Option<u32>,
}

impl Badge {
    pub fn from_record(record: &Value) -> Option<Self> {
        let (label, ink, tint) = match record["state"].as_str()? {
            "merged" => ("Merged", 0xce65e0, 0xcb30e024),
            "closed" => ("Closed", 0xf77778, 0xff383c20),
            "merging" => ("Merging", 0xce65e0, 0xcb30e024),
            _ if record["kitchen"] == "Burnt" => ("Burnt", 0xff7375, 0xff383c24),
            "ordered" => ("Ordered", 0xe7be82, 0xd99a391a),
            "approved" => ("Approved", 0x54aaff, 0x0088ff24),
            "open" | "draft" if record["ready"] == true => ("Ready", 0x37d4cc, 0x00c7be26),
            "open" => ("Open", 0x59d076, 0x34c75921),
            "draft" => ("Draft", 0xaaaaae, 0x98989d1f),
            _ => return None,
        };
        let dot = match record["ci"].as_str() {
            Some("passing") => Some(0x34c759),
            Some("failing") => Some(0xff383c),
            Some("running") => Some(0xff8d28),
            _ => None,
        };
        Some(Self {
            label,
            ink,
            tint,
            dot,
        })
    }

    pub fn for_url(url: &str, cx: &App) -> Option<Self> {
        let (o, r, n, _) = parts(url)?;
        Self::from_record(&cx.try_global::<States>()?.0[&format!("{o}/{r}#{n}")])
    }

    pub fn draw(self, font: Pixels) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .whitespace_nowrap()
            .text_size(font)
            .font_weight(FontWeight::MEDIUM)
            .line_height(font * 1.4)
            .px(font * 0.4)
            .gap(font * 0.35)
            .rounded(font * 0.28)
            .bg(rgba(self.tint))
            .text_color(rgb(self.ink))
            .child(self.label)
            .when_some(self.dot, |d, color| {
                d.child(div().size(font * 0.5).rounded_full().bg(rgb(color)))
            })
    }

    pub fn suffix(self) -> &'static str {
        if self.dot.is_some() {
            "\u{a0}\u{a0}\u{a0}"
        } else {
            "\u{a0}"
        }
    }
}
pub(super) struct Pull {
    pub key: String,
    pub url: String,
    pub session: String,
    pub current: bool,
}

#[derive(Default)]
struct List {
    seen: std::collections::HashMap<String, usize>,
    pulls: Vec<Pull>,
}
impl List {
    fn add(&mut self, url: &str, session: &str, current: bool) {
        let Some((o, r, n, _)) = parts(url) else {
            return;
        };
        let key = format!("{o}/{r}#{n}");
        let index = *self
            .seen
            .entry(key.to_ascii_lowercase())
            .or_insert(self.pulls.len());
        if let Some(pull) = self.pulls.get_mut(index) {
            // Another pane can have a visible link to a PR whose mention in
            // this session only appears in the daemon's saved history.
            if current && !pull.current {
                pull.current = true;
                session.clone_into(&mut pull.session);
            }
        } else {
            self.pulls.push(Pull {
                key,
                url: format!("prcockpit://pr/{o}/{r}/{n}"),
                session: session.to_owned(),
                current,
            });
        }
    }
    fn saved(&mut self, rows: &Value, focused: &str) {
        for row in live::rows(rows) {
            let Some((repo, number)) = live::s(&row["key"]).split_once('#') else {
                continue;
            };
            if number.bytes().all(|b| b.is_ascii_digit()) && repo.matches('/').count() == 1 {
                self.add(
                    &format!("pr://{repo}/{number}"),
                    live::s(&row["title"]),
                    row["agent"] == focused,
                );
            }
        }
    }
    fn finish(mut self) -> Vec<Pull> {
        self.pulls.sort_by_key(|p| !p.current);
        self.pulls
    }
}
impl Preview {
    pub(super) fn pr_links(&self, saved: &Value) -> Vec<Pull> {
        let focus = self.tabs[self.current].focus;
        let mut list = List::default();
        for (&id, pane) in std::iter::once((&focus, &self.panes[&focus]))
            .chain(self.panes.iter().filter(|(id, _)| **id != focus))
        {
            for block in &pane.blocks {
                if id != focus && block.is_tool() {
                    continue;
                }
                for url in block.pr_links() {
                    list.add(url, &pane.title, id == focus);
                }
            }
        }
        list.saved(saved, &self.panes[&focus].agent);
        list.finish()
    }
    pub fn refresh_prs(&mut self, cx: &mut Context<Self>) {
        let started = std::time::Instant::now();
        self.pr_refresh = Some(started);
        let keys = self
            .panes
            .iter()
            .flat_map(|(id, p)| {
                let focused = *id == self.tabs[self.current].focus;
                p.blocks.iter().filter(move |b| focused || !b.is_tool())
            })
            .flat_map(|b| b.pr_links())
            .filter_map(|url| {
                let (o, r, n, _) = parts(url)?;
                Some(format!("{o}/{r}#{n}"))
            })
            .chain(
                self.panel
                    .iter()
                    .flat_map(|m| &m.pulls)
                    .map(|p| p.key.clone()),
            )
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if keys.is_empty() {
            return;
        }
        let work = cx.background_executor().spawn(async move { load(keys) });
        cx.spawn(async move |view, cx| {
            let data = work.await;
            let _ = view.update(cx, |v, cx| {
                if v.pr_refresh == Some(started) && v.pr_states != data {
                    cx.set_global(States(data.clone()));
                    v.pr_states = data;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[::core::prelude::v1::test]
fn session_prs_prioritize_current_and_collapse_comment_links() {
    let mut list = List::default();
    list.add("https://github.com/org/app/pull/1#discussion", "Here", true);
    list.add("pr://org/app/2", "Other", false);
    list.add("pr://org/app/3", "Other", false);
    list.saved(
        &json!([
            {"key":"Org/App#1","agent":"other","title":"Other"},
            {"key":"org/app#3","agent":"current","title":"Here"},
            {"key":"org/app#4","agent":"closed","title":"Closed tab"},
            {"key":"org/app#0"}
        ]),
        "current",
    );
    let pulls = list.finish();
    assert_eq!(
        pulls.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(),
        ["org/app#1", "org/app#3", "org/app#2", "org/app#4"]
    );
    assert_eq!(pulls[0].url, "prcockpit://pr/org/app/1");
    assert_eq!(pulls[0].session, "Here");
    let current: Vec<_> = pulls
        .iter()
        .filter(|p| p.current)
        .map(|p| (p.key.as_str(), p.session.as_str()))
        .collect();
    assert_eq!(current, [("org/app#1", "Here"), ("org/app#3", "Here")]);
}

#[::core::prelude::v1::test]
fn only_intercept_github_pull_links_when_installed() {
    let github = "https://GitHub.com/Org/App/pull/42/files?x=1#discussion_r7";
    let native = "prcockpit://github.com/Org/App/pull/42/files?x=1#discussion_r7";
    assert_eq!(target(github, false), None);
    assert_eq!(target(github, true).as_deref(), Some(native));
    assert_eq!(target(native, false).as_deref(), Some(native));
    assert_eq!(
        target("pr://Org/App/42", false).as_deref(),
        Some("prcockpit://pr/Org/App/42")
    );
    for link in [
        "https://github.com/org/app/issues/1",
        "https://github.com.example/org/app/pull/1",
        "https://user@github.com/org/app/pull/1",
        "https://github.com/org/app/pull/1.patch",
        "https://github.com/org/app/pull/0",
    ] {
        assert_eq!(target(link, true), None, "{link}");
    }
}
