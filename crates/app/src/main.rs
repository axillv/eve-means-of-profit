#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::panic;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eve_means_of_profit::session::{EveAccess, LiveEve, close_logins};
use eve_means_of_profit::settings_window::VERSION;
use eve_means_of_profit::setup::number_style::use_computer_style;
use eve_means_of_profit::status::{Notice, library_log, logfile};
use eve_means_of_profit::{App, AppConfig, BeforeWindow, after_window, before_window};
use mop_sde::HttpFetch;
use mop_update::Version;
use mop_update::install::Target;

/// How long the closing app waits for a job that is using a login: the login request's own limit
/// plus five seconds for its request to finish and let go.
const LOGIN_CLOSE_WAIT: Duration =
    Duration::from_secs(mop_esi::http::TIMEOUT.as_secs().saturating_add(5));
const NO_HOME: &str = "no home folder to keep the data in";
/// Set once the window has drawn its first frame. A panic before that shows the failure box.
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
/// The log file this start opened, for the failure box. Empty while no log is open.
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// The login shared with the worker, sent once the app has opened it.
type LoginHandle = Arc<Mutex<Box<dyn EveAccess>>>;
/// Where the window loop leaves the login for the end steps.
type LoginInbox = mpsc::Receiver<LoginHandle>;

/// The work after the window closes, shared by the system quit hook and the code after the
/// window loop.
struct EndSteps {
    data_dir: PathBuf,
    login_in: Mutex<LoginInbox>,
    closing: Arc<AtomicBool>,
    ran: AtomicBool,
}

impl EndSteps {
    fn new(data_dir: &Path, login_in: LoginInbox, closing: Arc<AtomicBool>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            login_in: Mutex::new(login_in),
            closing,
            ran: AtomicBool::new(false),
        }
    }

    /// Marks the steps done, then closes the logins and starts the updated program.
    fn run(&self) -> Result<(), Box<dyn Error>> {
        self.ran.store(true, Ordering::SeqCst);
        // macOS takes a closed window off the screen when the app is next idle. The steps below can
        // wait for a login, so without this the window would stay there, frozen.
        #[cfg(target_os = "macos")]
        objc2_quartz_core::CATransaction::flush();
        let inbox = self.login_in.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(login) = inbox.try_recv() {
            for line in close_logins(&login, &self.closing, LOGIN_CLOSE_WAIT) {
                logfile::write("error", &line);
            }
        }
        drop(inbox);
        if let Some(start) = after_window(&self.data_dir) {
            start_program(&start)?;
        }
        Ok(())
    }

    fn has_run(&self) -> bool {
        self.ran.load(Ordering::SeqCst)
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    install_panic_hook();
    let Some(dirs) = directories::ProjectDirs::from("", "", "eve-means-of-profit") else {
        show_failure(&format!("The app could not start: {NO_HOME}"));
        return Err(NO_HOME.into());
    };
    let data_dir = dirs.data_dir().to_path_buf();
    if let Ok((log, path)) = logfile::Log::open(&data_dir, system_clock()) {
        logfile::install(log);
        library_log::listen();
        LOG_PATH.get_or_init(|| path);
    }
    logfile::write(
        "start",
        &start_line(VERSION, env::consts::OS, env::consts::ARCH),
    );
    #[cfg(windows)]
    log_windows_version();
    let mut kept_list = None;
    if let Err(error) = run(&data_dir, dirs.cache_dir(), &mut kept_list) {
        let text = failure_text(&*error, kept_list.as_deref());
        logfile::write("error", &text);
        show_failure(&text);
        return Err(error);
    }
    Ok(())
}

/// Writes each panic into the log. Windows shows no console, so there a panic that ends the app
/// before its window has drawn also gets the failure box.
fn install_panic_hook() {
    let previous_hook = panic::take_hook();
    let main_thread = thread::current().id();
    panic::set_hook(Box::new(move |info| {
        logfile::write("panic", &info.to_string());
        previous_hook(info);
        // A panic on another thread does not end the app.
        if cfg!(windows)
            && thread::current().id() == main_thread
            && !WINDOW_OPEN.load(Ordering::SeqCst)
        {
            let text = panic_text(info.payload_as_str(), LOG_PATH.get().map(PathBuf::as_path));
            // A new thread: the box runs a message loop, which must not re-enter the window's code.
            if thread::spawn(move || show_failure(&text)).join().is_err() {
                logfile::write("error", "the failure box could not be shown");
            }
        }
    }));
}

