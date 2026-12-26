use super::*;
use crate::target::Target;
use attachments::Attachment;
use serde::{Deserialize, Serialize};
use std::{fs, io, ops::Range, time::Instant};

pub const AGENTS: usize = usize::MAX - 14;
pub const LOAD: usize = usize::MAX - 4;
pub const SAVE: usize = usize::MAX - 5;

#[cfg(target_os = "macos")]
fn installed_app() -> io::Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?;
    Ok(std::path::PathBuf::from(home).join("Applications/Ply.app"))
}

fn installed_exe() -> io::Result<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    return Ok(installed_app()?.join("Contents/MacOS/Ply"));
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

#[cfg(target_os = "macos")]
fn managed_install() -> bool {
    std::env::current_exe().is_ok_and(|exe| installed_exe().is_ok_and(|p| p == exe))
}

#[cfg(target_os = "macos")]
fn refresh_updater() -> io::Result<()> {
    let status = std::process::Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("../../deploy/refresh-mac-updater.sh"),
            "refresh-mac-updater",
            include_str!("../../deploy/update-mac.sh"),
        ])
        .status()?;
    if !status.success() {
        return Err(io::Error::other("Could not upgrade the Mac updater"));
    }
    Ok(())
}

fn run_updater() -> io::Result<std::process::Output> {
    let mut cmd = std::process::Command::new(target::support().join("update-mac.sh"));
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(log) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::path::PathBuf::from(home).join("Library/Logs/Ply-update.log"))
    {
        cmd.stderr(log);
    }
    cmd.output()
}

// A legacy icon updater could install today's picker without the bundled CLI.
// A picker click may repair a managed install, not run a custom update script.
#[cfg(target_os = "macos")]
pub(super) fn repair_local() -> io::Result<()> {
    if !managed_install() {
        return Err(io::Error::other(
            "The bundled CLI is missing from this copy of Ply",
        ));
    }
    refresh_updater()?;
    let path = target::support().join("update-mac.sh");
    if path.is_symlink()
        || !fs::read(path).is_ok_and(|s| s == include_bytes!("../../deploy/update-mac.sh"))
    {
        return Err(io::Error::other(
            "The bundled CLI is missing · the Mac updater is not the managed version",
        ));
    }
    if !run_updater()?.status.success() {
        return Err(io::Error::other(
            "Local build failed · see ~/Library/Logs/Ply-update.log",
        ));
    }
    Ok(())
}

fn relaunch(cx: &mut App) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let app = installed_app()?;
        fs::metadata(installed_exe()?)?;
        cx.set_restart_path(app);
        cx.set_restart_arguments(vec!["--relaunch".into()]);
        remote::keep_transport();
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
    lock(Target::Cloud)
}

