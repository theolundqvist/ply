use super::*;
use std::path::{Path, PathBuf};

// Markdown destinations only. Never hand a file URL to the desktop OS.
pub(crate) fn file_link(url: &str) -> Option<PathBuf> {
    let raw = url.split(['#', '?']).next()?;
    if raw.starts_with("//") || raw.contains('\\') {
        return None;
    }
    let path = if raw.starts_with("file:///") || raw.starts_with("file://localhost/") {
        url::Url::parse(raw).ok()?.to_file_path().ok()?
    } else {
        if raw.split('/').next()?.contains(':') {
            return None;
        }
        PathBuf::from(
            percent_encoding::percent_decode_str(raw)
                .decode_utf8()
                .ok()?
                .as_ref(),
        )
    };
    let name = path.to_str()?;
    if name.chars().any(char::is_control)
        || name.starts_with("//")
        || name.ends_with('/')
        || path.file_name().is_none()
    {
        return None;
    }
    Some(path)
}

pub(crate) struct Document {
    pub path: String,
    pub content: Option<Result<Block, String>>,
    loading: Option<Task<()>>,
}

impl View {
    pub(crate) fn file(path: String) -> Self {
        Self::File(Box::new(Document {
            path,
            content: None,
            loading: None,
        }))
    }
}

impl Pane {
    pub(crate) fn file_path(&self) -> Option<&str> {
        if let View::File(file) = self.view.as_ref()? {
            Some(&file.path)
        } else {
            None
        }
    }
}

impl Preview {
    pub(crate) fn open_file(
        &mut self,
        source: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[self.current];
        if !tab.tree.contains(source) {
            return;
        }
        let pane = &self.panes[&source];
        let base = pane
            .file_path()
            .and_then(|p| Path::new(p).parent())
            .unwrap_or_else(|| Path::new(pane.agent_cwd.as_deref().unwrap_or(&tab.cwd)));
        let path = if path.starts_with("~") {
            path
        } else {
            base.join(path)
        };
        let path = path.to_string_lossy().into_owned();
        tab.focus = source;
        let id = self.split_pane(true, cx);
        self.panes.get_mut(&id).unwrap().open_view(View::file(path));
        self.focus_pane(id, window, cx);
        self.save_workspace(cx);
    }
}

impl Document {
    pub(crate) fn block_mut(&mut self) -> Option<&mut Block> {
        self.content.as_mut()?.as_mut().ok()
    }

    pub fn load(&mut self, id: usize, cx: &mut Context<Preview>) {
        if self.loading.is_some() || self.content.is_some() {
            return;
        }
        let path = self.path.clone();
        self.loading = Some(cx.spawn(async move |view, cx| {
            let result = remote::metadata(json!({"op":"file-read","path":path})).await;
            let _ = view.update(cx, |v, cx| {
                let Some(View::File(file)) = v.panes.get_mut(&id).and_then(|p| p.view.as_mut())
                else {
                    return;
                };
                file.content = Some(result.and_then(|data| {
                    let text = data.as_str().ok_or("Invalid file response")?;
                    let markdown = Path::new(&path)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| {
                            matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx")
                        });
                    Ok(Block::new(
                        if markdown {
                            "markdown-file"
                        } else {
                            "text-file"
                        },
                        text,
                    ))
                }));
                file.loading = None;
                cx.notify();
            });
        }));
    }

    pub fn draw(&self, id: usize, cx: &mut Context<Preview>) -> Div {
        let mut body = div()
            .id(("file", id))
            .size_full()
            .overflow_y_scroll()
            .px(unit(16.))
            .py(unit(10.));
        body = match &self.content {
            None => body.child("Loading…"),
            Some(Ok(block)) => body.child(block.draw(0, id, None, cx)),
            Some(Err(e)) => body.child(format!("Cannot open {}: {e}", self.path)),
        };
        div().flex_1().min_h_0().child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::{Path, file_link};
    #[test]
    fn host_paths_not_web_links_or_other_schemes() {
        for (url, expected) in [
            ("docs/plan%20A.md#top", "docs/plan A.md"),
            ("file:///tmp/one%20two.txt", "/tmp/one two.txt"),
            ("/tmp/foo.rs", "/tmp/foo.rs"),
            ("../notes.md", "../notes.md"),
            ("~/README.md", "~/README.md"),
        ] {
            assert_eq!(file_link(url).unwrap(), Path::new(expected));
        }
        for rejected in [
            "https://example.org",
            "pr://pr/test",
            "file://other/tmp/note",
            "//host/share",
            "#here",
            "javascript:alert",
            "file:///tmp/%00",
            "docs/",
        ] {
            assert!(file_link(rejected).is_none(), "{rejected}");
        }
    }
}
