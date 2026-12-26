use std::env;
use std::error::Error;
use std::panic;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eve_means_of_profit::session::{LiveEve, close_logins};
use eve_means_of_profit::settings_window::VERSION;
use eve_means_of_profit::status::{Notice, logfile};
use eve_means_of_profit::{App, AppConfig, BeforeWindow, after_window, before_window};
use mop_sde::HttpFetch;
use mop_update::Version;
use mop_update::install::Target;

/// How long the closing app waits for a job that is using a login.
const LOGIN_CLOSE_WAIT: Duration = Duration::from_secs(5);
const NO_HOME: &str = "no home folder to keep the data in";

fn main() -> Result<(), Box<dyn Error>> {
    let Some(dirs) = directories::ProjectDirs::from("", "", "eve-means-of-profit") else {
        show_failure(&format!("The app could not start: {NO_HOME}"));
        return Err(NO_HOME.into());
    };
    let data_dir = dirs.data_dir().to_path_buf();
    if let Ok((log, _)) = logfile::Log::open(&data_dir, system_clock()) {
        logfile::install(log);
    }
    logfile::write(
        "start",
        &start_line(VERSION, env::consts::OS, env::consts::ARCH),
    );
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        logfile::write("panic", &info.to_string());
        previous_hook(info);
    }));
    if let Err(error) = run(&data_dir, dirs.cache_dir()) {
        let text = failure_text(&*error);
        logfile::write("error", &text);
        show_failure(&text);
        return Err(error);
    }
    Ok(())
}

fn run(data_dir: &Path, cache_dir: &Path) -> Result<(), Box<dyn Error>> {
    let (mut notices, first_start) =
        match before_window(data_dir, Version::parse(VERSION)?, Target::running()) {
            BeforeWindow::Run {
                notices,
                first_start,
            } => (notices, first_start),
            BeforeWindow::Exit { start } => {
                start_program(&start)?;
                return Ok(());
            }
        };
    let eve = LiveEve::open(data_dir)?;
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
    eframe::run_native(
        "EVE Means of Profit",
        options,
        Box::new(move |cc| {
            let mut app = App::new(&cc.egui_ctx, config)?;
            app.shared_mut().notices.extend(notices);
            login_out.send(app.shared_mut().session.eve())?;
            if first_start {
                app.clear_update_note_after_first_frame();
            }
            app.check_for_new_version_at_start();
            app.import_sales_history_at_start(Arc::new(mop_market::http::UreqHttp::new()));
            Ok(Box::new(app))
        }),
    )?;
    if let Ok(login) = login_in.try_recv() {
        for line in close_logins(&login, &closing, LOGIN_CLOSE_WAIT) {
            logfile::write("error", &line);
        }
    }
    if let Some(start) = after_window(data_dir) {
        start_program(&start)?;
    }
    Ok(())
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

/// The reason a start failed, as the player reads it in the message box: eframe's
/// `app creation error:` prefix is dropped so the error from the app itself shows through.
fn failure_text(error: &(dyn Error + 'static)) -> String {
    let reason = match error.downcast_ref::<eframe::Error>() {
        Some(eframe::Error::AppCreation(inner)) => inner.to_string(),
        _ => error.to_string(),
    };
    format!("The app could not start: {reason}")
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

/// Starts `program` with this program's own arguments, without waiting for it.
fn start_program(program: &Path) -> Result<(), Box<dyn Error>> {
    Command::new(program).args(env::args_os().skip(1)).spawn()?;
    Ok(())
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
    use super::{failure_text, start_line, window_icon};

    #[test]
    fn start_line_names_the_version_the_os_and_the_arch() {
        assert_eq!(
            start_line("0.1.0", "linux", "x86_64"),
            "EVE Means of Profit 0.1.0 started on linux x86_64"
        );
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
            failure_text(&newer),
            "The app could not start: Made by a newer version. Update the app."
        );
        assert_eq!(
            failure_text(&std::io::Error::other("disk full")),
            "The app could not start: disk full"
        );
    }
}
