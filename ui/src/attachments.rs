use super::{RULE, TextInput, unit};
use crate::target::Target;
use gpui::{
    App, ClipboardEntry, Context, ImageFormat, RenderImage, SvgRenderer, SvgSize, div, img,
    prelude::*, rgb, size,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageReader};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read, Seek},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

const THUMBNAIL_SIZE: u32 = 168;
const PASTED: &str = "Pasted text";

#[derive(Clone)]
pub struct Attachment {
    pub name: String,
    pub span: Range<usize>,
    source: Source,
    pub(super) token: String,
    preview: Arc<OnceLock<Arc<RenderImage>>>,
}

#[derive(Clone)]
enum Source {
    // The draft came from another desktop. Never upload local files until Send.
    Missing,
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
    Raster(Arc<Vec<u8>>),
}

// Joins drafts into one and renumbers their file markers to match.
pub fn join(
    drafts: impl IntoIterator<Item = (String, Vec<Attachment>)>,
) -> (String, Vec<Attachment>) {
    let mut text = String::new();
    let mut files = Vec::new();
    for (body, attached) in drafts {
        if !text.is_empty() && !body.is_empty() {
            text.push_str("\n\n");
        }
        let mut copied = 0;
        for mut file in attached {
            text.push_str(&body[copied..file.span.start]);
            copied = file.span.end;
            let start = text.len();
            text.push_str(&file.marker(files.len()));
            file.span = start..text.len();
            files.push(file);
        }
        text.push_str(&body[copied..]);
    }
    (text, files)
}

