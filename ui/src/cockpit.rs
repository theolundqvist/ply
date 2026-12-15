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
pub fn badges(urls: &[String], cx: &App) -> Vec<AnyElement> {
    let mut keys = std::collections::BTreeSet::new();
    urls.iter()
        .filter_map(|url| {
            let (o, r, n, _) = parts(url)?;
            if !keys.insert((o, r, n)) {
                return None;
            }
            let key = format!("{o}/{r}#{n}");
            let record = cx.try_global::<States>().map(|s| &s.0[&key]);
            let status = record.and_then(|s| s["state"].as_str()).unwrap_or("PR");
            let text = match record.and_then(|s| s["ci"].as_str()) {
                Some(ci) => format!("{status} · {key} · {ci}"),
                None => format!("{status} · {key}"),
            };
            let url = url.clone();
            let ink = match status {
                "merged" => 0xc5a1ff,
                "open" => 0x87dca2,
                "closed" => 0xf69596,
                _ => CYAN,
            };
            Some(
                div()
                    .id(SharedString::from(key))
                    .text_size(unit(13.))
                    .line_height(unit(21.))
                    .text_color(rgb(ink))
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(text)
                    .into_any_element(),
            )
        })
        .collect()
}
impl Preview {
    pub fn pr_links(&self) -> BTreeMap<String, String> {
        let mut links = BTreeMap::new();
        for b in &self.panes[&self.tabs[self.current].focus].blocks {
            for url in b.pr_links() {
                if let Some((o, r, n, _)) = parts(url) {
                    links.insert(format!("{o}/{r}#{n}"), url.clone());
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