pub(super) fn lock(target: Target) -> io::Result<Option<fs::File>> {
    let path = target.path().with_file_name("instance.lock");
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
    pub(super) new_chat: bool,
    pub agents: Option<Vec<String>>,
    pub placement: i64,
    pub reads: indicator::Reads,
    saving: bool,
    pub(super) quitting: bool,
    last: String,
    cached: std::collections::BTreeSet<String>,
}
#[derive(Serialize, Deserialize)]
struct Workspace {
    // Mirror daemon preferences for iOS. Never restore this potentially stale
    // copy over the preferences loaded before the workspace.
    #[serde(skip_deserializing)]
    projects: BTreeMap<std::path::PathBuf, palette::projects::Project>,
    #[serde(default)]
    placement: i64,
    #[serde(default)]
    reads: indicator::Reads,
    tabs: Vec<(String, Layout, usize, bool)>,
    current: usize,
    panes: BTreeMap<usize, View>,
}
impl Workspace {
    fn unsaved(&self, last: Option<&str>) -> bool {
        match last {
            Some(saved) => serde_json::to_string(self).unwrap() != saved,
            // An unused, disconnected host shouldn't block the other host.
            // Even before restoration, however, its composer accepts drafts.
            None => self
                .panes
                .values()
                .any(|p| !p.draft.is_empty() || !p.files.is_empty()),
        }
    }
}
#[derive(Serialize, Deserialize)]
struct View {
    agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    import_source: Option<String>,
    #[serde(deserialize_with = "commands::read_model")]
    model: String,
    effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title_pane: Option<usize>,
    // Desktop defaults only. The session itself has its own cwd on the host.
    cwd: String,
    #[serde(default)]
    project: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pane_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cleared: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dashboard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instructions: Option<instructions::Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // Decode separately: a bad or newer extension must not break the workspace.
    plugin: Option<Box<serde_json::value::RawValue>>,
    job: Option<String>,
    #[serde(default)]
    owned: bool,
    draft: String,
    selection: (Range<usize>, bool),
    files: Vec<(String, Range<usize>, String)>,
    offset: Option<f32>,
    anchor: Option<history::Anchor>,
    expanded: std::collections::BTreeSet<i64>,
    #[serde(default)]
    collapsed_activity: Option<activity::Collapsed>,
    page: Option<i64>,
}
pub struct Closed {
    mobile_token: Option<String>,
    placeholder: Option<usize>,
    tab: Tab,
    index: usize,
    pane: View,
}
impl View {
    fn capture(p: &Pane, tab: &Tab, cx: &App) -> Self {
        let input = p.input.read(cx);
        let (mut draft, mut files) = (input.value().into(), input.files.clone());
        let mut selection = input.selection();
        if !p.outbox.is_empty() {
            // Until the server accepts a message, only the saved draft survives a crash.
            (draft, files) = attachments::join(p.outbox.unsent().chain([(draft, files)]));
            selection = (draft.len()..draft.len(), false);
        }
        Self {
            agent: p.agent.clone(),
            import_source: p.import_source.clone(),
            model: p.model.clone(),
            effort: p.effort.clone(),
            title_pane: tab.title_pane.filter(|&id| tab.tree.contains(id)),
            cwd: tab.cwd.clone(),
            project: tab.project,
            pane_cwd: p.agent_cwd.clone(),
            cleared: p.cleared.clone().filter(|_| p.agent.is_empty()),
            file: p.file_path().map(str::to_owned),
            instructions: p.instructions().map(|e| e.target.clone()),
            dashboard: p.dashboard_path().map(str::to_owned),
            plugin: p.view.as_ref().and_then(views::View::saved),
            job: p.term.as_ref().map(|t| t.job.clone()),
            owned: p.term.as_ref().is_some_and(|t| t.owned),
            draft,
            selection,
            files: files
                .into_iter()
                .map(|a| (a.token, a.span, a.name))
                .collect(),
            offset: p.restore_offset.or_else(|| {
                (!p.at_bottom() && p.smooth.is_none())
                    .then(|| p.scroll.scroll_px_offset_for_scrollbar().y.into())
            }),
            anchor: p.history.restore.or_else(|| {
                (!p.at_bottom() && p.smooth.is_none())
                    .then(|| p.anchor())
                    .flatten()
            }),
            expanded: p.expanded.clone(),
            collapsed_activity: Some(p.collapsed_activity),
            page: p.page,
        }
    }
    fn open(self, target: Target, pref: &Preferences, cx: &mut App) -> io::Result<Pane> {
        let mut p = Pane::new(target, pref, cx);
        p.agent = self.agent;
        p.import_source = self.import_source;
        if p.import_source.is_some() {
            p.title = "Import".into();
        }
        p.agent_cwd = self.pane_cwd;
        p.cleared = self.cleared;
        p.model = self.model;
        p.effort = self.effort;
        p.restore_offset = self.offset;
        p.history.restore = self.anchor;
        p.following = self.offset.is_none() && self.anchor.is_none();
        p.expanded = self.expanded;
        p.collapsed_activity = self.collapsed_activity.unwrap_or(pref.collapsed_activity);
        p.page = self.page;
        if let Some(path) = self.dashboard {
            p.open_view(views::View::Dashboard(dashboard::Dashboard::new(path)));
        } else if let Some(path) = self.file {
            p.open_view(views::View::file(path));
        } else if let Some(target) = self.instructions {
            p.open_view(target.open());
        } else if let Some(job) = self.job {
            let mut term = terminal::Terminal::new(Some(job));
            term.owned = self.owned;
            p.term = Some(term);
            p.title = "Terminal".into();
        } else if p.agent.is_empty()
            && self.draft.is_empty()
            && let Some(raw) = self.plugin
        {
            p.open_view(views::View::from_saved(raw));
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
                let file = Attachment::recover(target, key, span, name)?;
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
impl Preview {
    pub fn close_pane(&mut self, id: usize, detach: bool, cx: &mut Context<Self>) {
        self.close(id, detach, false, cx)
    }
    pub fn clear_session(&mut self, id: usize, cx: &mut Context<Self>) {
        self.close(id, false, true, cx)
    }
    fn close(&mut self, id: usize, detach: bool, replace: bool, cx: &mut Context<Self>) {
        if self.defer_instruction_close(id, cx) {
            return;
        }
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
        if !replace && ids.len() == 1 && self.tabs.len() == 1 && p.is_chat() && p.agent.is_empty() {
            return;
        }
        if p.pending() || p.term.as_ref().is_some_and(|t| t.job.is_empty()) {
            self.error = Some("Waiting for server receipt".into());
            return;
        }
        for f in &p.input.read(cx).files {
            if let Err(e) = f.persist(self.target) {
                self.error = Some(e.to_string().into());
                return;
            }
        }
        if p.import_source.is_none() && p.term.as_ref().is_none_or(|t| t.active()) {
            self.closed.push(Closed {
                mobile_token: None,
                placeholder: (replace || ids.len() == 1 && self.tabs.len() == 1)
                    .then_some(self.next),
                tab: Tab {
                    focus: id,
                    ..tab.clone()
                },
                index,
                pane: View::capture(p, tab, cx),
            });
        }
        let previous = self.panes.remove(&id).unwrap();
        self.sync_agents();
        if replace {
            let next = self.new_pane(cx);
            let fresh = self.panes.get_mut(&next).unwrap();
            fresh.agent_cwd = previous.agent_cwd;
            fresh.model = previous.model;
            fresh.effort = previous.effort;
            let tab = &mut self.tabs[index];
            tab.tree.swap(id, next);
            tab.focus = next;
            if ids.len() == 1 && tab.title_pane == Some(id) {
                tab.title_pane = Some(next);
                tab.title = "New tab".into();
            }
            self.refocus_needed = true;
        } else if ids.len() == 1 && self.tabs.len() == 1 {
            let next = self.new_pane(cx);
            self.tabs[0] = self.tabs[0].sibling("New tab", next);
        } else {
            self.remove_from_tab(index, id, &ids);
            if ids.len() == 1 {
                let mut next =
                    (self.current - usize::from(index < self.current)).min(self.tabs.len() - 1);
                if index == self.current && self.filter.is_some() {
                    let visible = self.visible_tabs();
                    if let Some(&i) = visible.iter().find(|&&i| i >= index).or(visible.last()) {
                        next = i;
                    }
                }
                self.select(next);
            }
        }
    }

    pub(super) fn remove_from_tab(&mut self, index: usize, id: usize, ids: &[usize]) {
        remove_from_tab(&mut self.tabs, index, id, ids);
    }
    // A phone undo must not pop a newer close from another window or device.
    pub(super) fn mobile_close(
        &mut self,
        agent: &str,
        token: &str,
        undo: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if undo {
            let index = self
                .closed
                .iter()
                .rposition(|c| c.mobile_token.as_deref() == Some(token) && c.pane.agent == agent)
                .ok_or("This close is no longer available to undo")?;
            let closed = self.closed.remove(index);
            self.closed.push(closed);
            self.undo_close(cx);
            if !self.panes.values().any(|p| p.agent == agent) {
                return Err("Could not reopen the session");
            }
        } else {
            let id = self
                .panes
                .iter()
                .find_map(|(&id, p)| {
                    (p.is_chat() && p.agent == agent && p.import_source.is_none()).then_some(id)
                })
                .ok_or("Session has no open chat pane")?;
            let before = self.closed.len();
            self.close_pane(id, false, cx);
            if self.closed.len() == before {
                return Err("Desktop could not close this session; check for pending changes");
            }
            self.closed[before].mobile_token = Some(token.to_owned());
        }
        Ok(())
    }
    pub fn undo_close(&mut self, cx: &mut Context<Self>) {
        let Some(Closed {
            tab,
            index,
            pane,
            placeholder,
            ..
        }) = self.closed.pop()
        else {
            return;
        };
        let id = tab.focus;
        if let Some((&other, _)) = self.panes.iter().find(|(_, p)| {
            (!pane.agent.is_empty() && p.agent == pane.agent)
                || p.dashboard_path()
                    .is_some_and(|path| Some(path) == pane.dashboard.as_deref())
                || p.term
                    .as_ref()
                    .is_some_and(|t| Some(&t.job) == pane.job.as_ref())
        }) {
            self.focus_existing(other);
            return;
        }
        let p = match pane.open(self.target, &self.settings, cx) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e.to_string().into());
                return;
            }
        };
        self.panes.insert(id, p);
        let mut remaining = tab.tree.clone();
        if let Some(blank) = placeholder
            && let Some(i) = self.tabs.iter().position(|t| t.tree.contains(blank))
            && self.panes[&blank].blank(cx)
        {
            self.panes.remove(&blank);
            self.tabs[i].tree.swap(blank, id);
            self.tabs[i].focus = id;
            if self.tabs[i].tree == Layout::Pane(id) {
                self.tabs[i].title = tab.title;
                self.tabs[i].title_pane = tab.title_pane;
            }
            self.select(i);
        } else if !remaining.close(id) {
            let i = index.min(self.tabs.len());
            self.tabs.insert(i, tab);
            self.select(i);
        } else if let Some(i) = self.tabs.iter().position(|t| t.tree == remaining) {
            self.tabs[i].tree = tab.tree;
            self.tabs[i].zoom = tab.zoom;
            self.tabs[i].focus = id;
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
            let view = snap
                .panes
                .get(&focus)
                .ok_or_else(|| io::Error::other("Missing focused pane"))?;
            tabs.push(Tab {
                cwd: view.cwd.clone(),
                project: view.project
                    && self
                        .settings
                        .projects
                        .contains_key(std::path::Path::new(&view.cwd)),
                title: title.into(),
                title_pane: view.title_pane.filter(|&id| tree.contains(id)),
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
        let mut panes = BTreeMap::new();
        for (id, view) in snap.panes {
            panes.insert(id, view.open(self.target, &self.settings, cx)?);
        }
        self.next = ordered.last().unwrap() + 1;
        let mut current = snap.current;
        let draft = &self.panes[&self.tabs[self.current].focus].input;
        if !draft.read(cx).value().is_empty() {
            let focused = panes.get_mut(&tabs[current].focus).unwrap();
            if focused.is_chat() && focused.input.read(cx).value().is_empty() {
                focused.input = draft.clone();
            } else {
                let mut pane = Pane::new(self.target, &self.settings, cx);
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
        self.workspace.placement = snap.placement;
        self.workspace.reads = snap.reads;
        self.panes = panes;
        self.tabs = tabs;
        self.select(current);
        self.initial = false;
        self.refocus_needed = true;
        Ok(())
    }
    pub(super) fn apply_placements(&mut self, requests: &[Value], cx: &mut Context<Self>) -> bool {
        if requests.is_empty()
            || self.drag.is_some()
            || self.moving.is_some()
            || self.panel.is_some()
            || self.rename.is_some()
            || self.workspace.quitting
        {
            return false;
        }
        for request in requests {
            let Some(seq) = request["seq"]
                .as_i64()
                .filter(|&n| n > self.workspace.placement)
            else {
                continue;
            };
            let data = &request["data"];
            let active = self.tabs[self.current].focus;
            let caller = data["caller"].as_str();
            let (anchor, title, direction) =
                placement_target(data, &self.tabs, |agent| self.agent_pane(agent));
            if let Some(agent) = data["mobile_tab"]["close"].as_str() {
                if let Some(id) = self.agent_pane(agent) {
                    if self.panes[&id].pending() {
                        break;
                    }
                    let token = live::s(&data["mobile_tab"]["token"]);
                    if let Err(e) = self.mobile_close(agent, token, false, cx) {
                        self.error.get_or_insert(e.into());
                    }
                    self.refocus_needed = true;
                }
                self.workspace.placement = seq;
                continue;
            }
            if let Some(token) = data["mobile_tab"]["reopen"].as_str()
                && let Some(agent) = data["agents"][0].as_str()
                && self.agent_pane(agent).is_none()
                && self.mobile_close(agent, token, true, cx).is_ok()
            {
                self.refocus_needed = true;
                self.workspace.placement = seq;
                continue;
            }
            if let Some(target) = data.get("mobile_tab")
                && let [Value::String(agent)] = live::rows(&data["agents"])
            {
                if self.agent_pane(agent).is_some() {
                    self.workspace.placement = seq;
                    continue;
                }
                if let Some(id) = target.as_u64().map(|n| n as usize)
                    && let Some(tab) = self.tabs.iter().find(|t| t.tree.contains(id))
                    && let Some(pane) = self.panes.get_mut(&id)
                    && pane.blank(cx)
                    && pane.working_directory(tab) == live::s(&data["cwd"])
                {
                    pane.agent.clone_from(agent);
                    pane.cleared = None;
                    self.workspace.placement = seq;
                    continue;
                }
                if let Some(cleared) = target["clear"].as_str()
                    && let Some(pane) = self
                        .panes
                        .values_mut()
                        .find(|p| p.cleared.as_deref() == Some(cleared) && p.blank(cx))
                {
                    pane.agent.clone_from(agent);
                    pane.cleared = None;
                    self.workspace.placement = seq;
                    continue;
                }
            }
            if let Some(id) = data["mobile_tab"]["rename"].as_u64() {
                let title = live::s(&data["title"]).trim();
                if !title.is_empty()
                    && let Some(tab) = self.tabs.iter_mut().find(|t| t.tree.contains(id as usize))
                {
                    tab.rename(title.to_owned().into());
                }
                self.workspace.placement = seq;
                continue;
            }
            if let Some(cleared) = data["mobile_tab"]["clear"].as_str()
                && live::rows(&data["agents"]).is_empty()
            {
                if let Some(id) = self
                    .agent_pane(cleared)
                    .filter(|id| self.panes[id].is_chat())
                {
                    if self.panes[&id].pending() {
                        break;
                    }
                    let next = self.next;
                    self.clear_session(id, cx);
                    if let Some(pane) = self.panes.get_mut(&next) {
                        pane.cleared = Some(cleared.to_owned());
                    } else if self.panes.contains_key(&id) {
                        break;
                    }
                }
                self.workspace.placement = seq;
                continue;
            }
            if caller.is_none()
                && title.is_none()
                && direction.is_none()
                && data["layout"].is_null()
                && let [Value::String(agent)] = live::rows(&data["agents"])
                && self.panes[&active].blank(cx)
                && self.agent_pane(agent).is_none()
            {
                let pane = self.panes.get_mut(&active).unwrap();
                pane.agent.clone_from(agent);
                pane.cleared = None;
                self.workspace.placement = seq;
                continue;
            }
            let mut ids = Vec::new();
            // A hidden caller gets its own tab instead of rearranging an unrelated tab.
            if title.is_none()
                && anchor.is_none()
                && let Some(agent) = caller
            {
                ids.push(self.ensure_pane(agent, cx));
            }
            for agent in live::rows(&data["agents"]).iter().filter_map(Value::as_str) {
                let id = self.ensure_pane(agent, cx);
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            if let Some(id) = self.place_view(data, cx) {
                ids.push(id);
            } else if live::rows(&data["agents"]).is_empty() {
                ids.push(self.new_pane(cx));
            }
            let target = if title.is_some() || (caller.is_some() && anchor.is_none()) {
                let mut tab = anchor
                    .and_then(|id| self.tabs.iter().find(|t| t.tree.contains(id)))
                    .map(|t| t.sibling("New tab", ids[0]))
                    .unwrap_or_else(|| Tab::new("New tab", ids[0], live::s(&data["cwd"]).into()));
                if data["project"] == true && self.settings.projects.contains_key(tab.directory()) {
                    tab.project = true;
                }
                if let Some(name) = title.filter(|&name| name != "New tab") {
                    tab.rename(name.to_owned().into());
                }
                self.tabs.push(tab);
                self.tabs.len() - 1
            } else {
                anchor
                    .and_then(|id| self.tabs.iter().position(|t| t.tree.contains(id)))
                    .unwrap_or(self.current)
            };
            let split =
                direction.map(|direction| (anchor.unwrap_or(self.tabs[target].focus), direction));
            tile_agents(&mut self.tabs, target, &ids, split, &data["layout"]);
            self.current = self
                .tabs
                .iter()
                .position(|t| t.tree.contains(active))
                .unwrap();
            self.tabs[self.current].focus = active;
            self.reveal_tab(self.current);
            self.workspace.placement = seq;
        }
        true
    }

    fn agent_pane(&self, agent: &str) -> Option<usize> {
        self.panes
            .iter()
            .find_map(|(&id, p)| (p.agent == agent).then_some(id))
    }

    fn ensure_pane(&mut self, agent: &str, cx: &mut App) -> usize {
        self.agent_pane(agent).unwrap_or_else(|| {
            let id = self.new_pane(cx);
            self.panes.get_mut(&id).unwrap().agent = agent.into();
            id
        })
    }

    // Pane lifetime must not wait on draft uploads, unrelated outboxes or
    // terminal receipts that can delay a full workspace save indefinitely.
    pub(super) fn sync_agents(&mut self) {
        if !self.workspace.loaded || self.initial {
            return;
        }
        let ids = self
            .panes
            .values()
            .map(|p| &p.agent)
            .filter(|s| !s.is_empty());
        if self
            .workspace
            .agents
            .as_ref()
            .is_some_and(|prev| prev.iter().eq(ids.clone()))
        {
            return;
        }
        let opened: Vec<_> = ids.cloned().collect();
        if self
            .tx
            .send((AGENTS, json!({"op":"agent-panes","opened":opened})))
            .is_ok()
        {
            self.workspace.agents = Some(opened);
        }
    }
    pub fn save_workspace(&mut self, cx: &mut Context<Self>) {
        if self.workspace.quitting {
            self.schedule_shutdown(None, cx);
        } else {
            self.flush_workspace(cx);
        }
    }

    fn workspace_snapshot(&self, cx: &App) -> Workspace {
        // Keep the wire format readable by older desktops.
        let mut panes = BTreeMap::new();
        let mut ids = Vec::new();
        for tab in &self.tabs {
            ids.clear();
            tab.tree.order(&mut ids);
            for &id in &ids {
                panes.insert(id, View::capture(&self.panes[&id], tab, cx));
            }
        }
        Workspace {
            projects: self.settings.projects.clone(),
            placement: self.workspace.placement,
            reads: self.workspace.reads.clone(),
            tabs: self
                .tabs
                .iter()
                .map(|t| (t.title.to_string(), t.tree.clone(), t.focus, t.zoom))
                .collect(),
            current: self.current,
            panes,
        }
    }

    // True only when the server has acknowledged the *current* workspace.
    fn flush_workspace(&mut self, cx: &mut Context<Self>) -> bool {
        self.sync_agents();
        if !self.workspace.loaded
            || self.workspace.saving
            || !self.online
            || self.initial
            || self.drag.is_some()
        {
            return false;
        }
        if self.panes.values().any(|p| {
            // A message stuck on an error is saved as a draft instead of blocking every save.
            p.continuing
                || p.outbox.sending()
                || p.term
                    .as_ref()
                    .is_some_and(|t| t.job.is_empty() || t.closing)
        }) {
            return false;
        }
        let state = serde_json::to_string(&self.workspace_snapshot(cx)).unwrap();
        if state == self.workspace.last {
            self.acknowledge_moves();
            return true;
        }
        let placement = self.workspace.placement;
        self.workspace.saving = true;
        let files = self
            .panes
            .values()
            .flat_map(|p| p.input.read(cx).files.iter().chain(p.outbox.files()))
            .filter(|a| !self.workspace.cached.contains(&a.token))
            .cloned()
            .collect::<Vec<_>>();
        self.workspace
            .cached
            .extend(files.iter().map(|f| f.token.clone()));
        let target = self.target;
        let tx = self.tx.clone();
        self.workspace.last = state.clone();
        cx.background_executor()
            .spawn(async move {
                let q = match files.iter().try_for_each(|f| f.persist(target)) {
                    Ok(()) => views::capabilities(
                        json!({"op":"workspace","state":state,"placement_ack":placement}),
                    ),
                    Err(e) => json!({"error":e.to_string()}),
                };
                let _ = tx.send((SAVE, q));
            })
            .detach();
        false
    }
    pub fn workspace_reply(&mut self, id: usize, reply: Value, cx: &mut Context<Self>) {
        if id == SAVE {
            self.workspace.saving = false;
        }
        if let Some(error) = reply["error"].as_str() {
            self.error = Some(error.to_owned().into());
            self.workspace.last.clear();
            self.workspace.cached.clear();
            self.cancel_quit(cx);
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
            } else if let Some(s) = reply["ok"].as_str()
                && let Ok(snap) = serde_json::from_str::<Workspace>(s)
            {
                // Read receipts are independent of the reopen-tabs preference.
                self.workspace.reads = snap.reads;
            }
            self.workspace.loaded = true;
            if self.error.is_none() && !self.preferences.ready() {
                self.error = Some("Use Update daemon to save desktop settings".into());
            }
            if self.settings.reopen {
                let dir = Attachment::cache_dir(self.target);
                let keep = self
                    .panes
                    .values()
                    .flat_map(|p| p.input.read(cx).files.iter().map(|a| a.token.clone()))
                    .collect::<std::collections::BTreeSet<_>>();
                self.workspace.cached = keep
                    .into_iter()
                    .filter(|id| {
                        let local = dir.join(id);
                        local.is_file() || local.with_extension("path").is_file()
                    })
                    .collect();
                if let Ok(files) = fs::read_dir(dir) {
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
            self.open_requested_chat(cx);
            self.poll_workspace();
        } else if self.workspace.quitting {
            self.save_workspace(cx);
        }
    }
    pub fn quit(&mut self, cx: &mut Context<Self>) {
        self.schedule_shutdown(Some(Exit::Quit), cx);
    }
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.schedule_shutdown(Some(Exit::Restart), cx);
    }

    // The coordinator visits both hosts, including this entity. Release the
    // current GPUI borrow before starting or resuming a shutdown pass.
    fn schedule_shutdown(&self, request: Option<Exit>, cx: &mut Context<Self>) {
        let desktop = self.desktop.clone();
        cx.defer(move |cx| {
            let _ = desktop.update(cx, |d, cx| d.shutdown(request, cx));
        });
    }

    pub(super) fn cancel_quit(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.workspace.quitting) {
            self.schedule_shutdown(None, cx);
        }
    }

    fn prepare_quit(&mut self, cx: &mut Context<Self>) -> Flush {
        let instructions_pending = self.workspace.quitting && self.defer_instruction_quit(cx);
        if !self.workspace.quitting {
            return Flush::Failed(
                self.error
                    .clone()
                    .unwrap_or_else(|| "Could not save changes".into()),
            );
        }
        if instructions_pending {
            return Flush::Waiting;
        }
        if !self.workspace.loaded || self.initial || !self.online {
            let snapshot = self.workspace_snapshot(cx);
            let rename = self.rename.as_ref().map(|edit| edit.read(cx).value());
            if self.workspace.saving
                || self.preferences.pending
                || rename.is_some()
                || self
                    .panes
                    .values()
                    .any(|p| p.pending() || p.input.read(cx).composing())
                || snapshot.unsaved(
                    (self.workspace.loaded && !self.initial).then_some(&self.workspace.last),
                )
            {
                return Flush::Unsaved(
                    serde_json::to_string(&(snapshot, &self.settings, rename)).unwrap(),
                );
            }
            return Flush::Ready;
        }
        self.apply_name(cx);
        if !self.flush_workspace(cx) {
            return Flush::Waiting;
        }
        if self.preferences.unsaved() {
            return Flush::Unsaved(serde_json::to_string(&self.settings).unwrap());
        }
        if self.preferences.pending {
            Flush::Waiting
        } else {
            Flush::Ready
        }
    }

    pub fn check_updates(&mut self, cx: &mut Context<Self>) {
        const CHECK: &str = "Checking for updates…";
        let updates = cx.global_mut::<Updates>();
        if updates.available {
            self.restart(cx);
            return;
        }
        if updates.status.as_deref() == Some(CHECK) {
            return;
        }
        updates.status = Some(CHECK.into());
        let running = updates.running.clone();
        let work = cx.background_executor().spawn(async move {
            Some(match run_updater() {
                Ok(out) if out.status.success() => {
                    if installed_revision() != running
                        || String::from_utf8_lossy(&out.stdout).contains("Installed ")
                    {
                        return None;
                    } else {
                        "Ply is up to date"
                    }
                }
                _ => "Update failed · check Ply-update.log",
            })
        });
        cx.spawn(async move |view, cx| {
            let Some(result) = work.await else {
                let _ = view.update(cx, |v, cx| {
                    let updates = cx.global_mut::<Updates>();
                    updates.status = None;
                    updates.available = true;
                    v.restart(cx);
                    cx.notify();
                });
                return;
            };
            let _ = view.update(cx, |_, cx| {
                cx.global_mut::<Updates>().status = Some(result.into());
                cx.notify();
            });
            cx.background_executor()
                .timer(std::time::Duration::from_secs(8))
                .await;
            let _ = view.update(cx, |_, cx| {
                let updates = cx.global_mut::<Updates>();
                if updates.status.as_deref() == Some(result) {
                    updates.status = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

// One application install and restart, independent of the selected tab.
pub(super) struct Updates {
    pub running: Option<String>,
    pub available: bool,
    pub status: Option<SharedString>,
}
impl Global for Updates {}

impl Desktop {
    pub(super) fn watch_updates(cx: &mut Context<Self>) {
        let running = installed_revision();
        let installed = running.is_some();
        cx.set_global(Updates {
            running,
            available: false,
            status: None,
        });
        if !installed {
            return;
        }
        #[cfg(target_os = "macos")]
        if managed_install() {
            cx.background_executor()
                .spawn(async {
                    let _ = refresh_updater();
                })
                .detach();
        }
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
                    .update(cx, |_, cx| {
                        let updates = cx.global_mut::<Updates>();
                        let available = installed.is_some() && installed != updates.running;
                        if updates.available != available {
                            updates.available = available;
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
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Exit {
    Quit,
    Restart,
}

enum Flush {
    Ready,
    Waiting,
    Unsaved(String),
    Failed(SharedString),
}

// Discard permission applies only to the hosts and edits in the warning.
#[derive(Default)]
pub(super) struct Shutdown {
    pending: Option<Exit>,
    leaving: bool,
    warning: Option<(Instant, BTreeMap<Target, String>)>,
    discard: BTreeMap<Target, String>,
}

impl Shutdown {
    fn begin(&mut self, request: Exit, now: Instant) -> bool {
        if self.leaving || self.pending.is_some() {
            return false;
        }
        self.pending = Some(request);
        if let Some((at, changes)) = self.warning.take()
            && request == Exit::Quit
            && now.duration_since(at).as_secs() < 5
        {
            self.discard = changes;
        }
        true
    }

    fn advance(
        &mut self,
        hosts: impl Iterator<Item = (Target, Flush)>,
        now: Instant,
    ) -> Result<Option<Exit>, String> {
        let Some(request) = self.pending else {
            return Ok(None);
        };
        let mut waiting = false;
        let mut unsaved = BTreeMap::new();
        for (target, status) in hosts {
            match status {
                Flush::Ready => (),
                Flush::Waiting => waiting = true,
                Flush::Unsaved(state) => {
                    unsaved.insert(target, state);
                }
                Flush::Failed(error) => {
                    *self = Self::default();
                    return Err(format!("{} · {error}", target.label()));
                }
            }
        }
        if unsaved
            .iter()
            .any(|(target, state)| self.discard.get(target) != Some(state))
        {
            let labels = unsaved
                .keys()
                .map(|t| t.label())
                .collect::<Vec<_>>()
                .join(" and ");
            *self = Self::default();
            if request == Exit::Restart {
                return Err(format!(
                    "{labels} · Reconnect to save changes before restarting"
                ));
            }
            self.warning = Some((now, unsaved));
            return Err(format!(
                "{labels} · Unsaved changes · quit again within 5s to abandon them"
            ));
        }
        if waiting {
            return Ok(None);
        }
        self.pending = None;
        self.leaving = true;
        Ok(Some(request))
    }
}

impl Desktop {
    pub(super) fn track_quit(w: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            view.update(cx, |v, cx| {
                v.quit(cx);
                false
            })
            .unwrap_or(true)
        });
    }

    pub(super) fn quit(&mut self, cx: &mut Context<Self>) {
        self.shutdown(Some(Exit::Quit), cx);
    }

    fn shutdown(&mut self, request: Option<Exit>, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(request) = request {
            if !self.shutdown.begin(request, now) {
                return;
            }
            for (_, host) in self.connected() {
                host.update(cx, |v, _| v.workspace.quitting = true);
            }
        }
        // Recheck every current snapshot together. A host that already saved
        // may have been edited while waiting for the other host's receipt.
        let hosts = self
            .connected()
            .map(|(target, host)| (target, host.update(cx, Preview::prepare_quit)));
        let error = match self.shutdown.advance(hosts, now) {
            Ok(None) => return,
            Ok(Some(Exit::Quit)) => return cx.quit(),
            Ok(Some(Exit::Restart)) => match relaunch(cx) {
                Ok(()) => return,
                Err(err) => {
                    self.shutdown = Shutdown::default();
                    format!("Restart failed: {err}")
                }
            },
            Err(error) => error,
        };
        for (_, host) in self.connected() {
            host.update(cx, |v, _| v.workspace.quitting = false);
        }
        self.focused().update(cx, |v, cx| {
            v.error = Some(error.into());
            cx.notify();
        });
    }
}

fn remove_from_tab(tabs: &mut Vec<Tab>, index: usize, id: usize, ids: &[usize]) {
    if ids.len() == 1 {
        tabs.remove(index);
    } else {
        let t = &mut tabs[index];
        let pos = ids.iter().position(|&i| i == id).unwrap();
        t.tree.close(id);
        if t.focus == id {
            t.focus = ids[if pos == 0 { 1 } else { pos - 1 }];
            t.zoom = false;
        }
    }
}
// Phone splits name a pane, never the active desktop tab. If its tab closed
// in the meantime, keep just the new chat rather than reopening the old one.
fn placement_target<'a>(
    data: &'a Value,
    tabs: &[Tab],
    agent_pane: impl Fn(&str) -> Option<usize>,
) -> (Option<usize>, Option<&'a str>, Option<&'a str>) {
    if let Some(target) = data["mobile_tab"].get("split") {
        let id = target
            .as_str()
            .and_then(agent_pane)
            .or_else(|| target.as_u64().map(|n| n as usize));
        return match id.filter(|&id| tabs.iter().any(|tab| tab.tree.contains(id))) {
            Some(id) => (Some(id), None, Some("right")),
            None => (None, Some("New tab"), None),
        };
    }
    (
        data["caller"].as_str().and_then(agent_pane),
        data["tab"].as_str(),
        data["direction"].as_str(),
    )
}

fn tile_agents(
    tabs: &mut Vec<Tab>,
    target: usize,
    ids: &[usize],
    split: Option<(usize, &str)>,
    layout: &Value,
) {
    // Move the existing pane itself, including its draft, scroll and pending sends.
    let tab = &mut tabs[target];
    if let Some(style) = layout.as_str()
        && ids.len() > 1
    {
        let workers = &ids[1..];
        let columns = match style {
            "stack" => 1,
            "row" => workers.len(),
            _ => (workers.len() as f64).sqrt().ceil() as usize,
        };
        tab.tree = Layout::pair(
            Layout::Pane(ids[0]),
            Layout::grid(workers, columns),
            true,
            1. / (columns + 1) as f32,
        );
    } else if let Some((anchor, direction)) = split {
        let next: Vec<_> = ids.iter().copied().filter(|&id| id != anchor).collect();
        for &id in &next {
            if tab.tree.close(id) && tab.focus == id {
                tab.focus = anchor;
            }
        }
        tab.tree.split_group(
            anchor,
            &next,
            matches!(direction, "right" | "left"),
            matches!(direction, "left" | "up"),
        );
    } else {
        let mut cells = vec![];
        tab.tree.order(&mut cells);
        for &id in ids {
            if !cells.contains(&id) {
                cells.push(id);
            }
        }
        tab.tree = Layout::grid(&cells, (cells.len() as f64).sqrt().ceil() as usize);
    }
    tab.zoom = false;
    for index in (0..tabs.len()).rev().filter(|&i| i != target) {
        let mut source = vec![];
        tabs[index].tree.order(&mut source);
        for &id in ids {
            if source.contains(&id) {
                remove_from_tab(tabs, index, id, &source);
                source.retain(|&p| p != id);
            }
        }
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::{Exit, Flush, Instant, Shutdown, Target::*};
    use std::time::Duration;

    #[test]
    fn waits_for_both_hosts_and_rechecks_edits_without_reentering() {
        use Flush::{Ready, Waiting};
        let mut shutdown = Shutdown::default();
        let now = Instant::now();
        assert!(shutdown.begin(Exit::Restart, now));
        let hosts = |cloud, local| [(Cloud, cloud), (ThisMac, local)].into_iter();
        assert_eq!(shutdown.advance(hosts(Ready, Waiting), now), Ok(None));
        assert!(!shutdown.begin(Exit::Quit, now));
        // Cloud was edited while waiting for the local receipt.
        assert_eq!(shutdown.advance(hosts(Waiting, Ready), now), Ok(None));
        assert_eq!(
            shutdown.advance(hosts(Ready, Ready), now),
            Ok(Some(Exit::Restart))
        );
        assert_eq!(shutdown.advance(hosts(Ready, Ready), now), Ok(None));
        assert!(!shutdown.begin(Exit::Restart, now));
    }

    #[test]
    fn a_failed_save_cancels_the_whole_request_even_if_a_late_receipt_arrives() {
        let mut shutdown = Shutdown::default();
        let now = Instant::now();
        assert!(shutdown.begin(Exit::Restart, now));
        let hosts = [
            (Cloud, Flush::Waiting),
            (ThisMac, Flush::Failed("AGENTS.md".into())),
        ];
        assert_eq!(
            shutdown.advance(hosts.into_iter(), now),
            Err("Local · AGENTS.md".into())
        );
        let hosts = [(Cloud, Flush::Ready), (ThisMac, Flush::Ready)];
        assert_eq!(shutdown.advance(hosts.into_iter(), now), Ok(None));
        assert!(shutdown.begin(Exit::Quit, now));
    }

    #[test]
    fn only_a_second_timely_quit_can_discard_the_same_edits() {
        let mut shutdown = Shutdown::default();
        let now = Instant::now();
        let later = now + Duration::from_secs(5);
        let hosts = |draft: &str, cloud| {
            [(Cloud, cloud), (ThisMac, Flush::Unsaved(draft.into()))].into_iter()
        };
        for (request, draft, at) in [
            (Exit::Quit, "draft", now),
            (Exit::Restart, "draft", now),
            (Exit::Quit, "draft", now),
            (Exit::Quit, "draft", later),
            (Exit::Quit, "edited", later),
        ] {
            assert!(shutdown.begin(request, at));
            let warning = shutdown
                .advance(hosts(draft, Flush::Ready), at)
                .unwrap_err();
            assert!(warning.contains("Local"));
            assert_eq!(warning.contains("quit again"), request == Exit::Quit);
        }
        assert!(shutdown.begin(Exit::Quit, later));
        assert_eq!(
            shutdown.advance(hosts("edited", Flush::Waiting), later),
            Ok(None)
        );
        assert_eq!(
            shutdown.advance(hosts("edited", Flush::Ready), later),
            Ok(Some(Exit::Quit))
        );
    }
}

#[cfg(test)]
mod placement_tests {
    use super::{Layout, Tab, Value, json, placement_target, tile_agents};

    #[test]
    fn phone_splits_only_the_requested_tab_and_never_uses_an_unrelated_blank() {
        let mut tabs = vec![
            Tab::new("Active", 0, "/".into()),
            Tab::new("Work", 7, "/work".into()),
        ];
        tabs[1].tree.split(7, 9, false);
        tabs[1].zoom = true;
        let request =
            json!({"mobile_tab":{"split":"abc12345"},"caller":"abc12345","direction":"right"});
        let (anchor, title, direction) =
            placement_target(&request, &tabs, |id| (id == "abc12345").then_some(9));
        assert_eq!((anchor, title, direction), (Some(9), None, Some("right")));
        tile_agents(&mut tabs, 1, &[10], anchor.zip(direction), &Value::Null);
        assert!(tabs[0].tree == Layout::Pane(0));
        assert!(
            tabs[1].tree == Layout::pair(Layout::Pane(7), Layout::grid(&[9, 10], 2), false, 0.5)
        );
        assert_eq!(tabs[1].focus, 7);
        assert!(!tabs[1].zoom);
        assert_eq!(
            placement_target(&request, &tabs, |_| None),
            (None, Some("New tab"), None)
        );
        assert_eq!(
            placement_target(&json!({"mobile_tab":{"split":0}}), &tabs, |_| None),
            (Some(0), None, Some("right"))
        );
    }
    #[test]
    fn tab_follows_first_session_until_manually_named() {
        let mut tab = Tab::new("New session", 7, "/".into());
        tab.session_title(7, &"WORKSPACE".into());
        assert_eq!(tab.title, "WORKSPACE");
        tab.tree.split(7, 8, true);
        tab.focus = 8;
        tab.session_title(7, &"SEARCH INDEX".into());
        tab.session_title(8, &"OTHER".into());
        assert_eq!(tab.title, "SEARCH INDEX");
        tab.rename("My tab".into());
        tab.session_title(7, &"UPDATED".into());
        assert_eq!(tab.title, "My tab");
    }
    #[test]
    fn two_stacks_of_workers_left_of_their_respective_main_agents() {
        let mut tabs = vec![Tab::new("DB", 7, "/".into())];
        for (src, dst, direction) in [
            (3, 7, "down"),
            (8, 7, "left"),
            (1, 8, "down"),
            (2, 3, "left"),
            (6, 2, "down"),
        ] {
            tile_agents(&mut tabs, 0, &[src], Some((dst, direction)), &Value::Null);
        }
        let top = Layout::pair(Layout::grid(&[8, 1], 1), Layout::Pane(7), true, 0.5);
        let bottom = Layout::pair(Layout::grid(&[2, 6], 1), Layout::Pane(3), true, 0.5);
        assert!(tabs[0].tree == Layout::pair(top, bottom, false, 0.5));
    }
    #[test]
    fn main_chat_moves_with_four_workers_and_leaves_unrelated_panes_behind() {
        for (style, cols) in [("grid", 2), ("stack", 1), ("row", 4)] {
            let mut tabs = vec![
                Tab::new("Old", 0, "/".into()),
                Tab::new("Team", 0, "/".into()),
            ];
            tabs[0].tree = Layout::grid(&[0, 1, 5], 2);
            tile_agents(&mut tabs, 1, &[0, 1, 2, 3, 4], None, &json!(style));
            assert!(tabs[0].tree == Layout::Pane(5));
            assert_eq!(tabs[0].focus, 5);
            assert!(
                tabs[1].tree
                    == Layout::pair(
                        Layout::Pane(0),
                        Layout::grid(&[1, 2, 3, 4], cols),
                        true,
                        1. / (cols + 1) as f32
                    )
            );
        }
    }
    #[test]
    fn directional_splits_preserve_other_branches_and_reuse_existing_panes() {
        let mut tabs = vec![Tab::new("Parent", 0, "/".into())];
        tabs[0].tree = Layout::pair(Layout::Pane(0), Layout::Pane(1), true, 0.3);
        tile_agents(&mut tabs, 0, &[2], Some((1, "down")), &Value::Null);
        let mut expected = Layout::pair(Layout::Pane(0), Layout::grid(&[1, 2], 1), true, 0.3);
        assert!(tabs[0].tree == expected);
        tile_agents(&mut tabs, 0, &[2, 3], Some((0, "right")), &Value::Null);
        expected = Layout::pair(Layout::grid(&[0, 2, 3], 3), Layout::Pane(1), true, 0.3);
        assert!(tabs[0].tree == expected);
    }
    #[test]
    fn moving_workers_reuses_panes_and_leaves_valid_tabs() {
        let mut tabs = vec![
            Tab::new("Parent", 1, "/".into()),
            Tab::new("Other", 3, "/".into()),
        ];
        tabs[0].tree = Layout::grid(&[0, 1, 2], 2);
        tabs.push(Tab::new("Workers", 1, "/".into()));
        tile_agents(&mut tabs, 2, &[1, 2, 3, 4], None, &Value::Null);
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].focus, 0);
        assert!(tabs[0].tree == Layout::Pane(0));
        assert!(tabs[1].tree == Layout::grid(&[1, 2, 3, 4], 2));
        tile_agents(&mut tabs, 1, &[1, 2, 3, 4], None, &Value::Null);
        assert!(tabs[1].tree == Layout::grid(&[1, 2, 3, 4], 2));
    }
}

#[cfg(test)]
mod restore_tests {
    use super::{Layout, Workspace, json, views};

    #[test]
    fn disconnected_hosts_protect_drafts_and_attachments_before_and_after_restore() {
        let mut snapshot: Workspace = serde_json::from_value(json!({
            "tabs":[["Chat",Layout::Pane(1),1,false]], "current":0,
            "panes":{"1":{"agent":"", "draft":"", "selection":[{"start":0,"end":0},false],
                "cwd":"/", "model":"sol", "effort":"high", "files":[], "expanded":[]}}
        }))
        .unwrap();
        assert!(!snapshot.unsaved(None));
        snapshot.panes.get_mut(&1).unwrap().draft = "draft".into();
        assert!(snapshot.unsaved(None));
        let saved = serde_json::to_string(&snapshot).unwrap();
        assert!(!snapshot.unsaved(Some(&saved)));
        let pane = snapshot.panes.get_mut(&1).unwrap();
        pane.draft.clear();
        assert!(snapshot.unsaved(Some(&saved)));
        snapshot
            .panes
            .get_mut(&1)
            .unwrap()
            .files
            .push(("token".into(), 0..1, "image".into()));
        assert!(snapshot.unsaved(None));
    }

    #[test]
    fn invalid_plugin_is_local_to_its_pane_and_round_trips_without_decoding() {
        let chat = json!({
            "agent":"session", "draft":"keep this", "selection":[{"start":0,"end":0},false],
            "cwd":"/", "model":"sol", "effort":"high", "files":[], "expanded":[]
        });
        let mut pane = chat.clone();
        pane["agent"] = "".into();
        pane["draft"] = "".into();
        pane["plugin"] = "REPLACE".into();
        let workspace =
            json!({"tabs":[["Chat",Layout::Pane(1),1,false],["View",Layout::Pane(2),2,false]],
            "current":0,"panes":{"1":chat,"2":pane}})
            .to_string();
        let deep = format!(
            r#"{{"name":"demo","state":{}0{}}}"#,
            "[".repeat(150),
            "]".repeat(150)
        );
        for invalid in [r#"{"name":42}"#, r#"{"name":"../bad","state":null}"#, &deep] {
            let state = workspace.replace("\"REPLACE\"", invalid);
            let mut snap: Workspace = serde_json::from_str(&state).unwrap();
            let raw = snap.panes.get_mut(&2).unwrap().plugin.take().unwrap();
            let view = views::View::from_saved(raw);
            assert!(matches!(view, views::View::Unavailable(_)));
            snap.panes.get_mut(&2).unwrap().plugin = view.saved();
            let saved = serde_json::to_string(&snap).unwrap();
            let round_trip: Workspace = serde_json::from_str(&saved).unwrap();
            assert_eq!(round_trip.panes[&1].draft, "keep this");
            assert_eq!(round_trip.panes[&1].agent, "session");
            assert!(round_trip.panes[&1].plugin.is_none());
            assert_eq!(round_trip.panes[&2].plugin.as_ref().unwrap().get(), invalid);
        }
    }

    #[test]
    fn another_laptops_draft_attachment_does_not_prevent_workspace_restore() {
        use super::{Attachment, Target};
        for target in [Target::Cloud, Target::ThisMac] {
            let token = crate::remote::key().unwrap();
            let file = Attachment::recover(target, token, 0..1, "image.png".into()).unwrap();
            assert!(file.missing());
            file.persist(target).unwrap();
            assert!(file.with_reader(|_, _| Ok(())).is_err());
            assert!(Attachment::recover(target, "../bad".into(), 0..1, "bad".into()).is_err());
        }
    }

    #[test]
    fn publishes_project_metadata_without_importing_remote_preferences() {
        let mut snapshot: Workspace = serde_json::from_value(json!({
            "tabs": [], "panes": {}, "current": 0
        }))
        .unwrap();
        let catalog = json!({"/repo":{"name":"Code","icon":"C"},"/other":{"name":"Docs","icon":"","logo":"png"}});
        snapshot.projects = serde_json::from_value(catalog.clone()).unwrap();
        let saved = serde_json::to_value(snapshot).unwrap();
        assert_eq!(saved["projects"], catalog);
        let restored: Workspace = serde_json::from_value(saved).unwrap();
        assert!(restored.projects.is_empty());
    }

    #[test]
    fn plugin_capability_matches_the_build_and_disabled_panes_keep_their_state() {
        let raw = r#"{"name":"demo","state":{"item":3}}"#;
        let view = views::View::from_saved(serde_json::from_str(raw).unwrap());
        let capabilities = views::capabilities(json!({}));
        assert_eq!(capabilities["dashboard_version"], 1);
        assert_eq!(
            capabilities["plugin_version"] == 1,
            cfg!(feature = "plugins")
        );
        assert_eq!(
            matches!(view, views::View::Unavailable(_)),
            !cfg!(feature = "plugins")
        );
        assert_eq!(view.saved().unwrap().get(), raw);
    }
}
