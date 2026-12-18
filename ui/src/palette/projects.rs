use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::Cursor,
    path::Path,
    sync::{Arc, OnceLock},
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Project {
    name: String,
    #[serde(default)]
    icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logo: Option<Logo>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(super) struct Logo {
    png: String,
    #[serde(skip)]
    cached: OnceLock<Option<Arc<RenderImage>>>,
}

impl Logo {
    fn from_png(encoded: &str) -> Option<Self> {
        if encoded.len() > 32 * 1024 {
            return None;
        }
        let bytes = STANDARD.decode(encoded).ok()?;
        let mut reader =
            image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(64);
        limits.max_image_height = Some(64);
        limits.max_alloc = Some(2 * 1024 * 1024);
        reader.limits(limits);
        // Store pixels only, never ancillary chunks or animation frames.
        let image = reader.decode().ok()?.into_rgba8();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))
            .ok()?;
        Some(Self {
            png: STANDARD.encode(png),
            cached: OnceLock::new(),
        })
    }

    fn image(&self) -> Option<Arc<RenderImage>> {
        self.cached
            .get_or_init(|| {
                let bytes = STANDARD.decode(&self.png).ok()?;
                attachments::raster_preview(Cursor::new(bytes), 64)
            })
            .clone()
    }
}

fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
}

fn symbol(name: &str, icon: &str) -> String {
    if icon.is_empty() {
        name.graphemes(true).next().unwrap_or("?").to_uppercase()
    } else {
        icon.to_owned()
    }
}

impl Preferences {
    pub(crate) fn project_name<'a>(&'a self, path: &'a str) -> &'a str {
        self.projects
            .get(Path::new(path))
            .map(|p| p.name.as_str())
            .unwrap_or_else(|| basename(path))
    }

    pub(crate) fn project_tile(&self, path: &str, edge: f32) -> Div {
        let project = self.projects.get(Path::new(path));
        tile(
            path,
            self.project_name(path),
            project.map_or("", |p| &p.icon),
            project.and_then(|p| p.logo.as_ref()),
            edge,
        )
    }
}

fn tile(path: &str, name: &str, icon: &str, logo: Option<&Logo>, edge: f32) -> Div {
    let frame = div().flex_none().size(unit(edge));
    let radius = unit(edge * 0.23);
    if let Some(image) = logo.and_then(Logo::image) {
        return frame.child(
            img(image)
                .size_full()
                .object_fit(ObjectFit::Contain)
                .rounded(radius),
        );
    }
    const COLOURS: [u32; 6] = [0x476d9f, 0x9a506f, 0x88712e, 0x477f70, 0x7758a0, 0x985e43];
    let hash = path
        .bytes()
        .fold(0usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize));
    frame
        .rounded(radius)
        .bg(rgb(COLOURS[hash % COLOURS.len()]))
        .text_color(rgb(0xffffff))
        .text_center()
        .text_size(unit((edge * 0.65).round()))
        .line_height(unit(edge))
        .child(symbol(name, icon))
}

impl Pane {
    pub(crate) fn working_directory<'a>(&'a self, tab: &'a Tab) -> &'a str {
        self.agent_cwd.as_deref().unwrap_or(&tab.cwd)
    }

    pub(super) fn can_set_directory(&self) -> bool {
        self.agent.is_empty() && self.is_chat() && !self.pending()
    }
}

impl Preview {
    pub(super) fn project_choices(&self) -> Vec<Entry> {
        let tab = &self.tabs[self.current];
        let cwd = self.panes[&tab.focus].working_directory(tab);
        let mut entries = Vec::new();
        for path in self.settings.projects.keys() {
            let hint = if Some(path.as_path()) == tab.project_path() {
                "Selected"
            } else {
                "Set for tab"
            };
            let path = path.to_string_lossy();
            entries.push(
                Entry::new(
                    self.settings.project_name(&path),
                    hint,
                    Pick::Project(ProjectAction::Select(path.to_string())),
                )
                .detail(path),
            );
        }
        entries.push(
            Entry::new(
                "Create project",
                "Enter",
                Pick::Project(ProjectAction::Edit(cwd.to_owned())),
            )
            .detail(cwd),
        );
        if let Some(path) = tab.project_path()
            && let Some(project) = self.settings.projects.get(path)
        {
            entries.push(
                Entry::new(
                    "Rename project",
                    "Enter",
                    Pick::Project(ProjectAction::Rename),
                )
                .detail(&project.name),
            );
        }
        entries
    }
}

