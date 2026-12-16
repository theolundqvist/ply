use super::*;
use image::{Frame, Rgba, RgbaImage};
use qrcode::{Color, QrCode};
use quota::{GOLD, SOFT, bold, card, label, row, rule, space};
use std::{
    io,
    sync::{Arc, mpsc},
};

mod ssh;
mod transport;

pub(crate) struct Pairing {
    stage: Stage,
    approve: mpsc::Sender<()>,
}

enum Stage {
    Preparing,
    Scan(Arc<RenderImage>, SharedString),
    Confirm(u32, SharedString),
    Authorizing,
    Authorized,
    Failed(SharedString),
}

fn qr_image(data: &[u8]) -> io::Result<Arc<RenderImage>> {
    let qr = QrCode::new(data).map_err(io::Error::other)?;
    let width = qr.width();
    let side = (width as u32 + 8) * 8;
    let pixels = RgbaImage::from_fn(side, side, |x, y| {
        let x = x as usize / 8;
        let y = y as usize / 8;
        if (4..width + 4).contains(&x)
            && (4..width + 4).contains(&y)
            && qr[(x - 4, y - 4)] == Color::Dark
        {
            Rgba([0, 0, 0, 255])
        } else {
            Rgba([255; 4])
        }
    });
    Ok(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

impl Preview {
    pub(crate) fn begin_pairing(&mut self, cx: &mut Context<Self>) {
        let menu = self.panel.as_mut().unwrap();
        let id = menu.input.entity_id();
        let (approve, approval) = mpsc::channel();
        let (events, updates) = async_channel::bounded(3);
        let worker = std::thread::Builder::new()
            .name("phone-pairing".into())
            .spawn(move || {
                let end = match transport::pair(&events, approval) {
                    Ok(()) => Stage::Authorized,
                    Err(e) => Stage::Failed(e.to_string().into()),
                };
                let _ = events.send_blocking(end);
            });
        let stage = match worker {
            Ok(_) => Stage::Preparing,
            Err(e) => Stage::Failed(e.to_string().into()),
        };
        menu.phone = Some(Pairing { stage, approve });
        cx.spawn(async move |view, cx| {
            while let Ok(stage) = updates.recv().await {
                if view
                    .update(cx, |v, cx| {
                        if let Some(menu) = &mut v.panel
                            && menu.input.entity_id() == id
                            && let Some(phone) = &mut menu.phone
                        {
                            phone.stage = stage;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn phone_panel(
        &self,
        menu: &palette::Palette,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let scale = self.settings.scale();
        let viewport = w.viewport_size();
        let width = (f32::from(viewport.width) / scale - 24.).min(486.);
        let height = f32::from(viewport.height) / scale - 28.;
        let stage = &menu.phone.as_ref().unwrap().stage;
        let dismiss = if matches!(
            stage,
            Stage::Preparing | Stage::Scan(..) | Stage::Confirm(..)
        ) {
            "Cancel  Esc"
        } else {
            "Close  Esc"
        };
        let head = row()
            .child(bold("Connect phone").text_size(unit(18.)))
            .child(space())
            .child(
                label(dismiss, DIM)
                    .id("phone-dismiss")
                    .text_size(unit(13.))
                    .cursor_pointer()
                    .hover(|d| d.text_color(rgb(FG)))
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.panel = None;
                        v.refocus(w, cx);
                    })),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .gap(unit(14.))
            .py(unit(18.))
            .child(head)
            .child(rule());
        let destination = |name: &SharedString| {
            div()
                .font_family(chat::MONO)
                .text_size(unit(14.))
                .text_color(rgb(SOFT))
                .child(name.clone())
        };
        let twingate = || {
            div()
                .text_color(rgb(SOFT))
                .child("Sign in to Twingate on your phone to reach the server.")
        };
        match stage {
            Stage::Preparing => body = body.child("Checking your SSH connection…"),
            Stage::Scan(image, name) => {
                let size = (height - 240.).clamp(210., 310.).min(width - 44.);
                body = body
                    .child(destination(name))
                    .child("On the same Wi-Fi, open Ply on your phone and scan this QR code. It expires in two minutes.")
                    .child(row().justify_center().child(img(image.clone()).size(unit(size))))
                    .child(twingate());
            }
            Stage::Confirm(code, name) => {
                let id = menu.input.entity_id();
                let code = *code;
                body = body
                    .child(destination(name))
                    .child("Only approve if this code matches the one on your phone.")
                    .child(
                        bold(format!("{code:08X}"))
                            .font_family(chat::MONO)
                            .text_center()
                            .text_size(unit(36.))
                            .line_height(unit(54.))
                            .text_color(rgb(ACCENT)),
                    )
                    .child(div().text_color(rgb(SOFT)).child("This phone will be able to read sessions and files and run commands through Ply agents."))
                    .child(
                        bold("Codes match · Approve phone")
                            .id("phone-approve")
                            .text_center()
                            .text_color(rgb(BG))
                            .bg(rgb(ACCENT))
                            .rounded(unit(7.))
                            .py(unit(10.))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(0xb4eab7)))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |v, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(menu) = &mut v.panel
                                    && menu.input.entity_id() == id
                                    && let Some(phone) = &mut menu.phone
                                    && matches!(phone.stage, Stage::Confirm(active, _) if active == code)
                                    && phone.approve.send(()).is_ok()
                                {
                                    phone.stage = Stage::Authorizing;
                                    cx.notify();
                                }
                            })),
                    );
            }
            Stage::Authorizing => body = body.child("Authorizing this phone on the server…"),
            Stage::Authorized => {
                body = body
                    .child(bold("Phone authorized").text_color(rgb(ACCENT)))
                    .child("Finish connecting in Ply on your phone.")
                    .child(twingate());
            }
            Stage::Failed(message) => {
                body = body
                    .child(div().text_color(rgb(GOLD)).child(message.clone()))
                    .child(
                        label("Try again", ACCENT)
                            .id("phone-retry")
                            .cursor_pointer()
                            .hover(|d| d.text_color(rgb(FG)))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.begin_pairing(cx);
                                cx.notify();
                            })),
                    );
            }
        }
        card(width, 20.).child(
            div()
                .id("phone-pairing")
                .max_h(unit(height))
                .overflow_y_scroll()
                .child(body),
        )
    }
}
