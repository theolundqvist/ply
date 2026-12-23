use super::{DIM, FG, Preview, RULE, attachments, chat::MONO, remote, unit};
use crate::target::Target;
use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use gpui::{
    App, Context, Div, RenderImage, SharedString, Stateful, SvgRenderer, SvgSize, WeakEntity,
    canvas, div, img, prelude::*, px, rgb, size,
};
use image::{AnimationDecoder, ImageDecoder, codecs::gif::GifDecoder};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
};
use tempfile::TempPath;

const FILE_LIMIT: u64 = 512 * 1024 * 1024;
const EDGE: u32 = 1600;
const PREVIEW_HEIGHT: f32 = 320.;

// A completion only redraws the owning Preview. Sharing its limit with another
// workspace could leave that workspace's visible cards idle indefinitely.
#[derive(Default)]
struct LoadingImages(BTreeMap<gpui::EntityId, usize>);
impl gpui::Global for LoadingImages {}

impl LoadingImages {
    fn start(&mut self, view: gpui::EntityId) -> bool {
        let active = self.0.entry(view).or_default();
        if *active >= 3 {
            return false;
        }
        *active += 1;
        true
    }

    fn finish(&mut self, view: gpui::EntityId) {
        let active = self.0.get_mut(&view).unwrap();
        *active -= 1;
        if *active == 0 {
            self.0.remove(&view);
        }
    }
}

#[derive(Clone, Copy)]
struct ImageSlot {
    width: f32,
    ratio: f32,
}

impl ImageSlot {
    fn new((width, height): (u32, u32), thumbnail: bool, vector: bool) -> Self {
        let ratio = width as f32 / height as f32;
        let limit = if thumbnail {
            256_f32.min(144. * ratio)
        } else {
            (EDGE as f32).min(PREVIEW_HEIGHT * ratio)
        };
        Self {
            width: if vector {
                limit
            } else {
                limit.min(width as f32)
            },
            ratio,
        }
    }

    fn decode_edge(self, vector: bool) -> u32 {
        // GPUI takes a width for SVGs, but the raster decoder fits the longest edge.
        let edge = if vector {
            self.width
        } else {
            self.width.max(self.width / self.ratio)
        };
        ((edge * 2.).ceil() as u32).clamp(1, EDGE)
    }

