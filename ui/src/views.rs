//! Non-chat views. The workspace owns placement and focus; each view owns
//! its rendering, updates, and persistence format.
use super::*;
use serde_json::value::RawValue;

mod file;
#[cfg(feature = "plugins")]
mod plugin;
pub(super) use file::file_link;

pub(super) enum View {
    Dashboard(dashboard::Dashboard),
    File(Box<file::Document>),
    Instructions(Box<instructions::Editor>),
    #[cfg(feature = "plugins")]
    Plugin(plugin::Plugin),
    // Never let an unavailable extension turn into a chat, prevent restore,
    // or lose its data when the rest of the workspace is saved.
    Unavailable(Box<RawValue>),
}

#[cfg(feature = "plugins")]
pub(super) fn plugin_target(url: &str) -> Option<(&str, &str)> {
    let (name, resource) = url.strip_prefix("ply://plugin/")?.split_once('/')?;
    ply_plugin::validate_name(name).ok()?;
    if resource.is_empty()
        || resource.len() > 1024
        || !resource
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.~".contains(&c))
        || matches!(resource, "." | "..")
    {
        return None;
    }
    Some((name, resource))
}

#[cfg(feature = "plugins")]
pub(super) fn linked_plugin(url: &str) -> Option<View> {
    let (name, resource) = plugin_target(url)?;
    Some(View::Plugin(plugin::Plugin::new(plugin::Source {
        name: name.into(),
        state: json!({"resource":resource}),
    })))
}

pub(super) fn capabilities(mut req: Value) -> Value {
    req["dashboard_version"] = 1.into();
    req["clear_version"] = 1.into();
    req["rename_version"] = 1.into();
    req["close_version"] = 1.into();
    #[cfg(feature = "plugins")]
    {
        req["plugin_version"] = ply_plugin::VERSION.into();
    }
    req
}

impl View {
    pub fn from_saved(raw: Box<RawValue>) -> Self {
        #[cfg(feature = "plugins")]
        if let Some(plugin) = plugin::Plugin::restore(raw.get()) {
            return Self::Plugin(plugin);
        }
        Self::Unavailable(raw)
    }

    pub fn saved(&self) -> Option<Box<RawValue>> {
        match self {
            Self::Dashboard(_) | Self::File(_) | Self::Instructions(_) => None,
            #[cfg(feature = "plugins")]
            Self::Plugin(plugin) => Some(serde_json::value::to_raw_value(&plugin.source).unwrap()),
            Self::Unavailable(raw) => Some(raw.clone()),
        }
    }

    pub fn dashboard_path(&self) -> Option<&str> {
        match self {
            Self::Dashboard(d) => Some(&d.path),
            _ => None,
        }
    }

    pub fn details(&self, cx: &App) -> Div {
        let label: String = match self {
            Self::Dashboard(d) => return d.details(),
            Self::File(f) => f.path.clone(),
            Self::Instructions(e) => return e.details(cx),
            #[cfg(feature = "plugins")]
            Self::Plugin(p) => p.source.name.clone(),
            Self::Unavailable(_) => "Unavailable".into(),
        };
        div().min_w_0().truncate().text_color(rgb(DIM)).child(label)
    }

    pub fn draw(&self, id: usize, _online: bool, cx: &mut Context<Preview>) -> Div {
        match self {
            Self::Dashboard(d) => d.draw(id, cx),
            Self::File(f) => f.draw(id, cx),
            Self::Instructions(e) => e.draw(id, cx),
            #[cfg(feature = "plugins")]
            Self::Plugin(p) => p.draw(id, _online, cx),
            Self::Unavailable(_) => div()
                .p(unit(10.))
                .text_color(rgb(DIM))
                .child("Plugin disabled or saved state invalid"),
        }
    }

    pub fn waiting_for_content(&self) -> bool {
        match self {
            Self::Dashboard(d) => d.waiting_for_content(),
            Self::File(f) => f.content.is_none(),
            Self::Instructions(e) => e.waiting_for_content(),
            #[cfg(feature = "plugins")]
            Self::Plugin(p) => p.waiting_for_content(),
            Self::Unavailable(_) => false,
        }
    }
}

impl Pane {
    pub(super) fn open_view(&mut self, view: View) {
        self.title = match &view {
            View::File(f) => f.path.rsplit('/').next().unwrap_or("File"),
            View::Instructions(e) => e.title(),
            View::Dashboard(_) => "Dashboard",
            _ => "Plugin",
        }
        .into();
        self.view = Some(view);
    }

    pub(super) fn dashboard_path(&self) -> Option<&str> {
        self.view.as_ref()?.dashboard_path()
    }

    pub(super) fn dashboard_mut(&mut self) -> Option<&mut dashboard::Dashboard> {
        match self.view.as_mut()? {
            View::Dashboard(d) => Some(d),
            _ => None,
        }
    }
}

impl Preview {
    pub(super) fn refresh_views(&mut self, _cx: &mut Context<Self>) {
        let mut instructions = Vec::new();
        #[cfg(feature = "plugins")]
        let mut hidden = Vec::new();
        for (&id, pane) in &mut self.panes {
            let Some(view) = &mut pane.view else { continue };
            let visible = self.rects.iter().any(|&(pane, _)| pane == id);
            match (view, visible) {
                (View::File(f), true) if self.online => f.load(self.target, id, _cx),
                (View::Instructions(e), true) if self.online && e.needs_load() => {
                    instructions.push(id);
                }
                (View::Dashboard(d), true) if self.online => d.request(id, &self.tx),
                #[cfg(feature = "plugins")]
                (View::Plugin(p), false) => hidden.push(p),
                #[cfg(feature = "plugins")]
                (View::Plugin(p), true) if self.online => p.refresh(self.target, id, _cx),
                _ => {}
            }
        }
        #[cfg(feature = "plugins")]
        plugin::park_hidden(hidden);
        for id in instructions {
            self.load_instructions(id, _cx);
        }
    }

    pub(super) fn open_adjacent(
        &mut self,
        source: usize,
        view: View,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tabs[self.current].focus = source;
        let id = self.split_pane(true, cx);
        self.panes.get_mut(&id).unwrap().open_view(view);
        self.focus_pane(id, window, cx);
        self.save_workspace(cx);
    }

    pub(super) fn place_view(&mut self, data: &Value, cx: &mut App) -> Option<usize> {
        let view = if let Some(path) = data["dashboard"].as_str() {
            if let Some((&id, _)) = self
                .panes
                .iter()
                .find(|(_, p)| p.dashboard_path() == Some(path))
            {
                return Some(id);
            }
            View::Dashboard(dashboard::Dashboard::new(path.into()))
        } else {
            #[cfg(feature = "plugins")]
            {
                View::Plugin(plugin::Plugin::new(plugin::Source {
                    name: data["plugin"].as_str()?.into(),
                    state: Value::Null,
                }))
            }
            #[cfg(not(feature = "plugins"))]
            return None;
        };
        let id = self.new_pane(cx);
        self.panes.get_mut(&id).unwrap().open_view(view);
        Some(id)
    }
}
