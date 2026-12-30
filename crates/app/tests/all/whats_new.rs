//! Pictures of the `What's new` window with the text of a published release.

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::Path;

    use egui::{Id, vec2};
    use egui_kittest::kittest::Queryable;
    use eve_means_of_profit::AppConfig;
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::session::NoEve;
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError};
    use mop_store::Store;
    use tempfile::TempDir;

    use crate::ui::{snapshot, start_app, wait_for_app};

    const NOW: i64 = 1_000_000;
    /// The text of release 0.1.1, as it was published.
    const RELEASE_TEXT: &str = include_str!("../fixtures/release-0.1.1.md");

    /// A GitHub whose newest release is well ahead of this build, with the 0.1.1 text.
    struct Github;

    impl Fetch for Github {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Ok(
                serde_json::json!({"tag_name": "v0.9.0", "body": RELEASE_TEXT, "assets": []})
                    .to_string(),
            )
        }

        fn download(
            &self,
            _url: &str,
            _dest: &mut dyn Write,
            _progress: &mut dyn FnMut(u64, Option<u64>) -> ControlFlow<()>,
        ) -> Result<u64, FetchError> {
            Err(FetchError::Http { status: 503 })
        }
    }

    struct NoPrices;

    impl BytesHttp for NoPrices {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// Takes the picture `name` of the window over an empty Jobs page on a screen of `size`,
    /// after dragging its corner by `stretch` when there is one.
    fn picture_of_the_window(size: egui::Vec2, stretch: Option<egui::Vec2>, name: &str) {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("the data folder");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../sde/tests/fixtures/sde-3607705");
        mop_sde::import(&fixture, &data.join("sde.sqlite")).expect("the game data imports");
        let mut store = Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("the settings read");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("the settings save");
        drop(store);
        let mut harness = start_app(
            size,
            AppConfig {
                data_dir: data,
                cache_dir: dir.path().join("cache"),
                fetch: Box::new(Github),
                clock: Box::new(|| NOW),
                eve: Box::new(NoEve),
                market: Box::new(NoPrices),
            },
        );
        harness.state_mut().show_page(Page::Jobs);
        harness.state_mut().check_for_new_version_at_start();
        wait_for_app(&mut harness);
        // The bottom line's message names this build's version, which a picture must not.
        harness.state_mut().shared_mut().notices.clear();
        harness.run_steps(2);
        if let Some(by) = stretch {
            let window = harness
                .ctx
                .memory(|memory| memory.area_rect(Id::new("whats new window")))
                .expect("the window is open");
            let corner = window.right_bottom() - vec2(1.0, 1.0);
            harness.hover_at(corner);
            harness.run_steps(1);
            harness.drag_at(corner);
            harness.run_steps(1);
            harness.hover_at(corner + by);
            harness.run_steps(1);
            harness.drop_at(corner + by);
            harness.run_steps(3);
        }
        assert!(harness.query_by_label("Later").is_some());
        snapshot(&mut harness, name);
    }

    #[test]
    fn the_window_at_1280_by_720() {
        picture_of_the_window(vec2(1280.0, 720.0), None, "whats-new");
    }

    #[test]
    fn the_window_on_a_840_by_509_screen() {
        picture_of_the_window(vec2(840.0, 509.0), None, "whats-new-small");
    }

    #[test]
    fn the_window_stretched() {
        picture_of_the_window(
            vec2(1280.0, 720.0),
            Some(vec2(240.0, 90.0)),
            "whats-new-stretched",
        );
    }
}