    fn draw(
        self,
        card: Stateful<Div>,
        thumbnail: bool,
        image: Option<&Arc<RenderImage>>,
        id: usize,
    ) -> Stateful<Div> {
        let picture = image.map(|image| {
            img(image.clone())
                .id(("media", id))
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
        });
        if thumbnail {
            return card
                .w(px(self.width + 2.))
                .max_w(gpui::relative(1.))
                .h(px(self.width / self.ratio + 2.))
                .children(picture);
        }
        card.max_w(px(self.width.max(160.) + 2.)).child(
            div()
                .relative()
                .flex_none()
                .self_center()
                .w_full()
                .max_w(px(self.width))
                .aspect_ratio(self.ratio)
                .children(picture),
        )
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Image(&'static str),
    Video(&'static str),
    Audio(&'static str),
    Pdf,
    Html,
    Csv,
}

impl Kind {
    fn identify(mime: &str, name: &str) -> Option<Self> {
        let mime = mime.split(';').next()?.trim();
        if mime.eq_ignore_ascii_case("text/html") {
            return Some(Self::Html);
        }
        let ext;
        let format = if mime.is_empty() || mime == "application/octet-stream" {
            ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
            ext.as_str()
        } else {
            mime
        };
        Some(match format {
            "video/mp4" | "mp4" | "m4v" => Self::Video("mp4"),
            "video/quicktime" | "mov" => Self::Video("mov"),
            "video/webm" | "webm" => Self::Video("webm"),
            "audio/wav" | "audio/x-wav" | "wav" => Self::Audio("wav"),
            "audio/mpeg" | "audio/mp3" | "mp3" => Self::Audio("mp3"),
            "audio/mp4" | "m4a" => Self::Audio("m4a"),
            "audio/aac" | "aac" => Self::Audio("aac"),
            "audio/flac" | "flac" => Self::Audio("flac"),
            "audio/ogg" | "ogg" => Self::Audio("ogg"),
            "application/pdf" | "pdf" => Self::Pdf,
            "html" | "htm" => Self::Html,
            "text/csv" | "csv" => Self::Csv,
            "png" => Self::Image("png"),
            "jpg" | "jpeg" => Self::Image("jpg"),
            "gif" => Self::Image("gif"),
            "webp" => Self::Image("webp"),
            "svg" => Self::Image("svg"),
            mime => Self::Image(gpui::ImageFormat::from_mime_type(mime)?.extension()),
        })
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Image(ext) | Self::Audio(ext) | Self::Video(ext) => ext,
            Self::Pdf => "pdf",
            Self::Html => "html",
            Self::Csv => "csv",
        }
    }
}

enum Source {
    Remote(Target, String),
    Inline(String),
    Cached(Arc<TempPath>),
    Original(Arc<remote::Original>),
}

enum Content {
    Preview(Arc<RenderImage>, Arc<remote::Original>),
    Image(Arc<RenderImage>),
    Csv(SharedString),
    Native,
}

struct Loaded {
    file: Arc<TempPath>,
    content: Content,
}

enum State {
    Idle,
    Loading,
    Ready(Loaded),
    Failed(SharedString),
}

#[derive(Default)]
enum Download {
    #[default]
    Idle,
    Saving,
    Saved(SharedString),
    Failed(SharedString),
}

#[derive(Clone)]
pub struct Artifact {
    name: SharedString,
    source: Option<Arc<Source>>,
    kind: Option<Kind>,
    document: Option<SharedString>,
    dimensions: Option<(u32, u32)>,
    state: Rc<RefCell<State>>,
    download: Rc<RefCell<Download>>,
}

impl Artifact {
    pub fn new(target: Target, data: &Value) -> Self {
        let path = data["path"].as_str().filter(|s| !s.is_empty());
        let name = data["name"]
            .as_str()
            .or_else(|| data["source"].as_str())
            .or(path)
            .and_then(|path| Path::new(path).file_name()?.to_str());
        let mime = data["mime"].as_str().unwrap_or_default();
        let source = data["data"]
            .as_str()
            .map(|encoded| Source::Inline(encoded.to_owned()))
            .or_else(|| path.map(|path| Source::Remote(target, path.to_owned())))
            .map(Arc::new);
        let kind = Kind::identify(mime, name.unwrap_or_default());
        let dimension = |key: &str| u32::try_from(data[key].as_u64()?).ok().filter(|n| *n > 0);
        let name = match (name, kind) {
            (Some(name), _) => name.to_owned(),
            (None, Some(kind)) => format!("Media.{}", kind.extension()),
            _ => "Media".into(),
        };
        Self {
            document: path
                .filter(|path| {
                    Path::new(path)
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| {
                            ["md", "markdown", "mdx"]
                                .iter()
                                .any(|e| ext.eq_ignore_ascii_case(e))
                        })
                })
                .map(|p| p.to_owned().into()),
            name: name.into(),
            source,
            kind,
            dimensions: dimension("width").zip(dimension("height")),
            state: Rc::new(RefCell::new(State::Idle)),
            download: Default::default(),
        }
    }

    fn load(&self, edge: u32, view: WeakEntity<Preview>, cx: &mut App) {
        let (Some(source), Some(kind)) = (self.source.as_ref(), self.kind) else {
            return;
        };
        let preview = matches!(&**source, Source::Remote(Target::Cloud, _))
            && (matches!(kind, Kind::Image("png" | "jpg"))
                || cfg!(target_os = "macos") && matches!(kind, Kind::Video("mp4" | "mov")));
        let visual = matches!(kind, Kind::Image(_)) || preview;
        if visual {
            // Leave overflow idle. The next completion repaints only the current viewport,
            // so a fling never queues downloads for all the rows it passes.
            if !cx.default_global::<LoadingImages>().start(view.entity_id()) {
                return;
            }
        }
        let source = source.clone();
        *self.state.borrow_mut() = State::Loading;
        let state = Rc::downgrade(&self.state);
        let svg = cx.svg_renderer();
        let work = cx
            .background_executor()
            .spawn(async move { source.load(kind, svg, edge, preview) });
        cx.spawn(async move |cx| {
            let result = work.await;
            if visual {
                cx.update(|cx| cx.global_mut::<LoadingImages>().finish(view.entity_id()));
            }
            if let Some(state) = state.upgrade() {
                #[cfg(target_os = "macos")]
                let html = result
                    .as_ref()
                    .ok()
                    .filter(|_| matches!(kind, Kind::Html))
                    .map(|loaded| loaded.file.clone());
                *state.borrow_mut() = match result {
                    Ok(loaded) => State::Ready(loaded),
                    Err(error) => State::Failed(error.to_string().into()),
                };
                let _ = view.update(cx, |_, cx| cx.notify());
                #[cfg(target_os = "macos")]
                if let Some(file) = html {
                    let image = cx
                        .background_executor()
                        .spawn(async move { attachments::quick_look(&file, EDGE) })
                        .await;
                    if let Some(image) = image
                        && let State::Ready(loaded) = &mut *state.borrow_mut()
                    {
                        loaded.content = Content::Image(image);
                        let _ = view.update(cx, |_, cx| cx.notify());
                    }
                }
            } else if visual {
                let _ = view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    fn download_source(&self) -> Option<Arc<Source>> {
        // Keep the exact file being played alive even if the card closes during Save As.
        match &*self.state.borrow() {
            State::Ready(loaded) => Some(Arc::new(match &loaded.content {
                Content::Preview(_, original) => Source::Original(original.clone()),
                _ => Source::Cached(loaded.file.clone()),
            })),
            _ => self.source.clone(),
        }
    }

    fn download(&self, cx: &mut Context<Preview>) {
        if matches!(*self.download.borrow(), Download::Saving) {
            return;
        }
        let Some(source) = self.download_source() else {
            return;
        };
        let home = std::env::home_dir().unwrap_or_default();
        let downloads = home.join("Downloads");
        let directory = if downloads.is_dir() {
            &downloads
        } else {
            &home
        };
        let prompt = cx.prompt_for_new_path(directory, Some(&self.name));
        let name = self.name.to_string();
        let state = self.download.clone();
        *state.borrow_mut() = Download::Saving;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move { source.save(&path).map(|_| Download::Idle) })
                        .await
                }
                Ok(Ok(None)) => Ok(Download::Idle),
                Ok(Err(err))
                    if err.to_string() == "macOS could not create the save dialog"
                        && downloads.is_absolute() =>
                {
                    cx.background_executor()
                        .spawn(async move {
                            source.save_download(&downloads, &name).map(|path| {
                                Download::Saved(format!("Saved to {}", path.display()).into())
                            })
                        })
                        .await
                }
                Ok(Err(err)) => Err(io::Error::other(err)),
                Err(err) => Err(io::Error::other(err)),
            };
            *state.borrow_mut() = match result {
                Ok(status) => status,
                Err(err) => Download::Failed(format!("Download failed: {err}").into()),
            };
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub fn draw(
        &self,
        pane: usize,
        sent: bool,
        cx: &mut Context<Preview>,
    ) -> impl IntoElement + use<> {
        let accent = crate::Theme::current(cx).accent();
        let id = Rc::as_ptr(&self.state) as usize;
        let mut card = div()
            .id(("artifact", id))
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(unit(7.))
            .border_1()
            .border_color(rgb(RULE))
            .bg(rgb(0x202020))
            .text_size(unit(13.))
            .line_height(unit(19.));
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(unit(10.))
            .px(unit(10.))
            .py(unit(5.))
            .text_color(rgb(DIM))
            .child(div().min_w_0().truncate().child(self.name.clone()));
        if let Some(path) = self.document.clone() {
            return card
                .child(header.child("Open Markdown"))
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(accent)))
                .on_click(cx.listener(move |view, _, w, cx| {
                    view.open_file(pane, Path::new(path.as_ref()).to_owned(), w, cx)
                }));
        }
        if self.source.is_none() {
            return card.child(header.child("Preview unavailable"));
        }
        let error_message = |error: &SharedString| {
            div()
                .px(unit(10.))
                .pb(unit(6.))
                .text_color(rgb(0xff9285))
                .child(error.clone())
        };
        let download = self.download.borrow();
        if let Download::Saved(message) = &*download {
            card = card.child(div().text_color(rgb(accent)).child(message.clone()));
        }
        let Some(kind) = self.kind else {
            if matches!(*download, Download::Saving) {
                return card.child(header.child("Downloading…"));
            }
            let artifact = self.clone();
            card = card
                .child(header.child(div().flex_none().text_color(rgb(accent)).child("Download")))
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(accent)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    artifact.download(cx);
                }));
            if let Download::Failed(error) = &*download {
                card = card.child(error_message(error));
            }
            return card;
        };
        let thumbnail = sent && matches!(kind, Kind::Image(_));
        let vector = matches!(kind, Kind::Image("svg"));
        let slot = matches!(kind, Kind::Image(_)).then(|| {
            let fallback = if thumbnail { (256, 144) } else { (320, 160) };
            ImageSlot::new(self.dimensions.unwrap_or(fallback), thumbnail, vector)
        });
        let edge = slot.map_or(EDGE, |slot| slot.decode_edge(vector));
        match &*self.state.borrow() {
            state @ (State::Idle | State::Loading) => {
                if matches!(state, State::Idle) {
                    let artifact = self.clone();
                    let view = cx.weak_entity();
                    card = card.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                if bounds.intersects(&window.content_mask().bounds) {
                                    artifact.load(edge, view, cx);
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    );
                }
                if let Some(slot) = slot {
                    let card = slot.draw(card, thumbnail, None, id);
                    return if thumbnail {
                        card
                    } else {
                        card.child(header.child(div().flex_none().child("Loading…")))
                    };
                }
                card.child(header.child("Loading…"))
                    .when(!matches!(kind, Kind::Audio(_)), |d| {
                        d.child(div().h(unit(160.)))
                    })
            }
            State::Failed(error) => {
                let artifact = self.clone();
                card = card
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        *artifact.state.borrow_mut() = State::Idle;
                        cx.notify();
                    }));
                let retry = header.child(div().flex_none().text_color(rgb(accent)).child("Retry"));
                if let Some(slot) = slot {
                    let message = div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .child(error_message(error));
                    let card = slot.draw(card, thumbnail, None, id);
                    return if thumbnail {
                        card.child(message.child(retry))
                    } else {
                        card.child(message).child(retry)
                    };
                }
                card.child(retry).child(error_message(error))
            }
            State::Ready(loaded) => {
                let artifact = self.clone();
                let action = match kind {
                    Kind::Video(_) => "Play video",
                    Kind::Audio(_) => "Play audio",
                    _ => "Preview",
                };
                card = card
                    .cursor_pointer()
                    .hover(|d| d.border_color(rgb(accent)))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        let state = artifact.state.borrow();
                        let State::Ready(loaded) = &*state else {
                            return;
                        };
                        if matches!(kind, Kind::Pdf | Kind::Html) {
                            open_document(loaded.file.clone(), kind, cx);
                            return;
                        }
                        use super::viewer::Viewer;
                        let viewer = match (&loaded.content, kind) {
                            #[cfg(target_os = "macos")]
                            (Content::Preview(_, original), Kind::Video(_)) => {
                                Viewer::stream(artifact.name.clone(), original.clone(), w, cx)
                            }
                            (_, Kind::Video(_) | Kind::Audio(_)) => Viewer::play(
                                artifact.name.clone(),
                                loaded.file.clone(),
                                matches!(kind, Kind::Video(_)),
                                w,
                                cx,
                            ),
                            (Content::Preview(image, _), Kind::Image(format))
                            | (Content::Image(image), Kind::Image(format)) => {
                                let size = image.size(0);
                                if matches!(loaded.content, Content::Preview(..))
                                    || edge < EDGE
                                        && (vector
                                            || i32::from(size.width).max(i32::from(size.height))
                                                >= edge as i32)
                                {
                                    enlarge(artifact.clone(), format, image.clone(), cx);
                                }
                                Ok(Viewer::Image(image.clone(), Default::default()))
                            }
                            (Content::Csv(text), _) => {
                                Ok(Viewer::Text(artifact.name.clone(), text.clone()))
                            }
                            _ => return,
                        };
                        match viewer {
                            Ok(viewer) => v.viewer = Some(viewer),
                            Err(e) => v.error = Some(e.to_string().into()),
                        }
                        cx.notify();
                    }));
                card = match &loaded.content {
                    Content::Image(image) | Content::Preview(image, _) => {
                        let slot = slot.unwrap_or_else(|| {
                            let size = image.size(0);
                            ImageSlot::new((size.width.into(), size.height.into()), false, false)
                        });
                        let card = slot.draw(card, thumbnail, Some(image), id);
                        if thumbnail {
                            return card;
                        }
                        if matches!(kind, Kind::Video(_)) {
                            card.max_w(px(slot.width.max(260.) + 2.))
                        } else {
                            card
                        }
                    }
                    Content::Csv(text) => card.child(
                        div()
                            .px(unit(10.))
                            .pt(unit(6.))
                            .font_family(MONO)
                            .text_color(rgb(FG))
                            .child(text.clone()),
                    ),
                    Content::Native => card,
                };
                let mut actions = div()
                    .flex()
                    .flex_none()
                    .gap(unit(14.))
                    .text_color(rgb(accent))
                    .child(action);
                if matches!(kind, Kind::Video(_)) {
                    let artifact = self.clone();
                    let saving = matches!(*download, Download::Saving);
                    actions = actions.child(
                        div()
                            .id(("download", id))
                            .when(saving, |d| d.text_color(rgb(DIM)))
                            .hover(|d| d.underline())
                            .child(if saving { "Downloading…" } else { "Download" })
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                artifact.download(cx);
                            })),
                    );
                }
                card = card.child(header.child(actions));
                if let Download::Failed(error) = &*download {
                    card = card.child(error_message(error));
                }
                card
            }
        }
    }
}

