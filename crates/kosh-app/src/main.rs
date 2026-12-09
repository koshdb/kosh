#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]
#![allow(unexpected_cfgs)]

mod app_menus;
mod completion;
mod data_grid;
mod diagnostics;
mod layout_state;
mod modals;
mod panels;
mod saved_queries;
mod structured_viewer;
mod theme_bridge;
mod updater;
mod vault;
mod workspace;

use gpui::{AppContext, Application, WindowOptions, px, size};
use std::sync::Arc;
use kosh_drivers::ConnectionManager;
use kosh_extensions::ExtensionHost;
use kosh_ui::{Root, TitleBar};
use kosh_ui_assets::Assets;

use crate::diagnostics::DiagnosticsStore;
use crate::updater::AutoUpdater;
use crate::workspace::KoshWorkspace;

pub fn app_version() -> &'static str {
    option_env!("KOSH_VERSION")
        .filter(|v| !v.is_empty())
        .unwrap_or("0.2.0-beta.5")
}

fn main() {
    kosh_drivers::ensure_tls_crypto_provider();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kosh=info,warn".into()),
        )
        .init();

    let manager = Arc::new(
        ConnectionManager::new().expect("Failed initializing async database runtime"),
    );
    let extensions = Arc::new(
        ExtensionHost::new().expect("Failed initializing Pure-Rust Extension host"),
    );
    let ver = app_version();
    let diagnostics = DiagnosticsStore::init(extensions.config_dir(), ver);
    let updater = AutoUpdater::new(extensions.config_dir(), ver);

    let diag_on_close = diagnostics.clone();
    Application::new().with_assets(Assets).run(move |cx| {
        let initial_prefs = extensions.load_preferences();
        // Register only the active UI + mono fonts at startup so unused typefaces do not
        // consume CoreText/FreeType tables or GPU atlas pages until selected.
        if initial_prefs.ui_font_family != ".SystemUIFont" {
            Assets::ensure_font_family_registered(&initial_prefs.ui_font_family, cx);
        } else {
            Assets::ensure_font_family_registered("IBM Plex Sans", cx);
        }
        Assets::ensure_font_family_registered(&initial_prefs.mono_font_family, cx);

        kosh_ui::init(cx);
        app_menus::register_app_menus_and_hints(cx, diag_on_close.clone());

        let initial_backdrop = theme_bridge::window_background_for_prefs(&initial_prefs);
        let saved_layout = layout_state::load_workspace_layout(extensions.config_dir());
        let initial_window_bounds = layout_state::resolve_initial_window_bounds(
            saved_layout.as_ref().and_then(|s| s.window_bounds.as_ref()),
            cx,
        );

        let mut opts = WindowOptions {
            window_bounds: Some(initial_window_bounds),
            titlebar: if cfg!(target_os = "linux") {
                None
            } else {
                Some(TitleBar::title_bar_options())
            },
            window_background: initial_backdrop,
            ..Default::default()
        };
        opts.window_min_size = Some(size(px(960.0), px(600.0)));

        let mgr = manager.clone();
        let ext = extensions.clone();
        let diag = diagnostics.clone();
        let upd = updater.clone();

        cx.open_window(opts, |window, cx| {
            #[cfg(target_os = "linux")]
            {
                window.set_window_title("Kosh");
                window.request_decorations(gpui::WindowDecorations::Server);
            }
            let view = cx.new(|cx| KoshWorkspace::new(mgr, ext, diag, upd, saved_layout, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("Failed opening main window");
    });
}
