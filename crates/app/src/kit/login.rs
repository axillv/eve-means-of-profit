//! The EVE login button: CCP's picture at control height, or plain words until it is on disk.

use egui::{Response, Sense, Ui, vec2};

use crate::images::{self, Picture};
use crate::theme::{Style, height, width};

/// The one control that starts an EVE login. The caller starts the login when it is clicked.
pub fn eve_login(ui: &mut Ui, style: &Style) -> Response {
    let picture = Picture::Login {
        dark: ui.visuals().dark_mode,
    };
    if images::ready(ui.ctx(), picture) {
        images::show_at(
            ui,
            picture,
            vec2(width::LOGIN, height::CONTROL),
            Sense::click(),
        )
    } else {
        super::add_button(
            ui,
            style,
            "Log in with EVE Online",
            super::ButtonKind::Plain,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Cursor;
    use std::rc::Rc;
    use std::sync::Arc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use tempfile::tempdir;

    use crate::images::{Fetch, cache_path, init, keep};
    use crate::theme::Style;

    use super::*;

    /// A red picture the shape of CCP's login button, 270 by 45, so it scales down evenly.
    fn login_png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(270, 45, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("the test picture encodes");
        bytes
    }

    /// A fetch that always fails, so no test reaches the network.
    struct Offline;

    impl Fetch for Offline {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("offline".to_owned())
        }
    }

    /// One login button that counts its clicks.
    fn harness(clicks: Rc<Cell<usize>>) -> Harness<'static> {
        let style = Style::eve_dense();
        Harness::builder()
            .with_size(vec2(400.0, 200.0))
            .build_ui(move |ui| {
                style.apply(ui.ctx());
                if eve_login(ui, &style).clicked() {
                    clicks.set(clicks.get() + 1);
                }
            })
    }

    #[test]
    fn without_init_the_login_is_a_plain_button_that_clicks() {
        let clicks = Rc::new(Cell::new(0));
        let mut harness = harness(Rc::clone(&clicks));
        harness.run_steps(2);

        let node = harness.get_by_label("Log in with EVE Online");
        assert_eq!(node.rect().height(), 28.0);
        node.click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn a_kept_login_picture_is_the_ccp_button() {
        let dir = tempdir().expect("a temporary folder");
        let picture = Picture::Login { dark: true };
        assert!(keep(&cache_path(dir.path(), picture), &login_png()));

        let clicks = Rc::new(Cell::new(0));
        let mut harness = harness(Rc::clone(&clicks));
        init(&harness.ctx, dir.path(), Arc::new(Offline));
        harness.run_steps(2);

        let node = harness.get_by_label("LOG IN with EVE Online");
        assert_eq!(node.rect().width(), 168.0);
        assert_eq!(node.rect().height(), 28.0);
        node.click();
        harness.run_steps(2);
        assert_eq!(clicks.get(), 1);
    }
}