impl Source {
    // A failed native panel gives no overwrite consent. Publish atomically under a free name.
    fn save_download(&self, directory: &Path, name: &str) -> io::Result<std::path::PathBuf> {
        let name = Path::new(name)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.starts_with('.'))
            .unwrap_or("download");
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        self.write_to(&mut file, FILE_LIMIT)?;
        for i in 0..1000 {
            let path = if i == 0 {
                directory.join(name)
            } else {
                directory.join(format!("{i}-{name}"))
            };
            match file.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => file = e.file,
                Err(e) => return Err(e.error),
            }
        }
        Err(io::Error::other("No free filename in Downloads"))
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Invalid save path"))?;
        // Only replace the chosen file once the complete transfer has succeeded.
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        self.write_to(&mut file, FILE_LIMIT)?;
        file.persist(path)?;
        Ok(())
    }

    fn write_to(&self, file: &mut impl io::Write, limit: u64) -> io::Result<()> {
        match self {
            Source::Remote(target, path) => {
                remote::media(*target, path, file, limit, false, None)?;
            }
            Source::Original(original) => original.send(0, original.size, file)?,
            Source::Inline(encoded) => {
                let reader = DecoderReader::new(encoded.as_bytes(), &STANDARD);
                copy_limited(reader, file, limit)?;
            }
            Source::Cached(path) => copy_limited(File::open(&**path)?, file, limit)?,
        }
        Ok(())
    }

    fn load(&self, kind: Kind, svg: SvgRenderer, edge: u32, preview: bool) -> io::Result<Loaded> {
        let mut file = tempfile::Builder::new()
            .prefix("ply-")
            .suffix(&format!(".{}", kind.extension()))
            .tempfile()?;
        let limit = match kind {
            Kind::Image("svg") => 16 * 1024 * 1024,
            Kind::Image(_) => 96 * 1024 * 1024,
            _ => FILE_LIMIT,
        };
        if preview
            && let Source::Remote(Target::Cloud, path) = self
            && remote::host()?.is_some()
        {
            if let Some(original) =
                remote::media(Target::Cloud, path, &mut file, limit, true, None)?
            {
                let image = decode(file.path(), "webp", svg, edge)?;
                return Ok(Loaded {
                    file: Arc::new(file.into_temp_path()),
                    content: Content::Preview(image, Arc::new(original)),
                });
            }
        } else {
            self.write_to(&mut file, limit)?;
        }
        let file = file.into_temp_path();
        let content = match kind {
            Kind::Image(format) => Content::Image(decode(&file, format, svg, edge)?),
            Kind::Csv => {
                let mut bytes = Vec::new();
                File::open(&file)?.take(8192).read_to_end(&mut bytes)?;
                let rows = String::from_utf8_lossy(&bytes)
                    .lines()
                    .take(12)
                    .collect::<Vec<_>>()
                    .join("\n");
                Content::Csv(rows.into())
            }
            Kind::Pdf | Kind::Video(_) => {
                poster(&file, kind).map_or(Content::Native, Content::Image)
            }
            Kind::Audio(_) | Kind::Html => Content::Native,
        };
        Ok(Loaded {
            file: Arc::new(file),
            content,
        })
    }
}