#[derive(Clone)]
pub(super) enum ProjectAction {
    Select(String),
    Directory(String),
    Clear,
    Rename,
    RenameTo(String),
    Edit(String),
    Name(String),
    Icon,
    Save(String),
    SaveLogo,
    Forget(String),
}

impl Palette {
    fn previous_field<'a>(&'a self, cx: &'a App) -> &'a str {
        self.parent.as_ref().unwrap().input.read(cx).value().trim()
    }

    pub(super) fn project_icon(
        &self,
        action: &ProjectAction,
        settings: &Preferences,
        cx: &App,
    ) -> Option<Div> {
        use ProjectAction::*;
        match action {
            Select(path) => Some(settings.project_tile(path, 22.)),
            Save(_) | SaveLogo => {
                let (icon, logo) = match action {
                    Save(icon) => (icon.as_str(), None),
                    _ => ("", self.logo.as_ref()?.as_ref().ok()),
                };
                Some(tile(
                    self.parent.as_ref()?.previous_field(cx),
                    self.previous_field(cx),
                    icon,
                    logo,
                    22.,
                ))
            }
            _ => None,
        }
    }

    pub(super) fn project_entries(&self, view: &Preview, cx: &App) -> Vec<Entry> {
        use ProjectAction::*;
        let input = self.input.read(cx).value().trim();
        let action = |label: &str, a| Entry::new(label, "Enter", Pick::Project(a));
        match self.page {
            Projects => {
                let tab = &view.tabs[view.current];
                let mut entries = view.project_choices();
                entries.push(
                    Entry::new(
                        "Custom working directory",
                        "Edit",
                        Pick::Run(Action::Show(Folder)),
                    )
                    .detail(view.panes[&tab.focus].working_directory(tab)),
                );
                if let Some(project) = tab
                    .project_path()
                    .and_then(|path| view.settings.projects.get(path))
                {
                    entries.push(
                        action("Clear tab project", Clear).detail("Keep the working directory"),
                    );
                    entries.push(action(
                        &format!("Edit {}", project.name),
                        Edit(tab.cwd.clone()),
                    ));
                    entries.push(
                        action(&format!("Forget {}", project.name), Forget(tab.cwd.clone()))
                            .detail("Remove preset only · keep files and sessions"),
                    );
                }
                entries
            }
            ProjectPath if input.starts_with('/') => {
                vec![action("Next: project name", Name(input.into()))]
            }
            ProjectRename if !input.is_empty() => {
                vec![action("Save project name", RenameTo(input.into()))]
            }
            ProjectName if !input.is_empty() => vec![action("Next: project icon", Icon)],
            ProjectIcon => {
                if input.graphemes(true).count() > 1 {
                    return vec![Entry::new("Use one symbol or leave blank", "", Pick::Info)];
                }
                let name = self.previous_field(cx);
                let path = self.parent.as_ref().unwrap().previous_field(cx);
                let mut entries = Vec::new();
                if input.is_empty() {
                    if self.search.is_some() {
                        return vec![Entry::new("Preparing image…", "", Pick::Info)];
                    }
                    match &self.logo {
                        Some(Ok(_)) => entries
                            .push(action(&format!("Use image for {name}"), SaveLogo).detail(path)),
                        Some(Err(message)) => entries.push(Entry::new(message, "", Pick::Info)),
                        None => (),
                    }
                }
                let label = if input.is_empty() {
                    "Use initial"
                } else {
                    "Use symbol"
                };
                entries
                    .push(action(&format!("{label} for {name}"), Save(input.into())).detail(path));
                entries
            }
            _ => Vec::new(),
        }
    }
}

