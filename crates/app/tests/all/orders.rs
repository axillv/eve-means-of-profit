//! Acceptance tests for the Orders page: the rows against saved order books, the fee bill, the
//! footer, the settings and the background reads. The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {
    use std::cell::Cell as Flag;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread;
    use std::time::Duration;

    use egui::{Context, Key, vec2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use eve_means_of_profit::Shared;
    use eve_means_of_profit::build::prices::Prices;
    use eve_means_of_profit::characters;
    use eve_means_of_profit::claims::ClaimsState;
    use eve_means_of_profit::empty;
    use eve_means_of_profit::kit::fmt::{self, Separators};
    use eve_means_of_profit::orders::OrdersPage;
    use eve_means_of_profit::orders::page::{show, tick};
    use eve_means_of_profit::rail::Page;
    use eve_means_of_profit::selection::Selection;
    use eve_means_of_profit::session::{EveAccess, PendingLogin, Saved, Session};
    use eve_means_of_profit::theme::Style;
    use eve_means_of_profit::worker::Worker;
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::fees::{Standing, relist_fee};
    use mop_core::money::{Money, Rate};
    use mop_core::price_step::one_step_under;
    use mop_esi::character_data::{CharacterData, Fetched, Kind, Order, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::places::{FIRST_STRUCTURE_ID, NamingReport, StructureNames};
    use mop_esi::skills::{CharacterSkills, NpcStanding};
    use mop_market::book::{Order as BookOrder, Range};
    use mop_market::error::MarketError;
    use mop_market::fuzzwork::{BytesHttp, BytesResponse};
    use mop_sde::{Fetch, FetchError, Sde, import};
    use mop_store::hub_sales::Placement;
    use mop_store::hubs::Reach;
    use mop_store::wallet::JournalRow;
    use mop_store::{CharacterStanding, Density, FeeSettings, StandingKind, Store};
    use rusqlite::Connection;
    use tempfile::TempDir;

    use crate::ui::{click, coloured, hover, on_row, shown};

    const NOW: i64 = 1_000_000;
    const DAY: i64 = 86_400;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const KESSA: u64 = 101;
    const TAMO: u64 = 102;
    const JITA: i64 = 60_003_760;
    const JITA_SYSTEM: u32 = 30_000_142;
    const FORGE: u32 = 10_000_002;
    const PAU: u32 = 11_688;
    const MORPHITE: u32 = 11_399;
    const TRITANIUM: u32 = 34;
    const RELIST_SKILL: u32 = 16_597;
    const AT_NOW: &str = "Mon, 12 Jan 1970 13:46:40 GMT";

    /// The game data is installed by the test, so nothing here asks the network for it.
    struct NoNetwork;

    impl Fetch for NoNetwork {
        fn get_text(&self, _url: &str) -> Result<String, FetchError> {
            Err(FetchError::Http { status: 503 })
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

    struct NoBytes;

    impl BytesHttp for NoBytes {
        fn get_bytes(
            &self,
            _url: &str,
            _if_none_match: Option<&str>,
        ) -> Result<BytesResponse, MarketError> {
            Err(MarketError::Network("not in these tests".to_owned()))
        }
    }

    /// ESI's HTTP answers for the book update, recording each request.
    #[derive(Clone, Default)]
    struct RecordingHttp {
        calls: Arc<Mutex<Vec<String>>>,
        replies: Arc<Mutex<BTreeMap<(u32, u32), String>>>,
        log: Arc<Mutex<Vec<char>>>,
    }

    impl RecordingHttp {
        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn add_book(&self, region: u32, type_id: u32, orders: &[BookOrder]) {
            let json: Vec<String> = orders
                .iter()
                .map(|order| {
                    format!(
                        "{{\"order_id\":{},\"type_id\":{},\"location_id\":{},\"system_id\":{},\"is_buy_order\":{},\"price\":{},\"volume_remain\":{},\"range\":\"station\"}}",
                        order.order_id,
                        order.type_id,
                        order.location_id,
                        order.system_id,
                        order.is_buy,
                        order.price.to_plain(),
                        order.volume_remain,
                    )
                })
                .collect();
            self.replies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert((region, type_id), format!("[{}]", json.join(",")));
        }
    }

    impl Http for RecordingHttp {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(request.url.clone());
            self.log
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push('h');
            let key = market_key(&request.url)
                .ok_or_else(|| EsiError::Network(format!("unexpected request {}", request.url)))?;
            let body = self
                .replies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&key)
                .cloned()
                .ok_or_else(|| EsiError::Network(format!("unexpected request {}", request.url)))?;
            Ok(HttpResponse {
                status: 200,
                headers: vec![("last-modified".to_owned(), AT_NOW.to_owned())],
                body: body.into_bytes(),
            })
        }
    }

    fn market_key(url: &str) -> Option<(u32, u32)> {
        let region = url
            .split("/markets/")
            .nth(1)?
            .split('/')
            .next()?
            .parse()
            .ok()?;
        let type_id = url
            .split("type_id=")
            .nth(1)?
            .split('&')
            .next()?
            .parse()
            .ok()?;
        Some((region, type_id))
    }

    /// A login that counts refreshes and answers the skills the tests set.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
        refreshes: Arc<AtomicUsize>,
        log: Arc<Mutex<Vec<char>>>,
        skills: Arc<Mutex<BTreeMap<u64, u8>>>,
        unknown_skills: Arc<Mutex<BTreeSet<u64>>>,
    }

    impl FakeEve {
        fn new(characters: Vec<Character>, log: Arc<Mutex<Vec<char>>>) -> Self {
            Self {
                characters,
                refreshes: Arc::new(AtomicUsize::new(0)),
                log,
                skills: Arc::new(Mutex::new(BTreeMap::new())),
                unknown_skills: Arc::new(Mutex::new(BTreeSet::new())),
            }
        }
    }

    impl EveAccess for FakeEve {
        fn characters(&self) -> Vec<Character> {
            self.characters.clone()
        }

        fn begin_login(&mut self) -> Result<PendingLogin, String> {
            Err("Logins are not started in these tests.".to_owned())
        }

        fn finish_login(&mut self, _code: &str) -> Result<Character, EsiError> {
            Err(EsiError::Cancelled)
        }

        fn refresh_all(
            &mut self,
            _data: &mut CharacterData,
            _now: i64,
        ) -> Vec<(Kind, Result<Refreshed, EsiError>)> {
            self.log
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push('r');
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Vec::new()
        }

        fn name_structures(
            &mut self,
            _names: &mut StructureNames,
            _ids: &[i64],
            _now: i64,
        ) -> Result<NamingReport, EsiError> {
            Ok(NamingReport {
                asked: 0,
                failed: Vec::new(),
            })
        }

        fn save_character(&mut self, _data: &CharacterData) -> Result<(), EsiError> {
            Ok(())
        }

        fn remove(&mut self, _character_id: u64) -> Result<(), EsiError> {
            Err(EsiError::UnknownCharacter(_character_id))
        }

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<PathBuf> {
            None
        }

        fn read_skills_and_standings(
            &mut self,
            character_id: u64,
            _now: i64,
        ) -> Result<(CharacterSkills, Vec<NpcStanding>), EsiError> {
            self.log
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push('s');
            if self
                .unknown_skills
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&character_id)
            {
                return Err(EsiError::Network("no skills in these tests".to_owned()));
            }
            let level = self
                .skills
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&character_id)
                .copied()
                .unwrap_or(0);
            Ok((
                CharacterSkills {
                    levels: BTreeMap::from([(RELIST_SKILL, level)]),
                    total_sp: 0,
                },
                Vec::new(),
            ))
        }
    }

    /// A data folder with the game data imported and a user store.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        fs::create_dir_all(data.join("esi")).expect("the data folder");
        fs::create_dir_all(data.join("cache")).expect("the cache folder");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
        import(&fixture, &data.join("sde.sqlite")).expect("the fixture imports");
        drop(Store::open(&data.join("user.sqlite"), NOW).expect("the store opens"));
        Env { _dir: dir, data }
    }

    fn page_shared(env: &Env, eve: FakeEve, http: Arc<dyn Http + Send + Sync>) -> Shared {
        let store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let sde = Sde::open(&env.data.join("sde.sqlite")).expect("the game data opens");
        Shared {
            sde: Some(sde),
            store,
            worker: Worker::spawn(Context::default(), Box::new(NoNetwork)),
            market: Arc::new(Prices::new(Box::new(NoBytes))),
            plex_http: http,
            copy_notices: Arc::new(Mutex::new(Vec::new())),
            style: Style::eve_dense(),
            density: Density::Normal,
            rail_icons_only: false,
            refresh_while_open: false,
            data_dir: env.data.clone(),
            config_dir: env.data.clone(),
            notices: Vec::new(),
            clock: Box::new(|| NOW),
            session: Session::new(Box::new(eve)),
            selection: Selection::default(),
            industry: mop_esi::industry::IndustryData::default(),
            claims: ClaimsState::default(),
        }
    }

    fn character(id: u64, name: &str) -> Character {
        Character {
            id,
            name: name.to_owned(),
            scopes: BTreeSet::new(),
            added_at: NOW,
            login: Login::Ok,
        }
    }

    fn order(
        order_id: i64,
        type_id: u32,
        is_buy: bool,
        price: &str,
        (remain, total): (u64, u64),
        expires: i64,
    ) -> Order {
        let price = Money::parse_isk(price).expect("an ISK price");
        Order {
            order_id,
            type_id,
            location_id: JITA,
            region_id: FORGE,
            is_buy,
            price,
            volume_remain: remain,
            volume_total: total,
            issued: 900_000,
            expires,
            range: "station".to_owned(),
            escrow: is_buy.then(|| price.checked_mul_qty(total).expect("an escrow that fits")),
            min_volume: None,
            is_corporation: false,
        }
    }

    fn data_with(id: u64, orders: Vec<Order>, fetched_at: i64) -> CharacterData {
        CharacterData {
            character_id: id,
            assets: None,
            orders: Some(Fetched {
                data: orders,
                fetched_at,
                last_modified: None,
                expires: None,
            }),
            jobs: None,
            wallet: None,
            contracts: None,
        }
    }

    fn book_order(
        order_id: u64,
        type_id: u32,
        location_id: i64,
        system_id: u32,
        is_buy: bool,
        price: &str,
        units: u64,
    ) -> BookOrder {
        BookOrder {
            order_id,
            type_id,
            location_id: u64::try_from(location_id).expect("a positive location"),
            system_id,
            is_buy,
            price: Money::parse_isk(price).expect("an ISK price"),
            volume_remain: units,
            range: Range::Station,
        }
    }

    fn set_characters(shared: &mut Shared, characters: Vec<Character>, data: Vec<CharacterData>) {
        shared.session.set_saved(Saved {
            characters,
            data,
            structures: StructureNames::new(),
        });
        shared.session.mark_loaded();
    }

    fn journal(id: i64, at: i64, ref_type: &str, amount: &str) -> JournalRow {
        JournalRow {
            id,
            at,
            ref_type: ref_type.to_owned(),
            ref_id: None,
            first_party_id: None,
            second_party_id: None,
            amount: Some(Money::parse_isk(amount).expect("an ISK amount")),
            balance: None,
            reason: None,
            tax: None,
            tax_receiver_id: None,
            context_id: None,
            context_id_type: None,
            description: format!("line {id}"),
        }
    }

    fn standing(hundredths: i16) -> Standing {
        Standing::from_hundredths(hundredths).expect("a standing")
    }

    /// Seeds one character's fee skills and standings with a fresh read time.
    fn seed_fees(
        store: &mut Store,
        id: u64,
        name: &str,
        skills: &[(u32, u8)],
        standings: &[(StandingKind, u32, i16)],
    ) {
        let levels: BTreeMap<u32, u8> = skills.iter().copied().collect();
        store
            .save_character_skills(id, name, &levels, NOW - 240)
            .expect("the skills save");
        let entries: Vec<CharacterStanding> = standings
            .iter()
            .map(|&(from, from_id, hundredths)| CharacterStanding {
                from,
                from_id,
                standing: standing(hundredths),
            })
            .collect();
        store
            .save_character_standings(id, name, &entries, NOW - 240)
            .expect("the standings save");
    }

    /// Kessa Dorn's fee skills and standings at Jita 4-4.
    fn seed_kessa_fees(store: &mut Store) {
        seed_fees(
            store,
            KESSA,
            "Kessa Dorn",
            &[(16_622, 5), (3_446, 5)],
            &[
                (StandingKind::Faction, 500_001, 523),
                (StandingKind::NpcCorp, 1_000_035, 610),
            ],
        );
    }

    /// Tamo Rhul's fee skills and empty standings.
    fn seed_tamo_fees(store: &mut Store) {
        seed_fees(store, TAMO, "Tamo Rhul", &[(16_622, 0), (3_446, 0)], &[]);
    }

    /// The two rival sells ahead of the Tritanium order at Jita 4-4: 140 units at 1,079,000.00.
    fn tritanium_rivals(location_id: i64) -> [BookOrder; 2] {
        [
            book_order(
                900,
                TRITANIUM,
                location_id,
                JITA_SYSTEM,
                false,
                "1,079,000.00",
                100,
            ),
            book_order(
                901,
                TRITANIUM,
                location_id,
                JITA_SYSTEM,
                false,
                "1,079,000.00",
                40,
            ),
        ]
    }

    fn receipt_value<'a>(tip: &'a [String], label: &str) -> Option<&'a str> {
        let at = tip.iter().position(|text| text == label)?;
        tip.get(at + 1).map(String::as_str)
    }

    fn hover_nth(harness: &mut Harness<'_, Bench>, label: &str, index: usize) -> Vec<String> {
        harness.remove_cursor();
        harness.run_steps(2);
        let center = harness
            .get_all_by_label(label)
            .nth(index)
            .unwrap_or_else(|| panic!("no row {index} labelled {label:?}"))
            .rect()
            .center();
        crate::ui::hover_at(harness, center)
    }

    /// The picture's two characters: 1.12B sales and 51,181,560.27 in broker and tax fees.
    fn simple_journal(shared: &mut Shared) {
        let rows = [
            journal(1, NOW - 40 * DAY, "bounty_prizes", "0.00"),
            journal(2, NOW - 3_600, "market_transaction", "10,000,000.00"),
            journal(3, NOW - 3_600, "brokers_fee", "-100,000.00"),
            journal(4, NOW - 3_600, "transaction_tax", "-50,000.00"),
        ];
        shared
            .store
            .save_journal(KESSA, NOW - 240, &rows)
            .expect("Kessa's journal saves");
    }

    fn picture_journal(shared: &mut Shared) {
        let current_at = NOW - 3_600;
        let prior_at = NOW - 35 * DAY;
        let old_at = NOW - 65 * DAY;
        let kessa = [
            journal(1, old_at, "bounty_prizes", "0.00"),
            journal(2, current_at, "market_transaction", "640,000,000.00"),
            journal(3, current_at, "brokers_fee", "-9,841,206.18"),
            journal(4, current_at, "transaction_tax", "-27,384,758.79"),
            journal(5, prior_at, "brokers_fee", "-20,000,000.00"),
            journal(6, prior_at, "transaction_tax", "-8,000,000.00"),
        ];
        let tamo = [
            journal(1, old_at, "bounty_prizes", "0.00"),
            journal(2, current_at, "market_transaction", "480,000,000.00"),
            journal(3, current_at, "brokers_fee", "-3,612,440.50"),
            journal(4, current_at, "transaction_tax", "-10,343,154.80"),
            journal(5, prior_at, "brokers_fee", "-15,000,000.00"),
            journal(6, prior_at, "transaction_tax", "-5,178,675.28"),
        ];
        shared
            .store
            .save_journal(KESSA, NOW - 240, &kessa)
            .expect("Kessa's journal saves");
        shared
            .store
            .save_journal(TAMO, NOW - 200, &tamo)
            .expect("Tamo's journal saves");
    }

    struct Bench {
        shared: Shared,
        page: OrdersPage,
        /// Whether the page is the one shown.
        on_screen: bool,
    }

    fn page_harness(shared: Shared) -> Harness<'static, Bench> {
        let style = shared.style;
        let ready = Rc::new(Flag::new(false));
        let mut harness = Harness::builder()
            .with_size(vec2(1280.0, 900.0))
            .build_ui_state(
                move |ui, state: &mut Bench| {
                    style.apply(ui.ctx());
                    if !ready.replace(true) {
                        return;
                    }
                    let ctx = ui.ctx().clone();
                    characters::tick(&mut state.shared, &ctx);
                    tick(&mut state.shared, &ctx, &mut state.page);
                    if state.on_screen {
                        show(ui, &mut state.shared, &mut state.page);
                    }
                },
                Bench {
                    shared,
                    page: OrdersPage::default(),
                    on_screen: true,
                },
            );
        harness.run_steps(2);
        harness
    }

    /// Runs single frames until `done` holds, with a pause between them for the worker. A read
    /// that ends asks for a frame at any moment, so the frames are not expected to go quiet.
    fn until(
        harness: &mut Harness<'_, Bench>,
        what: &str,
        done: impl Fn(&Harness<'_, Bench>) -> bool,
    ) {
        for _ in 0..1_000 {
            harness.step();
            if done(harness) {
                harness.run_steps(2);
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{what} did not show");
    }

    /// Runs frames until the reads settle and nothing has been rebuilt for a while.
    fn settle(harness: &mut Harness<'_, Bench>) {
        let mut last = (u64::MAX, u64::MAX, u64::MAX, u64::MAX, u64::MAX);
        let mut still = 0;
        for _ in 0..500 {
            harness.step();
            thread::sleep(Duration::from_millis(5));
            let page = &harness.state().page;
            let now = (
                page.builds,
                page.history_reads,
                page.books_reads,
                page.star_reads,
                page.update_jobs,
            );
            if now == last && !page.reading() {
                still += 1;
                if still >= 12 {
                    harness.run_steps(2);
                    return;
                }
            } else {
                still = 0;
                last = now;
            }
        }
        panic!("the orders page did not settle");
    }

    fn data_orders(
        env: &Env,
        chars: Vec<Character>,
        data: Vec<CharacterData>,
        log: &Arc<Mutex<Vec<char>>>,
    ) -> (Shared, FakeEve) {
        let eve = FakeEve::new(chars.clone(), Arc::clone(log));
        let mut shared = page_shared(env, eve.clone(), Arc::new(NoHttp));
        set_characters(&mut shared, chars, data);
        (shared, eve)
    }

    struct NoHttp;

    impl Http for NoHttp {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("not in these tests".to_owned()))
        }
    }

    #[test]
    fn the_rows_show_each_order_against_its_seeded_book() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let main_orders = vec![
            order(1, PAU, false, "61,500.00", (100, 200), NOW + 61 * DAY),
            order(
                2,
                TRITANIUM,
                false,
                "1,089,000.00",
                (22, 300),
                NOW + 61 * DAY,
            ),
        ];
        let (mut shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(KESSA, main_orders, NOW - 240)],
            &log,
        );
        shared
            .store
            .save_order_book(
                FORGE,
                PAU,
                NOW - 240,
                &[book_order(
                    900,
                    PAU,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "60,000.00",
                    5,
                )],
            )
            .expect("the PAU book saves");
        shared
            .store
            .save_order_book(
                FORGE,
                TRITANIUM,
                NOW - 240,
                &[book_order(
                    901,
                    TRITANIUM,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "1,089,000.00",
                    10,
                )],
            )
            .expect("the Hobgoblin book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        assert!(shown(&harness, "Kessa Dorn"));
        assert!(shown(&harness, "61,500.00"));
        assert!(shown(&harness, "60,000.00"));
        assert!(shown(&harness, "1,089,000.00"));
        assert!(shown(&harness, "Undercut"));
        assert!(shown(&harness, "First"));
        assert!(shown(&harness, "100 / 200"));
        assert!(shown(&harness, "22 / 300"));
        assert!(shown(&harness, "61d"));
        assert!(on_row(
            &harness,
            "Particle Accelerator Unit",
            &[
                "61,500.00",
                "60,000.00",
                "Undercut",
                "100 / 200",
                "61d",
                "Jita 4-4"
            ]
        ));
    }

    #[test]
    fn without_a_book_the_best_price_is_a_dash() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(
                    1,
                    PAU,
                    false,
                    "61,500.00",
                    (100, 200),
                    NOW + 61 * DAY,
                )],
                NOW - 240,
            )],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);

        assert!(shown(&harness, "Particle Accelerator Unit"));
        assert!(shown(&harness, "–"));
        assert!(!shown(&harness, "Undercut"));
        assert!(!shown(&harness, "First"));
    }

    #[test]
    fn drawing_makes_no_network_requests() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let http = RecordingHttp::default();
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log));
        let mut shared = page_shared(&env, eve, Arc::new(http.clone()));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(
                    1,
                    PAU,
                    false,
                    "61,500.00",
                    (100, 200),
                    NOW + 61 * DAY,
                )],
                NOW - 240,
            )],
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        harness.run_steps(20);
        assert!(http.calls().is_empty());
        assert!(!shown(&harness, "Updating…"));
    }

    #[test]
    fn update_asks_the_characters_then_the_books_and_fills_the_dashes() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let http = RecordingHttp {
            log: Arc::clone(&log),
            ..RecordingHttp::default()
        };
        http.add_book(
            FORGE,
            PAU,
            &[book_order(
                900,
                PAU,
                JITA,
                JITA_SYSTEM,
                false,
                "60,000.00",
                5,
            )],
        );
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log));
        eve.skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(KESSA, 5);
        let mut shared = page_shared(&env, eve.clone(), Arc::new(http.clone()));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(
                    1,
                    PAU,
                    false,
                    "61,500.00",
                    (100, 200),
                    NOW + 61 * DAY,
                )],
                NOW - 240,
            )],
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(!shown(&harness, "60,000.00"));
        assert!(shown(&harness, "–"));

        click(&mut harness, "Update");
        until(&mut harness, "the book update to finish", |h| {
            shown(h, "60,000.00") && shown(h, "Undercut")
        });
        assert!(shown(&harness, "Undercut"));
        assert!(!shown(&harness, "Updating…"));
        let refreshes = eve.refreshes.load(Ordering::SeqCst);
        assert_eq!(refreshes, 1, "the characters were asked to refresh");
        let calls = http.calls();
        assert_eq!(calls.len(), 1, "one market book was read");
        assert!(calls[0].contains("type_id=11688"), "{calls:?}");
        let events = log.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let refresh_at = events.iter().position(|event| *event == 'r');
        let book_at = events.iter().position(|event| *event == 'h');
        assert!(refresh_at.is_some(), "{events:?}");
        assert!(book_at.is_some(), "{events:?}");
        assert!(refresh_at < book_at, "characters first, then the books");
        let levels = harness
            .state()
            .shared
            .store
            .setting("orders.relist_levels")
            .expect("the setting reads");
        assert_eq!(levels, Some(format!("{KESSA}:5")));
    }

    #[test]
    fn region_reach_from_a_hub_finds_a_near_rival_through_the_star_map() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (mut shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(1, PAU, false, "400.00", (10, 10), NOW + 61 * DAY)],
                NOW - 240,
            )],
            &log,
        );
        let hub_id = shared.store.add_hub("Jita hub").expect("the hub adds");
        let mut hub = shared.store.hub(hub_id).expect("the hub reads");
        hub.from_station = JITA;
        hub.to_station = JITA;
        hub.undercut = Reach::Region;
        shared.store.save_hub(&hub).expect("the hub saves");
        shared
            .store
            .save_order_book(
                FORGE,
                PAU,
                NOW - 240,
                &[book_order(
                    900, PAU, 60_003_761, 30_000_144, false, "396.20", 5,
                )],
            )
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        assert!(shown(&harness, "Undercut 1j"));
        assert!(shown(&harness, "396.20"));
        assert!(shown(&harness, "Jita hub"));
        assert!(
            hover(&mut harness, "Undercut 1j")
                .iter()
                .any(|text| text == "Perimeter, 1 jump")
        );

        let state = harness.state_mut();
        let mut hub = state.shared.store.hub(hub_id).expect("the hub reads");
        hub.undercut = Reach::Market;
        state.shared.store.save_hub(&hub).expect("the hub saves");
        until(&mut harness, "the market-only hub", |h| {
            shown(h, "First") && !shown(h, "Undercut 1j")
        });
        assert!(shown(&harness, "First"));
    }

    #[test]
    fn character_filter_drives_rows_and_fee_bill() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let kessa_order = order(1, PAU, false, "61,500.00", (100, 200), NOW + 61 * DAY);
        let tamo_order = order(2, MORPHITE, false, "2,100.00", (10, 10), NOW + 61 * DAY);
        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            vec![
                data_with(KESSA, vec![kessa_order], NOW - 240),
                data_with(TAMO, vec![tamo_order], NOW - 120),
            ],
        );
        picture_journal(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);

        assert!(shown(&harness, "1.12B"));
        assert!(shown(&harness, "51.2M"));
        assert!(shown(&harness, "4.6%"));
        assert!(on_row_any(
            &harness,
            "Kessa Dorn",
            &["Particle Accelerator Unit"]
        ));
        assert!(on_row_any(&harness, "Tamo Rhul", &["Morphite"]));

        click(&mut harness, "Characters All");
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Tamo Rhul")
            .click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        settle(&mut harness);

        assert!(shown(&harness, "Characters 1/2"));
        assert!(shown(&harness, "640M"));
        assert!(shown(&harness, "37.2M"));
        assert!(shown(&harness, "5.8%"));
        assert!(!shown(&harness, "1.12B"));
        assert!(shown(&harness, "Particle Accelerator Unit"));
        assert!(!shown(&harness, "Morphite"));
        let saved = harness
            .state()
            .shared
            .store
            .setting("orders.characters")
            .expect("the setting reads");
        assert_eq!(saved, Some(KESSA.to_string()));
    }

    /// Whether some `anchor` node shares a row with every cell in `cells`; only the anchor's rows.
    fn on_row_any(harness: &Harness<'_, Bench>, anchor: &str, cells: &[&str]) -> bool {
        harness.query_all_by_label(anchor).any(|node| {
            let row = node.rect().center().y;
            cells.iter().all(|cell| {
                harness
                    .query_all_by_label(cell)
                    .any(|target| (target.rect().center().y - row).abs() <= 3.0)
            })
        })
    }

    /// Saves the two login characters' orders and journals for the restart tests.
    fn save_restart_data(env: &Env, log: &Arc<Mutex<Vec<char>>>) {
        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(log),
        );
        let mut shared = page_shared(env, eve, Arc::new(NoHttp));
        picture_journal(&mut shared);
        let kessa = data_with(
            KESSA,
            vec![
                order(1, PAU, false, "61,500.00", (100, 200), NOW + 61 * DAY),
                order(2, MORPHITE, true, "2,100.00", (10, 10), NOW + 61 * DAY),
            ],
            NOW - 240,
        );
        let tamo = data_with(
            TAMO,
            vec![order(
                3,
                TRITANIUM,
                false,
                "1,089,000.00",
                (22, 300),
                NOW + 61 * DAY,
            )],
            NOW - 120,
        );
        mop_esi::saved::save_character(&env.data.join("esi"), &kessa)
            .expect("Kessa's login data is saved");
        mop_esi::saved::save_character(&env.data.join("esi"), &tamo)
            .expect("Tamo's login data is saved");
    }

    fn app_harness(env: &Env, eve: FakeEve) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.data.join("cache"),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(eve),
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = crate::ui::start_app(vec2(1280.0, 900.0), config);
        crate::ui::no_images(&mut harness);
        harness.state_mut().shared_mut().market = Arc::new(Prices::new(Box::new(NoBytes)));
        crate::ui::wait_for_app(&mut harness);
        for _ in 0..500 {
            if !shown(&harness, "Loading character data…") {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            crate::ui::wait_for_app(&mut harness);
        }
        harness.state_mut().show_page(Page::Orders);
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    fn wait_until(h: &mut Harness<'_, App>, what: &str, done: impl Fn(&Harness<'_, App>) -> bool) {
        for _ in 0..500 {
            h.run();
            if done(h) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("{what} did not show");
    }

    fn orders_columns_key() -> String {
        format!("table_columns.{:016x}", egui::Id::new("Orders").value())
    }

    #[test]
    fn filter_period_characters_and_hidden_columns_survive_a_restart() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        save_restart_data(&env, &log);
        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut harness = app_harness(&env, eve);
        wait_until(&mut harness, "the orders table", |h| {
            shown(h, "Side") && shown(h, "Columns")
        });

        click(&mut harness, "Buy 1");
        click(&mut harness, "Period 30 days");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "24 hours")
            .click();
        harness.run_steps(2);
        click(&mut harness, "Characters All");
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Tamo Rhul")
            .click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        click(&mut harness, "Columns");
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Side")
            .click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        harness.run();

        let key = orders_columns_key();
        let store = &harness.state_mut().shared_mut().store;
        assert_eq!(
            store.setting("orders.filter").expect("filter reads"),
            Some("buy".to_owned())
        );
        assert_eq!(
            store.setting("orders.period").expect("period reads"),
            Some("24h".to_owned())
        );
        assert_eq!(
            store
                .setting("orders.characters")
                .expect("characters reads"),
            Some(KESSA.to_string())
        );
        let saved = store.setting(&key).expect("columns read");
        assert_eq!(saved.as_deref(), Some("hidden=side"));
        assert_eq!(
            store
                .setting("columns.orders")
                .expect("the old setting reads"),
            None,
            "the old setting is never written"
        );
        assert!(!shown(&harness, "Side"));
        assert!(shown(&harness, "Period 24 hours"));
        assert!(shown(&harness, "Characters 1/2"));
        assert!(shown(&harness, "Buy 1"));
        assert!(shown(&harness, "Morphite"));
        assert!(!shown(&harness, "Particle Accelerator Unit"));
        drop(harness);

        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut harness = app_harness(&env, eve);
        wait_until(&mut harness, "the saved orders table", |h| {
            shown(h, "Period 24 hours")
                && shown(h, "Characters 1/2")
                && shown(h, "Buy 1")
                && !shown(h, "Side")
                && shown(h, "Morphite")
        });
        assert!(!shown(&harness, "Particle Accelerator Unit"));
    }

    #[test]
    fn an_older_hidden_choice_is_taken_over_and_a_new_choice_wins() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        save_restart_data(&env, &log);
        let mut store = Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        store
            .set_setting("columns.orders", "side")
            .expect("the old setting saves");
        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut harness = app_harness(&env, eve);
        wait_until(&mut harness, "the collected orders table", |h| {
            shown(h, "Columns") && !shown(h, "Side")
        });
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .setting("columns.orders")
                .expect("the old setting reads"),
            Some("side".to_owned())
        );

        click(&mut harness, "Columns");
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Side")
            .click();
        harness.run_steps(2);
        harness.run();
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Price")
            .click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        harness.run();
        assert!(shown(&harness, "Side"));
        assert!(!shown(&harness, "Price"));
        let key = orders_columns_key();
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .setting(&key)
                .expect("the new setting reads")
                .as_deref(),
            Some("hidden=price")
        );
        drop(harness);

        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut harness = app_harness(&env, eve);
        wait_until(&mut harness, "the new orders table", |h| {
            shown(h, "Columns") && shown(h, "Side") && !shown(h, "Price")
        });
        assert_eq!(
            harness
                .state_mut()
                .shared_mut()
                .store
                .setting("columns.orders")
                .expect("the old setting reads"),
            Some("side".to_owned()),
            "the old setting stays untouched"
        );
    }

    #[test]
    fn the_footer_shows_exact_sums_of_the_rows_shown() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![
                    order(1, PAU, false, "100.00", (10, 10), NOW + 61 * DAY),
                    order(2, PAU, false, "200.00", (5, 5), NOW + 61 * DAY),
                    order(3, MORPHITE, true, "1,000.00", (1, 1), NOW + 61 * DAY),
                ],
                NOW - 240,
            )],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);

        // 10 x 100 + 5 x 200 = 2,000; the buy's escrow is 1,000.
        assert!(on_row(&harness, "Orders", &["3"]));
        assert!(on_row(&harness, "Sell", &["2,000"]));
        assert!(on_row(&harness, "Escrow", &["1,000"]));

        click(&mut harness, "Sell 2");
        settle(&mut harness);
        assert!(on_row(&harness, "Orders", &["2"]));
        assert!(on_row(&harness, "Sell", &["2,000"]));
        assert!(on_row(&harness, "Escrow", &["–"]));
    }

    #[test]
    fn missing_escrow_turns_the_value_orange_and_names_the_count_on_hover() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut buy_one = order(1, PAU, true, "100.00", (1, 1), NOW + 61 * DAY);
        buy_one.escrow = Some(Money::parse_isk("123,456.00").expect("an ISK amount"));
        let mut buy_two = order(2, PAU, true, "100.00", (1, 1), NOW + 61 * DAY);
        buy_two.escrow = None;
        let mut buy_three = order(3, PAU, true, "100.00", (1, 1), NOW + 61 * DAY);
        buy_three.escrow = None;
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![buy_one, buy_two, buy_three],
                NOW - 240,
            )],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);

        assert!(on_row(&harness, "Escrow", &["123,456"]));
        let value = harness.get_by_label("123,456").rect();
        assert!(coloured(&mut harness, value));
        assert_eq!(
            hover(&mut harness, "123,456"),
            vec!["2 buy orders without escrow".to_owned()]
        );
    }

    #[test]
    fn with_no_character_the_page_offers_to_add_one() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(Vec::new(), log);
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(&mut shared, Vec::new(), Vec::new());
        let mut harness = page_harness(shared);
        harness.run_steps(3);
        assert!(shown(&harness, "No characters yet."));
        assert!(!shown(&harness, "Columns"));
        assert_eq!(harness.query_all_by_label("Add character").count(), 1);
        click(&mut harness, "Add character");
        assert_eq!(empty::take(&harness.ctx), Some(Page::Characters));
    }

    #[test]
    fn characters_without_fetched_orders_offer_update() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log));
        let mut shared = page_shared(&env, eve.clone(), Arc::new(NoHttp));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn")],
            Vec::new(),
        );
        let mut harness = page_harness(shared);
        harness.run_steps(3);
        assert!(shown(&harness, "No orders yet."));
        assert_eq!(
            harness.query_all_by_label("Update").count(),
            2,
            "header and empty card"
        );
        assert!(!shown(&harness, "Columns"));
        assert!(!shown(&harness, "Sell 0"));
        let before = eve.refreshes.load(Ordering::SeqCst);
        harness
            .get_all_by_label("Update")
            .last()
            .expect("the empty card's Update")
            .click();
        until(&mut harness, "the refresh to start", |_| {
            eve.refreshes.load(Ordering::SeqCst) > before
        });
        assert_eq!(eve.refreshes.load(Ordering::SeqCst), before + 1);
    }

    #[test]
    fn fetched_orders_with_none_open_keep_the_fee_bill_and_offer_nothing() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(KESSA, Vec::new(), NOW - 240)],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(shown(&harness, "Fee bill"));
        assert!(shown(&harness, "No open orders."));
        assert!(!shown(&harness, "Columns"));
        assert!(!shown(&harness, "Sell 0"));
    }

    #[test]
    fn a_click_on_a_row_picks_its_item() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![
                    order(1, PAU, false, "61,500.00", (100, 200), NOW + 61 * DAY),
                    order(2, MORPHITE, true, "2,100.00", (10, 10), NOW + 61 * DAY),
                ],
                NOW - 240,
            )],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        click(&mut harness, "Morphite");
        assert_eq!(harness.state().shared.selection.item, Some(MORPHITE));
    }

    #[test]
    fn twenty_still_frames_start_no_new_read_or_build() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (mut shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(
                    1,
                    PAU,
                    false,
                    "61,500.00",
                    (100, 200),
                    NOW + 61 * DAY,
                )],
                NOW - 240,
            )],
            &log,
        );
        shared
            .store
            .save_order_book(
                FORGE,
                PAU,
                NOW - 240,
                &[book_order(
                    900,
                    PAU,
                    JITA,
                    JITA_SYSTEM,
                    false,
                    "60,000.00",
                    5,
                )],
            )
            .expect("the book saves");
        picture_journal(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let before = {
            let page = &harness.state().page;
            (
                page.builds,
                page.history_reads,
                page.books_reads,
                page.star_reads,
                page.update_jobs,
            )
        };
        let revision = harness.state().shared.store.revision();
        for _ in 0..20 {
            harness.step();
        }
        let page = &harness.state().page;
        assert_eq!(page.builds, before.0, "no rebuild");
        assert_eq!(page.history_reads, before.1, "no history read");
        assert_eq!(page.books_reads, before.2, "no book load");
        assert_eq!(page.star_reads, before.3, "no star map load");
        assert_eq!(page.update_jobs, before.4, "no book update");
        assert_eq!(harness.state().shared.store.revision(), revision);
    }

    #[test]
    fn the_header_age_is_the_oldest_ticked_order_read_and_turns_orange_over_a_day() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            vec![
                data_with(
                    KESSA,
                    vec![order(1, PAU, false, "100.00", (1, 1), NOW + 61 * DAY)],
                    NOW - 240,
                ),
                data_with(
                    TAMO,
                    vec![order(2, MORPHITE, false, "200.00", (1, 1), NOW + 61 * DAY)],
                    NOW - 90_000,
                ),
            ],
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let old = harness.get_by_label("Updated 1 day ago").rect();
        assert!(coloured(&mut harness, old), "over a day is orange");

        click(&mut harness, "Characters All");
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, "Tamo Rhul")
            .click();
        harness.run_steps(2);
        harness.key_press(Key::Escape);
        settle(&mut harness);
        let fresh = harness.get_by_label("Updated 4 min ago").rect();
        assert!(!coloured(&mut harness, fresh), "under a day is plain");
    }

    #[test]
    fn hovers_show_the_order_receipt_full_location_and_issued_time() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (mut shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(
                    1,
                    TRITANIUM,
                    false,
                    "1,089,000.00",
                    (22, 300),
                    NOW + 61 * DAY,
                )],
                NOW - 240,
            )],
            &log,
        );
        shared
            .store
            .save_order_book(
                FORGE,
                TRITANIUM,
                NOW - 240,
                &[
                    book_order(
                        900,
                        TRITANIUM,
                        JITA,
                        JITA_SYSTEM,
                        false,
                        "1,079,000.00",
                        140,
                    ),
                    book_order(901, TRITANIUM, JITA, JITA_SYSTEM, false, "1,070,000.00", 20),
                    book_order(902, TRITANIUM, JITA, JITA_SYSTEM, false, "1,060,000.00", 10),
                ],
            )
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        for at in ["Tritanium", "1,060,000.00", "Undercut"] {
            harness.remove_cursor();
            harness.run_steps(2);
            let tip = hover(&mut harness, at);
            for expected in [
                "Tritanium",
                "Undercut",
                "Price",
                "1,089,000.00",
                "Market best",
                "1,060,000.00",
                "Position",
                "4th",
                "Units ahead",
                "170",
                "First place",
                "1,059,000.00",
                "Relist fee",
                "Undercut by",
                "29,000.00",
                "Jita 4-4 sell orders, ESI, 4 min ago",
            ] {
                assert!(
                    tip.iter().any(|text| text == expected),
                    "hovering {at}: missing {expected:?} in {tip:?}"
                );
            }
        }

        let full = harness
            .state()
            .shared
            .session
            .place_label(JITA, harness.state().shared.sde.as_ref());
        harness.remove_cursor();
        harness.run_steps(2);
        assert_eq!(hover(&mut harness, "Jita 4-4"), vec![full]);
        harness.remove_cursor();
        harness.run_steps(2);
        assert_eq!(
            hover(&mut harness, "61d"),
            vec!["Issued 1970-01-11 10:00".to_owned()]
        );
    }

    #[test]
    fn the_setup_card_hover_lists_the_fee_bill_by_character() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            Arc::clone(&log),
        );
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")],
            vec![
                data_with(
                    KESSA,
                    vec![order(1, PAU, false, "100.00", (1, 1), NOW + 61 * DAY)],
                    NOW - 240,
                ),
                data_with(
                    TAMO,
                    vec![order(2, MORPHITE, false, "200.00", (1, 1), NOW + 61 * DAY)],
                    NOW - 120,
                ),
            ],
        );
        picture_journal(&mut shared);
        let mut harness = page_harness(shared);
        settle(&mut harness);

        let tip = hover(&mut harness, "51.2M");
        for expected in [
            "Fee bill",
            "30 days",
            "Broker and relist",
            "13,453,646.68",
            "Kessa Dorn",
            "9,841,206.18",
            "Tamo Rhul",
            "3,612,440.50",
            "Sales tax",
            "37,727,913.59",
            "27,384,758.79",
            "10,343,154.80",
            "Total",
            "51,181,560.27",
            "Prior 30 days 48,178,675.28\nWallet journal, ESI, 4 min ago",
        ] {
            assert!(
                tip.iter().any(|text| text == expected),
                "missing {expected:?} in {tip:?}"
            );
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one test: the unknown level and the known level share the same order book"
    )]
    fn the_relist_fee_shows_only_when_the_characters_level_is_known() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let book = [book_order(
            900,
            TRITANIUM,
            JITA,
            JITA_SYSTEM,
            false,
            "1,079,000.00",
            140,
        )];
        let mut shared0 = page_shared(
            &env,
            FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log)),
            Arc::new(NoHttp),
        );
        set_characters(
            &mut shared0,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![
                    order(
                        1,
                        TRITANIUM,
                        false,
                        "1,089,000.00",
                        (22, 300),
                        NOW + 61 * DAY,
                    ),
                    order(2, MORPHITE, true, "2,100.00", (10, 10), NOW + 61 * DAY),
                ],
                NOW - 240,
            )],
        );
        simple_journal(&mut shared0);
        shared0
            .store
            .save_order_book(FORGE, TRITANIUM, NOW - 240, &book)
            .expect("the book saves");
        shared0
            .store
            .save_order_book(
                FORGE,
                MORPHITE,
                NOW - 240,
                &[book_order(
                    910,
                    MORPHITE,
                    JITA,
                    JITA_SYSTEM,
                    true,
                    "2,200.00",
                    5,
                )],
            )
            .expect("the Morphite book saves");
        let mut harness = page_harness(shared0);
        settle(&mut harness);
        let tip = hover(&mut harness, "Tritanium");
        let fee_at = tip
            .iter()
            .position(|text| text == "Relist fee")
            .expect("the Relist fee line");
        assert_eq!(tip.get(fee_at + 1).map(String::as_str), Some("–"));
        drop(harness);

        let mut shared1 = page_shared(
            &env,
            FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log)),
            Arc::new(NoHttp),
        );
        set_characters(
            &mut shared1,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![
                    order(
                        1,
                        TRITANIUM,
                        false,
                        "1,089,000.00",
                        (22, 300),
                        NOW + 61 * DAY,
                    ),
                    order(2, MORPHITE, true, "2,100.00", (10, 10), NOW + 61 * DAY),
                ],
                NOW - 240,
            )],
        );
        simple_journal(&mut shared1);
        shared1
            .store
            .save_order_book(FORGE, TRITANIUM, NOW - 240, &book)
            .expect("the book saves");
        shared1
            .store
            .save_order_book(
                FORGE,
                MORPHITE,
                NOW - 240,
                &[book_order(
                    910,
                    MORPHITE,
                    JITA,
                    JITA_SYSTEM,
                    true,
                    "2,200.00",
                    5,
                )],
            )
            .expect("the Morphite book saves");
        shared1
            .store
            .set_setting("orders.relist_levels", &format!("{KESSA}:5"))
            .expect("the levels save");
        let mut harness = page_harness(shared1);
        settle(&mut harness);
        let old = Money::parse_isk("1,089,000.00").expect("an ISK amount");
        let new = one_step_under(Money::parse_isk("1,079,000.00").expect("an ISK amount"))
            .expect("a step under the best price");
        let old_value = old.checked_mul_qty(22).expect("the old value fits");
        let new_value = new.checked_mul_qty(22).expect("the new value fits");
        let broker =
            eve_means_of_profit::markets::books::sell_broker(None, JITA, &FeeSettings::default());
        let expected = relist_fee(old_value, new_value, broker, 5).expect("the fee works out");
        let tip = hover(&mut harness, "Tritanium");
        let fee_at = tip
            .iter()
            .position(|text| text == "Relist fee")
            .expect("the Relist fee line");
        let expected_text = fmt::isk(expected, Separators::CommaDot);
        assert_eq!(
            tip.get(fee_at + 1).map(String::as_str),
            Some(expected_text.as_str())
        );
    }

    #[test]
    fn orders_use_each_characters_broker_fee_and_relist_fee() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let characters = vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")];
        let eve = FakeEve::new(characters.clone(), Arc::clone(&log));
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            characters,
            vec![
                data_with(
                    KESSA,
                    vec![order(
                        1,
                        TRITANIUM,
                        false,
                        "1,089,000.00",
                        (22, 300),
                        NOW + 61 * DAY,
                    )],
                    NOW - 240,
                ),
                data_with(
                    TAMO,
                    vec![order(
                        2,
                        TRITANIUM,
                        false,
                        "1,089,000.00",
                        (22, 300),
                        NOW + 61 * DAY,
                    )],
                    NOW - 240,
                ),
            ],
        );
        seed_kessa_fees(&mut shared.store);
        seed_tamo_fees(&mut shared.store);
        shared
            .store
            .set_setting("orders.relist_levels", &format!("{KESSA}:5,{TAMO}:0"))
            .expect("the levels save");
        shared
            .store
            .save_order_book(FORGE, TRITANIUM, NOW - 240, &tritanium_rivals(JITA))
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        let kessa = hover_nth(&mut harness, "Tritanium", 0);
        assert_eq!(receipt_value(&kessa, "Broker fee"), Some("1.2211%"));
        assert_eq!(receipt_value(&kessa, "Relist fee"), Some("57,919.22"));
        assert_eq!(receipt_value(&kessa, "First place"), Some("1,078,000.00"));
        assert_eq!(receipt_value(&kessa, "Units ahead"), Some("140"));
        let broker_at = kessa
            .iter()
            .position(|text| text == "Broker fee")
            .expect("the Broker fee line");
        let relist_at = kessa
            .iter()
            .position(|text| text == "Relist fee")
            .expect("the Relist fee line");
        assert!(broker_at < relist_at, "Broker fee comes before Relist fee");

        let tamo = hover_nth(&mut harness, "Tritanium", 1);
        assert_eq!(receipt_value(&tamo, "Broker fee"), Some("3.00%"));
        assert_eq!(receipt_value(&tamo, "Relist fee"), Some("355,740.00"));
    }

    #[test]
    fn structure_orders_keep_the_structure_and_own_broker_fees() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let with_fee = FIRST_STRUCTURE_ID + 7;
        let without_fee = FIRST_STRUCTURE_ID + 8;
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log));
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        let mut first = order(
            1,
            TRITANIUM,
            false,
            "1,089,000.00",
            (22, 300),
            NOW + 61 * DAY,
        );
        first.location_id = with_fee;
        let mut second = order(
            2,
            TRITANIUM,
            false,
            "1,089,000.00",
            (22, 300),
            NOW + 61 * DAY,
        );
        second.location_id = without_fee;
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(KESSA, vec![first, second], NOW - 240)],
        );
        seed_kessa_fees(&mut shared.store);
        shared
            .store
            .save_fee_settings(&FeeSettings {
                broker_override: Some(Rate::from_ppm(10_000)),
                ..FeeSettings::default()
            })
            .expect("the own broker fee saves");
        shared
            .store
            .set_setting("orders.relist_levels", &format!("{KESSA}:5"))
            .expect("the level saves");
        let hub_id = shared.store.add_hub("Structure").expect("the hub adds");
        let mut hub = shared.store.hub(hub_id).expect("the hub reads");
        hub.from_station = with_fee;
        hub.to_station = with_fee;
        hub.sell_structure_fee = Some(Rate::parse_percent("5").expect("a rate"));
        shared.store.save_hub(&hub).expect("the hub saves");
        let mut rivals = tritanium_rivals(with_fee).to_vec();
        let mut other = tritanium_rivals(without_fee).to_vec();
        for rival in &mut other {
            rival.order_id = rival.order_id.saturating_add(10);
        }
        rivals.extend(other);
        shared
            .store
            .save_order_book(FORGE, TRITANIUM, NOW - 240, &rivals)
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        let structure = hover_nth(&mut harness, "Tritanium", 0);
        assert_eq!(receipt_value(&structure, "Broker fee"), Some("5.50%"));
        assert_eq!(receipt_value(&structure, "Relist fee"), Some("260,876.00"));

        let own = hover_nth(&mut harness, "Tritanium", 1);
        assert_eq!(receipt_value(&own, "Broker fee"), Some("1.00%"));
        assert_eq!(receipt_value(&own, "Relist fee"), Some("47,432.00"));
    }

    #[test]
    fn orders_with_missing_character_values_fall_back_to_typed_fees() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log));
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(
                    1,
                    TRITANIUM,
                    false,
                    "1,089,000.00",
                    (22, 300),
                    NOW + 61 * DAY,
                )],
                NOW - 240,
            )],
        );
        shared
            .store
            .save_fee_settings(&FeeSettings {
                broker_override: Some(Rate::from_ppm(10_000)),
                ..FeeSettings::default()
            })
            .expect("the typed fee saves");
        shared
            .store
            .set_setting("orders.relist_levels", &format!("{KESSA}:5"))
            .expect("the level saves");
        shared
            .store
            .save_order_book(FORGE, TRITANIUM, NOW - 240, &tritanium_rivals(JITA))
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        let tip = hover(&mut harness, "Tritanium");
        assert_eq!(receipt_value(&tip, "Broker fee"), Some("1.00%"));
        assert_eq!(receipt_value(&tip, "Relist fee"), Some("47,432.00"));
    }

    #[test]
    fn advanced_broker_relations_stays_per_order_character() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let characters = vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")];
        let eve = FakeEve::new(characters.clone(), Arc::clone(&log));
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            characters,
            vec![
                data_with(
                    KESSA,
                    vec![order(
                        1,
                        TRITANIUM,
                        false,
                        "1,089,000.00",
                        (22, 300),
                        NOW + 61 * DAY,
                    )],
                    NOW - 240,
                ),
                data_with(
                    TAMO,
                    vec![order(
                        2,
                        TRITANIUM,
                        false,
                        "1,089,000.00",
                        (22, 300),
                        NOW + 61 * DAY,
                    )],
                    NOW - 240,
                ),
            ],
        );
        seed_tamo_fees(&mut shared.store);
        seed_fees(
            &mut shared.store,
            KESSA,
            "Kessa Dorn",
            &[(16_622, 0), (3_446, 0)],
            &[],
        );
        let levels = format!("{KESSA}:5,{TAMO}:0");
        shared
            .store
            .set_setting("orders.relist_levels", &levels)
            .expect("the levels save");
        shared
            .store
            .save_order_book(FORGE, TRITANIUM, NOW - 240, &tritanium_rivals(JITA))
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);

        let kessa = hover_nth(&mut harness, "Tritanium", 0);
        assert_eq!(receipt_value(&kessa, "Broker fee"), Some("3.00%"));
        assert_eq!(receipt_value(&kessa, "Relist fee"), Some("142,296.00"));
        let tamo = hover_nth(&mut harness, "Tritanium", 1);
        assert_eq!(receipt_value(&tamo, "Broker fee"), Some("3.00%"));
        assert_eq!(receipt_value(&tamo, "Relist fee"), Some("355,740.00"));
        assert_eq!(
            harness
                .state()
                .shared
                .store
                .setting("orders.relist_levels")
                .expect("the setting reads"),
            Some(levels)
        );
    }

    #[test]
    fn a_corporation_order_carries_a_corp_tag_and_the_short_character_name_shows() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut corp = order(1, PAU, false, "61,500.00", (100, 200), NOW + 61 * DAY);
        corp.is_corporation = true;
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(KESSA, vec![corp], NOW - 240)],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(shown(&harness, "Particle Accelerator Unit"));
        assert!(shown(&harness, "Corp"));
        assert!(shown(&harness, "Kessa Dorn"));
        let ctx = harness.ctx.clone();
        let cx = &mut harness.state_mut().shared;
        assert!(characters::short_names::set(&ctx, cx, KESSA, "Kessa K"));
        harness.run_steps(3);
        assert!(shown(&harness, "Kessa K"));
        assert!(!shown(&harness, "Kessa Dorn"));
        assert_eq!(
            hover(&mut harness, "Kessa K"),
            vec!["Kessa Dorn".to_owned()]
        );
    }

    #[test]
    fn changing_the_period_changes_the_bill_and_saves_it() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], Arc::clone(&log));
        let mut shared0 = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared0,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![order(1, PAU, false, "100.00", (1, 1), NOW + 61 * DAY)],
                NOW - 240,
            )],
        );
        let rows = [
            journal(1, NOW - 40 * DAY, "bounty_prizes", "0.00"),
            journal(2, NOW - 2 * DAY, "market_transaction", "100,000,000.00"),
            journal(3, NOW - 2 * DAY, "brokers_fee", "-1,000,000.00"),
            journal(4, NOW - 3_600, "market_transaction", "10,000,000.00"),
            journal(5, NOW - 3_600, "transaction_tax", "-500,000.00"),
        ];
        shared0
            .store
            .save_journal(KESSA, NOW, &rows)
            .expect("the journal saves");
        let mut harness = page_harness(shared0);
        settle(&mut harness);
        assert!(shown(&harness, "110M"));
        assert!(shown(&harness, "1.4%"));

        click(&mut harness, "Period 30 days");
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "24 hours")
            .click();
        settle(&mut harness);
        assert!(shown(&harness, "Period 24 hours"));
        assert!(shown(&harness, "10M"));
        assert!(!shown(&harness, "110M"));
        assert_eq!(
            harness
                .state()
                .shared
                .store
                .setting("orders.period")
                .expect("the setting reads"),
            Some("24h".to_owned())
        );
    }

    #[test]
    fn a_ticked_character_with_no_read_yet_says_not_updated() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let eve = FakeEve::new(vec![character(KESSA, "Kessa Dorn")], log);
        let mut shared = page_shared(&env, eve, Arc::new(NoHttp));
        set_characters(
            &mut shared,
            vec![character(KESSA, "Kessa Dorn")],
            Vec::new(),
        );
        let mut harness = page_harness(shared);
        harness.run_steps(3);
        assert!(shown(&harness, "Not updated yet"));
        assert!(shown(&harness, "No orders yet."));
    }

    #[test]
    fn a_hub_names_only_the_station_it_sells_at_and_a_segment_works_nothing_out_again() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (mut shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(
                KESSA,
                vec![
                    order(1, PAU, false, "400.00", (10, 10), NOW + 61 * DAY),
                    order(2, MORPHITE, true, "300.00", (10, 10), NOW + 61 * DAY),
                ],
                NOW - 240,
            )],
            &log,
        );
        let hub_id = shared.store.add_hub("Amamake").expect("the hub adds");
        let mut hub = shared.store.hub(hub_id).expect("the hub reads");
        hub.from_station = JITA;
        hub.to_station = 60_008_494;
        shared.store.save_hub(&hub).expect("the hub saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(shown(&harness, "Jita 4-4"));
        assert!(!shown(&harness, "Amamake"));

        let before = (
            harness.state().page.builds,
            harness.state().page.bill_builds,
        );
        click(&mut harness, "Buy 1");
        settle(&mut harness);
        assert!(shown(&harness, "Morphite"));
        assert!(!shown(&harness, "Particle Accelerator Unit"));
        let page = &harness.state().page;
        assert_eq!((page.builds, page.bill_builds), before);
    }

    #[test]
    fn an_order_of_ones_own_that_is_gone_since_the_read_is_no_rival() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let chars = vec![character(KESSA, "Kessa Dorn"), character(TAMO, "Tamo Rhul")];
        let kessa = order(1, PAU, false, "100.00", (10, 10), NOW + 61 * DAY);
        let (mut shared, _eve) = data_orders(
            &env,
            chars,
            vec![
                data_with(KESSA, vec![kessa], NOW - 240),
                data_with(TAMO, Vec::new(), NOW - 240),
            ],
            &log,
        );
        shared
            .store
            .record_placements(
                TAMO,
                &[Placement {
                    order_id: 900,
                    location_id: JITA,
                    issued: NOW - DAY,
                }],
            )
            .expect("the placement saves");
        let book = |ids: &[u64]| -> Vec<BookOrder> {
            ids.iter()
                .map(|&id| book_order(id, PAU, JITA, JITA_SYSTEM, false, "99.00", 5))
                .collect()
        };
        shared
            .store
            .save_order_book(FORGE, PAU, NOW - 3_600, &book(&[900]))
            .expect("the book saves");
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(shown(&harness, "First"));
        assert!(!shown(&harness, "Undercut"));

        harness
            .state_mut()
            .shared
            .store
            .save_order_book(FORGE, PAU, NOW - 3_600, &book(&[900, 901]))
            .expect("the book saves");
        until(&mut harness, "a real rival at the same price", |h| {
            shown(h, "Undercut")
        });
    }

    #[test]
    fn a_structure_name_typed_while_the_page_is_known_shows_at_once() {
        const FORT: i64 = 1_035_466_617_946;
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut placed = order(1, PAU, false, "100.00", (10, 10), NOW + 61 * DAY);
        placed.location_id = FORT;
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(KESSA, vec![placed], NOW - 240)],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(!shown(&harness, "Home Fort"));

        let state = harness.state_mut();
        state
            .shared
            .store
            .set_structure_name(FORT, "Home Fort", NOW)
            .expect("the name saves");
        state
            .shared
            .session
            .set_typed_names(BTreeMap::from([(FORT, "Home Fort".to_owned())]));
        settle(&mut harness);
        assert!(shown(&harness, "Home Fort"));
    }

    #[test]
    fn an_update_goes_on_while_another_page_is_on_screen() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let http = RecordingHttp {
            log: Arc::clone(&log),
            ..RecordingHttp::default()
        };
        http.add_book(
            FORGE,
            PAU,
            &[book_order(
                900,
                PAU,
                JITA,
                JITA_SYSTEM,
                false,
                "60,000.00",
                5,
            )],
        );
        let kessa = character(KESSA, "Kessa Dorn");
        let eve = FakeEve::new(vec![kessa.clone()], Arc::clone(&log));
        eve.skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(KESSA, 5);
        let mut shared = page_shared(&env, eve, Arc::new(http.clone()));
        let placed = order(1, PAU, false, "61,500.00", (100, 200), NOW + 61 * DAY);
        set_characters(
            &mut shared,
            vec![kessa],
            vec![data_with(KESSA, vec![placed], NOW - 240)],
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        harness.get_by_label("Update").click();
        harness.step();
        let state = harness.state_mut();
        state.on_screen = false;
        let id = state.shared.store.add_hub("Market").expect("a hub adds");
        let mut hub = state.shared.store.hub(id).expect("the hub reads");
        hub.to_station = JITA;
        state.shared.store.save_hub(&hub).expect("the hub saves");
        until(&mut harness, "the update to end off screen", |h| {
            h.state().page.update_jobs == 1 && !h.state().page.reading()
        });
        assert_eq!(http.calls().len(), 1);
        assert!(!shown(&harness, "Orders"));
        harness.state_mut().on_screen = true;
        settle(&mut harness);
        assert!(shown(&harness, "Market"), "the hub made meanwhile");
        assert!(shown(&harness, "60,000.00"));
    }

    #[test]
    fn a_long_character_name_stays_inside_the_table() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let name = "Vibigan Belleldar the Trader";
        let placed = order(1, PAU, false, "100.00", (10, 10), NOW + 61 * DAY);
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, name)],
            vec![data_with(KESSA, vec![placed], NOW - 240)],
            &log,
        );
        let mut harness = page_harness(shared);
        settle(&mut harness);
        let name_right = harness.get_by_label(name).rect().right();
        let card_right = harness.get_by_label("Update").rect().right();
        assert!(
            name_right <= card_right - 8.0,
            "the name ends at {name_right}, the page at {card_right}"
        );
    }

    #[test]
    fn two_failed_reads_each_keep_their_own_line() {
        let env = env();
        let log = Arc::new(Mutex::new(Vec::new()));
        let placed = order(1, PAU, false, "100.00", (10, 10), NOW + 61 * DAY);
        let (shared, _eve) = data_orders(
            &env,
            vec![character(KESSA, "Kessa Dorn")],
            vec![data_with(KESSA, vec![placed], NOW - 240)],
            &log,
        );
        let db = Connection::open(env.data.join("user.sqlite")).expect("the database opens");
        db.execute_batch(
            "DROP TABLE wallet_journal; DROP TABLE order_book_orders; DROP TABLE order_books;",
        )
        .expect("the tables go");
        drop(db);
        let mut harness = page_harness(shared);
        settle(&mut harness);
        assert!(shown(&harness, "Wallet history failed to load."));
        assert!(shown(&harness, "Order books failed to load."));
    }
}
