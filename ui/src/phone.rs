use super::*;
use image::{Frame, Rgba, RgbaImage};
use qrcode::{Color, QrCode};
use quota::{GOLD, SOFT, bold, card, label, row, rule, space};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};

mod local;
pub(crate) mod ssh;

pub(crate) enum Pairing {
    Preparing,
    Scan(
        Arc<RenderImage>,
        Arc<ssh::Server>,
        bool,
        Option<local::Offer>,
    ),
    Confirm(u64, Arc<ssh::Server>, String, Option<Arc<local::Receipt>>),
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

fn confirm(server: Arc<ssh::Server>, key: String, receipt: Option<Arc<local::Receipt>>) -> Pairing {
    let code = u64::from_be_bytes(Sha256::digest(key.as_bytes())[..8].try_into().unwrap());
    Pairing::Confirm(code, server, key, receipt)
}

impl Preview {
    pub(crate) fn begin_pairing(&mut self, cx: &mut Context<Self>) {
        self.pairing_task(Pairing::Preparing, cx, || {
            let server = ssh::Server::current()?;
            let local = local::Offer::open().ok();
            let endpoint = local.as_ref().map(local::Offer::endpoint).transpose()?;
            let payload = serde_json::to_vec(&json!({"v":2,"server":server,"local":endpoint}))?;
            Ok(Pairing::Scan(
                qr_image(&payload)?,
                Arc::new(server),
                false,
                local,
            ))
        });
    }

    fn pairing_task(
        &mut self,
        stage: Pairing,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> io::Result<Pairing> + Send + 'static,
    ) {
        let menu = self.panel.as_mut().unwrap();
        let id = menu.input.entity_id();
        menu.phone = Some(stage);
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |view, cx| {
            let next = task
                .await
                .unwrap_or_else(|e| Pairing::Failed(e.to_string().into()));
            let _ = view.update(cx, |v, cx| {
                if let Some(menu) = &mut v.panel
                    && menu.input.entity_id() == id
                {
                    menu.phone = Some(next);
                    if matches!(menu.phone, Some(Pairing::Scan(.., Some(_)))) {
                        v.wait_for_phone(cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn approve_phone(
        &mut self,
        server: Arc<ssh::Server>,
        key: String,
        receipt: Option<Arc<local::Receipt>>,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        self.pairing_task(Pairing::Authorizing, cx, move || {
            server.authorize(&key)?;
            if let Some(receipt) = receipt {
                executor
                    .clone()
                    .spawn(async move {
                        for _ in 0..12 {
                            receipt.approved();
                            executor.timer(std::time::Duration::from_secs(1)).await;
                        }
                    })
                    .detach();
            }
            Ok(Pairing::Authorized)
        });
    }

    fn wait_for_phone(&self, cx: &mut Context<Self>) {
        let id = self.panel.as_ref().unwrap().input.entity_id();
        cx.spawn(async move |view, cx| {
            let expires = std::time::Instant::now() + std::time::Duration::from_secs(120);
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                if view
                    .update(cx, |v, cx| {
                        let Some(menu) = v.panel.as_mut().filter(|m| m.input.entity_id() == id)
                        else {
                            return false;
                        };
                        let Some(Pairing::Scan(_, server, _, local)) = &mut menu.phone else {
                            return false;
                        };
                        if std::time::Instant::now() >= expires {
                            *local = None;
                            cx.notify();
                            return false;
                        }
                        let Some((key, peer)) = local.as_ref().and_then(local::Offer::receive)
                        else {
                            return true;
                        };
                        let receipt = local.take().unwrap().receipt(peer);
                        menu.phone = Some(confirm(server.clone(), key, Some(Arc::new(receipt))));
                        cx.notify();
                        false
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn paste_phone(&mut self, cx: &mut Context<Self>) {
        let Some(Pairing::Scan(_, server, invalid, _)) =
            self.panel.as_mut().and_then(|m| m.phone.as_mut())
        else {
            return;
        };
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let Some(key) = text
            .trim()
            .strip_prefix("ply-phone:")
            .filter(|s| ssh::ed25519(s))
        else {
            *invalid = true;
            cx.notify();
            return;
        };
        let next = confirm(server.clone(), key.to_owned(), None);
        self.panel.as_mut().unwrap().phone = Some(next);
        cx.notify();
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
        use Pairing as Stage;
        let stage = menu.phone.as_ref().unwrap();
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
        let destination = |server: &ssh::Server| {
            div()
                .font_family(chat::MONO)
                .text_size(unit(14.))
                .text_color(rgb(SOFT))
                .child(server.destination())
        };
        let twingate = || {
            div()
                .text_color(rgb(SOFT))
                .child("If your server uses Twingate, sign in on your phone first.")
        };
        match stage {
            Stage::Preparing => body = body.child("Checking your SSH connection…"),
            Stage::Scan(image, server, invalid, local) => {
                let size = (height - 330.).clamp(196., 310.).min(width - 44.);
                body = body
                    .child(destination(server))
                    .child(if local.is_some() {
                        "Scan in Ply on your phone, then compare the codes here."
                    } else {
                        "Scan in Ply on your phone, then tap Copy pairing code."
                    })
                    .child(
                        row()
                            .justify_center()
                            .child(img(image.clone()).size(unit(size))),
                    )
                    .child(
                        bold("Paste pairing code")
                            .id("paste-phone")
                            .text_center()
                            .rounded(unit(7.))
                            .bg(rgb(RULE))
                            .py(unit(10.))
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, _, cx| v.paste_phone(cx))),
                    )
                    .when(*invalid, |d| {
                        d.child(label(
                            "No pairing code found. Copy it on this Mac using Share on your phone.",
                            GOLD,
                        ))
                    })
                    .child(twingate());
            }
            Stage::Confirm(code, server, _, receipt) => {
                let id = menu.input.entity_id();
                let code = *code;
                body = body
                    .child(destination(server))
                    .child("Only approve if this code matches the one on your phone.")
                    .child(
                        bold(if receipt.is_some() { format!("{code:016X}") } else { format!("{:08X}", code >> 32) })
                            .font_family(chat::MONO)
                            .text_center()
                            .text_size(unit(if receipt.is_some() { 26. } else { 36. }))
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
                                if let Some(menu) = &v.panel
                                    && menu.input.entity_id() == id
                                    && let Some(Stage::Confirm(active, server, key, receipt)) = &menu.phone
                                    && *active == code
                                {
                                    v.approve_phone(server.clone(), key.clone(), receipt.clone(), cx);
                                    cx.notify();
                                }
                            })),
                    );
            }
            Stage::Authorizing => body = body.child("Authorizing this phone on the server…"),
            Stage::Authorized => {
                body = body
                    .child(bold("Phone authorized").text_color(rgb(ACCENT)))
                    .child("If your phone hasn’t connected, tap Connect to server.")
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
