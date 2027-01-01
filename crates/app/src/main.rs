#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::io;
use std::panic;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eve_means_of_profit::data_folder::{self, Begin, Gate, GateAction, GateRequest};
use eve_means_of_profit::session::{EveAccess, LiveEve, close_logins};
use eve_means_of_profit::settings_window::VERSION;
use eve_means_of_profit::setup::number_style::use_computer_style;
use eve_means_of_profit::status::{Level, Notice, library_log, logfile};
use eve_means_of_profit::theme::Style;
use eve_means_of_profit::{AppConfig, BeforeWindow, after_window, before_window, open_app};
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
    config_dir: PathBuf,
    login_in: Mutex<LoginInbox>,
    closing: Arc<AtomicBool>,
    ran: AtomicBool,
}

impl EndSteps {
    fn new(
        data_dir: &Path,
        config_dir: &Path,
        login_in: LoginInbox,
        closing: Arc<AtomicBool>,
    ) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            login_in: Mutex::new(login_in),
            closing,
            ran: AtomicBool::new(false),
        }
    }

    /// Marks the steps done, then closes the logins and starts the program asked for next.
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
        finish_restart(
            &self.data_dir,
            &self.config_dir,
            Target::running(),
            running_program(env::var_os("APPIMAGE"), env::current_exe()),
            &mut start_program,
        )?;
        Ok(())
    }

    fn has_run(&self) -> bool {
        self.ran.load(Ordering::SeqCst)
    }
}

/// Starts the program the closed window asks for: a pending data-folder change wins over an update
/// restart. The update restart flag is consumed too, so the next start does not restart again. If
/// the folder restart's target is missing, an update restart still happens. The log is closed
/// before the spawn so the next process can use `logs/` on every system, and reopened if the spawn
/// fails so the error can be logged.
type SpawnHook<'a> = &'a mut dyn FnMut(&Path) -> Result<(), Box<dyn Error>>;

/// The program this process runs, for a restart when there is no updatable target, such as on a
/// Mac outside the Applications folder.
fn running_program(appimage: Option<OsString>, exe: io::Result<PathBuf>) -> Option<PathBuf> {
    match appimage {
        Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => exe.ok(),
    }
}

fn finish_restart(
    data_dir: &Path,
    config_dir: &Path,
    target: Result<Target, mop_update::UpdateError>,
    running: Option<PathBuf>,
    spawn: SpawnHook<'_>,
) -> Result<bool, Box<dyn Error>> {
    let program = if data_folder::has_pending(config_dir) {
        match target {
            Ok(target) => {
                let program = target.program().to_path_buf();
                // The folder restart wins, but the update note's restart flag is consumed too.
                let _consumed_update_restart = after_window(data_dir);
                program
            }
            // With no program to start, the next start applies the change.
            Err(_) => match after_window(data_dir).or(running) {
                Some(program) => program,
                None => return Ok(false),
            },
        }
    } else {
        match after_window(data_dir) {
            Some(program) => program,
            None => return Ok(false),
        }
    };
    logfile::close();
    if let Err(error) = spawn(&program) {
        reopen_log(data_dir);
        return Err(error);
    }
    Ok(true)
}

/// When the app could not open the data in a folder the player chose, shows the start box and,
/// once a choice is made there, starts the program again. `None` when the failed folder is not a
/// chosen one, so the failure is shown as it is.
fn recover_from_open_failure(
    config_dir: &Path,
    default_data_dir: &Path,
    data_dir: &Path,
    reason: &str,
    program: Option<PathBuf>,
    start_box: &mut dyn FnMut(Gate) -> Option<PathBuf>,
    spawn: SpawnHook<'_>,
) -> Option<Result<(), Box<dyn Error>>> {
    if !data_folder::is_chosen_folder(config_dir, default_data_dir, data_dir) {
        return None;
    }
    let gate = Gate::open_failed(
        config_dir.to_path_buf(),
        default_data_dir.to_path_buf(),
        data_dir.to_path_buf(),
        reason.to_owned(),
    );
    if start_box(gate).is_none() {
        return Some(Ok(()));
    }
    // With no program to start, the player starts the app again and the choice holds.
    let Some(program) = program else {
        return Some(Ok(()));
    };
    logfile::close();
    let started = spawn(&program);
    if started.is_err() {
        reopen_log(data_dir);
    }
    Some(started)
}

