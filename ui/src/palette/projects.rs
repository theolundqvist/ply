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
    pub(super) fn project_name<'a>(&'a self, path: &'a str) -> &'a str {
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
        self.agent.is_empty() && self.term.is_none() && self.pending.is_none()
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
                for tab in &mut self.tabs {
                    if tab.directory() == Path::new(&path) {
                        tab.project = false;
                    }
                }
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
        let tab = &mut self.tabs[self.current];
        tab.project = true;
        tab.cwd.clone_from(&path);
        let pane = self.panes.get_mut(&tab.focus).unwrap();
        if pane.can_set_directory() {
            pane.agent_cwd = None;
        }
        self.settings.folder = path;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Engine, Project, STANDARD, basename, json, symbol};

    #[test]
    fn project_icons_default_to_a_single_initial_and_accept_symbols() {
        assert_eq!(symbol(basename("/code/scape/"), ""), "S");
        assert_eq!(symbol("plywake", ""), "P");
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
