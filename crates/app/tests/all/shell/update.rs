use super::*;

const NEW_BUILD: u64 = 3_607_800;

/// Clicks Update in the notice at the bottom of the window; a page can have an Update of its own.
fn click_update(harness: &mut Harness<'_, App>) {
    harness
        .query_all_by_label("Update")
        .max_by(|a, b| a.rect().max.y.total_cmp(&b.rect().max.y))
        .expect("the notice's Update")
        .click();
}

#[test]
fn a_newer_build_replaces_the_installed_game_data() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(900_000);
    let fake = Fake::new(Latest::Body(latest_body(NEW_BUILD))).serving_build(NEW_BUILD);
    let mut harness = start(fake, &folders);
    until(&mut harness, "the update notice", |h| {
        shown(h, "Game data build 3607800 is available.")
    });
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .sde
            .as_ref()
            .unwrap()
            .build()
            .unwrap()
            .number,
        BUILD
    );

    click_update(&mut harness);
    until(&mut harness, "the updated notice", |h| {
        shown(h, "Game data updated to build 3607800.")
    });
    assert_eq!(
        harness
            .state_mut()
            .shared_mut()
            .sde
            .as_ref()
            .unwrap()
            .build()
            .unwrap()
            .number,
        NEW_BUILD
    );
    assert!(!folders.data.join("sde.sqlite.new").exists());
    assert_eq!(
        fs::read_dir(&folders.cache).unwrap().count(),
        0,
        "the download folder is empty"
    );
}

#[test]
fn a_failed_swap_keeps_the_old_game_data_and_shows_the_error() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(900_000);
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(Latest::Body(latest_body(NEW_BUILD)))
        .serving_build(NEW_BUILD)
        .held(4, gate);
    let mut harness = start(fake, &folders);
    until(&mut harness, "the update notice", |h| {
        shown(h, "Game data build 3607800 is available.")
    });
    click_update(&mut harness);
    until(&mut harness, "the update progress", |h| {
        h.query_all_by_label_contains("Updating game data:")
            .next()
            .is_some()
    });
    release
        .send(())
        .expect("the download is waiting for the release");

    // Let the background job write the new file and remove the zip, without drawing a frame that
    // would take its result. Then remove the new file so putting it in place fails on every system.
    let pending = folders.data.join("sde.sqlite.new");
    let zip = folders.cache.join(format!("sde-{NEW_BUILD}.zip"));
    let started = Instant::now();
    while !pending.is_file() || zip.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for the prepared game data"
        );
        thread::sleep(Duration::from_millis(5));
    }
    fs::remove_file(&pending).unwrap();

    until(&mut harness, "the update error", |h| {
        h.query_all_by_label_contains("Could not update the game data: ")
            .next()
            .is_some()
    });
    let shared = harness.state_mut().shared_mut();
    assert_eq!(shared.sde.as_ref().unwrap().build().unwrap().number, BUILD);
    assert!(
        shared
            .notices
            .iter()
            .any(|notice| notice.text.starts_with("Could not update the game data: "))
    );
    assert!(!pending.exists());
}

#[test]
fn a_job_queued_behind_the_update_sees_the_new_build_in_the_database() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(900_000);
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(Latest::Body(latest_body(NEW_BUILD)))
        .serving_build(NEW_BUILD)
        .held(4, gate);
    let mut harness = start(fake, &folders);
    until(&mut harness, "the update notice", |h| {
        shown(h, "Game data build 3607800 is available.")
    });
    click_update(&mut harness);
    until(&mut harness, "the update progress", |h| {
        h.query_all_by_label_contains("Updating game data:")
            .next()
            .is_some()
    });

    let (checked_tx, checked_rx) = mpsc::channel();
    let sde_path = folders.sde_db();
    let queued = harness
        .state_mut()
        .shared_mut()
        .worker
        .run(Box::new(move || {
            let sde = mop_sde::Sde::open(&sde_path).expect("the game data opens");
            let build = sde.build().expect("the build reads").number;
            checked_tx.send(build).expect("the probe result is read");
        }));
    assert!(queued, "the probe job is queued");
    release
        .send(())
        .expect("the download is waiting for the release");

    let started = Instant::now();
    let build = loop {
        match checked_rx.try_recv() {
            Ok(build) => break build,
            Err(mpsc::TryRecvError::Empty) => {
                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "timed out waiting for the job queued behind the update"
                );
                harness.run_steps(1);
                thread::sleep(Duration::from_millis(5));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                panic!("the job queued behind the update did not answer")
            }
        }
    };
    assert_eq!(build, NEW_BUILD);
}