fn copy_limited(reader: impl Read, file: &mut impl io::Write, limit: u64) -> io::Result<()> {
    if io::copy(&mut reader.take(limit + 1), file)? > limit {
        return Err(io::Error::other("File exceeds size limit"));
    }
    Ok(())
}

fn enlarge(
    artifact: Artifact,
    format: &'static str,
    preview: Arc<RenderImage>,
    cx: &mut Context<Preview>,
) {
    let svg = cx.svg_renderer();
    let Some(source) = artifact.download_source() else {
        return;
    };
    let work = cx.background_executor().spawn(async move {
        if let Source::Cached(file) = &*source {
            Ok(Loaded {
                file: file.clone(),
                content: Content::Image(decode(file, format, svg, EDGE)?),
            })
        } else {
            source.load(Kind::Image(format), svg, EDGE, false)
        }
    });
    cx.spawn(async move |view, cx| {
        let result = work.await;
        let _ = view.update(cx, |v, cx| {
            if let Some(super::viewer::Viewer::Image(current, _)) = &mut v.viewer
                && Arc::ptr_eq(current, &preview)
            {
                match result {
                    Ok(loaded) => {
                        if let Content::Image(image) = &loaded.content {
                            *current = image.clone();
                            *artifact.state.borrow_mut() = State::Ready(loaded);
                        }
                    }
                    Err(error) => v.error = Some(error.to_string().into()),
                }
                cx.notify();
            }
        });
    })
    .detach();
}

