use super::*;
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
fn parts(url: &str) -> Option<(&str, &str, &str, &str)> {
    let native = url
        .strip_prefix("prcockpit://pr/")
        .or_else(|| url.strip_prefix("pr://"));
    let path = native
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("prcockpit://github.com/"))
        .or_else(|| url.strip_prefix("http://github.com/"))?;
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
pub fn normalize(url: &str) -> Option<String> {
    let (o, r, n, tail) = parts(url)?;
    // Cockpit parses GitHub subpages and fragments only on its GitHub URL route.
    if !tail.is_empty() && !tail.starts_with("?comment=") {
        return Some(format!("prcockpit://github.com/{o}/{r}/pull/{n}{tail}"));
    }
    Some(format!("prcockpit://pr/{o}/{r}/{n}{tail}"))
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
impl Preview {
    pub fn pr_links(&self) -> BTreeMap<String, String> {
        let mut links = BTreeMap::new();
        for b in &self.panes[&self.tabs[self.current].focus].blocks {
            for url in b.pr_links() {
                if let Some((o, r, n, _)) = parts(url) {
                    links
                        .entry(format!("{o}/{r}#{n}"))
                        .or_insert_with(|| format!("prcockpit://pr/{o}/{r}/{n}"));
                }
            }
        }
        links
    }
    pub fn refresh_prs(&mut self, cx: &mut Context<Self>) {
        self.pr_refresh = Some(std::time::Instant::now());
        let keys = self
            .panes
            .values()
            .flat_map(|p| &p.blocks)
            .filter(|b| !b.is_tool())
            .flat_map(|b| b.pr_links())
            .filter_map(|url| {
                let (o, r, n, _) = parts(url)?;
                Some(format!("{o}/{r}#{n}"))
            })
            .chain(self.pr_links().into_keys())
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
                if v.pr_states != data {
                    cx.set_global(States(data.clone()));
                    v.pr_states = data;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