#[test]
fn closing_the_app_after_the_download_does_not_wait_for_the_timeout() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(900_000);
    let dropped = Arc::new(AtomicBool::new(false));
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(Latest::Body(latest_body(NEW_BUILD)))
        .serving_build(NEW_BUILD)
        .held(4, gate)
        .reporting_drop(Arc::clone(&dropped));
    let mut harness = start(fake, &folders);
    until(&mut harness, "the update notice", |h| {
        shown(h, "Game data build 3607800 is available.")
    });
    click_update(&mut harness);
    until(&mut harness, "the update progress", |h| {
        h.query_all_by_label_contains("Updating game data:")
            .next()
            .is_some()
    });
    release
        .send(())
        .expect("the download is waiting for the release");

    let pending = folders.data.join("sde.sqlite.new");
    let zip = folders.cache.join(format!("sde-{NEW_BUILD}.zip"));
    let started = Instant::now();
    while !pending.is_file() || zip.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for the prepared game data"
        );
        thread::sleep(Duration::from_millis(5));
    }

    // Close the app before a frame takes the result: dropping the event drops its answer sender.
    drop(harness);
    let closed = Instant::now();
    while !dropped.load(Ordering::SeqCst) {
        assert!(
            closed.elapsed() < Duration::from_secs(2),
            "the download job waited for its timeout instead of ending when the app closed"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_hidden_window_still_puts_the_new_game_data_in_place() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(900_000);
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(Latest::Body(latest_body(NEW_BUILD)))
        .serving_build(NEW_BUILD)
        .held(4, gate);
    let mut harness = start(fake, &folders);
    until(&mut harness, "the update notice", |h| {
        shown(h, "Game data build 3607800 is available.")
    });
    click_update(&mut harness);
    until(&mut harness, "the update progress", |h| {
        h.query_all_by_label_contains("Updating game data:")
            .next()
            .is_some()
    });
    release
        .send(())
        .expect("the download is waiting for the release");

    // A hidden window draws no frame: only `logic` runs.
    let ctx = harness.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let hidden = egui::RawInput {
        viewports: std::iter::once((
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                minimized: Some(true),
                ..Default::default()
            },
        ))
        .collect(),
        ..Default::default()
    };
    let started = Instant::now();
    loop {
        let app = harness.state_mut();
        drop(ctx.run_logic(&hidden, |ctx| eframe::App::logic(app, ctx, &mut frame)));
        let sde = app
            .shared_mut()
            .sde
            .as_ref()
            .expect("the game data is open");
        if sde.build().expect("the build reads").number == NEW_BUILD {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for the new game data"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!folders.data.join("sde.sqlite.new").exists());

    harness.run_steps(2);
    assert!(shown(&harness, "Game data updated to build 3607800."));
    assert!(
        harness
            .query_all_by_label_contains("Updating game data:")
            .next()
            .is_none(),
        "the progress is gone when the window shows again"
    );
}

#[test]
fn a_first_download_is_kept_when_the_app_closes_before_showing_it() {
    let folders = Folders::new();
    let (release, gate) = mpsc::channel();
    let fake = Fake::new(Latest::Body(latest_body(BUILD))).held(2, gate);
    let mut harness = start(fake, &folders);
    until(&mut harness, "half the download", |h| {
        h.query_all_by_label_contains("Build 3607705 · ")
            .next()
            .is_some()
    });
    release
        .send(())
        .expect("the download is waiting for the release");

    let started = Instant::now();
    while !folders.sde_db().is_file() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for the game data"
        );
        thread::sleep(Duration::from_millis(5));
    }
    drop(harness);
    let sde = mop_sde::Sde::open(&folders.sde_db()).expect("the game data opens");
    assert_eq!(sde.build().expect("the build reads").number, BUILD);
}
