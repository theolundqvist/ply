//! Dock artwork is local to this Mac. Personal.icns is both the saved choice
//! and the copy a local updater can install for notifications and the Finder.
use crate::{Preferences, attachments};
use gpui::RenderImage;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;
use std::{
    fs,
    io::{self, Cursor, Read, Seek, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

// Older updaters package only the executable, without an icon resource.
const ORIGINAL: &[u8] = include_bytes!("../Ply.icns");
const MAX_BYTES: u64 = 8 * 1024 * 1024;

fn personal() -> PathBuf {
    Preferences::path().with_file_name("Personal.icns")
}

fn open(path: &Path) -> Option<(fs::File, usize)> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || !(16..=MAX_BYTES).contains(&meta.len()) {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0; 8];
    file.read_exact(&mut header).ok()?;
    (&header[..4] == b"icns" && header[4..] == (meta.len() as u32).to_be_bytes())
        .then_some((file, meta.len() as usize))
}

fn read(path: &Path) -> Option<Vec<u8>> {
    let (mut file, len) = open(path)?;
    file.rewind().ok()?;
    let mut data = vec![0; len];
    file.read_exact(&mut data).ok()?;
    Some(data)
}

fn candidates(dir: &Path) -> impl Iterator<Item = PathBuf> {
    dir.symlink_metadata()
        .ok()
        .filter(|m| m.is_dir())
        .and_then(|_| fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_stem()?.to_str()?;
            (!name.starts_with('.')
                && !name.contains(char::is_control)
                && path.extension()?.eq_ignore_ascii_case("icns")
                && entry.file_type().ok()?.is_file())
            .then_some(path)
        })
}

pub(super) fn available() -> bool {
    candidates(&personal().with_file_name("Icons")).any(|path| open(&path).is_some())
}

fn save(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    staged.write_all(data)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    staged.persist(path)?;
    Ok(())
}

fn apply(data: &[u8], persist: bool) -> Result<(), &'static str> {
    let main = MainThreadMarker::new().ok_or("App icon requires the main thread")?;
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(data))
        .filter(|image| image.isValid())
        .ok_or("Could not load app icon")?;
    if persist {
        save(&personal(), data).map_err(|_| "Could not save app icon")?;
    }
    // SAFETY: AppKit requires a non-null icon and a main-thread call.
    unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
    Ok(())
}

pub(super) fn install() {
    let saved = personal();
    if let Some(data) = read(&saved)
        && data != ORIGINAL
        && candidates(&saved.with_file_name("Icons")).any(|path| {
            path.metadata().is_ok_and(|m| m.len() == data.len() as u64)
                && read(&path).is_some_and(|bytes| bytes == data)
        })
        && apply(&data, false).is_ok()
    {
        return;
    }
    let _ = apply(ORIGINAL, false);
}

pub(super) struct Icon {
    pub name: String,
    pub preview: Option<Arc<RenderImage>>,
    pub selected: bool,
    path: Option<PathBuf>,
}

impl Icon {
    pub fn select(&self) -> Result<(), &'static str> {
        match &self.path {
            Some(path) => apply(&read(path).ok_or("Could not read app icon")?, true),
            None => apply(ORIGINAL, true),
        }
    }
}

pub(super) fn choices() -> Vec<Icon> {
    load(&personal())
}

fn load(saved: &Path) -> Vec<Icon> {
    let mut current = read(saved).filter(|data| data != ORIGINAL);
    let mut icons = vec![Icon {
        name: "Original".into(),
        preview: preview(ORIGINAL),
        selected: true,
        path: None,
    }];
    let mut paths: Vec<_> = candidates(&saved.with_file_name("Icons")).collect();
    paths.sort();
    for path in paths {
        let Some(data) = read(&path) else { continue };
        let selected = current.take_if(|bytes| *bytes == data).is_some();
        icons.push(Icon {
            name: path.file_stem().unwrap().to_string_lossy().into_owned(),
            preview: preview(&data),
            selected,
            path: Some(path),
        });
    }
    icons[0].selected = !icons[1..].iter().any(|icon| icon.selected);
    icons
}

fn preview(data: &[u8]) -> Option<Arc<RenderImage>> {
    // Use the 128 px PNG rather than decoding the full Retina artwork.
    let mut chunks = data.get(8..)?;
    while let Some(header) = chunks.get(..8) {
        let size = u32::from_be_bytes(header[4..].try_into().ok()?) as usize;
        let payload = chunks.get(8..size)?;
        if &header[..4] == b"ic07" {
            return attachments::raster_preview(Cursor::new(payload), 128);
        }
        chunks = chunks.get(size..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_choices_follow_contents_not_order_and_reset_to_original() {
        let tmp = tempfile::tempdir().unwrap();
        let saved = tmp.path().join("Personal.icns");
        let dir = tmp.path().join("Icons");
        assert_eq!(load(&saved).len(), 1);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("broken.icns"), b"not an icon").unwrap();
        fs::write(dir.join("other.png"), ORIGINAL).unwrap();
        std::os::unix::fs::symlink(&saved, dir.join("link.icns")).unwrap();
        let mut bytes = ORIGINAL.to_vec();
        bytes[16] ^= 1; // Distinct contents, still with the original 128 px preview.
        fs::write(dir.join("B.icns"), &bytes).unwrap();
        save(&saved, &bytes).unwrap();
        fs::write(dir.join("A.icns"), ORIGINAL).unwrap();
        let icons = load(&saved);
        assert_eq!(icons.len(), 3);
        assert!(icons[2].selected && icons[2].preview.is_some());
        fs::remove_file(dir.join("B.icns")).unwrap();
        assert!(load(&saved)[0].selected);
        assert_eq!(fs::read(&saved).unwrap(), bytes);
        save(&saved, ORIGINAL).unwrap();
        assert_eq!(fs::read(&saved).unwrap(), ORIGINAL);
        assert!(load(&saved)[0].selected);
    }
}