fn decode(path: &Path, format: &str, svg: SvgRenderer, edge: u32) -> io::Result<Arc<RenderImage>> {
    match format {
        "svg" => {
            let bytes = std::fs::read(path)?;
            let tree = svg.parse_svg(&bytes).map_err(io::Error::other)?;
            let edge = (edge as i32).into();
            svg.render_parsed(&tree, SvgSize::Size(size(edge, edge)))
                .map_err(io::Error::other)
        }
        "gif" => animation(File::open(path)?, edge),
        _ => attachments::raster_preview(BufReader::new(File::open(path)?), edge)
            .ok_or_else(|| io::Error::other("Unable to decode image")),
    }
}

fn animation(file: File, edge: u32) -> io::Result<Arc<RenderImage>> {
    let decoder = GifDecoder::new(BufReader::new(file)).map_err(io::Error::other)?;
    let budget = 96 * 1024 * 1024 / decoder.total_bytes().max(1);
    let mut frames = Vec::new();
    for frame in decoder.into_frames().take(budget as usize) {
        let mut frame = frame.map_err(io::Error::other)?;
        if frame.buffer().width().max(frame.buffer().height()) > edge {
            let delay = frame.delay();
            let pixels = image::DynamicImage::ImageRgba8(frame.into_buffer())
                .thumbnail(edge, edge)
                .into_rgba8();
            frame = image::Frame::from_parts(pixels, 0, 0, delay);
        }
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        frames.push(frame);
    }
    if frames.is_empty() {
        return Err(io::Error::other("No displayable GIF frames"));
    }
    Ok(Arc::new(RenderImage::new(frames)))
}

