mod desk;
mod fixture;
mod paint;
mod panes;

use desk::{Desk, Layout};
use eframe::egui;

fn main() -> eframe::Result {
    let (layout, name) = match std::env::args().nth(1).as_deref() {
        None | Some("studio") => (Layout::Studio, "Plywake  /  Studio"),
        Some("folio") => (Layout::Folio, "Plywake  /  Folio"),
        _ => {
            eprintln!("usage: plywake-ui [studio|folio]");
            std::process::exit(2);
        }
    };
    eframe::run_native(
        name,
        eframe::NativeOptions {
            renderer: eframe::Renderer::Glow,
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1440., 960.])
                .with_min_inner_size([1050., 740.]),
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(Desk::new(&cc.egui_ctx, layout)))),
    )
}