fn run(
    data_dir: &Path,
    cache_dir: &Path,
    kept_list: &mut Option<String>,
) -> Result<(), Box<dyn Error>> {
    logfile::write("step", "checking the data folder for an update");
    let (before, update_lock) =
        before_window(data_dir, Version::parse(VERSION)?, Target::running());
    let (mut notices, first_start) = match before {
        BeforeWindow::Run {
            notices,
            first_start,
        } => (notices, first_start),
        BeforeWindow::Exit { start } => {
            drop(update_lock);
            start_program(&start)?;
            return Ok(());
        }
        BeforeWindow::Stop { text } => {
            drop(update_lock);
            show_info(&text);
            return Ok(());
        }
    };
    logfile::write("step", "opening the logins");
    let eve = LiveEve::open(data_dir)?;
    *kept_list = eve.kept_list();
    let closing = eve.closing_switch();
    if let Some(text) = eve.start_notice() {
        notices.push(Notice::error(text));
    }
    let config = AppConfig {
        data_dir: data_dir.to_path_buf(),
        cache_dir: cache_dir.to_path_buf(),
        fetch: Box::new(HttpFetch::new()),
        clock: Box::new(system_clock),
        eve: Box::new(eve),
        market: Box::new(mop_market::http::UreqHttp::new()),
    };
    let (login_out, login_in) = mpsc::channel();
    let end = Arc::new(EndSteps::new(data_dir, login_in, closing));
    let end_in_app = Arc::clone(&end);
    let icon = window_icon()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EVE Means of Profit")
            .with_icon(icon)
            .with_app_id("eve-means-of-profit")
            .with_min_inner_size([1024.0, 640.0])
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    logfile::write("step", "starting the window and graphics");
    eframe::run_native(
        "EVE Means of Profit",
        options,
        Box::new(move |cc| {
            log_graphics(cc);
            logfile::write("step", "creating the app");
            panic_on_purpose();
            watch_first_frame(&cc.egui_ctx);
            let mut app = match App::new(&cc.egui_ctx, config) {
                Ok(app) => app,
                Err(error) => {
                    drop(update_lock);
                    return Err(error);
                }
            };
            app.shared_mut().notices.extend(notices);
            login_out.send(app.shared_mut().session.eve())?;
            use_computer_style(app.shared_mut(), &cc.egui_ctx);
            if first_start {
                app.clear_update_note_after_first_frame(update_lock);
            } else {
                drop(update_lock);
            }
            app.check_for_new_version_at_start();
            app.import_sales_history_at_start(Arc::new(mop_market::http::UreqHttp::new()));
            app.on_system_quit(move || {
                if let Err(error) = end_in_app.run() {
                    logfile::write("error", &format!("Could not restart: {error}"));
                }
            });
            #[cfg(target_os = "macos")]
            {
                app.hide_on_close(|| {
                    let Some(mtm) = objc2::MainThreadMarker::new() else {
                        return false;
                    };
                    objc2_app_kit::NSApplication::sharedApplication(mtm).hide(None);
                    true
                });
            }
            // The app is open and shows the notice itself, so a later failure must not repeat it.
            *kept_list = None;
            logfile::write("step", "drawing the first frame");
            Ok(Box::new(app))
        }),
    )?;
    if !end.has_run() {
        end.run()?;
    }
    Ok(())
}

/// Writes into the log which graphics card and system draw the window.
fn log_graphics(cc: &eframe::CreationContext<'_>) {
    if let Some(state) = &cc.wgpu_render_state {
        let card = state.adapter.get_info();
        logfile::write(
            "graphics",
            &graphics_line(&card.name, &card.driver, &card.driver_info, card.backend),
        );
    }
}

/// Notes the first drawn frame: from then on the window is open and the start is over.
fn watch_first_frame(ctx: &egui::Context) {
    ctx.on_begin_pass(
        "window open",
        Arc::new(|ui: &mut egui::Ui| {
            // The second frame begins after the first one was drawn and the window shown.
            if ui.ctx().cumulative_frame_nr() > 0 && !WINDOW_OPEN.swap(true, Ordering::SeqCst) {
                library_log::started();
                logfile::write("step", "first frame drawn");
            }
        }),
    );
}

