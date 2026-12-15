use super::*;
use attachments::Attachment;
use serde::{Deserialize, Serialize};
use std::{fs, io, ops::Range};

pub const LOAD: usize = usize::MAX - 4;
pub const SAVE: usize = usize::MAX - 5;
#[cfg(target_os = "macos")]
fn installed_app() -> io::Result<std::path::PathBuf> {
    Ok(std::path::PathBuf::from(
        std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?,
    )
    .join("Applications/Plywake.app"))
}

fn installed_exe() -> io::Result<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    return Ok(installed_app()?.join("Contents/MacOS/Plywake"));
    #[cfg(not(target_os = "macos"))]
    {
        // After an atomic install Linux appends " (deleted)" to the running executable path.
        static PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        if let Some(path) = PATH.get() {
            return Ok(path.clone());
        }
        let path = std::env::current_exe()?;
        Ok(PATH.get_or_init(|| path).clone())
    }
}

pub fn installed_revision() -> Option<String> {
    let exe = installed_exe().ok()?;
    fs::read_to_string(exe.parent()?.parent()?.join("Resources/revision")).ok()
}

fn relaunch(cx: &mut App) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let app = installed_app()?;
        fs::metadata(app.join("Contents/MacOS/Plywake"))?;
        cx.set_restart_path(app);
        cx.set_restart_arguments(vec!["--relaunch".into()]);
        cx.restart();
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::process::Command::new(installed_exe()?)
            .arg("--relaunch")
            .spawn()?;
        cx.quit();
    }
    Ok(())
}

fn relaunching() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--relaunch")
}

