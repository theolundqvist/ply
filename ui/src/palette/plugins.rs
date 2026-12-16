use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{io::Cursor, sync::Arc};

pub(super) struct Listing {
    pub title: String,
    pub byline: String,
    pub description: String,
    pub prompt: String,
    pub installed: bool,
    pub image: Arc<RenderImage>,
}

impl Preview {
    pub(super) fn load_plugins(&mut self, cx: &mut Context<Self>) {
        let menu = self.panel.as_mut().unwrap();
        let target = menu.input.entity_id();
        let loading = cx.background_executor().spawn(async move {
            let data = remote::metadata(json!({"op":"plugin-catalog"})).await?;
            rows(&data)
                .iter()
                .map(|item| {
                    let name = s(&item["name"]);
                    ply_plugin::validate_name(name)?;
                    let image = STANDARD
                        .decode(s(&item["preview"]))
                        .ok()
                        .and_then(|bytes| attachments::raster_preview(Cursor::new(bytes), 600))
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
                        image,
                    }))
                })
                .collect::<Result<Vec<_>, String>>()
        });
        menu.search = Some(cx.spawn(async move |view, cx| {
            let result = loading.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(menu) = &mut v.panel
                    && menu.input.entity_id() == target
                {
                    menu.catalog = Some(result);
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
