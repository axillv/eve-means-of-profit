//! Acceptance tests for the Jobs page: the rows of every login character's jobs, their order, the
//! three views, the filters, the footer, and linking a job to a plan. The clock is fixed at 1,000,000.
#[cfg(test)]
mod tests {

    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::Write;
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};

    use crate::ui::{click, hover, on_row, shown, top, until};
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use eve_means_of_profit::session::{EveAccess, PendingLogin};
    use eve_means_of_profit::{App, AppConfig};
    use mop_core::freight::Packing;
    use mop_core::stock::{Places, StockScope};
    use mop_esi::character_data::{CharacterData, Fetched, Job, JobStatus, Kind, Refreshed};
    use mop_esi::characters::{Character, Login};
    use mop_esi::error::EsiError;
    use mop_esi::places::{NamingReport, StructureNames};
    use mop_esi::saved;
    use mop_market::book::PriceRule;
    use mop_sde::{Fetch, FetchError, import};
    use mop_store::reservations::PlanStock;
    use mop_store::{PlanRecord, Store};
    use tempfile::TempDir;

    const NOW: i64 = 1_000_000;
    const FIXTURE: &str = "../sde/tests/fixtures/sde-3607705";
    const MAIN: u64 = 2_112_000_001;
    const MAIN_ID: i64 = 2_112_000_001;
    const ALT: u64 = 2_112_000_002;
    const HOME_FORT: i64 = 1_035_466_617_946;
    const PAU: u32 = 11_688;
    const HOBGOBLIN_I: u32 = 2_454;
    const HOBGOBLIN_I_BLUEPRINT: u32 = 2_455;
    const HOBGOBLIN_II: u32 = 2_456;
    const RIFTER: u32 = 587;
    const RIFTER_BLUEPRINT: u32 = 691;
    const HOBGOBLIN_II_BLUEPRINT: u32 = 2_457;
    const CRYSTALLINE_CARBONIDE: u32 = 16_670;

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE)
    }

    /// The game data is installed by the test, so the app never asks the network for anything.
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

    /// A data folder with the game data imported, the user's store, and Home Fort named.
    struct Env {
        _dir: TempDir,
        data: PathBuf,
        cache: PathBuf,
    }

    fn env() -> Env {
        let dir = TempDir::new().expect("a temp folder");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(data.join("esi")).expect("the data folder");
        import(&fixture(), &data.join("sde.sqlite")).expect("the fixture imports");
        let mut store = Store::open(&data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store;
        let mut settings = store.settings().expect("settings");
        settings.last_sde_check = Some(NOW);
        store.save_settings(&settings).expect("settings saved");
        let places = format!(
            "{{\"version\":1,\"structures\":{{\"{HOME_FORT}\":{{\"name\":\"Home Fort\",\"system_id\":null,\"refused\":false,\"checked_at\":900000}}}}}}"
        );
        fs::write(data.join("esi").join("places.json"), places).expect("places written");
        Env {
            _dir: dir,
            data,
            cache,
        }
    }

    fn esi_dir(env: &Env) -> PathBuf {
        env.data.join("esi")
    }

    /// A login with the characters given. Nothing here refreshes or logs in.
    #[derive(Clone)]
    struct FakeEve {
        characters: Vec<Character>,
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

        fn remove(&mut self, character_id: u64) -> Result<(), EsiError> {
            Err(EsiError::UnknownCharacter(character_id))
        }

        fn keychain_warning(&self) -> Option<String> {
            None
        }

        fn jeve_folder(&self) -> Option<PathBuf> {
            None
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

    fn job(
        job_id: i64,
        activity_id: u32,
        product: Option<u32>,
        blueprint: u32,
        runs: u32,
        status: JobStatus,
        end: i64,
    ) -> Job {
        Job {
            job_id,
            activity_id,
            blueprint_type_id: blueprint,
            product_type_id: product,
            runs,
            status,
            start: end - 86_400,
            end,
            completed: None,
            facility_id: HOME_FORT,
            station_id: HOME_FORT,
            output_location_id: HOME_FORT,
            installer_id: 2_112_000_001,
            cost: None,
            licensed_runs: None,
        }
    }

    /// Main's jobs, fetched at `NOW`: an active manufacturing, an active invention that has ended,
    /// a ready reaction, a paused copying, and a delivered manufacturing.
    fn main_jobs() -> Vec<Job> {
        vec![
            job(
                1,
                1,
                Some(PAU),
                RIFTER_BLUEPRINT,
                10,
                JobStatus::Active,
                NOW + 7_500,
            ),
            job(
                2,
                8,
                Some(HOBGOBLIN_II_BLUEPRINT),
                HOBGOBLIN_II_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW - 10,
            ),
            job(
                3,
                11,
                Some(CRYSTALLINE_CARBONIDE),
                RIFTER_BLUEPRINT,
                5,
                JobStatus::Ready,
                NOW - 3_600,
            ),
            job(
                4,
                5,
                None,
                RIFTER_BLUEPRINT,
                1,
                JobStatus::Paused,
                NOW + 20_000,
            ),
            job(
                5,
                1,
                Some(PAU),
                RIFTER_BLUEPRINT,
                2,
                JobStatus::Delivered,
                900_000,
            ),
        ]
    }

    fn save_jobs(env: &Env, jobs: Vec<Job>) {
        save_jobs_of(env, MAIN, jobs);
    }

    fn save_jobs_of(env: &Env, character_id: u64, jobs: Vec<Job>) {
        let data = CharacterData {
            character_id,
            assets: None,
            orders: None,
            jobs: Some(Fetched {
                data: jobs,
                fetched_at: NOW,
                last_modified: None,
                expires: None,
            }),
            wallet: None,
            contracts: None,
        };
        saved::save_character(&esi_dir(env), &data).expect("the jobs are saved");
    }

    fn start(env: &Env, characters: Vec<Character>) -> Harness<'static, App> {
        let config = AppConfig {
            data_dir: env.data.clone(),
            cache_dir: env.cache.clone(),
            fetch: Box::new(NoNetwork),
            clock: Box::new(|| NOW),
            eve: Box::new(FakeEve { characters }),
            market: Box::new(crate::offline::Offline),
        };
        let mut harness = crate::ui::start_app(vec2(1280.0, 800.0), config);
        crate::ui::no_images(&mut harness);
        harness
            .state_mut()
            .show_page(eve_means_of_profit::rail::Page::Jobs);
        crate::ui::wait_for_app(&mut harness);
        harness
    }

    fn store(env: &Env) -> Store {
        Store::open(&env.data.join("user.sqlite"), NOW)
            .expect("the store opens")
            .store
    }

    /// A Hobgoblin II plan that builds Hobgoblin I, with stock from Main at every place.
    fn make_plan(env: &Env, name: &str) -> i64 {
        let record = PlanRecord {
            id: 0,
            name: name.to_owned(),
            product: HOBGOBLIN_II,
            quantity: 1,
            build: BTreeSet::from([HOBGOBLIN_I]),
            me: BTreeMap::new(),
            manufacturing: None,
            reactions: None,
            price_rule: PriceRule::WalkSell,
            route: None,
            service: None,
            packing: Packing::default(),
            pasted_stock: String::new(),
            created_at: NOW,
            updated_at: NOW,
        };
        let id = store(env)
            .create_plan(&record, NOW)
            .expect("the plan is saved");
        let scope = StockScope {
            characters: BTreeSet::from([MAIN_ID]),
            places: Places::All,
        };
        store(env)
            .set_plan_stock(id, &PlanStock::Characters(scope))
            .expect("the plan's stock is saved");
        id
    }

    fn assign(env: &Env, job_id: i64, plan_id: i64) {
        store(env)
            .assign_job(job_id, plan_id, NOW)
            .expect("the job is assigned");
    }

    fn assignments(env: &Env) -> BTreeMap<i64, i64> {
        store(env)
            .job_assignments()
            .expect("the assignments are read")
    }

    /// Main's jobs, all still going: two manufacturing runs of a Hobgoblin I, an ME research job,
    /// and a Rifter run.
    fn assigning_jobs() -> Vec<Job> {
        vec![
            job(
                501,
                1,
                Some(HOBGOBLIN_I),
                HOBGOBLIN_I_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW + 3_600,
            ),
            job(
                503,
                1,
                Some(HOBGOBLIN_I),
                HOBGOBLIN_I_BLUEPRINT,
                5,
                JobStatus::Active,
                NOW + 7_200,
            ),
            job(
                502,
                4,
                None,
                HOBGOBLIN_I_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW + 7_200,
            ),
            job(
                504,
                1,
                Some(RIFTER),
                RIFTER_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW + 7_200,
            ),
        ]
    }

    /// The Jobs page with Main's jobs read.
    fn open(env: &Env, characters: Vec<Character>) -> Harness<'static, App> {
        let mut harness = start(env, characters);
        until(&mut harness, "the saved data", |h| {
            !shown(h, "Loading character data.")
        });
        harness
    }

    fn main_only() -> Vec<Character> {
        vec![character(MAIN, "Main")]
    }

    /// The name the Plan cell of a job of `item` has while it says `plan`.
    fn plan_of(item: &str, plan: &str) -> String {
        format!("Plan of {item}: {plan}")
    }

    /// Whether the list of plans is open: only it has the word of a plan's stage.
    fn list_open(harness: &Harness<'_, App>) -> bool {
        ["Planned", "Building"]
            .iter()
            .any(|stage| shown(harness, stage))
    }

    #[test]
    fn active_lists_every_job_that_is_not_over() {
        let env = env();
        save_jobs(&env, main_jobs());
        let harness = open(&env, main_only());

        for header in [
            "Item",
            "Activity",
            "Plan",
            "Runs",
            "Character",
            "Location",
            "Ends in",
        ] {
            assert!(shown(&harness, header), "{header}");
        }
        for segment in ["Active 4", "Ready 2", "Finished 1"] {
            assert!(shown(&harness, segment), "{segment}");
        }
        assert!(on_row(
            &harness,
            "Manufacturing",
            &["10", "Main", "Home Fort", "2h 05m"]
        ));
        assert!(on_row(
            &harness,
            "Reactions",
            &["Crystalline Carbonide", "5", "Ready"]
        ));
        // Its time is up though EVE's copy still says active.
        assert!(on_row(
            &harness,
            "Invention",
            &["Hobgoblin II Blueprint", "Ready"]
        ));
        assert!(on_row(&harness, "Copying", &["Rifter Blueprint", "Paused"]));
        // The footer: four jobs, two to deliver, and the next one ends in 7,500 seconds.
        assert!(on_row(
            &harness,
            "Next",
            &["Jobs", "4", "Ready", "2", "2h 05m"]
        ));
        assert!(shown(&harness, "Updated just now"));
        assert!(!shown(&harness, "Status"));
    }

    #[test]
    fn active_starts_with_what_ends_first_and_a_paused_job_is_last() {
        let env = env();
        save_jobs(&env, main_jobs());
        let mut harness = open(&env, main_only());

        assert!(top(&harness, "Reactions") < top(&harness, "Invention"));
        assert!(top(&harness, "Invention") < top(&harness, "Manufacturing"));
        assert!(top(&harness, "Manufacturing") < top(&harness, "Copying"));

        // A paused job stays last even when the end EVE planned comes first.
        let mut jobs = main_jobs();
        for job in &mut jobs {
            if job.status == JobStatus::Paused {
                job.end = NOW + 60;
            }
        }
        save_jobs(&env, jobs);
        harness = open(&env, main_only());
        assert!(top(&harness, "Manufacturing") < top(&harness, "Copying"));
    }

    #[test]
    fn ready_holds_only_the_jobs_to_deliver() {
        let env = env();
        save_jobs(&env, main_jobs());
        let mut harness = open(&env, main_only());
        click(&mut harness, "Ready 2");

        assert!(shown(&harness, "Reactions"));
        assert!(shown(&harness, "Invention"));
        assert!(!shown(&harness, "Manufacturing"));
        assert!(!shown(&harness, "Copying"));
        assert!(!shown(&harness, "Next"));
        assert!(shown(&harness, "Active 4"), "the other counts stay");
    }

    #[test]
    fn finished_shows_how_and_when_each_job_ended() {
        let env = env();
        let mut jobs = main_jobs();
        let mut cancelled = job(
            6,
            8,
            Some(HOBGOBLIN_II_BLUEPRINT),
            HOBGOBLIN_II_BLUEPRINT,
            6,
            JobStatus::Cancelled,
            NOW + 90_000,
        );
        // Stopped at 903,600, a day before it would have ended.
        cancelled.completed = Some(903_600);
        jobs.push(cancelled);
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());
        click(&mut harness, "Finished 2");

        assert!(on_row(
            &harness,
            "Manufacturing",
            &["2", "Delivered", "1970-01-11 10:00"]
        ));
        assert!(on_row(
            &harness,
            "Invention",
            &["6", "Cancelled", "1970-01-11 11:00"]
        ));
        assert!(
            top(&harness, "Invention") < top(&harness, "Manufacturing"),
            "what ended last is first"
        );
        assert!(shown(&harness, "Ended"));
        assert!(!shown(&harness, "Ends in"));
        assert!(!shown(&harness, "Reverted"));
    }

    #[test]
    fn a_view_without_a_job_says_so() {
        let env = env();
        save_jobs(
            &env,
            vec![job(
                1,
                1,
                Some(PAU),
                RIFTER_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW + 60,
            )],
        );
        let mut harness = open(&env, main_only());
        click(&mut harness, "Ready 0");
        assert!(shown(&harness, "No ready jobs."));
        click(&mut harness, "Finished 0");
        assert!(shown(&harness, "No finished jobs."));
        click(&mut harness, "Active 1");
        assert!(shown(&harness, "Manufacturing"));
    }

    #[test]
    fn an_activity_without_a_name_shows_its_number() {
        let env = env();
        save_jobs(
            &env,
            vec![job(
                9,
                2,
                None,
                RIFTER_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW + 7_500,
            )],
        );
        let harness = open(&env, main_only());
        assert!(on_row(&harness, "Activity 2", &["Rifter Blueprint", "–"]));
    }

    #[test]
    fn with_no_characters_the_page_says_so_and_offers_add_character() {
        let env = env();
        let mut harness = open(&env, Vec::new());
        assert!(shown(&harness, "No characters yet."));
        assert_eq!(harness.query_all_by_label("Add character").count(), 1);
        assert!(!shown(&harness, "Active 0"));
        assert!(!shown(&harness, "Character All"));

        click(&mut harness, "Add character");
        assert!(
            shown(&harness, "jEve data"),
            "Add character shows Characters"
        );
    }

    #[test]
    fn characters_whose_jobs_were_never_read_offer_update() {
        let env = env();
        let harness = open(&env, main_only());
        assert!(shown(&harness, "No jobs yet."));
        assert!(shown(&harness, "Not updated yet"));
        // One in the header and one in the card.
        assert_eq!(harness.query_all_by_label("Update").count(), 2);
        assert!(!shown(&harness, "Active 0"));
    }

    #[test]
    fn a_player_with_no_jobs_reads_one_sentence() {
        let env = env();
        save_jobs(&env, Vec::new());
        let harness = open(&env, main_only());
        assert!(shown(&harness, "No jobs."));
        assert_eq!(harness.query_all_by_label("Update").count(), 1);
        assert_eq!(harness.query_all_by_label("Add character").count(), 0);
    }

    #[test]
    fn a_job_is_linked_moved_and_unlinked_from_its_plan_cell() {
        let env = env();
        let a = make_plan(&env, "Hobgoblin A");
        let b = make_plan(&env, "Hobgoblin B");
        assign(&env, 501, b);
        // Only 501, so each Plan cell has one name.
        let mut jobs = assigning_jobs();
        jobs.retain(|job| job.job_id != 503);
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());

        // 501 moves from B to A.
        click(&mut harness, &plan_of("Hobgoblin I", "Hobgoblin B"));
        assert!(list_open(&harness));
        click(&mut harness, "Hobgoblin A");
        assert_eq!(assignments(&env), BTreeMap::from([(501, a)]));
        assert!(!list_open(&harness), "a pick closes the list");

        // None takes it off.
        click(&mut harness, &plan_of("Hobgoblin I", "Hobgoblin A"));
        click(&mut harness, "None");
        assert_eq!(assignments(&env), BTreeMap::new());

        // And from None it can be linked again.
        click(&mut harness, &plan_of("Hobgoblin I", "None"));
        assert!(!shown(&harness, "Open plan"), "there is no plan to open");
        click(&mut harness, "Hobgoblin B");
        assert_eq!(assignments(&env), BTreeMap::from([(501, b)]));
        assert!(shown(&harness, &plan_of("Hobgoblin I", "Hobgoblin B")));
    }

    #[test]
    fn a_plan_with_a_linked_job_reads_building() {
        let env = env();
        make_plan(&env, "Hobgoblin A");
        let mut jobs = assigning_jobs();
        jobs.retain(|job| job.job_id == 503);
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());
        click(&mut harness, &plan_of("Hobgoblin I", "None"));
        assert!(shown(&harness, "Planned"));
        click(&mut harness, "Hobgoblin A");
        click(&mut harness, &plan_of("Hobgoblin I", "Hobgoblin A"));
        assert!(shown(&harness, "Building"));
    }

    #[test]
    fn open_plan_shows_the_linked_plan_on_build() {
        let env = env();
        make_plan(&env, "Hobgoblin A");
        let b = make_plan(&env, "Hobgoblin B");
        assign(&env, 501, b);
        let mut jobs = assigning_jobs();
        jobs.retain(|job| job.job_id == 501);
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());
        click(&mut harness, &plan_of("Hobgoblin I", "Hobgoblin B"));
        click(&mut harness, "Open plan");
        harness.run_steps(4);
        assert_eq!(harness.state().build_plan(), Some(b));
        assert!(shown(&harness, "Buy list"));
        assert_eq!(assignments(&env), BTreeMap::from([(501, b)]));
    }

    #[test]
    fn the_list_of_plans_closes_on_escape_a_click_elsewhere_and_another_page() {
        use eve_means_of_profit::rail::Page;
        let env = env();
        make_plan(&env, "Hobgoblin A");
        let mut jobs = assigning_jobs();
        jobs.retain(|job| job.job_id == 501);
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());
        let cell = plan_of("Hobgoblin I", "None");

        click(&mut harness, &cell);
        assert!(list_open(&harness));
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert!(!list_open(&harness), "Escape");

        click(&mut harness, &cell);
        assert!(list_open(&harness));
        click(&mut harness, "Item");
        assert!(!list_open(&harness), "a click elsewhere");

        click(&mut harness, &cell);
        assert!(list_open(&harness));
        harness.state_mut().show_page(Page::Wallet);
        harness.run_steps(3);
        harness.state_mut().show_page(Page::Jobs);
        harness.run_steps(3);
        assert!(!list_open(&harness), "another page");
        assert_eq!(assignments(&env), BTreeMap::new());
    }

    #[test]
    fn a_job_no_plan_can_use_has_a_dash() {
        let env = env();
        make_plan(&env, "Hobgoblin A");
        save_jobs(&env, assigning_jobs());
        let mut harness = open(&env, main_only());

        // Research makes nothing, and no plan builds a Rifter.
        assert!(on_row(&harness, "ME research", &["–"]));
        assert!(on_row(&harness, "Rifter", &["–"]));
        assert!(on_row(
            &harness,
            "Hobgoblin I",
            &[&plan_of("Hobgoblin I", "None")]
        ));
        assert!(!shown(&harness, &plan_of("Rifter", "–")));
        // The hover of the Rifter's dash says why.
        let row = harness.get_by_label("Rifter").rect().center().y;
        let at = harness
            .query_all_by_label("–")
            .map(|node| node.rect().center())
            .find(|at| (at.y - row).abs() <= 3.0)
            .expect("the Rifter's dash");
        assert_eq!(
            crate::ui::hover_at(&mut harness, at),
            ["No plan builds this item."]
        );
    }

    #[test]
    fn the_character_filter_narrows_the_rows_the_counts_and_the_footer() {
        let env = env();
        save_jobs(&env, main_jobs());
        save_jobs_of(
            &env,
            ALT,
            vec![job(
                701,
                3,
                None,
                HOBGOBLIN_I_BLUEPRINT,
                1,
                JobStatus::Active,
                NOW + 600,
            )],
        );
        let both = || vec![character(MAIN, "Main"), character(ALT, "Alt")];
        let mut harness = open(&env, both());
        assert!(shown(&harness, "Active 5"));
        assert!(on_row(&harness, "TE research", &["Alt", "10m"]));

        click(&mut harness, "Character All");
        assert!(shown(&harness, "All characters"));
        // The rows name Main too, so the tick is the one under the first row of the list.
        let below = top(&harness, "All characters");
        let left = harness.get_by_label("All characters").rect().min.x;
        harness
            .query_all_by_label("Main")
            .filter(|node| node.rect().min.y > below)
            .min_by(|a, b| {
                let far = |rect: egui::Rect| (rect.min.x - left).abs();
                far(a.rect()).total_cmp(&far(b.rect()))
            })
            .expect("Main's tick")
            .click();
        harness.run_steps(3);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);

        assert!(shown(&harness, "Character 1/2"));
        assert!(shown(&harness, "Active 1"));
        assert!(shown(&harness, "Finished 0"));
        assert!(!shown(&harness, "Manufacturing"));
        assert!(on_row(&harness, "Next", &["Jobs", "1", "0", "10m"]));

        // The choice is kept for the next start.
        drop(harness);
        let harness = open(&env, both());
        assert!(shown(&harness, "Character 1/2"));
        assert!(shown(&harness, "Active 1"));
    }

    #[test]
    fn the_activity_filter_lists_what_the_jobs_do_and_is_kept() {
        let env = env();
        let mut jobs = main_jobs();
        // EVE's other number for reactions is no second entry.
        jobs.push(job(
            10,
            9,
            Some(CRYSTALLINE_CARBONIDE),
            RIFTER_BLUEPRINT,
            1,
            JobStatus::Active,
            NOW + 60,
        ));
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());
        click(&mut harness, "Activity All");
        // None at all, then the reactions alone.
        click(&mut harness, "All activities");
        assert!(shown(&harness, "No active jobs."));
        assert_eq!(harness.query_all_by_label("Reactions").count(), 1);
        click(&mut harness, "Reactions");
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert!(shown(&harness, "Activity 1/4"));
        assert!(shown(&harness, "Active 2"));
        assert!(!shown(&harness, "Manufacturing"));

        drop(harness);
        let harness = open(&env, main_only());
        assert!(shown(&harness, "Activity 1/4"));
        assert!(shown(&harness, "Active 2"));
    }

    #[test]
    fn the_view_is_kept_for_the_next_start() {
        let env = env();
        save_jobs(&env, main_jobs());
        let mut harness = open(&env, main_only());
        click(&mut harness, "Finished 1");
        drop(harness);
        let harness = open(&env, main_only());
        assert!(shown(&harness, "Ended"));
        assert!(shown(&harness, "1970-01-11 10:00"));
    }

    #[test]
    fn a_click_on_a_header_sorts_by_that_column() {
        let env = env();
        save_jobs(&env, main_jobs());
        let mut harness = open(&env, main_only());
        // The filter chip has the same word; the header is the lower of the two.
        harness
            .query_all_by_label("Activity")
            .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
            .expect("the Activity header")
            .hover();
        harness.run_steps(2);
        harness
            .query_all_by_label("Activity")
            .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
            .expect("the Activity header")
            .click();
        harness.run_steps(3);
        assert!(top(&harness, "Copying") < top(&harness, "Invention"));
        assert!(top(&harness, "Invention") < top(&harness, "Manufacturing"));
        assert!(top(&harness, "Manufacturing") < top(&harness, "Reactions"));
    }

    #[test]
    fn the_hover_holds_the_times_and_the_job_cost() {
        let env = env();
        let mut jobs = main_jobs();
        for job in &mut jobs {
            let cost = mop_core::money::Money::parse_isk("1,846,200.00").expect("an amount");
            job.cost = Some(cost);
        }
        save_jobs(&env, jobs);
        let mut harness = open(&env, main_only());
        let tip = hover(&mut harness, "Manufacturing");
        // A word the row or a header shows already, such as Runs, is not told apart here.
        for line in [
            "Blueprint",
            "Rifter Blueprint",
            "Runs",
            "Started",
            "1970-01-11 15:51",
            "Ends",
            "1970-01-12 15:51",
            "Duration",
            "1d 0h",
            "Job cost",
            "1,846,200.00",
            "ESI, just now",
        ] {
            assert!(tip.iter().any(|text| text == line), "{line}: {tip:?}");
        }
        harness.remove_cursor();
        harness.run_steps(4);
        let tip = hover(&mut harness, "Copying");
        assert!(!tip.iter().any(|text| text == "Ends in"), "{tip:?}");
        assert!(tip.iter().any(|text| text == "Ends"), "{tip:?}");
        // The row says Paused once and the hover says it again, not the end EVE had planned.
        assert!(tip.iter().any(|text| text == "Paused"), "{tip:?}");
        assert!(
            !tip.iter().any(|text| text == "1970-01-12 19:20"),
            "{tip:?}"
        );
    }

    #[test]
    fn new_data_from_eve_shows_while_the_page_is_open() {
        let env = env();
        save_jobs(&env, main_jobs());
        let mut harness = open(&env, main_only());
        assert!(shown(&harness, "Active 4"));
        assert!(shown(&harness, "Ready 2"));
        assert!(shown(&harness, "Finished 1"));
        // The player delivers the reaction and starts nothing new.
        let mut jobs = main_jobs();
        for job in &mut jobs {
            if job.status == JobStatus::Ready {
                job.status = JobStatus::Delivered;
            }
        }
        let cx = harness.state_mut().shared_mut();
        let mut data = cx
            .session
            .character_data(MAIN)
            .expect("Main's data")
            .clone();
        data.jobs = Some(Fetched {
            data: jobs,
            fetched_at: NOW,
            last_modified: None,
            expires: None,
        });
        cx.session.replace(data);
        harness.run_steps(3);
        assert!(shown(&harness, "Active 3"));
        assert!(shown(&harness, "Ready 1"));
        assert!(shown(&harness, "Finished 2"));
        assert!(!shown(&harness, "Reactions"));
    }

    #[test]
    fn a_job_becomes_ready_when_its_time_is_up() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicI64, Ordering};
        let env = env();
        save_jobs(&env, main_jobs());
        let mut harness = open(&env, main_only());
        let clock = Arc::new(AtomicI64::new(NOW));
        let read = Arc::clone(&clock);
        harness.state_mut().shared_mut().clock = Box::new(move || read.load(Ordering::Relaxed));
        assert!(on_row(&harness, "Manufacturing", &["2h 05m"]));
        clock.store(NOW + 3_600, Ordering::Relaxed);
        harness.run_steps(3);
        assert!(on_row(&harness, "Manufacturing", &["1h 05m"]));
        assert!(shown(&harness, "Ready 2"));
        clock.store(NOW + 7_560, Ordering::Relaxed);
        harness.run_steps(3);
        assert!(on_row(&harness, "Manufacturing", &["Ready"]));
        assert!(shown(&harness, "Ready 3"));
        assert!(on_row(&harness, "Next", &["–"]));
    }

    #[test]
    fn the_jobs_are_not_read_again_while_nothing_changes() {
        let env = env();
        make_plan(&env, "Hobgoblin A");
        save_jobs(&env, assigning_jobs());
        let mut harness = open(&env, main_only());
        crate::ui::wait_for_app(&mut harness);
        harness.run_steps(4);
        let reads = harness.state().jobs_reads();
        harness.run_steps(12);
        assert_eq!(harness.state().jobs_reads(), reads);
    }
}
