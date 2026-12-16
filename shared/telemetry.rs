use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub(crate) fn init(
    component: &'static str,
    revision: Option<String>,
) -> Option<sentry::ClientInitGuard> {
    let raw = env::var("PLY_SENTRY_DSN").ok().or_else(|| {
        let root = PathBuf::from(env::var_os("HOME")?).join(".local/state/ply");
        fs::read_to_string(root.join("sentry-dsn")).ok()
    })?;
    let dsn = raw
        .trim()
        .parse()
        .map_err(|_| eprintln!("Invalid Ply Sentry DSN"))
        .ok()?;
    let mut options = options(component);
    options.dsn = Some(dsn);
    options.release = revision
        .map(|rev| format!("ply@{}", rev.trim()).into())
        .or_else(|| sentry::release_name!());
    Some(sentry::init(options))
}

pub(crate) fn options(component: &'static str) -> sentry::ClientOptions {
    let mut options = sentry::ClientOptions::new().before_send(move |mut event| {
        event.server_name = None;
        event.tags.insert("component".into(), component.into());
        for exception in &mut event.exception.values {
            exception.value = None;
            if let Some(trace) = &mut exception.stacktrace {
                for frame in &mut trace.frames {
                    frame.abs_path = None;
                    frame.package = None;
                    if let Some(name) = &mut frame.filename
                        && let Some((_, file)) = name.rsplit_once('/')
                    {
                        *name = file.to_owned();
                    }
                }
            }
        }
        Some(event)
    });
    if component == "desktop" {
        // Sample all launches, without enabling unrelated SDK transactions.
        options = options.traces_sampler(|ctx| {
            if ctx.operation() == "app.startup" {
                1.0
            } else {
                0.0
            }
        });
    }
    options.send_default_pii = false;
    options.attach_stacktrace = false;
    options
}

pub(crate) fn slow(name: &'static str, stats: Value) {
    sentry::capture_event(sentry::protocol::Event {
        level: sentry::Level::Warning,
        message: Some(name.to_owned()),
        extra: [("timing".to_owned(), stats)].into(),
        ..Default::default()
    });
}

pub(crate) struct Request {
    name: &'static str,
    start: Instant,
}
impl Request {
    pub(crate) fn start(q: &Value) -> Option<Self> {
        let name = match q["op"].as_str()? {
            "desktop" => "Slow desktop snapshot",
            "transcript" => "Slow transcript page",
            "analytics" => "Slow session analytics",
            "sessions" => "Slow session search",
            "workspace" => "Slow workspace sync",
            "import" if matches!(q["action"].as_str(), Some("spend" | "status")) => {
                "Slow import status"
            }
            "send" => "Slow message submission",
            "quota" => "Slow quota snapshot",
            _ => return None,
        };
        Some(Self {
            name,
            start: Instant::now(),
        })
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        if elapsed < Duration::from_millis(250) {
            return;
        }
        static LAST: LazyLock<Mutex<HashMap<&'static str, Instant>>> =
            LazyLock::new(Default::default);
        let mut last = LAST.lock().unwrap();
        if last
            .get(self.name)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return;
        }
        last.insert(self.name, Instant::now());
        drop(last);
        slow(self.name, json!({"elapsed_ms":elapsed.as_millis()}));
    }
}