impl Preview {
    pub(super) fn paste_logo(&mut self, cx: &mut Context<Self>) -> bool {
        let menu = self.panel.as_mut().unwrap();
        let file = match attachments::paste(cx) {
            Ok(files) if files.is_empty() => return false,
            Ok(mut files) if files.len() == 1 => files.pop().unwrap(),
            _ => {
                menu.search = None;
                menu.input.update(cx, |field, cx| {
                    field.restore(String::new(), 0..0, false, vec![], cx)
                });
                menu.logo = Some(Err("Paste one image".into()));
                return true;
            }
        };
        menu.input.update(cx, |field, cx| {
            field.restore(String::new(), 0..0, false, vec![], cx)
        });
        let target = menu.input.entity_id();
        let renderer = cx.svg_renderer();
        let work = cx.background_executor().spawn(async move {
            let bytes = file
                .icon_png(renderer)
                .ok_or_else(|| "Could not read image".to_owned())?;
            Ok(Logo {
                png: STANDARD.encode(bytes),
                cached: OnceLock::new(),
            })
        });
        menu.search = Some(cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(menu) = &mut v.panel
                    && menu.input.entity_id() == target
                {
                    menu.search = None;
                    menu.logo = Some(result);
                    cx.notify();
                }
            });
        }));
        true
    }

    pub(super) fn pick_project(
        &mut self,
        menu: Palette,
        action: ProjectAction,
        cx: &mut Context<Self>,
    ) -> bool {
        use ProjectAction::*;
        let step = |v: &mut Self, menu: Palette, page, value: String, cx: &mut Context<Self>| {
            v.show(page, cx);
            let child = v.panel.as_mut().unwrap();
            child.input.update(cx, |field, cx| {
                let end = value.len();
                field.restore(value, 0..end, false, vec![], cx);
            });
            child.parent = Some(Box::new(menu));
            false
        };
        let path = match action {
            Clear => {
                self.tabs[self.current].project = false;
                return false;
            }
            Rename => {
                let name = self
                    .settings
                    .project_name(&self.tabs[self.current].cwd)
                    .to_owned();
                return step(self, menu, ProjectRename, name, cx);
            }
            RenameTo(name) => {
                if let Some(project) = self
                    .settings
                    .projects
                    .get_mut(self.tabs[self.current].directory())
                {
                    project.name = name;
                }
                return true;
            }
            Edit(path) => return step(self, menu, ProjectPath, path, cx),
            Name(path) => {
                let name = self.settings.project_name(&path).to_owned();
                return step(self, menu, ProjectName, name, cx);
            }
            Icon => {
                let project = self
                    .settings
                    .projects
                    .get(Path::new(menu.previous_field(cx)));
                let icon = project.map(|p| p.icon.clone()).unwrap_or_default();
                let logo = project.and_then(|p| p.logo.clone());
                step(self, menu, ProjectIcon, icon, cx);
                self.panel.as_mut().unwrap().logo = logo.map(Ok);
                return false;
            }
            Save(_) | SaveLogo => {
                let name = menu.previous_field(cx).to_owned();
                let path = menu.parent.as_ref().unwrap().previous_field(cx).to_owned();
                let (icon, logo) = match action {
                    Save(icon) => (icon, None),
                    _ => (String::new(), menu.logo.and_then(Result::ok)),
                };
                self.settings
                    .projects
                    .insert(path.clone().into(), Project { name, icon, logo });
                path
            }
            Forget(path) => {
                self.settings.projects.remove(Path::new(&path));
                self.clear_project_tabs(Path::new(&path));
                return true;
            }
            Directory(path) => {
                let tab = &mut self.tabs[self.current];
                let pane = self.panes.get_mut(&tab.focus).unwrap();
                if pane.can_set_directory() {
                    if matches!(tab.tree, Layout::Split { .. }) {
                        pane.agent_cwd = Some(path);
                        return false;
                    }
                    pane.agent_cwd = None;
                }
                tab.project = false;
                tab.cwd.clone_from(&path);
                self.settings.folder = path;
                return true;
            }
            Select(path) => path,
        };
        self.settings.folder.clone_from(&path);
        self.select_project(self.current, path);
        true
    }

    fn clear_project_tabs(&mut self, path: &Path) {
        for tab in &mut self.tabs {
            if tab.directory() == path {
                tab.project = false;
            }
        }
    }

    fn select_project(&mut self, index: usize, path: String) {
        let tab = &mut self.tabs[index];
        tab.project = true;
        tab.cwd = path;
        let pane = self.panes.get_mut(&tab.focus).unwrap();
        if pane.can_set_directory() {
            pane.agent_cwd = None;
        }
    }
}