pub fn instance() -> io::Result<Option<fs::File>> {
    let path = Preferences::path().with_file_name("instance.lock");
    fs::create_dir_all(path.parent().unwrap())?;
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    if !cfg!(target_os = "macos") && relaunching() {
        file.lock()?;
        return Ok(Some(file));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

#[derive(Default)]
pub struct Sync {
    pub loaded: bool,
    saving: bool,
    quitting: bool,
    restarting: bool,
    last: String,
    cached: std::collections::BTreeSet<String>,
}
#[derive(Serialize, Deserialize)]
struct Workspace {
    tabs: Vec<(String, Layout, usize, bool)>,
    current: usize,
    panes: BTreeMap<usize, View>,
}
#[derive(Serialize, Deserialize)]
struct View {
    agent: String,
    model: String,
    effort: String,
    cwd: String,
    job: Option<String>,
    #[serde(default)]
    owned: bool,
    draft: String,
    selection: (Range<usize>, bool),
    files: Vec<(String, Range<usize>, String)>,
    offset: Option<f32>,
    anchor: Option<history::Anchor>,
    expanded: std::collections::BTreeSet<i64>,
    page: Option<i64>,
}
pub struct Closed {
    tab: Tab,
    index: usize,
    pane: View,
}
impl View {
    fn capture(p: &Pane, cwd: &str, cx: &App) -> Self {
        let input = p.input.read(cx);
        Self {
            agent: p.agent.clone(),
            model: p.model.clone(),
            effort: p.effort.clone(),
            cwd: cwd.to_owned(),
            job: p.term.as_ref().map(|t| t.job.clone()),
            owned: p.term.as_ref().is_some_and(|t| t.owned),
            draft: input.value().into(),
            selection: input.selection(),
            files: input
                .files
                .iter()
                .map(|a| (a.token.clone(), a.span.clone(), a.name.clone()))
                .collect(),
            offset: p.restore_offset.or_else(|| {
                (!p.at_bottom() && p.smooth.is_none()).then(|| p.scroll.offset().y.into())
            }),
            anchor: p.history.restore.or_else(|| {
                (!p.at_bottom() && p.smooth.is_none())
                    .then(|| p.anchor())
                    .flatten()
            }),
            expanded: p.expanded.clone(),
            page: p.page,
        }
    }
    fn open(self, pref: &Preferences, cx: &mut App) -> io::Result<Pane> {
        let mut p = Pane::new(pref, cx);
        p.agent = self.agent;
        p.model = self.model;
        p.effort = self.effort;
        p.restore_offset = self.offset;
        p.history.restore = self.anchor;
        p.following = self.offset.is_none() && self.anchor.is_none();
        p.expanded = self.expanded;
        p.page = self.page;
        if let Some(job) = self.job {
            let mut term = terminal::Terminal::new(Some(job));
            term.owned = self.owned;
            p.term = Some(term);
            p.title = "Terminal".into();
        }
        let (selection, reversed) = self.selection;
        if self.draft.get(selection.clone()).is_none() {
            return Err(io::Error::other("Invalid draft selection"));
        }
        let files = self
            .files
            .into_iter()
            .enumerate()
            .map(|(i, (key, span, name))| {
                let file = Attachment::recover(key, span, name)?;
                let tag = self
                    .draft
                    .get(file.span.clone())
                    .ok_or_else(|| io::Error::other("Invalid attachment range"))?;
                if tag != file.marker(i) && tag != format!("[{}]", file.name) {
                    return Err(io::Error::other("Invalid file tag"));
                }
                Ok(file)
            })
            .collect::<io::Result<_>>()?;
        p.input.update(cx, |field, cx| {
            field.restore(self.draft, selection, reversed, files, cx)
        });
        Ok(p)
    }
}
// A server snapshot can supply an agent's directory after it has already opened.
// Keep the focused group in place and preserve each group's original split layout.
pub(super) fn separate_projects(tabs: &mut Vec<Tab>, directories: &BTreeMap<usize, &str>) {
    let mut ids = Vec::new();
    let mut extra = Vec::new();
    for tab in tabs.iter_mut() {
        ids.clear();
        tab.tree.order(&mut ids);
        let dir =
            |id: &usize| std::path::Path::new(directories.get(id).copied().unwrap_or(&tab.cwd));
        let current = dir(&tab.focus);
        if ids.iter().any(|id| dir(id) != current) {
            let mut other = BTreeMap::new();
            for &id in &ids {
                if dir(&id) != current {
                    other.entry(dir(&id)).or_insert(id);
                }
            }
            for (path, focus) in other {
                let mut split = tab.clone();
                split.focus = focus;
                split.zoom = false;
                split.cwd = path.to_string_lossy().into_owned();
                for &id in &ids {
                    if dir(&id) != path {
                        split.tree.close(id);
                    }
                }
                extra.push(split);
            }
            for &id in &ids {
                if dir(&id) != current {
                    tab.tree.close(id);
                }
            }
            tab.zoom &= matches!(tab.tree, Layout::Split { .. });
        }
        if let Some(&path) = directories.get(&tab.focus)
            && tab.cwd != path
        {
            tab.cwd = path.into();
        }
    }
    tabs.extend(extra);
}

impl Preview {
    pub fn close_pane(&mut self, id: usize, detach: bool, cx: &mut Context<Self>) {
        let p = self.panes.get_mut(&id).unwrap();
        if let Some(t) = &mut p.term {
            if detach && !t.job.is_empty() && !t.closing {
                t.owned = false;
            }
            if t.owned && t.active() {
                if !t.closing
                    && !t.job.is_empty()
                    && self
                        .tx
                        .send((id, json!({"op":"job","args":["stop",t.job]})))
                        .is_err()
                {
                    self.error = Some("Unable to stop terminal".into());
                    return;
                }
                t.closing = true;
                return;
            }
        }
        let mut ids = vec![];
        let index = self
            .tabs
            .iter()
            .position(|tab| {
                ids.clear();
                tab.tree.order(&mut ids);
                ids.contains(&id)
            })
            .unwrap();
        let tab = &self.tabs[index];
        if ids.len() == 1 && self.tabs.len() == 1 && p.term.is_none() {
            return;
        }
        if p.pending.is_some() || p.term.as_ref().is_some_and(|t| t.job.is_empty()) {
            self.error = Some("Waiting for server receipt".into());
            return;
        }
        for f in &p.input.read(cx).files {
            if let Err(e) = f.persist() {
                self.error = Some(e.to_string().into());
                return;
            }
        }
        if p.term.as_ref().is_none_or(|t| t.active()) {
            self.closed.push(Closed {
                tab: tab.clone(),
                index,
                pane: View::capture(p, &tab.cwd, cx),
            });
        }
        self.panes.remove(&id);
        if ids.len() == 1 && self.tabs.len() == 1 {
            let next = self.new_pane(cx);
            self.tabs[0] = Tab::new("New tab", next, self.tabs[0].cwd.clone());
        } else {
            self.remove_from_tab(index, id, &ids);
            if ids.len() == 1 {
                self.select(
                    (self.current - usize::from(index < self.current)).min(self.tabs.len() - 1),
                );
            }
        }
    }

    pub(super) fn remove_from_tab(&mut self, index: usize, id: usize, ids: &[usize]) {
        if ids.len() == 1 {
            self.tabs.remove(index);
        } else {
            let t = &mut self.tabs[index];
            let pos = ids.iter().position(|&i| i == id).unwrap();
            t.tree.close(id);
            if t.focus == id {
                t.focus = ids[if pos == 0 { 1 } else { pos - 1 }];
                t.zoom = false;
            }
        }
    }
    pub fn undo_close(&mut self, cx: &mut Context<Self>) {
        let Some(Closed { tab, index, pane }) = self.closed.pop() else {
            return;
        };
        let id = tab.focus;
        if let Some((&other, _)) = self.panes.iter().find(|(_, p)| {
            (!pane.agent.is_empty() && p.agent == pane.agent)
                || p.term
                    .as_ref()
                    .is_some_and(|t| Some(&t.job) == pane.job.as_ref())
        }) {
            self.focus_existing(other);
            return;
        }
        let p = match pane.open(&self.settings, cx) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e.to_string().into());
                return;
            }
        };
        self.panes.insert(id, p);
        let mut remaining = tab.tree.clone();
        if !remaining.close(id) {
            let i = index.min(self.tabs.len());
            self.tabs.insert(i, tab);
            self.select(i);
        } else if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.tree == remaining && t.directory() == tab.directory())
        {
            self.tabs[i].tree = tab.tree;
            self.tabs[i].zoom = tab.zoom;
            self.tabs[i].focus = id;
            self.select(i);
        } else if self.tabs[self.current].directory() != tab.directory() {
            let i = index.min(self.tabs.len());
            self.tabs.insert(
                i,
                Tab {
                    tree: Layout::Pane(id),
                    zoom: false,
                    ..tab
                },
            );
            self.select(i);
        } else {
            let t = &mut self.tabs[self.current];
            t.tree.split(t.focus, id, true);
            t.focus = id;
            t.zoom = false;
        }
        self.poll();
    }
    fn restore(&mut self, state: &str, cx: &mut App) -> io::Result<()> {
        let snap: Workspace = serde_json::from_str(state)?;
        let mut tabs = Vec::new();
        let mut ordered = Vec::new();
        for (title, tree, focus, zoom) in snap.tabs {
            let start = ordered.len();
            tree.order(&mut ordered);
            if !ordered[start..].contains(&focus) {
                return Err(io::Error::other("Invalid tab focus"));
            }
            tabs.push(Tab {
                cwd: snap
                    .panes
                    .get(&focus)
                    .ok_or_else(|| io::Error::other("Missing focused pane"))?
                    .cwd
                    .clone(),
                title: title.into(),
                tree,
                focus,
                zoom,
            });
        }
        ordered.sort_unstable();
        if snap.current >= tabs.len()
            || ordered.iter().copied().ne(snap.panes.keys().copied())
            || ordered.last().is_some_and(|&n| n >= SAVE - 1)
        {
            return Err(io::Error::other("Invalid workspace layout"));
        }
        // Older desktops allowed multiple working directories in one tab.
        let directories = snap
            .panes
            .iter()
            .map(|(&id, view)| (id, view.cwd.as_str()))
            .collect();
        separate_projects(&mut tabs, &directories);
        let mut panes = BTreeMap::new();
        for (id, view) in snap.panes {
            panes.insert(id, view.open(&self.settings, cx)?);
        }
        self.next = ordered.last().unwrap() + 1;
        let mut current = snap.current;
        let draft = &self.panes[&self.tabs[self.current].focus].input;
        if !draft.read(cx).value().is_empty() {
            let focused = panes.get_mut(&tabs[current].focus).unwrap();
            if focused.term.is_none() && focused.input.read(cx).value().is_empty() {
                focused.input = draft.clone();
            } else {
                let mut pane = Pane::new(&self.settings, cx);
                pane.input = draft.clone();
                panes.insert(self.next, pane);
                current = tabs.len();
                tabs.push(Tab::new(
                    "Draft",
                    self.next,
                    self.tabs[self.current].cwd.clone(),
                ));
                self.next += 1;
            }
        }
        self.panes = panes;
        self.tabs = tabs;
        self.select(current);
        self.initial = false;
        self.refocus_needed = true;
        Ok(())
    }
    pub fn save_workspace(&mut self, cx: &mut Context<Self>) {
        if !self.workspace.loaded
            || self.workspace.saving
            || !self.online
            || self.initial
            || self.drag.is_some()
        {
            return;
        }
        if self.panes.values().any(|p| {
            p.pending.is_some()
                || p.term
                    .as_ref()
                    .is_some_and(|t| t.job.is_empty() || t.closing)
        }) {
            return;
        }
        // Keep the wire format readable by older desktops.
        let mut panes = BTreeMap::new();
        let mut ids = Vec::new();
        for tab in &self.tabs {
            ids.clear();
            tab.tree.order(&mut ids);
            for &id in &ids {
                panes.insert(id, View::capture(&self.panes[&id], &tab.cwd, cx));
            }
        }
        let state = serde_json::to_string(&Workspace {
            tabs: self
                .tabs
                .iter()
                .map(|t| (t.title.to_string(), t.tree.clone(), t.focus, t.zoom))
                .collect(),
            current: self.current,
            panes,
        })
        .unwrap();
        if state == self.workspace.last {
            self.acknowledge_moves();
            if std::mem::take(&mut self.workspace.quitting) {
                if !std::mem::take(&mut self.workspace.restarting) {
                    cx.quit();
                } else if let Err(err) = relaunch(cx) {
                    self.error = Some(format!("Restart failed: {err}").into());
                    cx.notify();
                }
            }
            return;
        }
        self.workspace.saving = true;
        let files = self
            .panes
            .values()
            .flat_map(|p| p.input.read(cx).files.iter())
            .filter(|a| !self.workspace.cached.contains(&a.token))
            .cloned()
            .collect::<Vec<_>>();
        self.workspace
            .cached
            .extend(files.iter().map(|f| f.token.clone()));
        let tx = self.tx.clone();
        self.workspace.last = state.clone();
        cx.background_executor()
            .spawn(async move {
                let q = match files.iter().try_for_each(Attachment::persist) {
                    Ok(()) => json!({"op":"workspace","state":state}),
                    Err(e) => json!({"error":e.to_string()}),
                };
                let _ = tx.send((SAVE, q));
            })
            .detach();
    }
    pub fn workspace_reply(&mut self, id: usize, reply: Value, cx: &mut Context<Self>) {
        if id == SAVE {
            self.workspace.saving = false;
        }
        if let Some(error) = reply["error"].as_str() {
            self.error = Some(error.to_owned().into());
            self.workspace.last.clear();
            self.workspace.cached.clear();
            self.workspace.quitting = false;
            self.workspace.restarting = false;
            return;
        }
        if id == LOAD {
            if (self.settings.reopen || relaunching())
                && let Some(s) = reply["ok"].as_str()
            {
                if let Err(e) = self.restore(s, cx) {
                    self.error = Some(format!("Restore failed: {e}").into());
                    return;
                }
                self.workspace.last = s.into();
            }
            self.workspace.loaded = true;
            self.error = None;
            if self.settings.reopen {
                let keep = self
                    .panes
                    .values()
                    .flat_map(|p| p.input.read(cx).files.iter().map(|a| a.token.clone()))
                    .collect::<std::collections::BTreeSet<_>>();
                self.workspace.cached = keep
                    .into_iter()
                    .filter(|id| {
                        let local = Attachment::cache_dir().join(id);
                        local.is_file() || local.with_extension("path").is_file()
                    })
                    .collect();
                if let Ok(files) = fs::read_dir(Attachment::cache_dir()) {
                    for f in files.flatten() {
                        let path = f.path();
                        if let Some(id) = path.file_stem().and_then(|n| n.to_str())
                            && id.len() == 32
                            && id.bytes().all(|b| b.is_ascii_hexdigit())
                            && !self.workspace.cached.contains(id)
                        {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
            }
            self.poll();
        } else if self.workspace.quitting {
            self.save_workspace(cx);
        }
    }
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if !self.workspace.loaded || !self.online || self.initial {
            cx.quit();
            return;
        }
        self.apply_name(cx);
        self.workspace.quitting = true;
        self.save_workspace(cx);
    }
    pub fn track_quit(w: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            view.update(cx, |v, cx| {
                v.quit(cx);
                false
            })
            .unwrap_or(true)
        });
    }
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if !self.workspace.loaded || self.initial || !self.online {
            self.error = Some("Reconnect to save your workspace before restarting".into());
            return;
        }
        self.workspace.restarting = true;
        self.quit(cx);
    }

    pub fn watch_updates(cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(60))
                    .await;
                let installed = cx
                    .background_executor()
                    .spawn(async { installed_revision() })
                    .await;
                if view
                    .update(cx, |v, cx| {
                        let available = installed.is_some() && installed != v.running_revision;
                        if v.update_available != available {
                            v.update_available = available;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn check_updates(&mut self, cx: &mut Context<Self>) {
        const CHECK: &str = "Checking for updates…";
        if self.update_available {
            self.restart(cx);
            return;
        }
        if self.update_status.as_deref() == Some(CHECK) {
            return;
        }
        self.update_status = Some(CHECK.into());
        let running = self.running_revision.clone();
        let work = cx.background_executor().spawn(async move {
            let script = Preferences::path().with_file_name("update-mac.sh");
            let log = std::env::var_os("HOME").and_then(|h| {
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(std::path::PathBuf::from(h).join("Library/Logs/Plywake-update.log"))
                    .ok()
            });
            let mut cmd = std::process::Command::new(script);
            if let Some(file) = log {
                cmd.stderr(file);
            }
            Some(match cmd.output() {
                Ok(out) if out.status.success() => {
                    if installed_revision() != running
                        || String::from_utf8_lossy(&out.stdout).contains("Installed ")
                    {
                        return None;
                    } else {
                        "Plywake is up to date"
                    }
                }
                _ => "Update failed · check Plywake-update.log",
            })
        });
        cx.spawn(async move |view, cx| {
            let Some(result) = work.await else {
                let _ = view.update(cx, |v, cx| {
                    v.update_status = None;
                    v.update_available = true;
                    v.restart(cx);
                    cx.notify();
                });
                return;
            };
            let _ = view.update(cx, |v, cx| {
                v.update_status = Some(result.into());
                cx.notify();
            });
            cx.background_executor()
                .timer(std::time::Duration::from_secs(8))
                .await;
            let _ = view.update(cx, |v, cx| {
                if v.update_status.as_deref() == Some(result) {
                    v.update_status = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, Layout, Tab, separate_projects};

    #[test]
    fn mixed_workspace_keeps_focus_and_groups_each_directory_once() {
        let mut tab = Tab::new("Review", 3, "/code/scape".into());
        tab.tree = Layout::grid(&[1, 2, 3, 4], 2);
        tab.zoom = true;
        let mut tabs = vec![tab, Tab::new("Other", 5, "/code/other".into())];
        let dirs = BTreeMap::from([
            (1, "/code/plywake"),
            (2, "/code/scape"),
            (3, "/code/scape/"),
            (4, "/code/plywake"),
        ]);
        separate_projects(&mut tabs, &dirs);
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].focus, 3);
        assert!(tabs[0].zoom);
        assert_eq!(tabs[1].focus, 5);
        assert_eq!(tabs[2].cwd, "/code/plywake");
        assert!(!tabs[2].zoom);
        let mut ids = Vec::new();
        for tab in &tabs {
            tab.tree.order(&mut ids);
        }
        assert_eq!(ids, [2, 3, 5, 1, 4]);
        let before = tabs.clone();
        separate_projects(&mut tabs, &dirs);
        assert!(tabs == before);
    }

    #[test]
    fn late_session_directory_does_not_redirect_sibling_drafts() {
        let mut tab = Tab::new("New session", 0, "/code/scape".into());
        assert!(tab.accepts_session(Some("/code/plywake")));
        tab.tree.split(0, 1, true);
        assert!(!tab.accepts_session(None));
        assert!(!tab.accepts_session(Some("/code/plywake")));
        assert!(tab.accepts_session(Some("/code/scape/")));
        let mut tabs = vec![tab];
        separate_projects(&mut tabs, &BTreeMap::from([(0, "/code/plywake")]));
        assert_eq!(tabs[0].cwd, "/code/plywake");
        assert_eq!(tabs[1].cwd, "/code/scape");
        assert_eq!(tabs[1].focus, 1);
    }
}
