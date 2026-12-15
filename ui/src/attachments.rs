use gpui::{App, ClipboardEntry, ImageFormat};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone)]
pub struct Attachment {
    pub name: String,
    source: Source,
}

#[derive(Clone)]
enum Source {
    File(PathBuf),
    Bytes(Arc<Vec<u8>>),
    Raster(Arc<Vec<u8>>),
}

impl Attachment {
    fn file(path: PathBuf) -> Result<Self, String> {
        let name = path
            .file_name()
            .ok_or("Paste a file, not a volume")?
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            name,
            source: Source::File(path),
        })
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
            source,
        }
    }

    pub(super) fn with_reader<T>(
        &self,
        send: impl FnOnce(&mut dyn Read, u64) -> io::Result<T>,
    ) -> io::Result<T> {
        match &self.source {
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