/// The window icon shown in the title bar and taskbar, decoded from the bundled PNG.
fn window_icon() -> Result<egui::IconData, image::ImageError> {
    let image = image::load_from_memory_with_format(
        include_bytes!("../assets/icon-256.png"),
        image::ImageFormat::Png,
    )?
    .to_rgba8();
    let (width, height) = image.dimensions();
    Ok(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}

/// The line every start writes into its log: the app, its version, then the system it runs on.
fn start_line(version: &str, os: &str, arch: &str) -> String {
    format!("EVE Means of Profit {version} started on {os} {arch}")
}

/// Writes which Windows this is: the start line only says `windows`.
#[cfg(windows)]
fn log_windows_version() {
    let version = windows_version::OsVersion::current();
    logfile::write(
        "start",
        &format!(
            "Windows {}.{} build {}",
            version.major, version.minor, version.build
        ),
    );
}

/// The line naming the graphics card the window draws with, its driver and the graphics system.
/// A driver can leave its name or its version empty.
fn graphics_line(
    card: &str,
    driver: &str,
    driver_info: &str,
    system: eframe::wgpu::Backend,
) -> String {
    use eframe::wgpu::Backend;

    let system = match system {
        Backend::Dx12 => "DirectX 12".to_owned(),
        Backend::Vulkan => "Vulkan".to_owned(),
        Backend::Gl => "OpenGL".to_owned(),
        Backend::Metal => "Metal".to_owned(),
        Backend::Noop | Backend::BrowserWebGpu => format!("{system:?}"),
    };
    let driver = [driver, driver_info]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let driver = if driver.is_empty() {
        driver
    } else {
        format!("driver {driver}")
    };
    [card, &driver, &system]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The reason a start failed, as the player reads it in the message box: eframe's
/// `app creation error:` prefix is dropped so the error from the app itself shows through.
fn failure_text(error: &(dyn Error + 'static), kept_list: Option<&str>) -> String {
    let reason = match error.downcast_ref::<eframe::Error>() {
        Some(eframe::Error::AppCreation(inner)) => inner.to_string(),
        _ => error.to_string(),
    };
    match kept_list {
        Some(note) => format!("The app could not start: {reason}\n\n{note}"),
        None => format!("The app could not start: {reason}"),
    }
}

/// Shows the reason a start failed, so the player sees it instead of nothing.
fn show_failure(text: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("EVE Means of Profit")
        .set_description(text)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Shows an information box with the same title as a start failure.
fn show_info(text: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("EVE Means of Profit")
        .set_description(text)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// The text of the failure box shown when the app panics before its window has drawn.
fn panic_text(reason: Option<&str>, log: Option<&Path>) -> String {
    let mut text = format!(
        "The app could not start: {}",
        reason.unwrap_or("unknown reason")
    );
    if let Some(log) = log {
        text = format!("{text}\n\nLog file: {}", log.display());
    }
    text
}

/// Panics at start when the environment variable `EVE_PANIC_AT_START` is set. The Windows start
/// check uses it to test the failure box. Release builds do not have it.
#[cfg(debug_assertions)]
#[expect(
    clippy::panic,
    reason = "the Windows start check asks for this panic on purpose"
)]
fn panic_on_purpose() {
    if env::var_os("EVE_PANIC_AT_START").is_some() {
        panic!("panic on purpose");
    }
}

/// Release builds have no test panic at start.
#[cfg(not(debug_assertions))]
fn panic_on_purpose() {}

/// Starts `program` with this program's own arguments, without waiting for it. On macOS a
/// `.app` bundle is opened instead, and a failed open is reported.
fn start_program(program: &Path) -> Result<(), Box<dyn Error>> {
    let macos = cfg!(target_os = "macos");
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let (command, args) = start_command(macos, program, args);
    if is_mac_app(macos, program) {
        let output = Command::new(command).args(args).output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(stderr.trim().to_owned().into());
        }
        Ok(())
    } else {
        Command::new(command).args(args).spawn()?;
        Ok(())
    }
}

/// Whether this start is a `.app` bundle on macOS, which must be opened instead of run.
fn is_mac_app(macos: bool, program: &Path) -> bool {
    macos && program.extension() == Some(OsStr::new("app"))
}

/// The program and arguments to run for `program` with `args`: a macOS `.app` bundle is opened
/// with `/usr/bin/open`, and anything else runs as it is.
fn start_command(macos: bool, program: &Path, args: Vec<OsString>) -> (PathBuf, Vec<OsString>) {
    if !is_mac_app(macos, program) {
        return (program.to_path_buf(), args);
    }
    let mut command_args = vec![OsString::from("-n"), program.as_os_str().to_os_string()];
    if !args.is_empty() {
        command_args.push(OsString::from("--args"));
        command_args.extend(args);
    }
    (PathBuf::from("/usr/bin/open"), command_args)
}

fn system_clock() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use eve_means_of_profit::session::eve::kept_list_text;
    use mop_esi::auth::Auth;
    use mop_esi::characters::ListProblem;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::secrets::{FileStore, Secrets};
    use tempfile::TempDir;

    use super::{
        LOGIN_CLOSE_WAIT, failure_text, graphics_line, panic_text, start_command, start_line,
        window_icon,
    };

    #[test]
    fn panic_text_gives_reason_and_log_file() {
        assert_eq!(
            panic_text(Some("bad file"), Some(Path::new("/tmp/start.log"))),
            "The app could not start: bad file\n\nLog file: /tmp/start.log"
        );
    }

    #[test]
    fn panic_text_without_reason_or_log_file() {
        assert_eq!(
            panic_text(None, None),
            "The app could not start: unknown reason"
        );
    }

    struct NoHttp;

    impl Http for NoHttp {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, EsiError> {
            Err(EsiError::Network("offline".to_owned()))
        }
    }

    #[test]
    fn login_close_wait_is_longer_than_the_http_timeout() {
        assert!(LOGIN_CLOSE_WAIT > mop_esi::http::TIMEOUT);
        assert_eq!(
            LOGIN_CLOSE_WAIT,
            mop_esi::http::TIMEOUT + Duration::from_secs(5)
        );
    }

    #[test]
    fn start_command_opens_a_mac_app_with_arguments() {
        let app = Path::new("/Applications/EVE Means of Profit.app");
        let args = vec![OsString::from("--flag"), OsString::from("value")];
        assert_eq!(
            start_command(true, app, args),
            (
                PathBuf::from("/usr/bin/open"),
                vec![
                    OsString::from("-n"),
                    OsString::from("/Applications/EVE Means of Profit.app"),
                    OsString::from("--args"),
                    OsString::from("--flag"),
                    OsString::from("value"),
                ]
            )
        );
    }

    #[test]
    fn start_command_opens_a_mac_app_without_arguments() {
        let app = Path::new("/Applications/EVE.app");
        assert_eq!(
            start_command(true, app, Vec::new()),
            (
                PathBuf::from("/usr/bin/open"),
                vec![
                    OsString::from("-n"),
                    OsString::from("/Applications/EVE.app")
                ]
            )
        );
    }

    #[test]
    fn start_command_runs_an_appimage_as_it_is() {
        let program = Path::new("/opt/EVE.AppImage");
        let args = vec![OsString::from("--flag")];
        assert_eq!(
            start_command(false, program, args.clone()),
            (PathBuf::from("/opt/EVE.AppImage"), args)
        );
    }

    #[test]
    fn start_command_runs_a_windows_exe_as_it_is() {
        let program = Path::new("C:/Games/eve.exe");
        let args = vec![OsString::from("--flag")];
        assert_eq!(
            start_command(false, program, args.clone()),
            (PathBuf::from("C:/Games/eve.exe"), args)
        );
    }

    #[test]
    fn start_command_runs_a_mac_app_as_it_is_off_macos() {
        let program = Path::new("/Applications/EVE.app");
        let args = vec![OsString::from("--flag")];
        assert_eq!(
            start_command(false, program, args.clone()),
            (PathBuf::from("/Applications/EVE.app"), args)
        );
    }

    #[test]
    fn start_line_names_the_version_the_os_and_the_arch() {
        assert_eq!(
            start_line("0.1.0", "linux", "x86_64"),
            "EVE Means of Profit 0.1.0 started on linux x86_64"
        );
    }

    #[test]
    fn graphics_line_names_the_card_the_driver_and_the_system() {
        use eframe::wgpu::Backend;

        assert_eq!(
            graphics_line("GeForce RTX 3060", "NVIDIA", "551.23", Backend::Vulkan),
            "GeForce RTX 3060, driver NVIDIA 551.23, Vulkan"
        );
        assert_eq!(
            graphics_line("Basic Render Driver", "10.0.1", "", Backend::Dx12),
            "Basic Render Driver, driver 10.0.1, DirectX 12"
        );
        assert_eq!(
            graphics_line("llvmpipe", "", "4.5 Mesa", Backend::Gl),
            "llvmpipe, driver 4.5 Mesa, OpenGL"
        );
        assert_eq!(
            graphics_line("Apple M2", "", "", Backend::Metal),
            "Apple M2, Metal"
        );
        assert_eq!(graphics_line("", "", "", Backend::Noop), "Noop");
    }

    #[test]
    fn each_step_line_is_written_before_the_call_it_names() {
        let source = include_str!("main.rs");
        let code = source.split("#[cfg(test)]").next().expect("the program");
        let at = |part: &str| {
            assert_eq!(code.matches(part).count(), 1, "{part}");
            code.find(part).expect("found once")
        };
        let order = [
            at(r#""step", "checking the data folder for an update""#),
            at("before_window(data_dir"),
            at(r#""step", "opening the logins""#),
            at("LiveEve::open("),
            at(r#""step", "starting the window and graphics""#),
            at("eframe::run_native("),
            at(r#""step", "creating the app""#),
            at("panic_on_purpose();"),
            at(r#""step", "drawing the first frame""#),
            at("Ok(Box::new(app))"),
        ];
        assert!(order.is_sorted(), "{order:?}");
        assert!(at("WINDOW_OPEN.swap(true") < at(r#""step", "first frame drawn""#));
    }

    #[test]
    fn window_icon_is_256_with_transparent_corner_and_opaque_center() {
        let icon = match window_icon() {
            Ok(icon) => icon,
            Err(error) => panic!("icon did not decode: {error}"),
        };
        assert_eq!(icon.width, 256);
        assert_eq!(icon.height, 256);
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        let alpha = |x: usize, y: usize| icon.rgba[(y * 256 + x) * 4 + 3];
        assert_eq!(alpha(2, 2), 0);
        assert_eq!(alpha(128, 128), 255);
    }

    #[test]
    fn failure_text_drops_eframe_prefix_and_keeps_a_plain_reason() {
        let newer = eframe::Error::AppCreation(Box::new(std::io::Error::other(
            "Made by a newer version. Update the app.",
        )));
        assert_eq!(
            failure_text(&newer, None),
            "The app could not start: Made by a newer version. Update the app."
        );
        assert_eq!(
            failure_text(&std::io::Error::other("disk full"), None),
            "The app could not start: disk full"
        );
    }

    #[test]
    fn kept_list_text_is_none_when_the_file_stays_in_place() {
        let path = PathBuf::from("/data/esi/characters.json");
        assert_eq!(kept_list_text(&ListProblem::Newer { path }), None);
        assert_eq!(
            kept_list_text(&ListProblem::Unreadable {
                path: PathBuf::from("/data/esi/characters.json"),
                reason: "permission denied".to_owned(),
            }),
            None
        );
        assert_eq!(
            kept_list_text(&ListProblem::Stuck {
                path: PathBuf::from("/data/esi/characters.json"),
                reason: "read-only folder".to_owned(),
            }),
            None
        );
    }

    #[test]
    fn failure_text_names_the_kept_character_list() {
        let dir = TempDir::new().expect("temp dir");
        let damaged = dir.path().join("characters.json");
        fs::write(&damaged, b"not json").expect("damaged list");
        let secrets = Secrets {
            store: Box::new(FileStore::new(dir.path())),
            fallback: None,
        };
        let auth = Auth::open(dir.path(), Box::new(NoHttp), secrets, "client").expect("opens");
        let kept = auth.list_problem().and_then(kept_list_text);
        let kept_path = dir.path().join("characters.damaged.json");
        assert_eq!(
            kept,
            Some(format!(
                "The character list was damaged. It was kept as {}.",
                kept_path.display()
            ))
        );
        let db_path = dir.path().join("user.sqlite");
        fs::create_dir(&db_path).expect("folder where the database goes");
        let Err(db_error) = mop_store::Store::open(&db_path, 0) else {
            panic!("opening a folder as the database should fail");
        };
        let db_text = db_error.to_string();
        let failure = eframe::Error::AppCreation(Box::new(db_error));
        assert_eq!(
            failure_text(&failure, kept.as_deref()),
            format!(
                "The app could not start: {db_text}\n\nThe character list was damaged. It was kept as {}.",
                kept_path.display()
            )
        );
        assert_eq!(fs::read(&kept_path).expect("kept file"), b"not json");
    }
}
