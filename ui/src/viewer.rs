use super::*;
use std::{io, sync::Arc};
use tempfile::TempPath;

pub enum Viewer {
    Image(Arc<RenderImage>, Zoom),
    Text(SharedString, SharedString),
    Player(SharedString, playback::Player),
}
pub struct Zoom {
    scale: f32,
    offset: Point<f32>,
    bounds: std::cell::Cell<Bounds<Pixels>>,
}
impl Default for Zoom {
    fn default() -> Self {
        Self {
            scale: 1.,
            offset: Point::default(),
            bounds: Default::default(),
        }
    }
}
impl Zoom {
    fn scroll(&mut self, e: &ScrollEvent, image: &RenderImage) {
        let delta = f32::from(e.delta.pixel_delta(px(36.)).y);
        let next = (self.scale * (delta / 240.).exp()).clamp(0.1, 16.);
        if next == self.scale {
            return;
        }
        let bounds = self.bounds.get();
        let cursor = e.position - bounds.origin;
        let size = image.size(0);
        let aspect = i32::from(size.width) as f32 / i32::from(size.height) as f32;
        let frame = bounds.size.width / bounds.size.height;
        let axis = |position: Pixels, length: Pixels, offset: f32, fraction: f32| {
            let half = fraction * 0.5;
            let anchor = ((position / length - 0.5 - offset) / self.scale).clamp(-half, half);
            let edge = half * (next - 1.).max(0.);
            (offset + anchor * (self.scale - next)).clamp(-edge, edge)
        };
        self.offset = point(
            axis(
                cursor.x,
                bounds.size.width,
                self.offset.x,
                (aspect / frame).min(1.),
            ),
            axis(
                cursor.y,
                bounds.size.height,
                self.offset.y,
                (frame / aspect).min(1.),
            ),
        );
        self.scale = next;
    }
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
    #[cfg(target_os = "macos")]
    pub fn stream(
        name: SharedString,
        original: Arc<remote::Original>,
        w: &mut Window,
        cx: &mut Context<Preview>,
    ) -> io::Result<Self> {
        Ok(Self::Player(
            name,
            playback::Player::stream(original, w, cx)?,
        ))
    }
    pub fn draw(&self, cx: &mut Context<Preview>) -> impl IntoElement + use<> {
        let overlay = div().absolute().inset_0().occlude();
        let (name, content) = match self {
            Self::Image(image, zoom) => {
                let view = cx.weak_entity();
                let origin = (1. - zoom.scale) * 0.5;
                return overlay
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0x00000080))
                    .p(px(24.))
                    .on_scroll(cx.listener(|v, e, _, cx| {
                        cx.stop_propagation();
                        if let Some(Self::Image(image, zoom)) = &mut v.viewer {
                            zoom.scroll(e, image);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, w, cx| {
                            cx.stop_propagation();
                            v.viewer = None;
                            v.refocus(w, cx);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .max_w(px(1000.))
                            .max_h(px(1000.))
                            .child(
                                canvas(
                                    move |bounds, _, cx| {
                                        if let Some(view) = view.upgrade()
                                            && let Some(Self::Image(_, zoom)) =
                                                &view.read(cx).viewer
                                        {
                                            zoom.bounds.set(bounds);
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .child(
                                img(image.clone())
                                    .id("full-image")
                                    .absolute()
                                    .left(relative(origin + zoom.offset.x))
                                    .top(relative(origin + zoom.offset.y))
                                    .size(relative(zoom.scale))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
            }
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
        overlay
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
    use objc2::{
        AnyThread, DefinedClass, Message, class, define_class, msg_send,
        rc::{Retained, autoreleasepool},
        runtime::{AnyObject, NSObject},
    };
    use objc2_foundation::{NSData, NSString, NSURL};
    use std::{any::Any, ptr::NonNull};
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVURLAssetReferenceRestrictionsKey: &'static NSString;
    }
    #[link(name = "AVKit", kind = "framework")]
    unsafe extern "C" {}
    unsafe extern "C" {
        fn dispatch_get_global_queue(id: isize, flags: usize) -> *mut AnyObject;
    }

    #[derive(Clone)]
    struct Source {
        original: Arc<remote::Original>,
        errors: async_channel::Sender<String>,
    }
    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "PlyMediaLoader"]
        #[ivars = Source]
        struct Loader;
        impl Loader {
            #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
            fn load(&self, _: &AnyObject, request: &AnyObject) -> bool {
                self.ivars().clone().load(request);
                true
            }
        }
    );
    impl Source {
        fn load(self, request: &AnyObject) {
            let (response, start, len) = unsafe {
                let info: Option<Retained<AnyObject>> =
                    msg_send![request, contentInformationRequest];
                if let Some(info) = info {
                    let kind = if self.original.path.to_ascii_lowercase().ends_with(".mov") {
                        "com.apple.quicktime-movie"
                    } else {
                        "public.mpeg-4"
                    };
                    let _: () = msg_send![&*info, setContentType: &*NSString::from_str(kind)];
                    let _: () = msg_send![&*info, setContentLength: self.original.size as i64];
                    let _: () = msg_send![&*info, setByteRangeAccessSupported: true];
                }
                let data: Option<Retained<AnyObject>> = msg_send![request, dataRequest];
                let Some(data) = data else {
                    let _: () = msg_send![request, finishLoading];
                    return;
                };
                let start: i64 = msg_send![&*data, requestedOffset];
                let len: isize = msg_send![&*data, requestedLength];
                let to_end: bool = msg_send![&*data, requestsAllDataToEndOfResource];
                let start = (start as u64).min(self.original.size);
                let rest = self.original.size - start;
                let len = if to_end { rest } else { rest.min(len as u64) };
                let response = Response {
                    request: request.retain(),
                    data,
                    errors: self.errors.clone(),
                };
                (response, start, len)
            };
            std::thread::spawn(move || {
                let mut response = response;
                let result = self.original.send(start, start + len, &mut response);
                response.finish(result);
            });
        }
    }
    struct Response {
        request: Retained<AnyObject>,
        data: Retained<AnyObject>,
        errors: async_channel::Sender<String>,
    }
    // AVFoundation accepts loading responses from any thread; only the worker uses this one.
    unsafe impl Send for Response {}
    impl Response {
        fn cancelled(&self) -> bool {
            self.errors.is_closed() || unsafe { msg_send![&*self.request, isCancelled] }
        }
        fn finish(self, result: io::Result<()>) {
            if self.cancelled() {
                return;
            }
            unsafe {
                match result {
                    Ok(()) => {
                        let _: () = msg_send![&*self.request, finishLoading];
                    }
                    Err(error) => {
                        let _ = self.errors.try_send(error.to_string());
                        let _: () = msg_send![
                            &*self.request,
                            finishLoadingWithError: None::<&AnyObject>
                        ];
                    }
                }
            }
        }
    }
    impl io::Write for Response {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.cancelled() {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            autoreleasepool(|_| unsafe {
                let _: () = msg_send![&*self.data, respondWithData: &*NSData::with_bytes(bytes)];
            });
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub struct Player {
        view: NativeView,
        player: Retained<AnyObject>,
        _source: Box<dyn Any>,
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
            let player = unsafe { msg_send![class!(AVPlayer), playerWithURL: &*url] };
            Self::open(player, Box::new(file), video, w, cx)
        }
        pub fn stream(
            original: Arc<remote::Original>,
            w: &mut Window,
            cx: &mut Context<Preview>,
        ) -> io::Result<Self> {
            let (errors, failed) = async_channel::bounded(1);
            let loader = Loader::alloc().set_ivars(Source { original, errors });
            // Dropping this task closes the channel, which stops the outstanding transfers.
            let failure = cx.spawn_in(w, async move |view, cx| {
                if let Ok(error) = failed.recv().await {
                    let _ = view.update_in(cx, |v, w, cx| {
                        v.viewer = None;
                        v.error = Some(error.into());
                        v.refocus(w, cx);
                        cx.notify();
                    });
                }
            });
            let url = NSURL::URLWithString(&NSString::from_str("ply-media://media")).unwrap();
            unsafe {
                let loader: Retained<Loader> = msg_send![super(loader), init];
                // An untrusted movie may reference other files or URLs; forbid all of them.
                let forbid_all: Retained<AnyObject> =
                    msg_send![class!(NSNumber), numberWithUnsignedInteger: 0xffff_usize];
                let options: Retained<AnyObject> = msg_send![
                    class!(NSDictionary),
                    dictionaryWithObject: &*forbid_all,
                    forKey: AVURLAssetReferenceRestrictionsKey
                ];
                let asset: Retained<AnyObject> =
                    msg_send![class!(AVURLAsset), URLAssetWithURL: &*url, options: &*options];
                let resources: Retained<AnyObject> = msg_send![&*asset, resourceLoader];
                // AVFoundation can block the main thread on the loader, so never answer there.
                let _: () = msg_send![
                    &*resources,
                    setDelegate: &*loader,
                    queue: dispatch_get_global_queue(0, 0)
                ];
                let item: Retained<AnyObject> =
                    msg_send![class!(AVPlayerItem), playerItemWithAsset: &*asset];
                let _: () = msg_send![&*item, setPreferredForwardBufferDuration: 1.0_f64];
                let player = msg_send![class!(AVPlayer), playerWithPlayerItem: &*item];
                Self::open(player, Box::new((loader, failure)), true, w, cx)
            }
        }
        fn open(
            player: Retained<AnyObject>,
            source: Box<dyn Any>,
            video: bool,
            w: &mut Window,
            cx: &mut Context<Preview>,
        ) -> io::Result<Self> {
            // GPUI retains the unattached AVPlayerView and manages its frame on the main thread.
            unsafe {
                let native: Retained<AnyObject> = msg_send![class!(AVPlayerView), new];
                let _: () = msg_send![&*native,setPlayer:&*player];
                if !video {
                    let _: () = msg_send![&*native,setControlsStyle:2isize];
                }
                let view = NativeView::new(NonNull::from(&*native).cast(), w, cx)
                    .map_err(io::Error::other)?;
                let _: () = msg_send![&*player, setVolume: 0.5_f32];
                let _: () = msg_send![&*player, play];
                Ok(Self {
                    view,
                    player,
                    _source: source,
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
            player.children.push(start(
                "/usr/bin/ffplay",
                &["-nodisp", "-autoexit", "-volume", "50", path],
            )?);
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
