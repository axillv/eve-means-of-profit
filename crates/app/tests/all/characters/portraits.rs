use super::*;

/// A 16 by 16 picture that is red everywhere.
const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0xf3, 0xff,
    0x61, 0x00, 0x00, 0x00, 0x19, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x9f, 0x12, 0xcc, 0x30, 0x6a, 0xc0, 0xa8, 0x01, 0xa3, 0x06, 0x0c, 0x17, 0x03, 0x00, 0x30, 0xc4,
    0xfe, 0x10, 0x8a, 0xc6, 0x4c, 0xe5, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
    0x60, 0x82,
];

#[test]
fn a_portrait_fills_the_row_less_its_gap_at_every_density() {
    assert_eq!(portrait_size(Density::Dense), 16.0);
    assert_eq!(portrait_size(Density::Normal), 20.0);
    assert_eq!(portrait_size(Density::Sparse), 24.0);
}

#[test]
fn a_kept_portrait_draws_with_the_name_and_a_missing_one_stays_blank() {
    let env = env();
    let dir = env.data.join("images");
    fs::create_dir_all(&dir).expect("the image folder");
    fs::write(images::cache_path(&dir, Picture::Character(MAIN)), RED_PNG)
        .expect("the kept portrait");
    let eve = FakeEve::new(&env, partial);
    let mut harness = open(&env, &eve);
    // The app's own fetcher would reach the image server; keep the missing picture offline.
    // `init` replaces the state, so this also forgets what the app loaded before.
    images::init(&harness.ctx, &dir, Arc::new(NoImages));
    assert!(!images::is_loaded(&harness.ctx, Picture::Character(MAIN)));
    until(&mut harness, "Main's portrait", |h| {
        images::is_loaded(&h.ctx, Picture::Character(MAIN))
    });
    assert!(images::is_loaded(&harness.ctx, Picture::Character(MAIN)));
    assert!(!images::is_loaded(&harness.ctx, Picture::Character(ALT)));
    assert!(shown(&harness, "Main"));
    assert!(shown(&harness, "Alt"));
}

/// Kessa Dorn read four minutes ago, Tamo Rhul two days ago with an expired login, two accounts,
/// and a jEve profile with both of them and Orin Vask.
fn kessa_and_tamo(env: &Env, jeve: &Path) -> Harness<'static, App> {
    const ORIN: u64 = 2_112_000_005;
    /// 2026-12-20 00:00 UTC.
    const COUNTED: i64 = 1_797_724_800;
    fn read_at(id: u64, at: i64) -> CharacterData {
        CharacterData {
            character_id: id,
            assets: Some(held(owned(id, Vec::new()), at, None)),
            orders: Some(held(Vec::new(), at, None)),
            jobs: Some(held(Vec::new(), at, None)),
            wallet: Some(held(Money::ZERO, at, None)),
            contracts: None,
        }
    }
    saved::save_character(&esi_dir(env), &read_at(MAIN, NOW - 240)).expect("Kessa's data");
    saved::save_character(&esi_dir(env), &read_at(ALT, NOW - 172_800)).expect("Tamo's data");
    {
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        for (id, short) in [(MAIN, "Kessa"), (ALT, "Tamo")] {
            store
                .set_setting(&format!("character.short.{id}"), short)
                .expect("the short name");
        }
        let main = store.add_account("Main").expect("the account");
        store.add_account("Alt").expect("the empty account");
        for id in [MAIN, ALT] {
            store.set_account(id, Some(main)).expect("in the account");
        }
        store.set_plex(main, 110, COUNTED).expect("the PLEX count");
    }
    fill_jeve(jeve);
    let connection = Connection::open(jeve.join("#Default.db")).expect("database");
    connection
        .execute_batch(&format!(
            "DELETE FROM assets; DELETE FROM owners;
             INSERT INTO owners (accountid, ownerid, name, show, invalid, assetslastupdate, scopes) VALUES
              ('j1', {ORIN}, 'Orin Vask', 1, 0, 740800000, 'esi-assets.read_assets.v1'),
              ('j2', {MAIN}, 'Kessa Dorn', 1, 0, 740800000, 'esi-assets.read_assets.v1'),
              ('j3', {ALT}, 'Tamo Rhul', 1, 0, 740800000, 'esi-assets.read_assets.v1');"
        ))
        .expect("the profile");
    drop(connection);
    let mut eve = FakeEve::new(env, all_not_yet);
    eve.characters = vec![
        character(MAIN, "Kessa Dorn", Login::Ok),
        character(ALT, "Tamo Rhul", Login::Expired),
    ];
    eve.jeve = Some(jeve.to_path_buf());
    let mut harness = open_app(env, &eve, true);
    drop(settle_start(&mut harness));
    until(&mut harness, "the jEve card", |h| {
        shown(h, "Orin Vask") && shown(h, "Import wallet history")
    });
    harness.set_size(vec2(1280.0, 720.0));
    clear_notices(&mut harness);
    eve_means_of_profit::table::resort_all(&harness.ctx);
    frames(&mut harness);
    harness
}

#[test]
fn the_characters_page_matches_its_snapshot() {
    let env = env();
    let jeve = TempDir::new().expect("a temp folder");
    let mut harness = kessa_and_tamo(&env, jeve.path());
    for text in ["4m", "2d", "3d", "110", "2026-12-20", "Not set", "Expired"] {
        assert!(shown(&harness, text), "{text} is drawn");
    }
    crate::ui::no_images(&mut harness);
    // The pointer on Kessa's row shows its two buttons.
    harness
        .get_all_by_label("OK")
        .next()
        .expect("Kessa's login")
        .hover();
    frames(&mut harness);
    crate::ui::picture(&mut harness, "characters");
}

#[test]
fn the_permissions_window_matches_its_snapshot() {
    let env = env();
    let jeve = TempDir::new().expect("a temp folder");
    let mut harness = kessa_and_tamo(&env, jeve.path());
    harness.get_by_label("Permissions").click();
    frames(&mut harness);
    harness.remove_cursor();
    frames(&mut harness);
    crate::ui::snapshot(&mut harness, "characters-permissions");
}

#[test]
fn the_page_and_its_window_fit_a_zoomed_screen() {
    let env = env();
    let jeve = TempDir::new().expect("a temp folder");
    let mut harness = kessa_and_tamo(&env, jeve.path());
    harness.set_size(vec2(840.0, 509.0));
    crate::ui::no_images(&mut harness);
    harness
        .get_all_by_label("OK")
        .next()
        .expect("Kessa's login")
        .hover();
    frames(&mut harness);
    for label in ["Remove", "Set PLEX"] {
        let rect = harness
            .get_all_by_label(label)
            .next()
            .expect("a row button")
            .rect();
        assert!(rect.right() <= 824.0, "{label} {rect:?}");
    }
    crate::ui::picture(&mut harness, "characters-zoomed");
    harness.get_by_label("Permissions").click();
    frames(&mut harness);
    for label in ["Reset", "Cancel", "Save"] {
        let rect = harness
            .get_all_by_label(label)
            .next()
            .expect("a footer button")
            .rect();
        assert!(
            rect.bottom() <= 509.0 && rect.right() <= 840.0,
            "{label} {rect:?}"
        );
    }
    crate::ui::snapshot(&mut harness, "characters-permissions-zoomed");
}