impl Attachment {
    pub fn marker(&self, index: usize) -> String {
        let ext = Path::new(&self.name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let icon = if [
            "png", "jpg", "jpeg", "webp", "bmp", "ico", "gif", "svg", "tiff", "tif", "heic",
            "avif", "pnm",
        ]
        .iter()
        .any(|e| e.eq_ignore_ascii_case(ext))
        {
            "\u{1f4f7}"
        } else {
            "File"
        };
        format!("{icon}\u{a0}#{}", index + 1)
    }
    fn file(path: PathBuf) -> Result<Self, String> {
        let name = path
            .file_name()
            .ok_or("Paste a file, not a volume")?
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            name,
            span: 0..0,
            token: super::remote::key().expect("draft key"),
            source: Source::File(path),
            preview: Arc::default(),
        })
    }

    /// The name on the user's device, if the contents came from a file.
    pub fn source_name(&self) -> Option<&str> {
        (!self.name.starts_with(PASTED) || matches!(self.source, Source::File(_)))
            .then_some(self.name.as_str())
    }

    pub fn text(text: String) -> Self {
        Self {
            name: format!("{PASTED} · {} KB", text.len() / 1024),
            span: 0..0,
            token: super::remote::key().expect("draft key"),
            source: Source::Bytes(Arc::new(text.into_bytes())),
            preview: Arc::default(),
        }
    }

    fn image(format: ImageFormat, bytes: Vec<u8>) -> Self {
        let bytes = Arc::new(bytes);
        let (extension, source) = match format {
            ImageFormat::Tiff | ImageFormat::Bmp | ImageFormat::Ico | ImageFormat::Pnm => {
                ("png", Source::Raster(bytes))
            }
            _ => (format.extension(), Source::Bytes(bytes)),
        };
        Self {
            name: format!("Clipboard.{extension}"),
            span: 0..0,
            token: super::remote::key().expect("draft key"),
            source,
            preview: Arc::default(),
        }
    }

    pub fn cache_dir(target: Target) -> PathBuf {
        target.path().with_file_name("draft-files")
    }
    pub fn recover(
        target: Target,
        token: String,
        span: Range<usize>,
        name: String,
    ) -> io::Result<Self> {
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::other("Invalid local attachment reference"));
        }
        let local = Self::cache_dir(target).join(&token);
        let source = if local.with_extension("path").exists() {
            Source::File(std::fs::read_to_string(local.with_extension("path"))?.into())
        } else if local.is_file() {
            Source::File(local)
        } else {
            Source::Missing
        };
        Ok(Self {
            name,
            span,
            token,
            source,
            preview: Arc::default(),
        })
    }
    pub(super) fn missing(&self) -> bool {
        matches!(self.source, Source::Missing)
    }
    pub fn persist(&self, target: Target) -> io::Result<()> {
        if self.missing() {
            return Ok(());
        }
        use std::{fs, os::unix::fs::DirBuilderExt};
        let dir = Self::cache_dir(target);
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)?;
        let local = dir.join(&self.token);
        if local.exists() || local.with_extension("path").exists() {
            return Ok(());
        }
        if let Source::File(path) = &self.source {
            return fs::write(
                local.with_extension("path"),
                path.as_os_str().as_encoded_bytes(),
            );
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        self.with_reader(|data, _| io::copy(data, &mut tmp))?;
        tmp.persist(local)?;
        Ok(())
    }
    pub fn prepare(&mut self, cx: &mut Context<TextInput>) {
        let preview = Arc::downgrade(&self.preview);
        let source = self.source.clone();
        let svg = Path::new(&self.name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
            .then(|| cx.svg_renderer());
        let work = cx
            .background_executor()
            .spawn(async move { source.preview(svg) });
        cx.spawn(async move |input, cx| {
            if let Some(image) = work.await
                && let Some(preview) = preview.upgrade()
            {
                let _ = preview.set(image);
                let _ = input.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    // Store a small, self-contained PNG rather than a reference to the clipboard file.
    pub(super) fn icon_png(&self, renderer: SvgRenderer) -> Option<Vec<u8>> {
        let svg = Path::new(&self.name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
            .then_some(renderer);
        let preview = self.source.preview(svg)?;
        let size = preview.size(0);
        let mut pixels = preview.as_bytes(0)?.to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = image::RgbaImage::from_raw(size.width.into(), size.height.into(), pixels)?;
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(image)
            .thumbnail(64, 64)
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))
            .ok()?;
        Some(png)
    }

    pub fn thumbnail(&self, accent: u32) -> impl IntoElement + use<> {
        let frame = div()
            .w(unit(56.))
            .h(unit(42.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center();
        if self.missing() {
            return frame.child(div().text_size(unit(9.)).child("Missing"));
        }
        if let Some(image) = self.preview.get() {
            return frame.child(img(image.clone()).size_full().rounded(unit(3.)));
        }
        let kind = Path::new(&self.name)
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| !ext.is_empty() && ext.len() <= 5)
            .unwrap_or("file");
        frame.child(
            div()
                .w(unit(36.))
                .h(unit(40.))
                .rounded(unit(4.))
                .border_1()
                .border_color(rgb(RULE))
                .flex()
                .items_center()
                .justify_center()
                .text_size(unit(9.))
                .text_color(rgb(accent))
                .child(kind.to_ascii_uppercase()),
        )
    }

    pub(super) fn with_reader<T>(
        &self,
        send: impl FnOnce(&mut dyn Read, u64) -> io::Result<T>,
    ) -> io::Result<T> {
        match &self.source {
            Source::Missing => Err(io::Error::other("Reattach the missing draft file")),
            Source::File(path) => {
                let metadata = path.metadata()?;
                if !metadata.is_file() {
                    return Err(io::Error::other("Only regular files can be attached"));
                }
                send(&mut File::open(path)?, metadata.len())
            }
            Source::Bytes(bytes) => send(&mut &bytes[..], bytes.len() as u64),
            Source::Raster(bytes) => {
                let mut png = Vec::new();
                image::load_from_memory(bytes)
                    .and_then(|image| {
                        image.write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))
                    })
                    .map_err(io::Error::other)?;
                send(&mut &png[..], png.len() as u64)
            }
        }
    }
}

impl Source {
    fn preview(&self, svg: Option<SvgRenderer>) -> Option<Arc<RenderImage>> {
        match self {
            Self::Missing => None,
            Self::File(path) => {
                let metadata = path.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                #[cfg(target_os = "macos")]
                if let Some(image) = quick_look(path, THUMBNAIL_SIZE) {
                    return Some(image);
                }
                if metadata.len() > 16 * 1024 * 1024 {
                    return None;
                }
                if let Some(svg) = svg {
                    return svg_preview(svg, &std::fs::read(path).ok()?);
                }
                raster_preview(BufReader::new(File::open(path).ok()?), THUMBNAIL_SIZE)
            }
            Self::Bytes(bytes) | Self::Raster(bytes) => match svg {
                Some(svg) => svg_preview(svg, bytes),
                None => raster_preview(Cursor::new(bytes.as_slice()), THUMBNAIL_SIZE),
            },
        }
    }
}

fn svg_preview(renderer: SvgRenderer, bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let edge = (THUMBNAIL_SIZE as i32).into();
    let svg = renderer.parse_svg(bytes).ok()?;
    renderer
        .render_parsed(&svg, SvgSize::Size(size(edge, edge)))
        .ok()
}

pub(super) fn raster_preview(input: impl BufRead + Seek, edge: u32) -> Option<Arc<RenderImage>> {
    let mut decoder = ImageReader::new(input)
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    if decoder.total_bytes() > 96 * 1024 * 1024 {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if image.width().max(image.height()) > edge {
        image = image.thumbnail(edge, edge);
    }
    image.apply_orientation(orientation);
    let mut bgra = image.into_rgba8();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(bgra)])))
}

