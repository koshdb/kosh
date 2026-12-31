#![allow(unexpected_cfgs)]

mod application_menu_bar;
mod code_completion_provider;
mod data_grid;
mod crash_diagnostics;
mod workspace_layout_persistence;
mod dialog_states;
mod driver_store;
mod extension_archive;
mod package_integrity;
mod registry;
mod toast_notifications;
mod dock_panel_host;
mod saved_query_library;
mod structured_value_viewer;
mod theme_and_preferences_bridge;
mod release_auto_updater;
mod encrypted_credential_vault;
mod workspace;
mod stdio;

use gpui::{AppContext, Application, WindowOptions, px, size};
use std::sync::Arc;
use database_drivers::ConnectionManager;
use extension_runtime::ExtensionHost;
use ui_components::{Root, TitleBar};
use ui_assets::Assets;

use crate::crash_diagnostics::DiagnosticsStore;
use crate::release_auto_updater::AutoUpdater;
use crate::workspace::KoshWorkspace;

pub fn app_version() -> &'static str {
    option_env!("KOSH_VERSION")
        .filter(|v| !v.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[cfg(feature = "session-check")]
pub use workspace::session_check::measure_session;

fn dispatch_sqlite_worker() -> bool {
    use database_drivers::worker::{SQLITE_WORKER_ARG, serve_isolated_sqlite};
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(SQLITE_WORKER_ARG)) {
        return false;
    }
    if let Err(error) = serve_isolated_sqlite() {
        eprintln!("SQLite worker: {error}");
        std::process::exit(1);
    }
    true
}

pub fn run() {
    if dispatch_sqlite_worker() {
        return;
    }
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--stdio")) {
        if !extension_runtime::builtin_enabled_on_disk("koshdb.mcp") {
            eprintln!("MCP is disabled. Enable it in Extensions before using --stdio.");
            std::process::exit(1);
        }
        if let Err(error) = stdio::serve(args.next().map(Into::into)) {
            eprintln!("Schema tools: {error}");
            std::process::exit(1);
        }
        return;
    }
    let manager = runtime();
    let extensions = Arc::new(
        ExtensionHost::new().expect("Failed initializing Pure-Rust Extension host"),
    );
    launch(manager, extensions, |_, _, _| {});
}

fn runtime() -> Arc<ConnectionManager> {
    database_drivers::ensure_tls_crypto_provider();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kosh=info,warn".into()),
        )
        .init();
    Arc::new(
        ConnectionManager::new()
            .expect("Failed initializing async database runtime")
            .with_desktop_sqlite(),
    )
}

fn launch(
    manager: Arc<ConnectionManager>,
    extensions: Arc<ExtensionHost>,
    on_ready: impl FnOnce(&mut KoshWorkspace, &mut gpui::Window, &mut gpui::Context<KoshWorkspace>) + 'static,
) {
    let ver = app_version();
    let diagnostics = DiagnosticsStore::init(extensions.config_dir(), ver);
    let updater = AutoUpdater::new(extensions.config_dir(), ver);

    let diag_on_close = diagnostics.clone();
    let mgr_on_quit = manager.clone();
    let diag_on_quit = diagnostics.clone();
    Application::new().with_assets(Assets).run(move |cx| {
        cx.on_app_quit(move |_| {
            let mgr = mgr_on_quit.clone();
            let diag = diag_on_quit.clone();
            async move {
                mgr.block_on(mgr.close_all());
                diag.clear_running_marker();
            }
        })
        .detach();
        let initial_prefs = extensions.load_preferences();
        // Match the workspace defaults when a saved family is no longer available.
        let ui = initial_prefs.ui_font_family.as_str();
        if !(ui_assets::BUNDLED_UI_FONTS.contains(&ui) || ui_assets::BUNDLED_MONO_FONTS.contains(&ui))
            || !Assets::ensure_font_family_registered(ui, cx)
        {
            Assets::ensure_font_family_registered("IBM Plex Sans", cx);
        }
        let mono = initial_prefs.mono_font_family.as_str();
        if !ui_assets::BUNDLED_MONO_FONTS.contains(&mono)
            || !Assets::ensure_font_family_registered(mono, cx)
        {
            Assets::ensure_font_family_registered("Lilex", cx);
        }

        ui_components::init(cx);
        application_menu_bar::register_app_menus_and_hints(cx, diag_on_close.clone());

        let initial_backdrop = theme_and_preferences_bridge::window_background_for_prefs(&initial_prefs);
        let saved_layout = workspace_layout_persistence::load_workspace_layout(extensions.config_dir());
        let initial_window_bounds = workspace_layout_persistence::resolve_initial_window_bounds(
            saved_layout.as_ref().and_then(|s| s.window_bounds.as_ref()),
            cx,
        );

        let mut opts = WindowOptions {
            window_bounds: Some(initial_window_bounds),
            titlebar: if cfg!(target_os = "macos") {
                Some(TitleBar::title_bar_options())
            } else if cfg!(target_os = "windows") {
                Some(gpui::TitlebarOptions {
                    title: Some("Kosh".into()),
                    appears_transparent: false,
                    traffic_light_position: None,
                })
            } else {
                None
            },
            window_background: initial_backdrop,
            ..Default::default()
        };
        opts.window_min_size = Some(size(px(720.0), px(480.0)));

        let mgr = manager.clone();
        let ext = extensions.clone();
        let diag = diagnostics.clone();
        let upd = updater.clone();

        cx.open_window(opts, |window, cx| {
            window.enable_label_selection();
            #[cfg(target_os = "linux")]
            {
                window.set_window_title("Kosh");
                window.set_app_id("cd.cc.kosh.Kosh");
            }
            #[cfg(target_os = "windows")]
            {
                window.set_window_title("Kosh");
            }
            let view = cx.new(|cx| {
                let mut workspace = KoshWorkspace::new(mgr, ext, diag, upd, saved_layout, window, cx);
                on_ready(&mut workspace, window, cx);
                workspace
            });
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("Failed opening main window");
    });
}