impl Project {
    fn summary(&self, path: &Path) -> Value {
        json!({"path":path,"name":self.name,"icon":self.icon,"has_logo":self.logo.is_some()})
    }
}

impl Preferences {
    fn lookup_project(&self, key: &str) -> Result<&Path, &'static str> {
        if let Some((path, _)) = self.projects.get_key_value(Path::new(key)) {
            return Ok(path);
        }
        let mut matches = self.projects.iter().filter(|(_, p)| p.name == key);
        let (path, _) = matches
            .next()
            .ok_or("unknown project; see ply ui project list")?;
        if matches.next().is_some() {
            return Err("ambiguous project name; use its absolute path");
        }
        Ok(path)
    }

    fn edit_project(&mut self, q: &Value) -> Result<Value, &'static str> {
        let action = s(&q["project"]);
        let path = if action == "create" {
            let path = Path::new(s(&q["path"]));
            if !path.is_absolute() {
                return Err("expected absolute host path");
            }
            if self.projects.contains_key(path) {
                return Err("project already exists");
            }
            path.to_owned()
        } else {
            self.lookup_project(s(&q["key"]))?.to_owned()
        };
        let name = s(&q["name"]).trim();
        if matches!(action, "rename" | "create") && name.is_empty() {
            return Err("expected a project name");
        }
        match action {
            "create" => {
                self.projects.insert(
                    path.clone(),
                    Project {
                        name: name.into(),
                        icon: String::new(),
                        logo: None,
                    },
                );
            }
            "rename" => self.projects.get_mut(&path).unwrap().name = name.into(),
            "icon" => {
                let icon = s(&q["icon"]);
                let project = self.projects.get_mut(&path).unwrap();
                if let Some(data) = icon.strip_prefix("data:image/png;base64,") {
                    let logo =
                        Logo::from_png(data).ok_or("expected a PNG up to 64×64 and 24 KiB")?;
                    project.icon.clear();
                    project.logo = Some(logo);
                } else {
                    if icon.graphemes(true).count() > 1 {
                        return Err("use one symbol, a PNG data URL or leave blank");
                    }
                    project.icon = icon.into();
                    project.logo = None;
                }
            }
            "forget" => return Ok(self.projects.remove(&path).unwrap().summary(&path)),
            _ => return Err("unknown project action"),
        }
        Ok(self.projects[&path].summary(&path))
    }
}

impl Preview {
    pub(crate) fn remote_project(&mut self, q: &Value) -> Result<Value, String> {
        let action = s(&q["project"]);
        if action == "list" {
            return Ok(self
                .settings
                .projects
                .iter()
                .map(|(path, p)| p.summary(path))
                .collect());
        }
        if action != "current" {
            self.check_remote_ready()?;
        }
        if matches!(action, "current" | "select" | "clear") {
            let index = if let Some(agent) = q["target"].as_str() {
                let pane = self
                    .panes
                    .iter()
                    .find_map(|(&id, p)| (p.agent == agent).then_some(id))
                    .ok_or("agent has no open pane")?;
                self.tabs
                    .iter()
                    .position(|tab| tab.tree.contains(pane))
                    .ok_or("agent has no open tab")?
            } else {
                self.current
            };
            match action {
                "select" => {
                    let path = self
                        .settings
                        .lookup_project(s(&q["key"]))?
                        .to_string_lossy()
                        .into_owned();
                    let old = std::mem::replace(&mut self.settings.folder, path.clone());
                    if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
                        self.settings.folder = old;
                        return Err(e.to_string());
                    }
                    self.select_project(index, path);
                }
                "clear" => self.tabs[index].project = false,
                _ => (),
            }
            let tab = &self.tabs[index];
            let project = tab
                .project_path()
                .and_then(|path| self.settings.projects.get(path).map(|p| p.summary(path)));
            return Ok(json!({"cwd":tab.cwd,"project":project}));
        }
        let previous = self.settings.projects.clone();
        let result = self.settings.edit_project(q)?;
        if let Err(e) = self.preferences.save(&self.settings, &self.tx) {
            self.settings.projects = previous;
            return Err(e.to_string());
        }
        if action == "forget" {
            self.clear_project_tabs(Path::new(s(&result["path"])));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Engine, Project, STANDARD, basename, json, symbol};

