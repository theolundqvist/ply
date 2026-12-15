use super::*;
use std::{io, sync::Arc};
use tempfile::TempPath;

pub enum Viewer {
    Image(SharedString, Arc<RenderImage>),
    Text(SharedString, SharedString),
    Player(SharedString, playback::Player),
}
impl Viewer {
    pub fn play(
        name: SharedString,
        file: Arc<TempPath>,
        video: bool,
        w: &mut Window,
        cx: &mut Context<Preview>,
    ) -> io::Result<Self> {
        Ok(Self::Player(
            name,
            playback::Player::new(file, video, w, cx)?,
        ))
    }
    pub fn draw(&self, cx: &mut Context<Preview>) -> impl IntoElement + use<> {
        let (name, content) = match self {
            Self::Image(name, image) => (
                name,
                img(image.clone())
                    .id("full-image")
                    .size_full()
                    .into_any_element(),
            ),
            Self::Text(name, text) => (
                name,
                div()
                    .id("full-text")
                    .size_full()
                    .overflow_y_scroll()
                    .font_family(chat::MONO)
                    .child(text.clone())
                    .into_any_element(),
            ),
            Self::Player(name, player) => (name, player.draw()),
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgb(0x101010))
            .flex()
            .flex_col()
            .p(unit(14.))
            .gap(unit(10.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .text_size(unit(15.))
                    .line_height(unit(26.))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .child(
                        div()
                            .id("close-preview")
                            .flex_none()
                            .cursor_pointer()
                            .px(unit(9.))
                            .rounded(unit(5.))
                            .bg(rgb(0x272727))
                            .hover(|s| s.bg(rgb(0x404040)))
                            .child("Close  Esc")
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.viewer = None;
                                v.refocus(w, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(content),
            )
    }
}

#[cfg(target_os = "macos")]
mod playback {
    use super::*;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSURL;
    use std::ptr::NonNull;
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "AVKit", kind = "framework")]
    unsafe extern "C" {}
    pub struct Player {
        view: NativeView,
        player: Retained<AnyObject>,
        _file: Arc<TempPath>,
    }
    impl Player {
        pub fn new(
            file: Arc<TempPath>,
            video: bool,
            w: &mut Window,
            cx: &mut Context<Preview>,
        ) -> io::Result<Self> {
            let url = NSURL::from_file_path(&**file)
                .ok_or_else(|| io::Error::other("Invalid local media URL"))?;
            // GPUI retains the unattached AVPlayerView and manages its frame on the main thread.
            unsafe {
                let player: Retained<AnyObject> = msg_send![class!(AVPlayer),playerWithURL:&*url];
                let native: Retained<AnyObject> = msg_send![class!(AVPlayerView), new];
                let _: () = msg_send![&*native,setPlayer:&*player];
                if !video {
                    let _: () = msg_send![&*native,setControlsStyle:2isize];
                }
                let view = NativeView::new(NonNull::from(&*native).cast(), w, cx)
                    .map_err(io::Error::other)?;
                let _: () = msg_send![&*player, play];
                Ok(Self {
                    view,
                    player,
                    _file: file,
                })
            }
        }
        pub fn draw(&self) -> AnyElement {
            self.view.clone().into_any_element()
        }
    }
    impl Drop for Player {
        fn drop(&mut self) {
            unsafe {
                let _: () = msg_send![&*self.player, pause];
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod playback {
    use super::*;
    use std::{
        io::Read,
        process::{Child, Command, Stdio},
    };
    pub struct Player {
        children: Vec<Child>,
        image: Option<Arc<RenderImage>>,
        file: Arc<TempPath>,
        video: bool,
    }
    impl Player {
        pub fn new(
            file: Arc<TempPath>,
            video: bool,
            _: &mut Window,
            cx: &mut Context<Preview>,
        ) -> io::Result<Self> {
            let mut player = Self {
                children: vec![],
                image: None,
                file: file.clone(),
                video,
            };
            let start = |bin: &str, args: &[&str]| {
                Command::new(bin)
                    .args(["-loglevel", "error", "-protocol_whitelist", "file,pipe"])
                    .args(args)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .stdout(Stdio::piped())
                    .spawn()
            };
            let path = player
                .file
                .to_str()
                .ok_or_else(|| io::Error::other("Invalid media path"))?;
            if video {
                let mut decoder = start(
                    "/usr/bin/ffmpeg",
                    &[
                        "-threads",
                        "2",
                        "-re",
                        "-i",
                        path,
                        "-an",
                        "-vf",
                        "fps=24,scale=960:540:force_original_aspect_ratio=decrease,pad=960:540:(ow-iw)/2:(oh-ih)/2",
                        "-pix_fmt",
                        "bgra",
                        "-f",
                        "rawvideo",
                        "pipe:1",
                    ],
                )?;
                let mut pipe = decoder.stdout.take().unwrap();
                player.children.push(decoder);
                let (tx, rx) = async_channel::bounded(1);
                cx.background_executor()
                    .spawn(async move {
                        loop {
                            let mut frame = image::RgbaImage::new(960, 540);
                            if pipe.read_exact(&mut frame).is_err()
                                || tx.send_blocking(frame).is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                cx.spawn(async move |view, cx| {
                    while let Ok(frame) = rx.recv().await {
                        if !view
                            .update(cx, |v, cx| {
                                if let Some(Viewer::Player(_, p)) = &mut v.viewer
                                    && Arc::ptr_eq(&file, &p.file)
                                {
                                    p.image =
                                        Some(Arc::new(RenderImage::new([image::Frame::new(
                                            frame,
                                        )])));
                                    cx.notify();
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            player
                .children
                .push(start("/usr/bin/ffplay", &["-nodisp", "-autoexit", path])?);
            Ok(player)
        }
        pub fn draw(&self) -> AnyElement {
            if let Some(image) = &self.image {
                return img(image.clone()).size_full().into_any_element();
            }
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(if self.video {
                    "Loading video…"
                } else {
                    "Audio playback"
                })
                .into_any_element()
        }
    }
    impl Drop for Player {
        fn drop(&mut self) {
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
