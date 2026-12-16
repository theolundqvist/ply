use super::{ACCENT, DIM, FG, Preview, RULE, attachments, chat::MONO, remote, unit};
use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use gpui::{
    App, Context, RenderImage, SharedString, SvgRenderer, SvgSize, WeakEntity, canvas, div, img,
    prelude::*, rgb, size,
};
use image::{AnimationDecoder, ImageDecoder, codecs::gif::GifDecoder};
use serde_json::Value;
use std::{
    cell::RefCell,
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
};
use tempfile::TempPath;

const EDGE: u32 = 1600;
const PREVIEW_HEIGHT: f32 = 320.;

#[derive(Clone, Copy)]
enum Kind {
    Image(&'static str),
    Video(&'static str),
    Audio(&'static str),
    Pdf,
    Csv,
}

impl Kind {
    fn identify(mime: &str, name: &str) -> Option<Self> {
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
            Self::Csv => "csv",
        }
    }
}

enum Source {
    Remote(String),
    Inline(String),
}

struct Media {
    kind: Kind,
    source: Source,
}

enum Content {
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

#[derive(Clone)]
pub struct Artifact {
    name: SharedString,
    media: Option<Arc<Media>>,
    document: Option<SharedString>,
    state: Rc<RefCell<State>>,
}

impl Artifact {
    pub fn new(data: &Value) -> Self {
        let path = data["path"].as_str().filter(|s| !s.is_empty());
        let name = data["name"]
            .as_str()
            .or_else(|| data["source"].as_str())
            .or(path)
            .and_then(|path| Path::new(path).file_name()?.to_str());
        let mime = data["mime"].as_str().unwrap_or_default();
        let media = Kind::identify(mime, name.unwrap_or_default()).and_then(|kind| {
            let source = if let Some(encoded) = data["data"].as_str() {
                Source::Inline(encoded.to_owned())
            } else {
                Source::Remote(path?.to_owned())
            };
            Some(Arc::new(Media { kind, source }))
        });
        let name = match (name, &media) {
            (Some(name), _) => name.to_owned(),
            (None, Some(media)) => format!("Media.{}", media.kind.extension()),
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
            media,
            state: Rc::new(RefCell::new(State::Idle)),
        }
    }

    fn load(&self, view: WeakEntity<Preview>, cx: &mut App) {
        let Some(media) = self.media.clone() else {
            return;
        };
        *self.state.borrow_mut() = State::Loading;
        let state = Rc::downgrade(&self.state);
        let svg = cx.svg_renderer();
        let work = cx
            .background_executor()
            .spawn(async move { media.load(svg) });
        cx.spawn(async move |cx| {
            let result = work.await;
            if let Some(state) = state.upgrade() {
                *state.borrow_mut() = match result {
                    Ok(loaded) => State::Ready(loaded),
                    Err(error) => State::Failed(error.to_string().into()),
                };
                let _ = view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    pub fn draw(
        &self,
        pane: usize,
        sent: bool,
        cx: &mut Context<Preview>,
    ) -> impl IntoElement + use<> {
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
                .hover(|d| d.border_color(rgb(ACCENT)))
                .on_click(cx.listener(move |view, _, w, cx| {
                    view.open_file(pane, Path::new(path.as_ref()).to_owned(), w, cx)
                }));
        }
        let Some(media) = &self.media else {
            return card.child(header.child("Preview unavailable"));
        };
        let thumbnail = sent && matches!(media.kind, Kind::Image(_));
        if thumbnail {
            card = card.max_w(gpui::px(258.));
        }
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
                                    artifact.load(view, cx);
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    );
                }
                card.child(header.child("Loading…"))
                    .when(!matches!(media.kind, Kind::Audio(_)), |d| {
                        d.child(div().h(unit(160.)))
                    })
            }
            State::Failed(error) => {
                let artifact = self.clone();
                card.cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        artifact.load(cx.weak_entity(), cx);
                        cx.notify();
                    }))
                    .child(header.child(div().text_color(rgb(ACCENT)).child("Retry")))
                    .child(
                        div()
                            .px(unit(10.))
                            .pb(unit(6.))
                            .text_color(rgb(0xff9285))
                            .child(error.clone()),
                    )
            }
            State::Ready(loaded) => {
                let kind = media.kind;
                let artifact = self.clone();
                let action = match kind {
                    Kind::Video(_) => "Play video",
                    Kind::Audio(_) => "Play audio",
                    _ => "Preview",
                };
                card = card
                    .cursor_pointer()
                    .hover(|d| d.border_color(rgb(ACCENT)))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        let state = artifact.state.borrow();
                        let State::Ready(loaded) = &*state else {
                            return;
                        };
                        if matches!(kind, Kind::Pdf) {
                            open_pdf(loaded.file.clone(), cx);
                            return;
                        }
                        use super::viewer::Viewer;
                        let viewer = match (&loaded.content, kind) {
                            (_, Kind::Video(_) | Kind::Audio(_)) => Viewer::play(
                                artifact.name.clone(),
                                loaded.file.clone(),
                                matches!(kind, Kind::Video(_)),
                                w,
                                cx,
                            ),
                            (Content::Image(image), _) => {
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
                    Content::Image(image) => {
                        let dimensions = image.size(0);
                        let width = i32::from(dimensions.width) as f32;
                        let height = i32::from(dimensions.height) as f32;
                        let ratio = width / height;
                        let preview_width = if thumbnail {
                            width.min(256.).min(144. * ratio)
                        } else {
                            width.min(PREVIEW_HEIGHT * ratio)
                        };
                        if thumbnail {
                            return card
                                .w(gpui::px(preview_width + 2.))
                                .max_w(gpui::relative(1.))
                                .h(gpui::px(preview_width / ratio + 2.))
                                .child(
                                    img(image.clone())
                                        .id(("media", id))
                                        .size_full()
                                        .object_fit(gpui::ObjectFit::Contain),
                                );
                        }
                        card.max_w(gpui::px(preview_width.max(160.) + 2.)).child(
                            div()
                                .relative()
                                .flex_none()
                                .self_center()
                                .w_full()
                                .max_w(gpui::px(preview_width))
                                .aspect_ratio(ratio)
                                .child(
                                    img(image.clone())
                                        .id(("media", id))
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                ),
                        )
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
                card.child(header.child(div().flex_none().text_color(rgb(ACCENT)).child(action)))
            }
        }
    }
}

impl Media {
    fn load(&self, svg: SvgRenderer) -> io::Result<Loaded> {
        let mut file = tempfile::Builder::new()
            .prefix("ply-")
            .suffix(&format!(".{}", self.kind.extension()))
            .tempfile()?;
        let limit = match self.kind {
            Kind::Image("svg") => 16 * 1024 * 1024,
            Kind::Image(_) => 96 * 1024 * 1024,
            _ => 512 * 1024 * 1024,
        };
        match &self.source {
            Source::Remote(path) => remote::download(path, &mut file, limit)?,
            Source::Inline(encoded) => {
                let mut reader = DecoderReader::new(encoded.as_bytes(), &STANDARD).take(limit + 1);
                if io::copy(&mut reader, &mut file)? > limit {
                    return Err(io::Error::other("File too large to preview"));
                }
            }
        }
        let file = file.into_temp_path();
        let content = match self.kind {
            Kind::Image("svg") => {
                let bytes = std::fs::read(&file)?;
                let tree = svg.parse_svg(&bytes).map_err(io::Error::other)?;
                let edge = (EDGE as i32).into();
                let image = svg
                    .render_parsed(&tree, SvgSize::Size(size(edge, edge)))
                    .map_err(io::Error::other)?;
                Content::Image(image)
            }
            Kind::Image("gif") => Content::Image(animation(File::open(&file)?)?),
            Kind::Image(_) => Content::Image(
                attachments::raster_preview(BufReader::new(File::open(&file)?), EDGE)
                    .ok_or_else(|| io::Error::other("Unable to decode image"))?,
            ),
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
                poster(&file, self.kind).map_or(Content::Native, Content::Image)
            }
            Kind::Audio(_) => Content::Native,
        };
        Ok(Loaded {
            file: Arc::new(file),
            content,
        })
    }
}

fn animation(file: File) -> io::Result<Arc<RenderImage>> {
    let decoder = GifDecoder::new(BufReader::new(file)).map_err(io::Error::other)?;
    let budget = 96 * 1024 * 1024 / decoder.total_bytes().max(1);
    let mut frames = Vec::new();
    for frame in decoder.into_frames().take(budget as usize) {
        let mut frame = frame.map_err(io::Error::other)?;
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

fn open_pdf(file: Arc<TempPath>, cx: &mut Context<Preview>) {
    let work = cx.background_executor().spawn(async move {
        #[cfg(target_os = "macos")]
        let mut command = {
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
                v.error = Some("Could not open PDF".into());
                cx.notify();
            });
        }
    })
    .detach();
}