/// Reopens the global log after a failed spawn so the start error is still written.
fn reopen_log(data_dir: &Path) {
    if let Ok((log, _path)) = logfile::Log::open(data_dir, system_clock()) {
        logfile::install(log);
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    install_panic_hook();
    let Some(dirs) = directories::ProjectDirs::from("", "", "eve-means-of-profit") else {
        show_failure(&format!("The app could not start: {NO_HOME}"));
        return Err(NO_HOME.into());
    };
    let default_data_dir = dirs.data_dir().to_path_buf();
    let config_dir = dirs.config_dir().to_path_buf();
    let begin = data_folder::begin_start(&config_dir, &default_data_dir, &mut |folder, state| {
        show_folder_gate(Gate::new(
            config_dir.clone(),
            default_data_dir.clone(),
            folder.to_path_buf(),
            state,
        ))
    });
    // The locks are kept until the process ends.
    let (data_dir, notices, _locks) = match begin {
        Begin::Open {
            data_dir,
            notices,
            locks,
        } => (data_dir, notices, locks),
        Begin::Stop { text } => {
            show_info(&text);
            return Ok(());
        }
        Begin::Quit => return Ok(()),
    };
    if let Ok((log, path)) = logfile::Log::open(&data_dir, system_clock()) {
        logfile::install(log);
        library_log::listen();
        LOG_PATH.get_or_init(|| path);
    }
    for notice in &notices {
        let level = match notice.level {
            Level::Error => "error",
            Level::Notice => "notice",
        };
        logfile::write(level, &notice.text);
    }
    logfile::write(
        "start",
        &start_line(VERSION, env::consts::OS, env::consts::ARCH),
    );
    #[cfg(windows)]
    log_windows_version();
    let mut kept_list = None;
    let mut open_failure = None;
    if let Err(error) = run(
        &data_dir,
        &config_dir,
        dirs.cache_dir(),
        notices,
        &mut kept_list,
        &mut open_failure,
    ) {
        let text = failure_text(&*error, kept_list.as_deref());
        logfile::write("error", &text);
        if let Some(reason) = open_failure {
            let program = match Target::running() {
                Ok(target) => Some(target.program().to_path_buf()),
                Err(_) => running_program(env::var_os("APPIMAGE"), env::current_exe()),
            };
            let recovered = recover_from_open_failure(
                &config_dir,
                &default_data_dir,
                &data_dir,
                &reason,
                program,
                &mut |gate| {
                    if let Some(note) = &kept_list {
                        show_info(note);
                    }
                    show_folder_gate(gate)
                },
                &mut start_program,
            );
            match recovered {
                Some(Ok(())) => return Ok(()),
                Some(Err(start_error)) => {
                    show_failure(&format!("The app could not start: {start_error}"));
                    return Err(start_error);
                }
                None => {}
            }
        }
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
    config_dir: &Path,
    cache_dir: &Path,
    startup_notices: Vec<Notice>,
    kept_list: &mut Option<String>,
    open_failure: &mut Option<String>,
) -> Result<(), Box<dyn Error>> {
    logfile::write("step", "checking the data folder for an update");
    let (before, update_lock) =
        before_window(data_dir, Version::parse(VERSION)?, Target::running());
    let (mut notices, first_start) = match before {
        BeforeWindow::Run {
            notices: window_notices,
            first_start,
        } => {
            let mut all = startup_notices;
            all.extend(window_notices);
            (all, first_start)
        }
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
    let opened_config = config_dir.to_path_buf();
    let end = Arc::new(EndSteps::new(data_dir, config_dir, login_in, closing));
    let end_in_app = Arc::clone(&end);
    let options = window_options()?;
    logfile::write("step", "starting the window and graphics");
    eframe::run_native(
        "EVE Means of Profit",
        options,
        Box::new(move |cc| {
            log_graphics(cc);
            logfile::write("step", "creating the app");
            panic_on_purpose();
            watch_first_frame(&cc.egui_ctx);
            let mut app = match open_app(&cc.egui_ctx, config, &opened_config) {
                Ok(app) => app,
                Err(error) => {
                    *open_failure = Some(error.to_string());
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

/// The main window: its title, icon and sizes.
fn window_options() -> Result<eframe::NativeOptions, image::ImageError> {
    Ok(eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EVE Means of Profit")
            .with_icon(window_icon()?)
            .with_app_id("eve-means-of-profit")
            .with_min_inner_size([1024.0, 640.0])
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    })
}

/// The small start-up window shown while the chosen data folder cannot be opened.
struct FolderGateApp {
    gate: Gate,
    style: Style,
    outcome: Arc<Mutex<Option<PathBuf>>>,
    done: bool,
}

impl FolderGateApp {
    fn finish(&mut self, ui: &egui::Ui, folder: Option<PathBuf>) {
        if self.done {
            return;
        }
        self.done = true;
        if let Some(folder) = folder {
            *self.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(folder);
        }
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn apply(&mut self, ui: &egui::Ui, action: GateAction) {
        match action {
            GateAction::None => {}
            GateAction::Open(folder) => self.finish(ui, Some(folder)),
            GateAction::Quit => self.finish(ui, None),
        }
    }
}

impl eframe::App for FolderGateApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.done {
            return;
        }
        match data_folder::gate_view(ui, &self.style, &self.gate) {
            GateRequest::None => {}
            GateRequest::TryAgain => {
                let action = self.gate.try_again();
                self.apply(ui, action);
            }
            GateRequest::ChooseFolder => {
                let mut pick = || rfd::FileDialog::new().pick_folder();
                let action = self.gate.choose_folder(&mut pick);
                self.apply(ui, action);
            }
            GateRequest::Quit => {
                let action = Gate::quit();
                self.apply(ui, action);
            }
        }
    }
}

/// Runs the gate window and returns the folder to open, or `None` when the player quit.
fn show_folder_gate(gate: Gate) -> Option<PathBuf> {
    let outcome: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let outcome_in_app = Arc::clone(&outcome);
    let style = Style::eve_dense();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("EVE Means of Profit")
        .with_app_id("eve-means-of-profit")
        .with_inner_size([620.0, 260.0])
        .with_resizable(false);
    if let Ok(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "EVE Means of Profit",
        options,
        Box::new(move |cc| {
            style.apply(&cc.egui_ctx);
            Ok(Box::new(FolderGateApp {
                gate,
                style,
                outcome: outcome_in_app,
                done: false,
            }))
        }),
    );
    if let Err(error) = result {
        show_failure(&format!("The app could not start: {error}"));
        return None;
    }
    let held = outcome.lock().unwrap_or_else(PoisonError::into_inner);
    held.clone()
}

/// Writes into the log which graphics card and system draw the window.
fn log_graphics(cc: &eframe::CreationContext<'_>) {
    if let Some(state) = &cc.wgpu_render_state {
        let card = state.adapter.get_info();
        logfile::write(
            "graphics",
            &graphics_line(
                &card.name,
                &card.driver,
                &card.driver_info,
                card.backend,
                card.device_type,
            ),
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

/// The line naming the graphics card the window draws with, its driver, the graphics system and the
/// kind of device, which says when the processor does the drawing. A driver can leave its name or its version empty.
fn graphics_line(
    card: &str,
    driver: &str,
    driver_info: &str,
    system: eframe::wgpu::Backend,
    device: eframe::wgpu::DeviceType,
) -> String {
    use eframe::wgpu::{Backend, DeviceType};

    let device = match device {
        DeviceType::Cpu => "software drawing, no graphics card in use",
        DeviceType::DiscreteGpu => "separate graphics card",
        DeviceType::IntegratedGpu => "graphics built into the processor",
        DeviceType::VirtualGpu => "virtual graphics card",
        DeviceType::Other => "kind of graphics unknown",
    };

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
    [card, &driver, &system, device]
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
    use std::sync::Mutex;
    use std::time::Duration;

    use eve_means_of_profit::data_folder::{self, FolderChange};
    use eve_means_of_profit::session::eve::kept_list_text;
    use eve_means_of_profit::status::logfile;
    use mop_esi::auth::Auth;
    use mop_esi::characters::ListProblem;
    use mop_esi::error::EsiError;
    use mop_esi::http::{Http, HttpRequest, HttpResponse};
    use mop_esi::secrets::{FileStore, Secrets};
    use mop_update::Version;
    use mop_update::install::Target;
    use mop_update::pending::{self, Pending, Stage};
    use tempfile::TempDir;

    use super::{
        LOGIN_CLOSE_WAIT, failure_text, finish_restart, graphics_line, panic_text,
        recover_from_open_failure, running_program, start_command, start_line, window_icon,
    };

    static LOG_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn restart_note(program: &Path, restart: bool) -> Pending {
        Pending {
            from: Version::parse("0.1.0").expect("the version parses"),
            to: Version::parse("0.2.0").expect("the version parses"),
            program: program.to_path_buf(),
            stage: Stage::Installed,
            restart,
        }
    }

    #[test]
    fn a_pending_folder_change_spawns_the_running_program_and_consumes_an_update_restart() {
        let _guard = LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        let update = data.join("update");
        fs::create_dir_all(&update).expect("update folder");
        pending::write(&update, &restart_note(Path::new("/opt/old.AppImage"), true))
            .expect("update note");
        data_folder::write_change(
            &config,
            &FolderChange::Move {
                from: data.clone(),
                to: dir.path().join("new-data"),
            },
        )
        .expect("folder change");

        let mut spawned: Vec<PathBuf> = Vec::new();
        let mut spawn = |program: &Path| -> Result<(), Box<dyn std::error::Error>> {
            spawned.push(program.to_path_buf());
            Ok(())
        };
        let ran = finish_restart(
            &data,
            &config,
            Ok(Target::AppImage(PathBuf::from("/opt/eve.AppImage"))),
            None,
            &mut spawn,
        )
        .expect("restarts");

        assert!(ran);
        assert_eq!(spawned, vec![PathBuf::from("/opt/eve.AppImage")]);
        let left = pending::read(&update)
            .expect("read update note")
            .expect("note left");
        assert!(!left.restart, "the update restart flag is consumed");
    }

    #[test]
    fn an_update_restart_spawns_the_note_program_when_no_folder_change_is_pending() {
        let _guard = LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        let update = data.join("update");
        fs::create_dir_all(&update).expect("update folder");
        pending::write(&update, &restart_note(Path::new("/opt/old.AppImage"), true))
            .expect("update note");
        let mut spawned: Vec<PathBuf> = Vec::new();
        let mut spawn = |program: &Path| -> Result<(), Box<dyn std::error::Error>> {
            spawned.push(program.to_path_buf());
            Ok(())
        };

        let ran = finish_restart(
            &data,
            &config,
            Ok(Target::AppImage(PathBuf::from("/opt/eve.AppImage"))),
            None,
            &mut spawn,
        )
        .expect("restarts");

        assert!(ran);
        assert_eq!(spawned, vec![PathBuf::from("/opt/old.AppImage")]);
    }

    #[test]
    fn no_restart_flag_spawns_nothing_and_a_missing_target_restarts_the_running_program() {
        let _guard = LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        let mut spawned: Vec<PathBuf> = Vec::new();
        let mut spawn = |program: &Path| -> Result<(), Box<dyn std::error::Error>> {
            spawned.push(program.to_path_buf());
            Ok(())
        };
        let ran = finish_restart(
            &data,
            &config,
            Ok(Target::Windows(PathBuf::from("C:/EVE/eve.exe"))),
            None,
            &mut spawn,
        )
        .expect("nothing to do");
        assert!(!ran);

        data_folder::write_change(
            &config,
            &FolderChange::Move {
                from: data.clone(),
                to: dir.path().join("new-data"),
            },
        )
        .expect("folder change");
        for running in [None, Some(PathBuf::from("/tmp/translocated/eve"))] {
            let restarts = running.is_some();
            let ran = finish_restart(
                &data,
                &config,
                Err(mop_update::UpdateError::MoveToApplications),
                running,
                &mut spawn,
            )
            .expect("closing never ends in an error");
            assert_eq!(ran, restarts);
        }
        assert_eq!(spawned, vec![PathBuf::from("/tmp/translocated/eve")]);
        assert!(data_folder::has_pending(&config));
    }

    #[test]
    fn the_running_program_is_the_appimage_when_there_is_one() {
        let exe = || Ok(PathBuf::from("/opt/eve"));
        assert_eq!(
            running_program(Some(OsString::from("/home/pilot/eve.AppImage")), exe()),
            Some(PathBuf::from("/home/pilot/eve.AppImage"))
        );
        assert_eq!(
            running_program(Some(OsString::new()), exe()),
            Some(PathBuf::from("/opt/eve"))
        );
        assert_eq!(
            running_program(None, exe()),
            Some(PathBuf::from("/opt/eve"))
        );
        assert_eq!(
            running_program(None, Err(std::io::Error::other("unknown"))),
            None
        );
    }

    #[test]
    fn panic_text_gives_reason_and_log_file() {
        assert_eq!(
            panic_text(Some("bad file"), Some(Path::new("/tmp/start.log"))),
            "The app could not start: bad file\n\nLog file: /tmp/start.log"
        );
    }

    #[test]
    fn a_chosen_folder_that_cannot_be_opened_shows_the_start_box_and_restarts() {
        let _guard = LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let config = dir.path().join("config");
        let default = dir.path().join("default");
        let chosen = dir.path().join("stick");
        data_folder::write_pointer(&config, &chosen).expect("pointer");
        let program = PathBuf::from("/opt/eve.AppImage");

        for quit in [false, true] {
            let mut spawned: Vec<PathBuf> = Vec::new();
            let mut boxes = Vec::new();
            let recovered = recover_from_open_failure(
                &config,
                &default,
                &chosen,
                "Made by a newer version. Update the app.",
                Some(program.clone()),
                &mut |gate| {
                    boxes.push((gate.state(), gate.message()));
                    (!quit).then(|| gate.folder().to_path_buf())
                },
                &mut |program| {
                    spawned.push(program.to_path_buf());
                    Ok(())
                },
            );

            assert!(matches!(recovered, Some(Ok(()))), "quit {quit}");
            assert_eq!(
                boxes,
                vec![(
                    data_folder::FolderState::OpenFailed,
                    data_folder::open_failed_message(
                        &chosen,
                        "Made by a newer version. Update the app."
                    )
                )]
            );
            let expected = if quit { vec![] } else { vec![program.clone()] };
            assert_eq!(spawned, expected, "quit {quit}");
        }

        // The default folder, or one the pointer does not name, fails as before.
        for folder in [&default, &dir.path().join("elsewhere")] {
            let recovered = recover_from_open_failure(
                &config,
                &default,
                folder,
                "damaged",
                Some(program.clone()),
                &mut |_| panic!("no start box"),
                &mut |_| panic!("no restart"),
            );
            assert!(recovered.is_none());
        }
    }

    #[test]
    fn a_missing_folder_target_still_runs_the_update_restart() {
        let _guard = LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        let update = data.join("update");
        fs::create_dir_all(&update).expect("update folder");
        pending::write(&update, &restart_note(Path::new("/opt/old.AppImage"), true))
            .expect("update note");
        data_folder::write_change(
            &config,
            &FolderChange::Move {
                from: data.clone(),
                to: dir.path().join("new-data"),
            },
        )
        .expect("folder change");
        let mut spawned: Vec<PathBuf> = Vec::new();
        let mut spawn = |program: &Path| -> Result<(), Box<dyn std::error::Error>> {
            spawned.push(program.to_path_buf());
            Ok(())
        };

        let ran = finish_restart(
            &data,
            &config,
            Err(mop_update::UpdateError::NotARelease),
            None,
            &mut spawn,
        )
        .expect("the update restart still happens");

        assert!(ran);
        assert_eq!(spawned, vec![PathBuf::from("/opt/old.AppImage")]);
        let left = pending::read(&update)
            .expect("read update note")
            .expect("note left");
        assert!(!left.restart, "the update restart flag is consumed");
        assert!(
            data_folder::has_pending(&config),
            "the folder change waits for the next start"
        );
    }

    #[test]
    fn a_failed_spawn_reopens_the_log_for_the_start_error() {
        let _guard = LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir::new().expect("temp dir");
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        fs::create_dir_all(&data).expect("data folder");
        data_folder::write_change(
            &config,
            &FolderChange::Move {
                from: data.clone(),
                to: dir.path().join("new-data"),
            },
        )
        .expect("folder change");
        let (log, _path) = logfile::Log::open(&data, 1_765_450_923).expect("open log");
        logfile::install(log);
        let mut spawn = |_program: &Path| -> Result<(), Box<dyn std::error::Error>> {
            Err(Box::new(std::io::Error::other("spawn failed")))
        };

        let result = finish_restart(
            &data,
            &config,
            Ok(Target::Windows(PathBuf::from("C:/EVE/eve.exe"))),
            None,
            &mut spawn,
        );

        let Err(error) = result else {
            panic!("the spawn should fail");
        };
        logfile::write("error", &format!("Could not restart: {error}"));
        logfile::close();
        let text = logfile::kept_text(&data).expect("kept log");
        assert!(
            text.contains("Could not restart: spawn failed"),
            "log text: {text}"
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
    fn graphics_line_names_the_card_the_driver_the_system_and_the_kind() {
        use eframe::wgpu::{Backend, DeviceType};

        assert_eq!(
            graphics_line(
                "GeForce RTX 3060",
                "NVIDIA",
                "551.23",
                Backend::Vulkan,
                DeviceType::DiscreteGpu
            ),
            "GeForce RTX 3060, driver NVIDIA 551.23, Vulkan, separate graphics card"
        );
        assert_eq!(
            graphics_line("llvmpipe", "", "4.5 Mesa", Backend::Gl, DeviceType::Cpu),
            "llvmpipe, driver 4.5 Mesa, OpenGL, software drawing, no graphics card in use"
        );
        assert_eq!(
            graphics_line(
                "Basic Render Driver",
                "10.0.1",
                "",
                Backend::Dx12,
                DeviceType::VirtualGpu
            ),
            "Basic Render Driver, driver 10.0.1, DirectX 12, virtual graphics card"
        );
        assert_eq!(
            graphics_line(
                "Apple M2",
                "",
                "",
                Backend::Metal,
                DeviceType::IntegratedGpu
            ),
            "Apple M2, Metal, graphics built into the processor"
        );
        assert_eq!(
            graphics_line("", "", "", Backend::Noop, DeviceType::Other),
            "Noop, kind of graphics unknown"
        );
    }

    #[test]
    fn each_step_line_is_written_before_the_call_it_names() {
        let source = include_str!("main.rs");
        let code = source.split("#[cfg(test)]").next().expect("the program");
        // The start box opens a window of its own, so the order is read in `run` alone.
        let (_, from_run) = code.split_once("\nfn run(").expect("run");
        let (run, _) = from_run.split_once("\n}\n").expect("the end of run");
        let at = |part: &str| {
            assert_eq!(run.matches(part).count(), 1, "{part}");
            run.find(part).expect("found once")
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
        let anywhere = |part: &str| {
            assert_eq!(code.matches(part).count(), 1, "{part}");
            code.find(part).expect("found once")
        };
        assert!(anywhere("WINDOW_OPEN.swap(true") < anywhere(r#""step", "first frame drawn""#));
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