    #[test]
    fn cli_edits_the_desktop_catalog_by_path_or_unique_name() {
        let mut settings: super::Preferences = serde_json::from_value(json!({
            "model":"astra","effort":"high","folder":"/","font":18,"reopen":true,"metrics":true,
            "projects":{"/one":{"name":"Code","logo":"image"}}
        }))
        .unwrap();
        let create = json!({"project":"create","path":"/two","name":"Code"});
        settings.edit_project(&create).unwrap();
        assert!(settings.edit_project(&create).is_err());
        assert!(settings.lookup_project("Code").is_err());
        let renamed = settings
            .edit_project(&json!({"project":"rename","key":"/one","name":"App"}))
            .unwrap();
        assert_eq!(renamed["has_logo"], true);
        assert!(
            settings
                .edit_project(&json!({"project":"icon","key":"App","icon":"ab"}))
                .is_err()
        );
        let changed = settings
            .edit_project(&json!({"project":"icon","key":"App","icon":"👩‍💻"}))
            .unwrap();
        assert_eq!(changed["has_logo"], false);
        assert_eq!(changed["icon"], "👩‍💻");
        settings
            .edit_project(&json!({"project":"forget","key":"App"}))
            .unwrap();
        assert!(settings.lookup_project("/one").is_err());
        assert_eq!(
            settings.lookup_project("Code").unwrap(),
            super::Path::new("/two")
        );
    }

    #[test]
    fn cli_logos_are_bounded_and_invalid_images_preserve_the_project() {
        let mut settings: super::Preferences = serde_json::from_value(json!({
            "model":"astra","effort":"high","folder":"/","font":18,"reopen":true,"metrics":true,
            "projects":{"/one":{"name":"Code","icon":"X"}}
        }))
        .unwrap();
        let png = |size| {
            let mut bytes = Vec::new();
            image::DynamicImage::new_rgba8(size, size)
                .write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
                .unwrap();
            STANDARD.encode(bytes)
        };
        let edit = |data: &str| json!({"project":"icon","key":"Code","icon":format!("data:image/png;base64,{data}")});
        for bad in [png(65), "bad".into(), "a".repeat(33000)] {
            assert!(settings.edit_project(&edit(&bad)).is_err());
            assert_eq!(settings.projects[super::Path::new("/one")].icon, "X");
        }
        let changed = settings.edit_project(&edit(&png(64))).unwrap();
        assert_eq!(changed["has_logo"], true);
        assert_eq!(changed["icon"], "");
        assert!(
            settings.projects[super::Path::new("/one")]
                .logo
                .as_ref()
                .unwrap()
                .image()
                .is_some()
        );
    }

    #[test]
    fn project_icons_default_to_a_single_initial_and_accept_symbols() {
        assert_eq!(symbol(basename("/code/scape/"), ""), "S");
        assert_eq!(symbol("ply", ""), "P");
        assert_eq!(symbol("notes", "⭐"), "⭐");
        assert_eq!(symbol("👩‍💻 tools", ""), "👩‍💻");
    }

    #[test]
    fn project_logo_round_trips_as_png_and_reuses_the_rendered_image() {
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgba8(16, 16)
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
            .unwrap();
        let data = json!({"name":"Scape", "logo": STANDARD.encode(bytes)});
        let project: Project = serde_json::from_value(data.clone()).unwrap();
        let logo = project.logo.as_ref().unwrap();
        let first = logo.image().unwrap();
        assert!(Arc::ptr_eq(&first, &logo.image().unwrap()));
        assert_eq!(serde_json::to_value(project).unwrap()["logo"], data["logo"]);
    }
}
