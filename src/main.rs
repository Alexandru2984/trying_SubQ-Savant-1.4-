//! HardwareScope: native Linux hardware monitoring and diagnostics.

mod app;
mod cli;
mod input_handler;
mod ui;

use gpui::{
    App, AppContext, Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use gpui_platform::application;
use hardwarescope::config::{Settings, settings_path};
use hardwarescope::inventory::collect_inventory;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("hardwarescope=info,warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let arguments = cli::Arguments::parse();

    // Headless commands reuse the exact same collectors as the GUI.
    if let Some(command) = arguments.command {
        std::process::exit(cli::run(command));
    }

    let settings = Settings::load_from(&settings_path());
    let inventory = collect_inventory();
    tracing::info!(
        gpus = inventory.gpus.len(),
        disks = inventory.disks.len(),
        sensors = inventory.sensor_chips.len(),
        "HardwareScope starting"
    );

    application()
        .with_assets(ui::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("HardwareScope".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |_window, cx| {
                    cx.new(|cx| app::HardwareScopeApp::new(settings.clone(), inventory.clone(), cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