#[cfg(target_os = "macos")]
fn poster(path: &Path, _: Kind) -> Option<Arc<RenderImage>> {
    attachments::quick_look(path, EDGE)
}

#[cfg(not(target_os = "macos"))]
fn poster(path: &Path, kind: Kind) -> Option<Arc<RenderImage>> {
    let mut command = if matches!(kind, Kind::Pdf) {
        let mut command = Command::new("/usr/bin/pdftoppm");
        command
            .args(["-singlefile", "-png", "-scale-to"])
            .arg(EDGE.to_string())
            .arg(path);
        command
    } else {
        let mut command = Command::new("/usr/bin/ffmpeg");
        command
            .args(["-nostdin", "-protocol_whitelist", "file,pipe", "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                "scale=1200:-2",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "pipe:1",
            ]);
        command
    };
    let output = command.stderr(Stdio::null()).output().ok()?;
    attachments::raster_preview(io::Cursor::new(output.stdout), EDGE)
}

fn open_document(file: Arc<TempPath>, kind: Kind, cx: &mut Context<Preview>) {
    let work = cx.background_executor().spawn(async move {
        #[cfg(target_os = "macos")]
        let mut command = if matches!(kind, Kind::Html) {
            Command::new("/usr/bin/open")
        } else {
            let mut command = Command::new("/usr/bin/qlmanage");
            command.arg("-p");
            command
        };
        #[cfg(not(target_os = "macos"))]
        let mut command = Command::new("/usr/bin/xdg-open");
        command
            .arg(&**file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    });
    cx.spawn(async move |view, cx| {
        if !matches!(work.await, Ok(status) if status.success()) {
            let _ = view.update(cx, |v, cx| {
                v.error = Some(
                    format!("Could not open {} preview", kind.extension().to_uppercase()).into(),
                );
                cx.notify();
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn visible_images_in_one_workspace_cannot_starve_the_other() {
        let mut loading = LoadingImages::default();
        let cloud = gpui::EntityId::from(1);
        let local = gpui::EntityId::from(2);
        for _ in 0..3 {
            assert!(loading.start(cloud));
        }
        assert!(!loading.start(cloud));
        assert!(loading.start(local));
        loading.finish(local);
        assert!(!loading.start(cloud));
        for _ in 0..3 {
            loading.finish(cloud);
        }
        assert!(loading.0.is_empty());
    }

    #[test]
    fn downloads_keep_their_source_host_even_for_identical_paths() {
        let data = json!({"path":"/tmp/result.bin"});
        let source = |target| Artifact::new(target, &data).download_source().unwrap();
        let cloud = source(Target::Cloud);
        let local = source(Target::ThisMac);
        assert!(matches!(&*cloud, Source::Remote(Target::Cloud, _)));
        assert!(matches!(&*local, Source::Remote(Target::ThisMac, _)));
    }

    #[test]
    fn unpreviewable_file_retains_snapshot_and_original_name() {
        let artifact = Artifact::new(
            Target::Cloud,
            &json!({
                "source": "/host/Ply.certSigningRequest",
                "path": "/media/abc.certSigningRequest",
                "mime": "application/octet-stream"
            }),
        );
        assert_eq!(artifact.name.as_ref(), "Ply.certSigningRequest");
        assert!(artifact.kind.is_none());
        assert!(
            matches!(artifact.source.as_deref(), Some(Source::Remote(Target::Cloud, path)) if path == "/media/abc.certSigningRequest")
        );
    }

    #[test]
    fn video_download_uses_the_playable_file_even_after_the_card_closes() {
        let artifact = Artifact::new(
            Target::Cloud,
            &json!({
                "source": "/host/Demo recording.mp4",
                "path": "/media/removed.mp4",
                "mime": "video/mp4"
            }),
        );
        let file = tempfile::NamedTempFile::new().unwrap().into_temp_path();
        let bytes = b"\0\xfforiginal video";
        std::fs::write(&file, bytes).unwrap();
        *artifact.state.borrow_mut() = State::Ready(Loaded {
            file: Arc::new(file),
            content: Content::Native,
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(artifact.name.as_ref());
        let download = artifact.download_source().unwrap();
        drop(artifact);
        download.save(&path).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("Demo recording.mp4")).unwrap(),
            bytes
        );
        assert!(download.write_to(&mut io::sink(), 2).is_err());
    }

    #[test]
    fn download_without_panel_stays_in_downloads_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("file.command");
        std::fs::write(&original, "old").unwrap();
        let source = Source::Inline("AP8B".into());
        let saved = source.save_download(dir.path(), "../file.command").unwrap();
        assert_eq!(saved, dir.path().join("1-file.command"));
        assert_eq!(std::fs::read(saved).unwrap(), [0, 255, 1]);
        assert_eq!(std::fs::read(original).unwrap(), b"old");
        assert!(
            Source::Inline("not base64".into())
                .save_download(dir.path(), "bad")
                .is_err()
        );
        assert!(!dir.path().join("bad").exists());
    }

    #[test]
    fn download_saves_raw_bytes_and_preserves_existing_file_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        let artifact = Artifact::new(Target::Cloud, &json!({"name":"file.bin", "data":"AP8B"}));
        let source = artifact.source.unwrap();
        source.save(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), [0, 255, 1]);
        assert!(Source::Inline("not base64".into()).save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), [0, 255, 1]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(source.write_to(&mut io::sink(), 2).is_err());
    }
}
