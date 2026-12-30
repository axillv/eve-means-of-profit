use super::*;

#[test]
fn ctrl_plus_minus_and_zero_change_and_save_the_interface_size() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(990_000);
    let mut harness = start(Fake::new(Latest::Body(latest_body(BUILD))), &folders);
    until(&mut harness, "the build pages", build_page_shown);
    assert!(
        (zoom(&harness) - 1.0).abs() < 0.001,
        "a new folder starts at 100%"
    );

    harness.key_press_modifiers(Modifiers::COMMAND, Key::Equals);
    settle(&mut harness);
    assert!(
        (zoom(&harness) - 1.25).abs() < 0.001,
        "Ctrl + goes one size up"
    );
    assert_eq!(saved_size(&folders), InterfaceSize::P125);

    harness.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
    settle(&mut harness);
    assert!((zoom(&harness) - 1.5).abs() < 0.001, "Ctrl + goes on up");
    assert_eq!(saved_size(&folders), InterfaceSize::P150);

    harness.key_press_modifiers(Modifiers::COMMAND, Key::Minus);
    settle(&mut harness);
    assert!(
        (zoom(&harness) - 1.25).abs() < 0.001,
        "Ctrl − goes one size down"
    );
    assert_eq!(saved_size(&folders), InterfaceSize::P125);

    harness.key_press_modifiers(Modifiers::COMMAND, Key::Num0);
    settle(&mut harness);
    assert!(
        (zoom(&harness) - 1.0).abs() < 0.001,
        "Ctrl 0 goes back to 100%"
    );
    assert_eq!(saved_size(&folders), InterfaceSize::P100);
}

#[test]
fn the_interface_size_stops_at_each_end_without_a_notice() {
    for (size, key) in [
        (InterfaceSize::P200, Key::Plus),
        (InterfaceSize::P100, Key::Minus),
    ] {
        let folders = Folders::new();
        folders.install_game_data();
        folders.set_last_check(990_000);
        folders.set_interface_size(size);
        let mut harness = start(Fake::new(Latest::Body(latest_body(BUILD))), &folders);
        until(&mut harness, "the build pages", build_page_shown);
        assert!((zoom(&harness) - (f32::from(size.percent()) / 100.0)).abs() < 0.001);

        let notices = harness.state_mut().shared_mut().notices.len();
        harness.key_press_modifiers(Modifiers::COMMAND, key);
        settle(&mut harness);
        assert!((zoom(&harness) - (f32::from(size.percent()) / 100.0)).abs() < 0.001);
        assert_eq!(harness.state_mut().shared_mut().notices.len(), notices);
        assert_eq!(saved_size(&folders), size);
    }
}

/// The straight lines drawn in the frame, as their two ends.
fn straight_lines(harness: &Harness<'_, App>) -> Vec<(Pos2, Pos2)> {
    fn collect(shape: &egui::Shape, lines: &mut Vec<(Pos2, Pos2)>) {
        if let egui::Shape::Vec(shapes) = shape {
            for shape in shapes {
                collect(shape, lines);
            }
        }
        if let egui::Shape::LineSegment { points, .. } = shape {
            lines.push((points[0], points[1]));
        }
    }
    let mut lines = Vec::new();
    for clipped in &harness.output().shapes {
        collect(&clipped.shape, &mut lines);
    }
    lines
}

#[test]
fn the_menu_scrolls_in_a_small_window_and_reaches_settings() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(990_000);
    let mut harness = start(Fake::new(Latest::Body(latest_body(BUILD))), &folders);
    until(&mut harness, "the build pages", build_page_shown);
    // 1024x640 at 200%: half the points, twice the pixels for each.
    harness.set_pixels_per_point(2.0);
    harness.run_steps(2);
    harness.set_size(vec2(512.0, 320.0));
    settle(&mut harness);

    let lines = straight_lines(&harness);
    let menu_bottom = lines
        .iter()
        .filter(|(a, b)| (a.x - b.x).abs() < 0.01 && a.x < 50.0 && (a.y - b.y).abs() > 20.0)
        .map(|(a, b)| a.y.max(b.y))
        .fold(f32::MIN, f32::max);
    let bottom_line_top = lines
        .iter()
        .filter(|(a, b)| (a.y - b.y).abs() < 0.01 && (a.x - b.x).abs() > 400.0)
        .map(|(a, _)| a.y)
        .fold(f32::MIN, f32::max);
    assert!(menu_bottom > 20.0, "the menu's right edge line is drawn");
    assert!(bottom_line_top > 200.0, "the bottom line's top is drawn");
    assert!(
        menu_bottom <= bottom_line_top + 0.01,
        "the menu ends at {menu_bottom}, above the bottom line at {bottom_line_top}"
    );

    let rail = Pos2::new(24.0, 160.0);
    harness.hover_at(rail);
    harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -600.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    harness.run_steps(20);
    let settings = harness
        .query_all_by_label(Page::Setup.label())
        .find(|node| node.rect().min.x < 50.0)
        .expect("the Settings rail entry");
    assert!(
        settings.rect().bottom() <= bottom_line_top + 0.01,
        "Settings is above the bottom line after scrolling: {:?}",
        settings.rect()
    );
    settings.click();
    settle(&mut harness);
    until(&mut harness, "the settings page", |h| {
        shown(h, "Freight services")
    });
}

#[test]
fn a_saved_interface_size_sets_the_zoom_at_start() {
    let folders = Folders::new();
    folders.install_game_data();
    folders.set_last_check(990_000);
    folders.set_interface_size(InterfaceSize::P150);
    let mut harness = start(Fake::new(Latest::Body(latest_body(BUILD))), &folders);
    until(&mut harness, "the build pages", build_page_shown);
    assert!(
        (zoom(&harness) - 1.5).abs() < 0.001,
        "the app starts at 150%"
    );
    assert!(!harness.ctx.options(|options| options.zoom_with_keyboard));
}