#[cfg(target_os = "macos")]
pub(super) fn quick_look(path: &Path, edge: u32) -> Option<Arc<RenderImage>> {
    use std::process::{Command, Stdio};

    let output = tempfile::tempdir().ok()?;
    let mut child = Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s"])
        .arg(edge.to_string())
        .arg("-o")
        .arg(output.path())
        .arg(std::path::absolute(path).ok()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    output.path().read_dir().ok()?.find_map(|entry| {
        let file = File::open(entry.ok()?.path()).ok()?;
        raster_preview(BufReader::new(file), edge)
    })
}

// GPUI reads legacy file lists and prefers plain text to images on macOS.
#[cfg(target_os = "macos")]
pub(super) fn pasteboard(board: &objc2_app_kit::NSPasteboard) -> Result<Vec<Attachment>, String> {
    use objc2_foundation::{NSURL, ns_string};

    let mut files = Vec::new();
    if let Some(items) = board.pasteboardItems() {
        for item in items.iter() {
            if let Some(url) = item.stringForType(ns_string!("public.file-url")) {
                let path = NSURL::URLWithString(&url)
                    .filter(|url| url.isFileURL())
                    .and_then(|url| url.to_file_path())
                    .ok_or("Could not read the copied file URL")?;
                files.push(Attachment::file(path)?);
                continue;
            }
            for (kind, format) in [
                (ns_string!("public.png"), ImageFormat::Png),
                (ns_string!("public.jpeg"), ImageFormat::Jpeg),
                (ns_string!("org.webmproject.webp"), ImageFormat::Webp),
                (ns_string!("com.compuserve.gif"), ImageFormat::Gif),
                (ns_string!("public.svg-image"), ImageFormat::Svg),
                (ns_string!("public.tiff"), ImageFormat::Tiff),
            ] {
                if let Some(data) = item.dataForType(kind) {
                    files.push(Attachment::image(format, data.to_vec()));
                    break;
                }
            }
        }
    }
    Ok(files)
}

pub(super) fn dropped(paths: &gpui::ExternalPaths) -> Result<Vec<Attachment>, String> {
    paths
        .0
        .iter()
        .map(|path| {
            if !path.is_file() {
                return Err(format!(
                    "Cannot attach {}: expected a readable file",
                    path.display()
                ));
            }
            Attachment::file(path.clone())
        })
        .collect()
}

pub fn paste(cx: &mut App) -> Result<Vec<Attachment>, String> {
    #[cfg(target_os = "macos")]
    {
        let files = pasteboard(&objc2_app_kit::NSPasteboard::generalPasteboard())?;
        if !files.is_empty() {
            return Ok(files);
        }
    }
    let mut files = Vec::new();
    if let Some(item) = cx.read_from_clipboard() {
        for entry in item.into_entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    for path in paths.0 {
                        files.push(Attachment::file(path)?);
                    }
                }
                ClipboardEntry::Image(image) => {
                    files.push(Attachment::image(image.format, image.bytes));
                }
                ClipboardEntry::String(_) => (),
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_files_stay_in_each_hosts_existing_cache() {
        let root = crate::target::support();
        assert_eq!(
            Attachment::cache_dir(Target::Cloud),
            root.join("draft-files")
        );
        assert_eq!(
            Attachment::cache_dir(Target::ThisMac),
            root.join("Local/draft-files")
        );
    }

    #[test]
    fn drop_preserves_media_order_and_rejects_mixed_directory_drops() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Screen Recording.mov");
        let image = dir.path().join("photo.png");
        std::fs::write(&video, b"video").unwrap();
        std::fs::write(&image, b"image").unwrap();
        let mut paths = gpui::ExternalPaths([video, image].into_iter().collect());
        let files = dropped(&paths).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "Screen Recording.mov");
        assert_eq!(files[1].name, "photo.png");
        assert_ne!(files[0].token, files[1].token);
        paths.0.push(dir.path().to_owned());
        assert!(dropped(&paths).is_err());
    }
}
