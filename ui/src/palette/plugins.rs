use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    sync::Arc,
};

#[derive(Default)]
pub(crate) struct PluginCatalog {
    pub(super) entries: Option<Result<Vec<Arc<Listing>>, String>>,
    loading: Option<Task<()>>,
    installed: HashSet<String>,
}

impl PluginCatalog {
    // Routing must work before thumbnails load, and even for hosts with no gallery.
    pub(crate) fn connected(names: &Value) -> Self {
        Self {
            installed: rows(names)
                .iter()
                .take(1024)
                .filter_map(Value::as_str)
                .filter(|name| ply_plugin::validate_name(name).is_ok())
                .map(str::to_owned)
                .collect(),
            ..Self::default()
        }
    }

    pub(crate) fn installed(&self, name: &str) -> bool {
        self.entries
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(|entries| entries.iter().find(|entry| entry.name == name))
            .map_or_else(|| self.installed.contains(name), |entry| entry.installed)
    }
}

struct Thumbnail {
    digest: String,
    image: Arc<RenderImage>,
}

fn thumbnail(bytes: Vec<u8>) -> Option<Thumbnail> {
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let image = attachments::raster_preview(Cursor::new(bytes), 600)?;
    Some(Thumbnail { digest, image })
}

fn local_previews() -> HashMap<String, Arc<Thumbnail>> {
    let root = if cfg!(target_os = "macos") {
        let Some(home) = std::env::var_os("HOME") else {
            return HashMap::new();
        };
        std::path::PathBuf::from(home).join("Library/Caches/Ply/source/plugins")
    } else {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins")
    };
    let Ok(dirs) = std::fs::read_dir(root) else {
        return HashMap::new();
    };
    dirs.flatten()
        .filter_map(|dir| {
            let name = dir.file_name().into_string().ok()?;
            ply_plugin::validate_name(&name).ok()?;
            let path = dir.path().join("preview.png");
            let meta = path.symlink_metadata().ok()?;
            if !dir.file_type().ok()?.is_dir() || !meta.is_file() || meta.len() > 1024 * 1024 {
                return None;
            }
            Some((name, Arc::new(thumbnail(std::fs::read(path).ok()?)?)))
        })
        .collect()
}

pub(super) struct Listing {
    pub title: String,
    pub byline: String,
    pub description: String,
    pub prompt: String,
    pub installed: bool,
    name: String,
    preview: Arc<Thumbnail>,
}

impl Listing {
    pub(super) fn image(&self) -> Arc<RenderImage> {
        self.preview.image.clone()
    }
}

impl Preview {
    pub(crate) fn load_plugins(&mut self, cx: &mut Context<Self>) {
        if self.plugin_catalog.loading.is_some() {
            return;
        }
        let cached = self
            .plugin_catalog
            .entries
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|items| {
                items
                    .iter()
                    .map(|p| (p.name.clone(), p.preview.clone()))
                    .collect()
            });
        let target = self.target;
        let loading = cx.background_executor().spawn(async move {
            let mut previews = cached.unwrap_or_else(local_previews);
            let mut known = json!({});
            for (name, preview) in &previews {
                known[name] = preview.digest.as_str().into();
            }
            let data =
                remote::metadata(target, json!({"op":"plugin-catalog","previews":known})).await?;
            rows(&data)
                .iter()
                .map(|item| {
                    let name = s(&item["name"]);
                    ply_plugin::validate_name(name)?;
                    let preview = match item["preview"].as_str() {
                        Some(data) => STANDARD.decode(data).ok().and_then(thumbnail).map(Arc::new),
                        None => previews.remove(name),
                    }
                    .ok_or_else(|| format!("Invalid preview for {name}"))?;
                    let authors = s(&item["authors"]);
                    let mut byline = if authors.is_empty() {
                        name.to_owned()
                    } else {
                        authors.to_owned()
                    };
                    if let Some(version) = item["version"].as_str() {
                        byline.push_str(" · v");
                        byline.push_str(version);
                    }
                    Ok(Arc::new(Listing {
                        title: s(&item["title"]).into(),
                        byline,
                        description: s(&item["description"]).into(),
                        prompt: s(&item["prompt"]).into(),
                        installed: item["installed"] == true,
                        name: name.into(),
                        preview,
                    }))
                })
                .collect::<Result<Vec<_>, String>>()
        });
        self.plugin_catalog.loading = Some(cx.spawn(async move |view, cx| {
            let result = loading.await;
            let _ = view.update(cx, |v, cx| {
                v.plugin_catalog.loading = None;
                v.plugin_catalog.entries = Some(result);
                if v.panel.as_ref().is_some_and(Palette::is_plugins) {
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn install_plugin(&mut self, prompt: String, cx: &mut Context<Self>) {
        let focus = self.tabs[self.current].focus;
        let id = if self.panes[&focus].blank(cx) {
            focus
        } else {
            self.split_pane(true, cx)
        };
        self.panes[&id].input.update(cx, |field, cx| {
            let end = prompt.len();
            field.restore(prompt, end..end, false, Vec::new(), cx);
        });
        self.submit(cx);
    }
}

#[::core::prelude::v1::test]
fn installed_plugins_do_not_require_a_gallery() {
    let catalog = PluginCatalog::connected(&json!(["pr-cockpit", "../invalid", 7]));
    assert!(catalog.installed("pr-cockpit"));
    assert!(!catalog.installed("../invalid"));
    assert!(!PluginCatalog::connected(&Value::Null).installed("pr-cockpit"));
}
