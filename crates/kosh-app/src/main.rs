#![allow(unexpected_cfgs)]

mod app_menus;
mod completion;
mod data_grid;
mod diagnostics;
mod modals;
mod panels;
mod structured_viewer;
mod theme_bridge;
mod updater;
mod vault;
mod workspace;

use gpui::{AppContext, Application, Bounds, WindowBounds, WindowOptions, px, size};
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
        .unwrap_or("0.2.0-beta.4")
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

        let bounds = Bounds::centered(None, size(px(1420.0), px(900.0)), cx);
        let mut opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitleBar::title_bar_options()),
            window_background: initial_backdrop,
            ..Default::default()
        };
        opts.window_min_size = Some(size(px(960.0), px(600.0)));

        let mgr = manager.clone();
        let ext = extensions.clone();
        let diag = diagnostics.clone();
        let upd = updater.clone();

        cx.open_window(opts, |window, cx| {
            let view = cx.new(|cx| KoshWorkspace::new(mgr, ext, diag, upd, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("Failed opening main window");
    });
}
