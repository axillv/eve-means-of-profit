use std::env;
use std::error::Error;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use eve_means_of_profit::session::LiveEve;
use eve_means_of_profit::{App, AppConfig, BeforeWindow, after_window, before_window};
use mop_sde::HttpFetch;
use mop_update::Version;
use mop_update::install::Target;

fn main() -> Result<(), Box<dyn Error>> {
    let dirs = directories::ProjectDirs::from("", "", "eve-means-of-profit")
        .ok_or("no home folder to keep the data in")?;
    let data_dir = dirs.data_dir().to_path_buf();
    let (notices, first_start) = match before_window(
        &data_dir,
        Version::parse(eve_means_of_profit::settings_window::VERSION)?,
        Target::running(),
    ) {
        BeforeWindow::Run {
            notices,
            first_start,
        } => (notices, first_start),
        BeforeWindow::Exit { start } => {
            start_program(&start)?;
            return Ok(());
        }
    };
    let config = AppConfig {
        data_dir: data_dir.clone(),
        cache_dir: dirs.cache_dir().to_path_buf(),
        fetch: Box::new(HttpFetch::new()),
        clock: Box::new(system_clock),
        eve: Box::new(LiveEve::open(&data_dir)?),
        market: Box::new(mop_market::http::UreqHttp::new()),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("EVE Means of Profit")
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
            if first_start {
                app.clear_update_note_after_first_frame();
            }
            app.check_for_new_version_at_start();
            app.import_sales_history_at_start(Arc::new(mop_market::http::UreqHttp::new()));
            Ok(Box::new(app))
        }),
    )?;
    if let Some(start) = after_window(&data_dir) {
        start_program(&start)?;
    }
    Ok(())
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
