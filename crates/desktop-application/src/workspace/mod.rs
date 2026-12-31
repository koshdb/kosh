use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, UniformListScrollHandle, Window,
    div, prelude::FluentBuilder as _, px, rems,
};
use parking_lot::RwLock;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
use database_domain::{
    CatalogSnapshot, ConnectionProfile, EngineKind,
};
use database_drivers::ConnectionManager;
use extension_runtime::{
    ExtensionHost, KeymapConfig, UiPreferences,
};
use ui_components::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    TitleBar,
    button::{Button, ButtonVariants as _},
    Placement,
    dock::{DockArea, DockEvent, DockItem, DockPlacement, FocusedPanelRegion, PanelStyle, PanelView},
    h_flex,
    input::{InputEvent, InputState},
    slider::{SliderEvent, SliderState},
    tooltip::Tooltip,
    v_flex,
};

use crate::application_menu_bar::*;
use crate::code_completion_provider::{CompletionSnapshot, KoshCompletionProvider};
use crate::crash_diagnostics::{
    CrashReport, DiagnosticsStore,
};
use crate::workspace_layout_persistence::{
    PersistedWindowBounds, WorkspaceLayoutSnapshot, dock_state_contains_required_panels,
    save_workspace_layout,
};
use crate::dialog_states::{
    ConnectionModalState, TableDesignerModalState, ThemeCreatorState,
};
use crate::dock_panel_host::{WorkspaceDockPanel, WorkspaceSection};
use crate::saved_query_library::{
    AutoFormatMode, SavedQueries, auto_format_text,
};
use crate::structured_value_viewer::build_syntax_folded_lines;
use crate::theme_and_preferences_bridge::{
    DataTypeCategory, GlobalKeymap, ResolvedKoshTheme, adaptive_control_size,
    apply_theme_and_prefs, engine_color, engine_icon, hex_hsla, r_md, r_pill, r_xs,
    shortcut_label, sync_window_backdrop,
};
use crate::release_auto_updater::{AutoUpdater, PostUpdateNotes, ReleaseInfo, UpdateStatus};


mod activities;
mod appearance_studio_panel;
mod connection_actions;
mod explorer_panel;
mod inspector_panel;
mod memory;
mod navigation;
pub(crate) mod panel_windows;
mod object_browser;
mod media;
use navigation::Sidebar;
#[cfg(feature = "session-check")]
pub(crate) mod session_check;
mod keyboard_commands;
mod modal_overlays;
mod persistence_helpers;
mod query_and_diff_panels;
mod query_execution;
mod scripting_tools_panel;
mod state;
mod tab_text;
mod documents;
mod workbench;
mod schema_view;
use workbench::{Page, Sheet};

use persistence_helpers::*;
use state::*;

enum PendingOperation {
    Query(Uuid, String, bool),
    Table(Option<String>, String),
    Filter(Uuid, String, crate::data_grid::TableView),
}

pub struct KoshWorkspace {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) manager: Arc<ConnectionManager>,
    pub(crate) extensions: Arc<ExtensionHost>,
    pub(crate) diagnostics: Arc<DiagnosticsStore>,
    pub(crate) updater: Arc<AutoUpdater>,
    pub(crate) prefs: UiPreferences,
    pub(crate) keymap: KeymapConfig,
    pub(crate) recording_shortcut_id: Option<String>,
    pub(crate) theme: ResolvedKoshTheme,
    pub(crate) completion_snapshot: Arc<RwLock<CompletionSnapshot>>,
    pub(crate) completion_provider: Rc<KoshCompletionProvider>,

    // Connections & Introspection
    pub(crate) profiles: Vec<ConnectionProfile>,
    profile_load_failed: bool,
    pub(crate) active_connection_id: Option<Uuid>,
    pub(crate) active_table_context: Option<(Uuid, Option<String>, String)>,
    pub(crate) catalogs: HashMap<Uuid, Arc<CatalogSnapshot>>,
    pub(crate) table_cache: HashMap<(Uuid, Option<String>, String), CachedTablePage>,
    pub(crate) loading_tabs: HashSet<Uuid>,
    pub(crate) paging_tabs: HashSet<Uuid>,
    pub(crate) connecting_ids: HashMap<Uuid, Uuid>,
    closing_ids: HashSet<Uuid>,
    pub(crate) expanded_nodes: HashSet<String>,
    sidebar: Sidebar,
    activities: Vec<activities::View>,
    activity_settings: Vec<activities::Visibility>,
    activity_focus: FocusHandle,
    activity_cursor: usize,
    files: Option<object_browser::Browser>,
    file_focus: FocusHandle,
    project_input: Entity<InputState>,
    market_input: Entity<InputState>,
    catalog: workbench::CatalogState,
    pub(crate) explorer_filter: Entity<InputState>,
    pub(crate) explorer_scroll: UniformListScrollHandle,
    pub(crate) history_scroll: UniformListScrollHandle,
    pub(crate) explorer_row_positions: Rc<RefCell<HashMap<String, usize>>>,
    pub(crate) explorer_anim_gen: u64,

    // Query Tabs
    pub(crate) tabs: Vec<QueryTab>,
    pub(crate) active_tab_idx: usize,
    pub(crate) console_tab_scroll: ScrollHandle,
    pub(crate) tab_anim_gen: u64,

    // Native Docking Area & Dock Panels (react-dockable + DataGrip)
    pub(crate) dock_area: Entity<DockArea>,
    pub(crate) dock_panels: HashMap<&'static str, Arc<dyn PanelView>>,
    main_window: gpui::AsyncWindowContext,
    panel_windows: Vec<panel_windows::PanelWindow>,
    pub(crate) minimized_dock_panels: Vec<(String, DockPlacement)>,
    pub(crate) last_window_bounds: Option<PersistedWindowBounds>,
    pub(crate) layout_save_gen: u64,

    // Per-Panel Local Filter Inputs (Universal Cmd+F & instant client-side narrowing)
    pub(crate) history_filter_input: Entity<InputState>,
    pub(crate) plan_filter_input: Entity<InputState>,
    pub(crate) diff_filter_input: Entity<InputState>,
    pub(crate) ddl_filter_input: Entity<InputState>,
    pub(crate) inspector_filter_input: Entity<InputState>,
    pub(crate) tools_filter_input: Entity<InputState>,
    pub(crate) customize_filter_input: Entity<InputState>,
    pub(crate) expanded_settings_branches: HashSet<String>,
    pub(crate) customize_depth: u8,

    // Saved Queries
    pub(crate) saved_queries: SavedQueries,
    pub(crate) save_query_modal: Option<SaveQueryModalState>,

    // Inspector & DDL (syntax-highlighted + collapsible scopes)
    pub(crate) inspector_cell: Option<CellInspectorState>,
    pub(crate) inspector_input: Entity<InputState>,
    pub(crate) inspector_json_mode: bool,
    pub(crate) inspector_collapsed_scopes: HashSet<String>,
    pub(crate) syncing_inspector: bool,
    pub(crate) ddl_editor: Entity<InputState>,
    pub(crate) ddl_fold_mode: bool,
    pub(crate) ddl_collapsed_scopes: HashSet<String>,
    pub(crate) wrap_fold_lines: bool,
    pub(crate) last_synced_ddl_key: Option<(Uuid, Option<String>, String)>,

    // Appearance, Fonts & Theme Studio
    pub(crate) customize_tab: CustomizeTab,
    pub(crate) expanded_type_style_cat: Option<DataTypeCategory>,
    pub(crate) font_preview: Option<usize>,
    pub(crate) available_fonts: Vec<String>,
    pub(crate) font_filter_input: Entity<InputState>,
    pub(crate) theme_creator: ThemeCreatorState,
    pub(crate) ui_font_size_slider: Entity<SliderState>,
    pub(crate) font_size_slider: Entity<SliderState>,
    pub(crate) row_height_slider: Entity<SliderState>,
    pub(crate) radius_slider: Entity<SliderState>,
    pub(crate) panel_gap_slider: Entity<SliderState>,
    pub(crate) opacity_slider: Entity<SliderState>,
    pub(crate) blur_slider: Entity<SliderState>,
    pub(crate) focus_width_slider: Entity<SliderState>,
    pub(crate) page_size_slider: Entity<SliderState>,
    pub(crate) timeout_slider: Entity<SliderState>,
    pub(crate) history_limit_slider: Entity<SliderState>,
    pub(crate) ui_scale_slider: Entity<SliderState>,
    pub(crate) transposed_field_width_slider: Entity<SliderState>,
    pub(crate) transposed_record_width_slider: Entity<SliderState>,
    pub(crate) transposed_row_height_slider: Entity<SliderState>,
    pub(crate) needs_backdrop_sync: bool,

    // Built-in Micro-Tools, Pure-Rust Rhai Console & Diagnostics
    pub(crate) tools_subtab: ToolsSubTab,
    pub(crate) tool_input: Entity<InputState>,
    pub(crate) tool_output: String,
    pub(crate) tool_format_mode: AutoFormatMode,
    pub(crate) tool_format_badge: String,
    pub(crate) tool_format_ok: bool,
    pub(crate) tool_uuid: String,
    pub(crate) tool_epoch: String,
    pub(crate) tool_iso: String,
    pub(crate) script_console_input: Entity<InputState>,
    pub(crate) script_output_log: String,
    pub(crate) ext_create_name_input: Entity<InputState>,
    pub(crate) ext_install_source_input: Entity<InputState>,

    // Non-macOS fallback menu bar + Search & Modals
    #[cfg(not(target_os = "macos"))]
    pub(crate) non_mac_menu_bar: Entity<ui_components::menu::AppMenuBar>,
    sheet: Option<Sheet>,
    pub(crate) show_search_everywhere: bool,
    search_window: gpui::AnyWindowHandle,
    modal_focus: Option<FocusHandle>,
    pub(crate) search_mode: SearchMode,
    pub(crate) search_input: Entity<InputState>,
    pub(crate) search_scroll: ScrollHandle,
    pub(crate) search_selected_idx: usize,
    pub(crate) cached_search_results: Vec<SearchCandidate>,
    search_task: Option<gpui::Task<()>>,
    search_enter_pending: bool,
    pub(crate) show_hidden_connections: bool,
    pub(crate) hovered_connection_id: Option<Uuid>,
    pub(crate) show_shortcuts_modal: bool,
    pub(crate) show_updates_modal: bool,
    pub(crate) available_release: Option<ReleaseInfo>,
    pub(crate) post_update_notes_modal: Option<PostUpdateNotes>,
    pub(crate) crash_report_modal: Option<CrashReport>,
    pub(crate) connection_modal: Option<ConnectionModalState>,
    pub(crate) table_designer_modal: Option<TableDesignerModalState>,
    pub(crate) commit_diff_modal: Option<GridCommit>,
    pub(crate) destructive_sql_modal: Option<DestructiveSqlModalState>,
    pub(crate) context_menu: Option<WorkspaceContextMenu>,
    pub(crate) show_console_info_popover: bool,
    pub(crate) color_picker: Option<ActiveColorPicker>,
    pub(crate) previous_focus: Option<FocusHandle>,

    // Metrics & History
    pub(crate) history: Vec<HistoryEntry>,
    pub(crate) status_notice: String,
    memory: memory::MemorySample,
    pub(crate) console_save_gen: u64,
    pub(crate) tab_use_seq: u64,
    pending_operations: HashMap<Uuid, PendingOperation>,
    pending_close: Option<documents::CloseDocuments>,
    pub(crate) _subscriptions: Vec<Subscription>,
}

impl Focusable for KoshWorkspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for KoshWorkspace {
    fn drop(&mut self) {
        self.diagnostics.clear_running_marker();
    }
}

impl KoshWorkspace {
    pub fn new(
        manager: Arc<ConnectionManager>,
        extensions: Arc<ExtensionHost>,
        diagnostics: Arc<DiagnosticsStore>,
        updater: Arc<AutoUpdater>,
        saved_layout: Option<WorkspaceLayoutSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut prefs = extensions.load_preferences();
        if !extensions.config_dir().join("preferences.json").exists()
            && matches!(window.appearance(), gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight)
        {
            prefs.active_theme_id = "modern-light".into();
        }
        if !ui_assets::BUNDLED_UI_FONTS.contains(&prefs.ui_font_family.as_str())
            && !ui_assets::BUNDLED_MONO_FONTS.contains(&prefs.ui_font_family.as_str())
        {
            prefs.ui_font_family = "IBM Plex Sans".to_string();
        }
        if !ui_assets::BUNDLED_MONO_FONTS.contains(&prefs.mono_font_family.as_str()) {
            prefs.mono_font_family = "Lilex".to_string();
        }
        if prefs.ui_scale <= 0.1 {
            prefs.ui_scale = 1.0;
        }
        let offer_keys = !extensions.config_dir().join("keymap.json").exists();
        let keymap = extensions.load_keymap();
        cx.set_global(GlobalKeymap(keymap.clone()));
        let theme_spec = extensions.theme_by_id(&prefs.active_theme_id);
        apply_theme_and_prefs(&theme_spec, &prefs, cx);
        let theme = ResolvedKoshTheme::from_spec_with_opacity(
            theme_spec.clone(),
            prefs.background_opacity,
        );

        let (mut profiles, mut profile_error) = match crate::encrypted_credential_vault::CredentialVault::load_profiles(extensions.config_dir()) {
            Ok(profiles) => (profiles, None),
            Err(err) => {
                tracing::error!("Failed reading saved connections: {err:#}");
                (Vec::new(), Some(PROFILE_LOAD_ERROR.to_string()))
            }
        };
        let profile_load_failed = profile_error.is_some();
        if !profile_load_failed && profiles.is_empty() && database_drivers::session_manager::is_builtin(&EngineKind::Sqlite) {
            let demo_sqlite_path = extensions.config_dir().join("kosh_sample_playground.sqlite");
            let mut sqlite_demo =
                ConnectionProfile::new("Kosh Sample SQLite", EngineKind::Sqlite);
            sqlite_demo.file_path = Some(demo_sqlite_path.to_string_lossy().to_string());
            sqlite_demo.database = demo_sqlite_path.to_string_lossy().to_string();
            sqlite_demo
                .options
                .insert("seed_sample".to_string(), "true".to_string());

            profiles = vec![sqlite_demo];
            profile_error = save_profiles(extensions.config_dir(), &profiles).err();
        }

        manager.replace_external_drivers(extensions.external_drivers());

        let initial_conn_id = profiles
            .iter()
            .find(|p| !p.hidden)
            .or_else(|| profiles.first())
            .map(|p| p.id);
        let initial_engine = initial_conn_id
            .and_then(|id| profiles.iter().find(|p| p.id == id))
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::Sqlite);

        let completion_snapshot = Arc::new(RwLock::new(CompletionSnapshot {
            engine: initial_engine.clone(),
            catalog: None,
            extra_snippets: extensions.snippets_for_autocomplete(),
        }));
        let completion_provider = Rc::new(KoshCompletionProvider::new(completion_snapshot.clone()));

        let saved_session = load_console_session(extensions.config_dir());
        let first_launch = saved_session.is_none();
        let (restored_tabs, restored_active_idx) =
            if let Some(session) = saved_session {
                let target_idx = session.active_idx.min(session.tabs.len().saturating_sub(1));
                let mut built = session.tabs;
                if let Some(active) = built.get_mut(target_idx) {
                    Self::hydrate_tab(active, &theme, &prefs, &completion_provider, window, cx);
                }
                (built, target_idx)
            } else {
                let (starter_title, starter_query) = starter_tab_for_engine(&initial_engine);
                let tab1 = Self::build_tab(
                    starter_title,
                    initial_conn_id,
                    initial_engine,
                    starter_query,
                    &theme,
                    &prefs,
                    &completion_provider,
                    window,
                    cx,
                );
                (vec![tab1], 0)
            };
        let active_conn_from_tab = restored_tabs
            .get(restored_active_idx)
            .and_then(|t| t.connection_id)
            .or(initial_conn_id);

        let explorer_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter objects...")
                .clean_on_escape()
        });
        let inspector_input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("json")
                .soft_wrap(false)
                .line_number(true)
                .searchable(true)
                .default_value("// Select a cell in the Data Grid to inspect, edit, or view FK links.")
        });
        let ddl_editor = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("sql")
                .soft_wrap(false)
                .line_number(true)
                .searchable(true)
                .default_value("-- Select any Table, View, or Routine in Explorer to inspect its DDL.")
        });
        let script_console_input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("text")
                .soft_wrap(false)
                .line_number(true)
                .searchable(true)
                .default_value(
                    "// Pure-Rust Rhai Customization Console (100k ops sandbox)\n\
                     kosh::log(\"Customizing Kosh live in pure Rust!\");\n\
                     kosh::register_snippet(\"sql\", #{\n  trigger: \"recent_orders\",\n  label: \"recent_orders (Last 25 Orders)\",\n  body: \"SELECT * FROM orders ORDER BY id DESC LIMIT 25;\"\n});\n\
                     \"Snippets updated!\"\n",
                )
        });
        let font_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter built-in fonts...")
                .clean_on_escape()
        });
        let tool_input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("json")
                .soft_wrap(false)
                .line_number(true)
                .searchable(true)
                .default_value("{\"kosh\":\"fast\",\"rust\":true,\"extensions\":[\"rhai\",\"sdk\"]}")
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search tables, commands, connections, themes, tools...")
        });
        let ext_create_name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New extension name (e.g. Postgres Snippets Pack)")
        });
        let ext_install_source_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("GitHub repo URL or local extension folder path...")
        });

        // Use ONLY Kosh's bundled cross-platform UTF-8 fonts (ignore installed OS fonts).
        let mut available_fonts: Vec<String> = Vec::new();
        for f in ui_assets::BUNDLED_UI_FONTS
            .iter()
            .chain(ui_assets::BUNDLED_MONO_FONTS.iter())
        {
            available_fonts.push((*f).to_string());
        }
        let theme_creator = ThemeCreatorState::from_spec(&theme_spec, window, cx);

        let ui_font_size_slider = cx.new(|_| {
            SliderState::new()
                .min(11.0)
                .max(18.0)
                .step(0.5)
                .default_value(prefs.ui_font_size)
        });
        let font_size_slider = cx.new(|_| {
            SliderState::new()
                .min(10.0)
                .max(24.0)
                .step(0.5)
                .default_value(prefs.editor_font_size)
        });
        let row_height_slider = cx.new(|_| {
            SliderState::new()
                .min(22.0)
                .max(44.0)
                .step(1.0)
                .default_value(prefs.grid_row_height)
        });
        let radius_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(12.0)
                .step(1.0)
                .default_value(prefs.border_radius)
        });
        let panel_gap_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(12.0)
                .step(1.0)
                .default_value(prefs.panel_gap)
        });
        let opacity_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.02)
                .default_value(prefs.background_opacity)
        });
        let blur_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(64.0)
                .step(2.0)
                .default_value(prefs.window_blur_radius.clamp(0.0, 64.0))
        });
        let focus_width_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(4.0)
                .step(0.5)
                .default_value(prefs.focus_border_width)
        });
        let page_size_slider = cx.new(|_| {
            SliderState::new()
                .min(50.0)
                .max(2500.0)
                .step(50.0)
                .default_value(prefs.page_size as f32)
        });
        let timeout_slider = cx.new(|_| {
            SliderState::new()
                .min(5.0)
                .max(120.0)
                .step(5.0)
                .default_value(prefs.query_timeout_secs as f32)
        });
        let history_limit_slider = cx.new(|_| {
            SliderState::new()
                .min(25.0)
                .max(1000.0)
                .step(25.0)
                .default_value((prefs.max_history_entries.clamp(25, 1000)) as f32)
        });
        let ui_scale_slider = cx.new(|_| {
            SliderState::new()
                .min(0.85)
                .max(1.5)
                .step(0.05)
                .default_value(prefs.ui_scale.clamp(0.85, 1.5))
        });
        let transposed_field_width_slider = cx.new(|_| {
            SliderState::new()
                .max(520.0)
                .min(120.0)
                .step(10.0)
                .default_value(prefs.transposed_field_width.clamp(120.0, 520.0))
        });
        let transposed_record_width_slider = cx.new(|_| {
            SliderState::new()
                .max(640.0)
                .min(100.0)
                .step(10.0)
                .default_value(prefs.transposed_record_width.clamp(100.0, 640.0))
        });
        let transposed_row_height_slider = cx.new(|_| {
            SliderState::new()
                .min(22.0)
                .max(96.0)
                .step(2.0)
                .default_value(prefs.transposed_row_height.clamp(22.0, 96.0))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe_window_activation(window, Self::activate_overlay));
        let make_filter_input =
            |placeholder: &'static str, subs: &mut Vec<Subscription>, window: &mut Window, cx: &mut Context<Self>| {
                let inp = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .clean_on_escape()
                });
                subs.push(cx.subscribe(&inp, |_, _, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                }));
                inp
            };
        let project_input = make_filter_input("New project", &mut subs, window, cx);
        let market_input = make_filter_input("Search packages", &mut subs, window, cx);
        subs.push(cx.subscribe_in(&market_input, window, |this, _, ev: &InputEvent, w, cx| {
            this.on_catalog_input(ev, w, cx);
        }));
        subs.push(cx.subscribe_in(&project_input,window,|this,_,event:&InputEvent,window,cx|{
            if matches!(event, InputEvent::PressEnter { .. }) { this.add_project(window,cx); }
        }));
        let history_filter_input = make_filter_input(
            "Filter query history (SQL, engine, error)...",
            &mut subs,
            window,
            cx,
        );
        let plan_filter_input =
            make_filter_input("Filter execution plan nodes...", &mut subs, window, cx);
        let diff_filter_input = make_filter_input(
            "Filter staged SQL diff statements...",
            &mut subs,
            window,
            cx,
        );
        let ddl_filter_input = make_filter_input("Filter DDL lines...", &mut subs, window, cx);
        let inspector_filter_input =
            make_filter_input("Filter cell fields / values...", &mut subs, window, cx);
        let tools_filter_input = make_filter_input(
            "Filter micro-tools, scripts & diagnostics...",
            &mut subs,
            window,
            cx,
        );
        let customize_filter_input = make_filter_input(
            "Search settings, themes, fonts, shortcuts...",
            &mut subs,
            window,
            cx,
        );

        subs.push(cx.subscribe(&explorer_filter, |_, _, _: &InputEvent, cx| cx.notify()));
        subs.push(cx.subscribe(&font_filter_input, |_, _, _: &InputEvent, cx| cx.notify()));
        subs.push(cx.subscribe(&tool_input, |this, ed, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) && this.tool_format_mode == AutoFormatMode::Auto {
                let raw = ed.read(cx).value().to_string();
                let probe = auto_format_text(&raw, AutoFormatMode::Auto);
                this.tool_format_badge = probe.detected_label.to_string();
                this.tool_format_ok = probe.ok;
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(&search_input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Change) {
                this.search_selected_idx = 0;
                this.search_scroll.set_offset(Point::default());
                this.refresh_search_results(window, cx);
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&inspector_input, |this, ed, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change)
                && !this.syncing_inspector
                && let Some(cell) = &mut this.inspector_cell
            {
                let coord = cell.coord;
                let txt = ed.read(cx).value().to_string();
                let is_null_token = txt.trim() == "[NULL]";
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| {
                        g.set_cell_value_from_inspector(coord, &txt, is_null_token, cx);
                        cell.raw_value = g.effective_cell_value(coord.row, coord.col);
                    });
                }
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&ui_font_size_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.ui_font_size = val.start();
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&font_size_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.editor_font_size = val.start();
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&row_height_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.grid_row_height = val.start();
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&radius_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.border_radius = val.start();
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&panel_gap_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.panel_gap = val.start();
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe_in(&opacity_slider, window, |this, _, ev: &SliderEvent, window, cx| {
            let SliderEvent::Change(val) = ev;
            let op = val.start().clamp(0.0, 1.0);
            this.prefs.background_opacity = op;
            if op < 0.995 && this.prefs.window_backdrop == "opaque" {
                this.prefs.window_backdrop = "transparent".to_string();
            } else if op >= 0.995
                && this.prefs.window_blur_radius <= 0.5
                && this.prefs.window_backdrop == "transparent"
            {
                this.prefs.window_backdrop = "opaque".to_string();
            }
            let _ = window;
            this.needs_backdrop_sync = true;
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe_in(&blur_slider, window, |this, _, ev: &SliderEvent, window, cx| {
            let SliderEvent::Change(val) = ev;
            let blur = val.start().clamp(0.0, 64.0);
            this.prefs.window_blur_radius = blur;
            if blur > 0.5 {
                if this.prefs.window_backdrop == "opaque" {
                    this.prefs.window_backdrop = "transparent".to_string();
                }
                if this.prefs.background_opacity >= 0.98 {
                    this.prefs.background_opacity = 0.78;
                    this.opacity_slider
                        .update(cx, |s, cx| s.set_value(0.78, window, cx));
                }
            } else if this.prefs.background_opacity >= 0.995
                && this.prefs.window_backdrop != "vibrant"
            {
                this.prefs.window_backdrop = "opaque".to_string();
            }
            this.needs_backdrop_sync = true;
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&focus_width_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.focus_border_width = val.start();
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&page_size_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.page_size = val.start() as usize;
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&timeout_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.query_timeout_secs = val.start() as u64;
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&history_limit_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            let limit = (val.start().round() as usize).clamp(25, 1000);
            this.prefs.max_history_entries = limit;
            this.history.truncate(limit);
            save_history(this.extensions.config_dir(), &this.history, limit);
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&ui_scale_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.ui_scale = val.start().clamp(0.85, 1.5);
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&transposed_field_width_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.transposed_field_width = val.start().clamp(120.0, 520.0);
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&transposed_record_width_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.transposed_record_width = val.start().clamp(100.0, 640.0);
            this.apply_preferences(cx);
        }));
        subs.push(cx.subscribe(&transposed_row_height_slider, |this, _, ev: &SliderEvent, cx| {
            let SliderEvent::Change(val) = ev;
            this.prefs.transposed_row_height = val.start().clamp(22.0, 96.0);
            this.apply_preferences(cx);
        }));

        // Live-update Theme Studio whenever user edits a hex field
        for inp in [
            &theme_creator.bg_base_input,
            &theme_creator.bg_sidebar_input,
            &theme_creator.bg_surface_input,
            &theme_creator.border_input,
            &theme_creator.accent_input,
            &theme_creator.text_primary_input,
            &theme_creator.selection_bg_input,
            &theme_creator.success_input,
            &theme_creator.warning_input,
            &theme_creator.danger_input,
        ] {
            subs.push(cx.subscribe(inp, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.preview_theme_creator_live(cx);
                }
            }));
        }

        // Create all dockable panels wired to this workspace
        let ws_weak = cx.entity().downgrade();
        let mut dock_panels: HashMap<&'static str, Arc<dyn PanelView>> = HashMap::new();
        for &sec in WorkspaceSection::all_sections() {
            let panel = cx.new(|cx| WorkspaceDockPanel::new(sec, ws_weak.clone(), cx));
            let reg_panel = panel.clone();
            ui_components::dock::register_panel(cx, sec.panel_id_name(), move |_, _, _, _, _| {
                Box::new(reg_panel.clone())
            });
            let legacy_name = sec.panel_id_name().replacen("Kosh", "DBSutra", 1);
            let reg_legacy = panel.clone();
            ui_components::dock::register_panel(cx, &legacy_name, move |_, _, _, _, _| {
                Box::new(reg_legacy.clone())
            });
            dock_panels.insert(sec.panel_id_name(), Arc::new(panel));
        }

        let dock_area = cx.new(|cx| {
            DockArea::new("kosh-main-dock", Some(1), window, cx).panel_style(PanelStyle::TabBar)
        });
        let restored_dock = saved_layout
            .as_ref()
            .and_then(|s| s.dock_area.clone())
            .filter(|state| {
                let editor = WorkspaceSection::QueryEditor.panel_id_name();
                let hidden = saved_layout.as_ref().is_some_and(|snapshot|
                    snapshot.minimized_panels.iter().any(|(name, _)| name == editor)
                );
                dock_state_contains_required_panels(state, if hidden { &[] } else { std::slice::from_ref(&editor) })
            })
            .and_then(|state| {
                dock_area
                    .update(cx, |area, cx| area.load(state, window, cx))
                    .ok()
            })
            .is_some();
        if !restored_dock {
            Self::apply_layout_to_dock_area(
                &dock_area,
                &dock_panels,
                &prefs.layout_preset,
                window,
                cx,
            );
            dock_area.update(cx, |area, cx| {
                area.focus_panel_by_name(WorkspaceSection::QueryEditor.panel_id_name(), window, cx);
            });
        }

        let minimized_dock_panels: Vec<(String, DockPlacement)> = saved_layout
            .as_ref()
            .map(|s| {
                s.minimized_panels
                    .iter()
                    .filter_map(|(name, pl)| {
                        let placement = match pl.as_str() {
                            "left" => DockPlacement::Left,
                            "right" => DockPlacement::Right,
                            "bottom" => DockPlacement::Bottom,
                            _ => DockPlacement::Center,
                        };
                        let currently_docked = dock_area
                            .read(cx)
                            .find_panel_placement(name, cx)
                            .is_some();
                        if currently_docked {
                            None
                        } else {
                            Some((name.clone(), placement))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let last_window_bounds = Some(PersistedWindowBounds::from(window.window_bounds()));
        let main = window.window_handle();
        // Some platforms close a window without calling should_close. Check
        // the surviving handles after dispatch, including native title-bar X.
        let ws_windows = ws_weak.clone();
        subs.push(cx.on_window_closed(move |cx| {
            let ws = ws_windows.clone();
            cx.defer(move |cx| {
                let windows = cx.windows();
                if !windows.contains(&main) {
                    let _ = ws.update(cx, |ws, cx| ws.close_panel_windows(cx));
                    return;
                }
                let _ = main.update(cx, |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| {
                        let missing: Vec<_> = ws.panel_windows.iter()
                            .filter(|p| !windows.contains(&p.handle)).map(|p| p.section).collect();
                        for section in missing {
                            ws.dock_section(section, None, window, cx);
                        }
                    });
                });
            });
        }));
        subs.push(cx.on_release(|ws, cx| ws.close_panel_windows(cx)));
        let ws_close = ws_weak.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = ws_close.update(cx, |this, cx| {
                this.persist_workspace_layout_now(Some(window), cx);
            });
            true
        });
        subs.push(cx.subscribe_in(
            &dock_area,
            window,
            |this, _, ev: &DockEvent, window, cx| match ev {
                DockEvent::LayoutChanged => {
                    this.sync_active_dock_panels_lazily(window, cx);
                    this.sync_media_visibility(cx);
                    this.schedule_layout_save(window, cx);
                }
                DockEvent::MinimizePanel(name) => {
                    this.minimize_dock_panel(name.as_ref(), window, cx);
                }
                DockEvent::DragDrop(_) => {}
            },
        ));
        subs.push(cx.observe_window_bounds(window, |this, window, cx| {
            this.last_window_bounds = Some(PersistedWindowBounds::from(window.window_bounds()));
            this.schedule_layout_save(window, cx);
        }));
        subs.push(cx.on_app_quit(|this, cx| {
            this.persist_workspace_layout_now(None, cx);
            async {}
        }));

        let saved_queries = SavedQueries::open(extensions.config_dir());
        let initial_status = profile_error.or_else(|| saved_queries.load_error.clone())
            .unwrap_or_else(|| "Ready · Connect or run a query to start".to_string());
        let initial_probe = {
            let raw = tool_input.read(cx).value().to_string();
            auto_format_text(&raw, AutoFormatMode::Auto)
        };

        let prev_crash = diagnostics.take_previous_crash();
        let post_update_notes = updater.check_post_update_notes();
        let auto_check_on_launch = prefs.auto_check_updates;

        let max_history_limit = prefs.max_history_entries;
        let now = chrono::Utc::now();
        let (activities, activity_settings) = activities::views(&extensions, &prefs);
        let mut ws = Self {
            focus_handle: cx.focus_handle(),
            manager,
            extensions: extensions.clone(),
            diagnostics,
            updater,
            prefs,
            keymap,
            recording_shortcut_id: None,
            theme,
            completion_snapshot,
            completion_provider,
            profiles,
            profile_load_failed,
            active_connection_id: active_conn_from_tab,
            active_table_context: None,
            catalogs: load_initial_cached_catalogs(extensions.config_dir(), active_conn_from_tab),
            table_cache: HashMap::new(),
            loading_tabs: HashSet::new(),
            paging_tabs: HashSet::new(),
            connecting_ids: HashMap::new(),
            closing_ids: HashSet::new(),
            expanded_nodes: HashSet::new(),
            sidebar: if extensions.active(extension_runtime::DB_CLIENT) { Sidebar::Explorer } else { Sidebar::Marketplace },
            activities,
            activity_settings,
            activity_focus: cx.focus_handle(),
            activity_cursor: 0,
            files: None,
            file_focus: cx.focus_handle(),
            project_input,
            market_input,
            catalog: Default::default(),
            explorer_filter,
            explorer_scroll: UniformListScrollHandle::new(),
            history_scroll: UniformListScrollHandle::new(),
            explorer_row_positions: Rc::new(RefCell::new(HashMap::new())),
            explorer_anim_gen: 0,
            tabs: restored_tabs,
            active_tab_idx: restored_active_idx,
            console_tab_scroll: ScrollHandle::new(),
            tab_anim_gen: 0,
            dock_area,
            dock_panels,
            main_window: window.to_async(cx),
            panel_windows: Vec::new(),
            minimized_dock_panels,
            last_window_bounds,
            layout_save_gen: 0,
            history_filter_input,
            plan_filter_input,
            diff_filter_input,
            ddl_filter_input,
            inspector_filter_input,
            tools_filter_input,
            customize_filter_input,
            expanded_settings_branches: ["layer:root", "branch:workspace"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            customize_depth: 1,
            saved_queries,
            save_query_modal: None,
            inspector_cell: None,
            inspector_input,
            inspector_json_mode: false,
            inspector_collapsed_scopes: HashSet::new(),
            syncing_inspector: false,
            ddl_editor,
            ddl_fold_mode: false,
            ddl_collapsed_scopes: HashSet::new(),
            wrap_fold_lines: false,
            last_synced_ddl_key: None,
            customize_tab: CustomizeTab::Appearance,
            expanded_type_style_cat: None,
            font_preview: None,
            available_fonts,
            font_filter_input,
            theme_creator,
            ui_font_size_slider,
            font_size_slider,
            row_height_slider,
            radius_slider,
            panel_gap_slider,
            opacity_slider,
            blur_slider,
            focus_width_slider,
            page_size_slider,
            timeout_slider,
            history_limit_slider,
            ui_scale_slider,
            transposed_field_width_slider,
            transposed_record_width_slider,
            transposed_row_height_slider,
            needs_backdrop_sync: true,
            tools_subtab: ToolsSubTab::MicroTools,
            tool_input,
            tool_output: initial_probe.summary,
            tool_format_mode: AutoFormatMode::Auto,
            tool_format_badge: initial_probe.detected_label.to_string(),
            tool_format_ok: initial_probe.ok,
            tool_uuid: Uuid::new_v4().to_string(),
            tool_epoch: now.timestamp().to_string(),
            tool_iso: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            script_console_input,
            script_output_log: "Pure-Rust Rhai runtime ready (100k ops sandbox).".to_string(),
            ext_create_name_input,
            ext_install_source_input,
            #[cfg(not(target_os = "macos"))]
            non_mac_menu_bar: ui_components::menu::AppMenuBar::new(window, cx),
            sheet: None,
            show_search_everywhere: false,
            search_window: window.window_handle(),
            modal_focus: None,
            search_mode: SearchMode::Everything,
            search_input,
            search_scroll: ScrollHandle::new(),
            search_selected_idx: 0,
            cached_search_results: Vec::new(),
            search_task: None,
            search_enter_pending: false,
            show_hidden_connections: false,
            hovered_connection_id: None,
            show_shortcuts_modal: false,
            show_updates_modal: false,
            available_release: None,
            post_update_notes_modal: post_update_notes,
            crash_report_modal: prev_crash,
            connection_modal: None,
            table_designer_modal: None,
            commit_diff_modal: None,
            destructive_sql_modal: None,
            context_menu: None,
            show_console_info_popover: false,
            color_picker: None,
            previous_focus: None,
            history: load_history(extensions.config_dir(), max_history_limit),
            status_notice: initial_status,
            memory: memory::MemorySample::default(),
            console_save_gen: 0,
            tab_use_seq: 1,
            pending_operations: HashMap::new(),
            pending_close: None,
            _subscriptions: subs,
        };

        ws.expanded_nodes.insert("exp:saved-queries".to_string());
        ws.sync_completion_context();
        // Sample on the existing frame. A separate refresh can allocate another drawable.
        ws.sample_memory();
        // Never run restored SQL or open a remote connection on startup.
        if first_launch
            && ws.extensions.active(extension_runtime::DB_CLIENT)
            && let Some(profile) = ws.profiles.iter().find(|p| Some(p.id) == initial_conn_id)
            && profile.engine == EngineKind::Sqlite
            && profile.options.get("seed_sample").is_some_and(|v| v == "true")
        {
            ws.connect_profile(profile.id, true, window, cx);
        }

        if ws.crash_report_modal.is_some() || ws.post_update_notes_modal.is_some() {
            ws.previous_focus = window.focused(cx);
            ws.focus_handle.focus(window);
        } else if offer_keys && first_launch && !ws.has_modal_open() {
            ws.open_sheet(Page::Keys, window, cx);
        } else if (ws.browsing() || ws.worksheet()) && !ws.has_modal_open() {
            if !restored_dock {
                ws.reveal_section(WorkspaceSection::DataGrid, window, cx);
            } else {
                ws.ensure_valid_workspace_focus(window.focused(cx), window, cx);
            }
        } else if restored_dock && !ws.has_modal_open() {
            // A saved layout restores panel positions but has no live focus handles.
            ws.ensure_valid_workspace_focus(window.focused(cx), window, cx);
        }
        if auto_check_on_launch {
            ws.schedule_background_update_check(window, cx);
        }
        if saved_layout.is_none() {
            ws.schedule_layout_save(window, cx);
        }

        ws
    }

    pub(crate) fn apply_layout_to_dock_area(
        dock_area: &Entity<DockArea>,
        panels: &HashMap<&'static str, Arc<dyn PanelView>>,
        preset: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(ex) = panels.get(WorkspaceSection::Explorer.panel_id_name()).cloned() else {
            return;
        };
        let Some(qe) = panels.get(WorkspaceSection::QueryEditor.panel_id_name()).cloned() else {
            return;
        };
        let Some(dg) = panels.get(WorkspaceSection::DataGrid.panel_id_name()).cloned() else {
            return;
        };
        let p = |sec: WorkspaceSection| -> Arc<dyn PanelView> {
            panels
                .get(sec.panel_id_name())
                .cloned()
                .unwrap_or_else(|| qe.clone())
        };
        let _ = (&ex, &dg);
        dock_area.update(cx, |area, cx| {
            area.clear_edge_docks(cx);
            let weak = cx.entity().downgrade();
            let width = f32::from(window.viewport_size().width);
            let sidebar = DockItem::tabs(vec![ex.clone()], &weak, window, cx);
            area.set_left_dock(
                DockItem::v_split(vec![sidebar], &weak, window, cx), Some(px((width * 0.20).clamp(196., 288.))),
                width >= 640., window, cx,
            );
            match preset {
                "table-workspace" => {
                    // One live grid in its own dock tab. Every tool remains
                    // movable and participates in normal layout persistence.
                    let center = DockItem::tabs(
                        [
                            WorkspaceSection::DataGrid,
                            WorkspaceSection::QueryEditor,
                            WorkspaceSection::History,
                            WorkspaceSection::SqlDiff,
                            WorkspaceSection::Plan,
                            WorkspaceSection::Tools,
                            WorkspaceSection::Customize,
                        ].into_iter().map(p).collect(),
                        &weak, window, cx,
                    );
                    // Tab panels need a split parent to support docking by drag.
                    let stack = DockItem::h_split(vec![center], &weak, window, cx);
                    area.set_center(stack, window, cx);
                    let properties = DockItem::tabs(
                        vec![p(WorkspaceSection::Inspector), p(WorkspaceSection::Ddl)],
                        &weak, window, cx,
                    );
                    area.set_right_dock(
                        DockItem::v_split(vec![properties], &weak, window, cx), Some(px((width * 0.25).clamp(208., 336.))), false, window, cx,
                    );
                }
                "vscode-minimal" => {
                    let center_right = DockItem::v_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::QueryEditor)], &weak, window, cx),
                            DockItem::tabs(
                                vec![
                                    p(WorkspaceSection::DataGrid),
                                    p(WorkspaceSection::SqlDiff),
                                    p(WorkspaceSection::Plan),
                                    p(WorkspaceSection::History),
                                ],
                                &weak,
                                window,
                                cx,
                            )
                            .size(px(310.0)),
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(center_right, window, cx);
                }
                "side-by-side" => {
                    let root = DockItem::h_split(
                        vec![
                            DockItem::tabs(
                                vec![
                                    p(WorkspaceSection::QueryEditor),
                                    p(WorkspaceSection::Ddl),
                                    p(WorkspaceSection::Tools),
                                ],
                                &weak,
                                window,
                                cx,
                            ),
                            DockItem::tabs(
                                vec![
                                    p(WorkspaceSection::DataGrid),
                                    p(WorkspaceSection::SqlDiff),
                                    p(WorkspaceSection::Plan),
                                    p(WorkspaceSection::History),
                                ],
                                &weak,
                                window,
                                cx,
                            ),
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(root, window, cx);
                    let properties = DockItem::tabs(
                        vec![p(WorkspaceSection::Inspector), p(WorkspaceSection::Customize)],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_right_dock(
                        DockItem::v_split(vec![properties], &weak, window, cx), Some(px((width * 0.24).clamp(220., 340.))),
                        width >= 1120., window, cx,
                    );
                }
                "dba-split" => {
                    let bottom_split = DockItem::h_split(
                        vec![
                            DockItem::tabs(
                                vec![
                                    p(WorkspaceSection::DataGrid),
                                    p(WorkspaceSection::SqlDiff),
                                    p(WorkspaceSection::Plan),
                                    p(WorkspaceSection::History),
                                ],
                                &weak,
                                window,
                                cx,
                            ),
                            DockItem::tabs(
                                vec![
                                    p(WorkspaceSection::Inspector),
                                    p(WorkspaceSection::Ddl),
                                    p(WorkspaceSection::Customize),
                                    p(WorkspaceSection::Tools),
                                ],
                                &weak,
                                window,
                                cx,
                            )
                            .size(px(340.0)),
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    let main_v = DockItem::v_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::QueryEditor)], &weak, window, cx)
                                .size(px(250.0)),
                            bottom_split,
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(main_v, window, cx);
                }
                _ => {
                    // Keep both tools independently collapsible around the editor and results.
                    let middle_v = DockItem::v_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::QueryEditor)], &weak, window, cx)
                                .size(px(270.0)),
                            DockItem::tabs(
                                vec![
                                    p(WorkspaceSection::DataGrid),
                                    p(WorkspaceSection::Plan),
                                    p(WorkspaceSection::SqlDiff),
                                    p(WorkspaceSection::History),
                                ],
                                &weak,
                                window,
                                cx,
                            ),
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(middle_v, window, cx);
                    let properties = DockItem::tabs(
                        vec![
                            p(WorkspaceSection::Inspector),
                            p(WorkspaceSection::Ddl),
                            p(WorkspaceSection::Customize),
                            p(WorkspaceSection::Tools),
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_right_dock(
                        DockItem::v_split(vec![properties], &weak, window, cx), Some(px((width * 0.24).clamp(220., 340.))),
                        width >= 1120., window, cx,
                    );
                }
            }
        });
    }

    pub(crate) fn capture_layout_snapshot(&self, window: Option<&Window>, cx: &App) -> WorkspaceLayoutSnapshot {
        let window_bounds = window
            .map(|w| PersistedWindowBounds::from(w.window_bounds()))
            .or(self.last_window_bounds);
        let dock_read = self.dock_area.read(cx);
        let dock_area = Some(dock_read.dump(cx));
        let minimized_panels = self
            .minimized_dock_panels
            .iter()
            .cloned()
            .chain(self.panel_windows.iter().map(|p| (p.section.panel_id_name().to_owned(), p.home)))
            .filter(|(name, _)| dock_read.find_panel_placement(name, cx).is_none())
            .map(|(name, pl)| {
                let pl_str = match pl {
                    DockPlacement::Left => "left",
                    DockPlacement::Right => "right",
                    DockPlacement::Bottom => "bottom",
                    DockPlacement::Center => "center",
                };
                (name.clone(), pl_str.to_string())
            })
            .collect();
        WorkspaceLayoutSnapshot {
            version: crate::workspace_layout_persistence::WORKSPACE_LAYOUT_VERSION,
            window_bounds,
            dock_area,
            minimized_panels,
        }
    }

    pub(crate) fn persist_workspace_layout_now(&mut self, window: Option<&Window>, cx: &App) {
        if let Some(w) = window {
            self.last_window_bounds = Some(PersistedWindowBounds::from(w.window_bounds()));
        }
        let snap = self.capture_layout_snapshot(window, cx);
        let _ = save_workspace_layout(self.extensions.config_dir(), &snap);
        self.persist_console_session_now(cx);
    }

    pub(crate) fn persist_console_session_now(&self, cx: &App) {
        let tabs = self
            .tabs
            .iter()
            .map(|t| {
                let saved_snapshot = t.saved_snapshot.text().into_owned();
                PersistedConsoleTab {
                    id: t.id,
                    title: t.title.clone(),
                    connection_id: t.connection_id,
                    database_name: t.database_name.clone(),
                    table_context: t.table_context.clone(),
                    active_table_where: t.active_table_where.clone(),
                    view: t.view.clone(),
                    engine: t.engine.clone(),
                    file_path: t.file_path.clone(),
                    saved_query_id: t.saved_query_id,
                    sql: t.draft_sql(cx).unwrap_or_else(|| saved_snapshot.clone()),
                    saved_snapshot,
                    minimized: t.minimized,
                }
            });
        save_console_session(self.extensions.config_dir(), tabs, self.active_tab_idx);
    }

    pub(crate) fn schedule_console_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.console_save_gen = self.console_save_gen.wrapping_add(1);
        let gen_token = self.console_save_gen;
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(240))
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.console_save_gen == gen_token {
                    this.persist_console_session_now(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn schedule_layout_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout_save_gen = self.layout_save_gen.wrapping_add(1);
        let gen_token = self.layout_save_gen;
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.layout_save_gen == gen_token {
                    this.persist_workspace_layout_now(Some(window), cx);
                }
            });
        })
        .detach();
    }

    pub fn switch_layout_preset(&mut self, preset: &str, window: &mut Window, cx: &mut Context<Self>) {
        if window.window_handle() != self.main_window.window_handle() {
            let preset = preset.to_owned();
            self.on_main(cx, move |ws, main, cx| ws.switch_layout_preset(&preset, main, cx));
            return;
        }
        self.close_panel_windows(cx);
        self.prefs.layout_preset = preset.to_string();
        Self::apply_layout_to_dock_area(&self.dock_area, &self.dock_panels, preset, window, cx);
        self.minimized_dock_panels.retain(|(name, _)| {
            !self.dock_area.read(cx).is_panel_open(name, cx)
        });
        let section = if self.browsing() || self.worksheet() { WorkspaceSection::DataGrid } else { WorkspaceSection::QueryEditor };
        self.reveal_section(section, window, cx);
        let _ = self.extensions.save_preferences(&self.prefs);
        self.persist_workspace_layout_now(Some(window), cx);
        self.status_notice = format!("Workspace layout: {preset}");
        cx.notify();
    }

    pub(crate) fn preferred_siblings_for(section: WorkspaceSection) -> &'static [&'static str] {
        match section {
            WorkspaceSection::Explorer => const { &[WorkspaceSection::Explorer.panel_id_name()] },
            WorkspaceSection::QueryEditor => const {
                &[
                    WorkspaceSection::QueryEditor.panel_id_name(),
                    WorkspaceSection::Ddl.panel_id_name(),
                    WorkspaceSection::Tools.panel_id_name(),
                ]
            },
            WorkspaceSection::Files
            | WorkspaceSection::DataGrid
            | WorkspaceSection::SqlDiff
            | WorkspaceSection::Plan
            | WorkspaceSection::History => const {
                &[
                    WorkspaceSection::DataGrid.panel_id_name(),
                    WorkspaceSection::SqlDiff.panel_id_name(),
                    WorkspaceSection::Plan.panel_id_name(),
                    WorkspaceSection::History.panel_id_name(),
                ]
            },
            WorkspaceSection::Inspector
            | WorkspaceSection::Ddl
            | WorkspaceSection::Customize
            | WorkspaceSection::Tools => const {
                &[
                    WorkspaceSection::Inspector.panel_id_name(),
                    WorkspaceSection::Ddl.panel_id_name(),
                    WorkspaceSection::Customize.panel_id_name(),
                    WorkspaceSection::Tools.panel_id_name(),
                ]
            },
        }
    }

    pub(crate) fn minimize_dock_panel(
        &mut self,
        panel_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock = self.dock_area.read(cx);
        if dock.find_panel_placement(panel_name, cx) == Some(DockPlacement::Center)
            && dock.panel_count_at(DockPlacement::Center, cx) <= 1
        {
            self.status_notice = "Keep one panel in the main workspace.".to_string();
            cx.notify();
            return;
        }
        // In older workspaces tools and documents share a tab group. Return
        // to the live document when a foreground tool leaves this group.
        let preferred = if self.browsing() || self.worksheet() {
            WorkspaceSection::DataGrid
        } else {
            WorkspaceSection::QueryEditor
        };
        let return_to_document = dock.is_panel_active_and_open(panel_name, cx)
            && panel_name != preferred.panel_id_name()
            && dock.same_tab_group(panel_name, preferred.panel_id_name(), cx);
        let removed_placement = self
            .dock_area
            .update(cx, |area, cx| area.remove_panel_by_name(panel_name, window, cx));
        if let Some(mut placement) = removed_placement {
            // Older presets nested the sidebar beside the editor. Reopening it
            // as an editor tab would cover the document it was meant to navigate.
            if placement == DockPlacement::Center && panel_name == WorkspaceSection::Explorer.panel_id_name() {
                placement = DockPlacement::Left;
            }
            if panel_name == WorkspaceSection::Files.panel_id_name() { self.clear_files(cx); }
            self.minimized_dock_panels
                .retain(|(n, _)| n != panel_name);
            self.minimized_dock_panels
                .push((panel_name.to_string(), placement));
            let label = WorkspaceSection::from_panel_id_name(panel_name)
                .map(|section| self.panel_dynamic_title(section, cx))
                .unwrap_or_else(|| panel_name.to_owned());
            if return_to_document {
                self.reveal_section(preferred, window, cx);
            } else {
                self.ensure_valid_workspace_focus(None, window, cx);
            }
            self.status_notice = format!("Minimized {label} · Restore from the side bar or Quick Open");
            self.schedule_layout_save(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn minimize_console_tab(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.tabs.len() {
            return;
        }
        let non_min_count = self.tabs.iter().filter(|t| !t.minimized).count();
        if non_min_count <= 1 && !self.tabs[ix].minimized {
            self.status_notice = "Keep at least one query tab visible in the Console bar.".to_string();
            cx.notify();
            return;
        }
        self.tabs[ix].minimized = true;
        let title = self.tabs[ix].title.clone();
        if self.active_tab_idx == ix
            && let Some(next_ix) = self.tabs.iter().position(|t| !t.minimized)
        {
            self.activate_console_tab(next_ix, false, window, cx);
        }
        self.status_notice = format!("Minimized '{title}'. Search for Restore in Quick Open.");
        self.schedule_console_save(window, cx);
        cx.notify();
    }

    pub(crate) fn restore_or_focus_console_tab(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.tabs.len() {
            return;
        }
        self.activate_console_tab(ix, true, window, cx);
        let target = if self.browsing() || self.worksheet() {
            WorkspaceSection::DataGrid
        } else {
            WorkspaceSection::QueryEditor
        };
        self.reveal_section(target, window, cx);
    }

    pub fn reveal_section(&mut self, section: WorkspaceSection, window: &mut Window, cx: &mut Context<Self>) {
        if section == WorkspaceSection::QueryEditor && self.catalog_visible() {
            self.hide_catalog();
            cx.notify();
        }
        self.show_section(section, true, window, cx);
    }

    pub fn reveal_section_preserving_focus(
        &mut self,
        section: WorkspaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_section(section, false, window, cx);
    }

    fn show_section(
        &mut self,
        section: WorkspaceSection,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.floating(section) {
            if focus {
                self.focus_section_window(section, window, cx);
            }
            return;
        }
        if window.window_handle() != self.main_window.window_handle() {
            self.on_main(cx, move |ws, main, cx| {
                ws.show_section(section, focus, main, cx);
                if focus { main.activate_window(); }
            });
            return;
        }
        let old_focus = window.focused(cx);
        let name = section.panel_id_name();
        let panel = self.dock_panels.get(name).cloned();
        let siblings = Self::preferred_siblings_for(section);
        let previous = self.minimized_dock_panels.iter().position(|(id, _)| id == name)
            .map(|ix| self.minimized_dock_panels.remove(ix).1);
        self.dock_area.update(cx, |area, cx| {
            let placement = area.find_panel_placement(name, cx);
            if let Some(edge @ (DockPlacement::Left | DockPlacement::Right | DockPlacement::Bottom)) = placement
                && !area.is_dock_open(edge, cx)
            {
                area.toggle_dock(edge, window, cx);
            }
            if placement.is_none() && let Some(panel) = panel {
                match previous {
                    Some(edge @ (DockPlacement::Left | DockPlacement::Right | DockPlacement::Bottom)) => {
                        area.add_panel(panel, edge, None, window, cx);
                        if !area.is_dock_open(edge, cx) {
                            area.toggle_dock(edge, window, cx);
                        }
                    }
                    _ => area.add_panel_with_preferred_siblings(panel, siblings, window, cx),
                }
            }
            if focus {
                area.focus_panel_by_name(name, window, cx);
            } else {
                area.reveal_panel_preserving_focus(name, window, cx);
            }
        });
        if previous.is_some() {
            self.status_notice = format!("Restored {}.", self.panel_dynamic_title(section, cx));
            self.schedule_layout_save(window, cx);
            cx.notify();
        }
        let target = if focus { self.section_focus_handle(section, cx) } else { old_focus };
        if let Some(handle) = target {
            handle.focus(window);
        }
    }

    pub fn section_focus_handle(&self, section: WorkspaceSection, cx: &App) -> Option<FocusHandle> {
        match section {
            WorkspaceSection::Files => Some(self.file_focus.clone()),
            WorkspaceSection::Explorer => Some(match self.sidebar {
                Sidebar::Activity(i) if self.activities.get(i).is_some() => self.activity_focus.clone(),
                Sidebar::Activity(_) => self.market_input.focus_handle(cx),
                Sidebar::Explorer => self.explorer_filter.focus_handle(cx),
                Sidebar::Projects => self.project_input.focus_handle(cx),
                Sidebar::Marketplace => self.market_input.focus_handle(cx),
            }),
            WorkspaceSection::History => Some(self.history_filter_input.focus_handle(cx)),
            WorkspaceSection::Customize => Some(self.customize_filter_input.focus_handle(cx)),
            WorkspaceSection::Plan => Some(self.plan_filter_input.focus_handle(cx)),
            WorkspaceSection::SqlDiff => Some(self.diff_filter_input.focus_handle(cx)),
            WorkspaceSection::Tools => Some(self.tools_filter_input.focus_handle(cx)),
            WorkspaceSection::QueryEditor if self.catalog_visible() => Some(self.focus_handle.clone()),
            WorkspaceSection::QueryEditor => self
                .tabs
                .get(self.active_tab_idx)
                .and_then(|t| t.editor.as_ref().map(|e| e.focus_handle(cx))),
            WorkspaceSection::DataGrid => self
                .tabs
                .get(self.active_tab_idx)
                .and_then(|t| t.grid.as_ref().map(|g| g.focus_handle(cx))),
            WorkspaceSection::Inspector => Some(self.inspector_input.focus_handle(cx)),
            WorkspaceSection::Ddl => Some(self.ddl_editor.focus_handle(cx)),
        }
    }

    pub fn panel_dynamic_title(&self, section: WorkspaceSection, cx: &App) -> String {
        match section {
            WorkspaceSection::SqlDiff => {
                let n = self
                    .tabs
                    .get(self.active_tab_idx)
                    .and_then(|t| t.grid.as_ref().map(|g| g.read(cx).staged_change_count()))
                    .unwrap_or(0);
                if n > 0 {
                    format!("SQL Diff ({n})")
                } else {
                    "SQL Diff".to_string()
                }
            }
            WorkspaceSection::QueryEditor if self.catalog_visible() => self.catalog_title().to_owned(),
            WorkspaceSection::DataGrid if self.worksheet() => "SQL + grid".into(),
            WorkspaceSection::DataGrid if self.browsing() => "Table".to_string(),
            WorkspaceSection::Explorer => match self.sidebar {
                Sidebar::Projects => "Projects",
                Sidebar::Marketplace => self.catalog_title(),
                Sidebar::Activity(i) => self.activity_title(i),
                Sidebar::Explorer => "Explorer",
            }.to_string(),
            WorkspaceSection::History => format!("History ({})", self.history.len()),
            _ => section.title_label().to_string(),
        }
    }

    pub(crate) fn render_tab_shelf(
        &self,
        theme: &ResolvedKoshTheme,
        vertical: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let active_panel = self.dock_area.read(cx).active_panel_name(window, cx);
        let chrome_r = cx.theme().panel_radius;
        let gap = px(self.prefs.panel_gap.clamp(0.0, 12.0));
        let dock_ref = self.dock_area.read(cx);

        let panel_buttons = WorkspaceSection::all_sections().iter().copied().map(|sec| {
            let pid = sec.panel_id_name();
            let title = self.panel_dynamic_title(sec, cx);
            let is_minimized = dock_ref.find_panel_placement(pid, cx).is_none();
            let is_active = active_panel.as_deref() == Some(pid);
            let tooltip_txt = if is_minimized {
                format!("{title} (Minimized) · Click to restore")
            } else if is_active {
                format!("{title} (Active) · Right-click to minimize")
            } else {
                format!("{title} · Click to focus · Right-click to minimize")
            };

            div()
                .id(SharedString::from(format!("shelf-sec-{pid}")))
                .relative()
                .flex_none()
                .w(px(28.0))
                .h(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(r_xs(cx))
                .cursor_pointer()
                .bg(if is_active {
                    theme.selection_bg
                } else if is_minimized {
                    theme.bg_base.opacity(0.65)
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if is_active {
                    theme.selection_border
                } else if is_minimized {
                    theme.border.opacity(0.85)
                } else {
                    gpui::transparent_black()
                })
                .hover(|s| s.bg(theme.bg_elevated))
                .tooltip(move |window, cx| Tooltip::new(tooltip_txt.clone()).build(window, cx))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.reveal_section(sec, window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| {
                        let currently_minimized = this
                            .dock_area
                            .read(cx)
                            .find_panel_placement(sec.panel_id_name(), cx)
                            .is_none();
                        if currently_minimized {
                            this.reveal_section(sec, window, cx);
                        } else {
                            this.minimize_dock_panel(sec.panel_id_name(), window, cx);
                        }
                    }),
                )
                .child(
                    Icon::new(sec.icon()).size(px(14.5)).text_color(if is_active {
                        theme.accent
                    } else if is_minimized {
                        theme.text_muted.opacity(0.6)
                    } else {
                        theme.text_secondary
                    }),
                )
                .when(is_minimized, |btn| {
                    btn.child(
                        div()
                            .absolute()
                            .bottom(px(2.0))
                            .right(px(2.0))
                            .w(px(5.0))
                            .h(px(5.0))
                            .rounded(r_pill(cx))
                            .bg(theme.warning),
                    )
                })
                .into_any_element()
        });

        let query_tab_buttons: Vec<gpui::AnyElement> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.minimized || self.prefs.shelf_include_console_tabs)
            .map(|(ix, tab)| {
                let is_active = ix == self.active_tab_idx && !tab.minimized;
                let is_minimized = tab.minimized;
                let eng_color = engine_color(&tab.engine);
                let title_clone = tab.title.clone();
                let tip = if is_minimized {
                    format!("{} · {} (Minimized) · Click to restore", title_clone, tab.engine.display_name())
                } else {
                    format!("{} · {} · Click to switch · Right-click to minimize", title_clone, tab.engine.display_name())
                };

                div()
                    .id(("shelf-tab", tab.id.as_u128() as u64))
                    .relative()
                    .flex_none()
                    .w(px(28.0))
                    .h(px(28.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .rounded(r_xs(cx))
                    .cursor_pointer()
                    .bg(if is_active {
                        theme.selection_bg
                    } else if is_minimized {
                        theme.bg_base.opacity(0.7)
                    } else {
                        theme.bg_surface.opacity(0.55)
                    })
                    .border_1()
                    .border_color(if is_active {
                        eng_color
                    } else if is_minimized {
                        theme.border.opacity(0.9)
                    } else {
                        theme.border.opacity(0.35)
                    })
                    .hover(|s| s.bg(theme.bg_elevated))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.restore_or_focus_console_tab(ix, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, window, cx| {
                            if this.tabs.get(ix).is_some_and(|t| t.minimized) {
                                this.restore_or_focus_console_tab(ix, window, cx);
                            } else {
                                this.minimize_console_tab(ix, window, cx);
                            }
                        }),
                    )
                    .child(
                        Icon::new(engine_icon(&tab.engine))
                            .size(px(13.0))
                            .text_color(if is_minimized {
                                eng_color.opacity(0.5)
                            } else {
                                eng_color
                            }),
                    )
                    .child(
                        div()
                            .text_size(rems(0.62))
                            .line_height(rems(0.8))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(if is_active {
                                theme.text_primary
                            } else {
                                theme.text_muted
                            })
                            .child(format!("{}", ix + 1)),
                    )
                    .when(is_minimized || tab.dirty, |btn| {
                        btn.child(
                            div()
                                .absolute()
                                .top(px(2.0))
                                .right(px(2.0))
                                .w(px(4.5))
                                .h(px(4.5))
                                .rounded(r_pill(cx))
                                .bg(if is_minimized { theme.warning } else { theme.accent }),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        let has_query_tab_btns = !query_tab_buttons.is_empty();

        let sep = if vertical {
            div().w(px(20.0)).h(px(1.0)).my_1().bg(theme.border)
        } else {
            div().h(px(18.0)).w(px(1.0)).mx_1().bg(theme.border)
        };

        let is_rounded = chrome_r > px(0.5) || gap > px(0.0);
        if vertical {
            v_flex()
                .id("workspace-tab-shelf-v")
                .w(px(36.0))
                .h_full()
                .flex_none()
                .py_1p5()
                .gap_1()
                .items_center()
                .overflow_y_scroll()
                .bg(theme.bg_sidebar)
                .when(is_rounded, |b| {
                    b.rounded(chrome_r).border_1().border_color(theme.border)
                })
                .when(!is_rounded, |b| b.border_r_1().border_l_1().border_color(theme.border))
                .children(panel_buttons)
                .when(has_query_tab_btns, |col| col.child(sep).children(query_tab_buttons))
                .into_any_element()
        } else {
            h_flex()
                .id("workspace-tab-shelf-h")
                .w_full()
                .h(px(34.0))
                .flex_none()
                .px_2()
                .gap_1()
                .items_center()
                .overflow_x_scroll()
                .bg(theme.bg_sidebar)
                .when(is_rounded, |b| {
                    b.mx(gap.max(px(4.0)))
                        .rounded(chrome_r)
                        .border_1()
                        .border_color(theme.border)
                })
                .when(!is_rounded, |b| b.border_b_1().border_t_1().border_color(theme.border))
                .children(panel_buttons)
                .when(has_query_tab_btns, |row| row.child(sep).children(query_tab_buttons))
                .into_any_element()
        }
    }

}

impl Render for KoshWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_backdrop_sync {
            self.needs_backdrop_sync = false;
            sync_window_backdrop(window, &self.prefs);
        }
        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            let mut region = cx
                .try_global::<FocusedPanelRegion>()
                .copied()
                .unwrap_or_default();
            if region.overlay_bounds.is_some() {
                region.overlay_bounds = None;
                cx.set_global(region);
            }
        }

        let theme = self.theme.clone();
        let width = window.viewport_size().width;
        let compact_chrome = width < px(940.0 * self.prefs.ui_scale);
        let active_profile = self
            .active_connection_id
            .and_then(|id| self.profiles.iter().find(|p| p.id == id))
            .cloned();

        let (
            active_diag,
            active_diag_ok,
            active_sel_summary,
            active_sel_agg,
            active_staged_n,
            active_rows,
            active_cols,
            active_latency,
        ) = if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            if let Some(grid_ent) = &tab.grid {
                let grid = grid_ent.read(cx);
                let agg = if self.prefs.show_selection_aggregates {
                    grid.selection_aggregate_summary()
                } else {
                    None
                };
                (
                    tab.diagnostic.clone(),
                    tab.diagnostic_ok,
                    grid.selection_summary(),
                    agg,
                    grid.staged_change_count(),
                    grid.visible_row_count(),
                    grid.col_count(),
                    grid.result().execution_time_ms,
                )
            } else {
                (tab.diagnostic.clone(), tab.diagnostic_ok, String::new(), None, 0, 0, 0, 0.0)
            }
        } else {
            (String::new(), true, String::new(), None, 0, 0, 0, 0.0)
        };
        let has_minimized_for_shelf =
            !self.minimized_dock_panels.is_empty() || self.tabs.iter().any(|t| t.minimized);
        let shelf_pos = self.prefs.tab_shelf_position.as_str();
        let show_shelf_top = shelf_pos == "top";
        let show_rail = self.prefs.show_activity_bar;
        let automatic_shelf = shelf_pos == "auto" && has_minimized_for_shelf;
        let show_shelf_left = shelf_pos == "left" || (automatic_shelf && !show_rail);
        let show_shelf_right = shelf_pos == "right";
        let show_shelf_bottom = shelf_pos == "bottom";

        let chrome_r = cx.theme().panel_radius;
        let chrome_gap = px(self.prefs.panel_gap.clamp(0.0, 12.0));
        let bar_rounded = chrome_r > px(0.5);
        let status_float = bar_rounded || chrome_gap > px(0.0);
        let status_mx = if chrome_gap > px(0.0) {
            chrome_gap
        } else if bar_rounded {
            px(4.0)
        } else {
            px(0.0)
        };
        let status_mb = if chrome_gap > px(0.0) {
            chrome_gap.min(px(6.0))
        } else if bar_rounded {
            px(3.0)
        } else {
            px(0.0)
        };

        let root = self.workspace_frame(cx)
            // 1. Clean Window TitleBar (native menus live in macOS top screen menu bar; non-macOS gets AppMenuBar)
            .child(
                TitleBar::new()
                    .when(bar_rounded, |tb| {
                        let top_mx = if cfg!(target_os = "macos") {
                            px(2.0).min(chrome_gap.max(px(2.0)))
                        } else {
                            status_mx
                        };
                        tb.mx(top_mx)
                            .when(!cfg!(target_os = "macos"), |el| {
                                el.mt(px(2.0).min(chrome_gap))
                            })
                            .rounded(chrome_r)
                            .border_1()
                            .border_color(theme.border)
                    })
                    .child({
                    #[allow(unused_mut)]
                    let mut left_group = h_flex()
                        .gap_1p5()
                        .min_w_0()
                        .flex_shrink()
                        .items_center()
                        .child(
                            Icon::new(IconName::Kosh)
                                .size(px(15.0))
                                .text_color(theme.accent),
                        )
                        .when(cfg!(target_os = "macos"), |group| group.child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("Kosh"),
                        ));
                    #[cfg(not(target_os = "macos"))]
                    {
                        left_group = left_group.child(div().h(px(24.0)).child(self.non_mac_menu_bar.clone()));
                    }
                    h_flex()
                        .w_full()
                        .px_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            left_group.when_some(active_profile.as_ref(), |h, prof| {
                                let env_col = hex_hsla(prof.environment.accent_hex());
                                h.child(
                                    h_flex()
                                        .gap_1()
                                        .max_w(px(180.0))
                                        .min_w_0()
                                        .items_center()
                                        .child(div().flex_shrink_0().w(px(6.0)).h(px(6.0)).rounded(r_pill(cx)).bg(env_col))
                                        .when(!compact_chrome, |group| group.child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(theme.text_secondary)
                                                .child(format!(
                                                    "{} · {}",
                                                    prof.name,
                                                    prof.engine.short_badge()
                                                )),
                                        )),
                                )
                            }),
                        )
                        // Center IDE-native Quick Open / Search Everywhere Trigger
                        .child(
                            h_flex()
                                .id("tb-search-everywhere")
                                .map(|search| if compact_chrome {
                                    search.flex_none().w(px(26.0)).justify_center()
                                } else {
                                    search.flex_1().min_w(px(90.0)).max_w(px(264.0)).px_2().justify_between()
                                })
                                .h(px(24.0))
                                .gap_1p5()
                                .items_center()
                                .rounded(r_md(cx))
                                .bg(theme.bg_base.opacity(0.78))
                                .border_1()
                                .border_color(theme.border.opacity(0.9))
                                .hover(|s| s.bg(theme.bg_surface).border_color(theme.accent.opacity(0.85)))
                                .cursor_pointer()
                                .tooltip(|window, cx| {
                                    Tooltip::new(format!("Search tables and commands · {}", shortcut_label(cx, "search_everywhere")))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_search_with_mode(SearchMode::Everything, window, cx);
                                }))
                                .child(Icon::new(IconName::Search).size(px(12.5)).text_color(theme.text_secondary))
                                .when(!compact_chrome, |search| search
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(rems(0.82))
                                        .truncate()
                                        .text_color(theme.text_muted)
                                        .child("Find tables or commands"),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .h(px(16.0))
                                        .px_1p5()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(r_xs(cx))
                                        .bg(theme.text_muted.opacity(0.14))
                                        .text_size(rems(0.76))
                                        .line_height(rems(1.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .whitespace_nowrap()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_color(theme.text_secondary)
                                        .child(shortcut_label(cx, "search_everywhere")),
                                )),
                        )
                        .child({
                            let btn_sz = adaptive_control_size(&self.prefs);
                            let tb_show_labels = width >= px(1320.0 * self.prefs.ui_scale) && self.prefs.toolbar_label_mode != "icons";
                            h_flex()
                                .gap_1()
                                .flex_shrink_0()
                                .items_center()
                                .child(
                                    Button::new("tb-new-conn")
                                        .outline()
                                        .with_size(btn_sz)
                                        .icon(IconName::Plus)
                                        .when(tb_show_labels, |b| b.label("DB"))
                                        .tooltip("New Database Connection")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_modal_focused(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("tb-new-console")
                                        .outline()
                                        .with_size(btn_sz)
                                        .icon(IconName::SquareTerminal)
                                        .when(tb_show_labels, |b| b.label("Tab"))
                                        .tooltip("New Query Console Tab")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.new_console_tab(window, cx);
                                        })),
                                )
                                .child(Button::new("tb-diagram").ghost().with_size(btn_sz).icon(IconName::Map)
                                    .tooltip(format!("Schema diagram · {}", shortcut_label(cx, "schema_diagram")))
                                    .on_click(cx.listener(|this, _, w, cx| this.open_sheet(Page::Diagram,w,cx))))
                                .child(Button::new("tb-drivers").ghost().with_size(btn_sz).icon(IconName::Puzzle)
                                    .tooltip(format!("Marketplace · {}", shortcut_label(cx, "marketplace")))
                                    .on_click(cx.listener(|this, _, w, cx| this.open_sheet(Page::Drivers,w,cx))))
                                .when(window.viewport_size().width >= px(780.), |el| el.child(
                                    Button::new("tb-layout-cycle")
                                        .ghost()
                                        .with_size(btn_sz)
                                        .icon(IconName::LayoutDashboard)
                                        .when(tb_show_labels, |b| {
                                            b.label(format!("Layout: {}", self.prefs.layout_preset))
                                        })
                                        .tooltip(format!(
                                            "Switch Workspace Layout Preset ({})",
                                            self.prefs.layout_preset
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let next = match this.prefs.layout_preset.as_str() {
                                                "dba-split" => "table-workspace",
                                                "datagrip-studio" => "vscode-minimal",
                                                "vscode-minimal" => "side-by-side",
                                                "side-by-side" => "dba-split",
                                                _ => "datagrip-studio",
                                            };
                                            this.switch_layout_preset(next, window, cx);
                                        })),
                                ))
                                .child(
                                    Button::new("tb-shortcuts")
                                        .ghost()
                                        .with_size(btn_sz)
                                        .icon(IconName::Info)
                                        .when(tb_show_labels, |b| b.label("?"))
                                        .tooltip(format!(
                                            "Keyboard Shortcuts ({})",
                                            shortcut_label(cx, "shortcuts_help")
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if this.show_shortcuts_modal {
                                                this.close_all_modals(window, cx);
                                            } else {
                                                this.capture_previous_focus(window, cx);
                                                this.show_shortcuts_modal = true;
                                                this.focus_handle.focus(window);
                                                cx.notify();
                                            }
                                        })),
                                )
                        })
                }),
            )
            // Top Dockable Tab Icon Shelf (if configured "top")
            .when(show_shelf_top, |root| {
                root.child(self.render_tab_shelf(&theme, false, window, cx))
            })
            // 2. Full-Width Drag-and-Drop DockArea Workspace + optional/auto Left/Right Tab Icon Shelf
            .child(
                h_flex()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .py(chrome_gap)
                    .px(chrome_gap)
                    .when(!show_rail || show_shelf_left, |row| row.gap(chrome_gap))
                    .when(show_rail, |row| row.child(self.rail(automatic_shelf, cx)))
                    .when(show_shelf_left, |row| {
                        row.child(self.render_tab_shelf(&theme, true, window, cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .overflow_hidden()
                            .child(self.dock_area.clone()),
                    )
                    .when(show_shelf_right, |row| {
                        row.child(self.render_tab_shelf(&theme, true, window, cx))
                    }),
            )
            // Bottom Dockable Tab Icon Shelf (if configured "bottom")
            .when(show_shelf_bottom, |root| {
                root.child(self.render_tab_shelf(&theme, false, window, cx))
            })
            // 3. Clean IDE Status Bar
            .child(
                h_flex()
                    .h(px(25.0))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .overflow_hidden()
                    .bg(theme.bg_sidebar)
                    .when(status_float, |bar| {
                        bar.mx(status_mx)
                            .mb(status_mb)
                            .rounded(chrome_r)
                            .border_1()
                            .border_color(theme.border)
                    })
                    .when(!status_float, |bar| {
                        bar.w_full().border_t_1().border_color(theme.border)
                    })
                    .text_xs()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2p5()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.text_secondary)
                                    .child(self.status_notice.clone()),
                            )
                            .map(|h| {
                                if let Some(agg) = active_sel_agg {
                                    let compact = agg.format_compact();
                                    let tip = agg.format_tooltip();
                                    if !compact.is_empty() {
                                        return h.child(
                                            div()
                                                .id("sb-agg-pill")
                                                .px_1p5()
                                                .rounded(r_xs(cx))
                                                .bg(theme.accent_muted)
                                                .text_color(theme.selection_border)
                                                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                                                .child(compact),
                                        );
                                    }
                                }
                                if !active_sel_summary.is_empty() {
                                    h.child(
                                        div()
                                            .px_1p5()
                                            .rounded(r_xs(cx))
                                            .bg(theme.accent_muted)
                                            .text_color(theme.selection_border)
                                            .child(active_sel_summary),
                                    )
                                } else {
                                    h
                                }
                            })
                            .when(active_staged_n > 0, |h| {
                                h.child(
                                    div()
                                        .px_1p5()
                                        .rounded(r_xs(cx))
                                        .bg(theme.modified_cell_bg)
                                        .text_color(theme.warning)
                                        .child(format!("{active_staged_n} staged")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_2p5()
                            .items_center()
                            .when(!active_diag.is_empty() && (!compact_chrome || !active_diag_ok || active_cols == 0), |bar| {
                                let detail = active_diag.clone();
                                bar.child(div()
                                    .id("sb-query-diagnostic")
                                    .max_w(px(if compact_chrome { 104.0 } else { 220.0 }))
                                    .truncate()
                                    .text_color(if active_diag_ok { theme.text_muted } else { theme.warning })
                                    .tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
                                    .child(active_diag))
                            })
                            .when(active_cols > 0 || active_latency > 0.0, |h| {
                                let label = if active_cols > 0 {
                                    format!("{active_rows} rows · {active_cols} cols · {active_latency:.1} ms")
                                } else {
                                    format!("{active_latency:.1} ms")
                                };
                                h.child(
                                    div()
                                        .text_color(theme.text_muted)
                                        .child(label),
                                )
                            })
                            .when(!compact_chrome || self.prefs.ui_scale != 1.0, |bar| bar.child(
                                div()
                                    .id("sb-zoom-pill")
                                    .cursor_pointer()
                                    .text_color(theme.text_muted)
                                    .hover(|s| s.text_color(theme.text_primary))
                                    .tooltip(|w, cx| Tooltip::new("Click to reset UI zoom to 100% (Cmd+0)").build(w, cx))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.prefs.ui_scale = 1.0;
                                        this.ui_scale_slider.update(cx, |s, cx| s.set_value(1.0, window, cx));
                                        this.apply_preferences(cx);
                                    }))
                                    .child(format!("Zoom {:.0}%", self.prefs.ui_scale * 100.0)),
                            ))
                            .child({
                                let err_n = self.diagnostics.error_count();
                                let col = if err_n > 0 { theme.danger } else { theme.text_muted };
                                div()
                                    .id("sb-diag-pill")
                                    .cursor_pointer()
                                    .text_color(col)
                                    .hover(|s| s.text_color(theme.text_primary))
                                    .tooltip(|w, cx| Tooltip::new("Open Crash & Query Diagnostics log").build(w, cx))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.sample_memory();
                                        this.tools_subtab = ToolsSubTab::Diagnostics;
                                        this.reveal_section(WorkspaceSection::Tools, window, cx);
                                        cx.notify();
                                    }))
                                    .child(if err_n == 0 {
                                        "Diagnostics".to_string()
                                    } else {
                                        format!("{err_n} error(s)")
                                    })
                            })
                            .child({
                                let st = self.updater.status();
                                let col = match &st {
                                    UpdateStatus::UpdateAvailable(_) | UpdateStatus::ReadyToRestart { .. } => theme.accent,
                                    UpdateStatus::Downloading { .. } | UpdateStatus::Verifying { .. } | UpdateStatus::Installing { .. } => theme.warning,
                                    UpdateStatus::Errored { .. } => theme.danger,
                                    _ => theme.text_muted,
                                };
                                div()
                                    .id("sb-update-pill")
                                    .cursor_pointer()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(r_xs(cx))
                                    .bg(theme.bg_surface)
                                    .text_color(col)
                                    .hover(|s| s.bg(theme.bg_elevated))
                                    .tooltip(|w, cx| Tooltip::new("Check GitHub Releases for app updates").build(w, cx))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.show_updates_modal = true;
                                        if matches!(this.updater.status(), UpdateStatus::Idle | UpdateStatus::Errored { .. }) {
                                            this.trigger_update_check(false, window, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(match st {
                                        UpdateStatus::Idle => format!("v{}", self.updater.current_version()),
                                        other => other.short_label(),
                                    })
                            })
                            .child(
                                div()
                                    .id("sb-sessions")
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(theme.accent))
                                    .tooltip({
                                        let keys = shortcut_label(cx, "connection_sessions");
                                        move |w, cx| Tooltip::new(format!("Manage connection sessions · {keys}")).build(w, cx)
                                    })
                                    .on_click(cx.listener(|this, _, w, cx| this.open_sheet(Page::Sessions, w, cx)))
                                    .child(format!("Sessions {}", self.manager.active_connection_count())),
                            )
                            .child(
                                div()
                                    .id("sb-ram-pill")
                                    .text_color(theme.text_muted)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(theme.text_primary))
                                    .tooltip({
                                        let sample = self.memory;
                                        move |w, cx| Tooltip::new(format!("{} · Click to refresh", sample.detail())).build(w, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.sample_memory();
                                        cx.notify();
                                    }))
                                    .child(self.memory.label()),
                            ),
                    ),
            );
        self.workspace_overlays(root, window, cx)
    }
}

impl KoshWorkspace {
    fn workspace_frame(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        v_flex()
            .id("kosh-workspace-root")
            .key_context(if self.pending_close.is_some() { "CloseDocuments" } else { "KoshWorkspace" })
            .track_focus(&self.focus_handle)
            .size_full()
            .text_color(self.theme.text_primary)
            .on_action(cx.listener(|this, _: &TogglePanelWindow, win, cx| this.toggle_panel_window(win, cx)))
            .on_action(cx.listener(|this, _: &NewQueryTab, win, cx| this.new_console_tab(win, cx)))
            .on_action(cx.listener(|this, _: &SaveQuery, win, cx| this.save_active_query(false, win, cx)))
            .on_action(cx.listener(|this, _: &SaveQueryAs, win, cx| this.save_active_query(true, win, cx)))
            .on_action(cx.listener(|this, _: &NewConnectionModal, win, cx| {
                this.open_connection_modal_focused(win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenTableDesigner, win, cx| {
                this.open_table_designer_modal_focused(win, cx);
            }))
            .on_action(cx.listener(|this, _: &ReloadExtensions, _, cx| {
                if let Err(error) = this.extensions.reload_all() {
                    this.status_notice = format!("Could not reload extensions. {error:#}");
                    cx.notify();
                    return;
                }
                this.refresh_extension_views(cx);
                this.sync_completion_context();
                this.apply_preferences(cx);
                this.status_notice = this.extensions.load_issue().unwrap_or_else(|| "Reloaded extensions.".into());
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseActiveQueryTab, win, cx| {
                this.close_active_view(win, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatActiveSql, win, cx| this.format_active_sql(win, cx)))
            .on_action(cx.listener(|this, _: &BatchEditSelection, win, cx| {
                this.reveal_section(WorkspaceSection::DataGrid, win, cx);
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.begin_edit_selection(win, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &SetSelectionNull, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.set_selected_cells_null(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionTsv, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.copy_selection_tsv(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionCsv, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.copy_selection_csv(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionJson, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.copy_selection_json(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionMarkdown, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.copy_selection_markdown(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &PasteSelectionTsv, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.paste_tsv_into_selection(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &StageAddRow, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.stage_add_row(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &StageDeleteRows, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.stage_delete_selected_rows(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &UndoStagedGridChange, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.undo_staged(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSearchEverywhere, win, cx| {
                this.open_search_with_mode(SearchMode::Everything, win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenQuickOpen, win, cx| {
                this.open_search_with_mode(SearchMode::QuickOpen, win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenPanelTabSwitcher, win, cx| {
                this.open_search_with_mode(SearchMode::PanelTabs, win, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTabInFocusedPanel, win, cx| {
                if this.cycle_catalog_tab(false, win, cx) { return; }
                let handled = this.main_window.window_handle() == win.window_handle() && this
                    .dock_area
                    .update(cx, |d, cx| d.switch_tab_in_focused_panel(false, win, cx))
                    .map(|n| n > 1)
                    .unwrap_or(false);
                if !handled && this.tabs.len() > 1 {
                    let next_ix = (this.active_tab_idx + 1) % this.tabs.len();
                    this.activate_console_tab(next_ix, true, win, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PrevTabInFocusedPanel, win, cx| {
                if this.cycle_catalog_tab(true, win, cx) { return; }
                let handled = this.main_window.window_handle() == win.window_handle() && this
                    .dock_area
                    .update(cx, |d, cx| d.switch_tab_in_focused_panel(true, win, cx))
                    .map(|n| n > 1)
                    .unwrap_or(false);
                if !handled && this.tabs.len() > 1 {
                    let next_ix = if this.active_tab_idx == 0 {
                        this.tabs.len() - 1
                    } else {
                        this.active_tab_idx - 1
                    };
                    this.activate_console_tab(next_ix, true, win, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusNextDockPanel, win, cx| {
                this.focus_main_dock(win, cx, |d, w, cx| d.focus_next_panel(false, w, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusPrevDockPanel, win, cx| {
                this.focus_main_dock(win, cx, |d, w, cx| d.focus_next_panel(true, w, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelLeft, win, cx| {
                this.focus_main_dock(win, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Left, w, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelRight, win, cx| {
                this.focus_main_dock(win, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Right, w, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelUp, win, cx| {
                this.focus_main_dock(win, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Top, w, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelDown, win, cx| {
                this.focus_main_dock(win, cx, |d, w, cx| d.focus_panel_in_direction(Placement::Bottom, w, cx));
            }))
            .on_action(cx.listener(|this, _: &RevealExplorer, win, cx| {
                this.show_sidebar(Sidebar::Explorer, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealEditor, win, cx| {
                this.reveal_section(WorkspaceSection::QueryEditor, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealDataGrid, win, cx| {
                this.reveal_section(WorkspaceSection::DataGrid, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealInspector, win, cx| {
                this.reveal_section(WorkspaceSection::Inspector, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealDdl, win, cx| {
                this.reveal_section(WorkspaceSection::Ddl, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealCustomize, win, cx| {
                this.reveal_section(WorkspaceSection::Customize, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealTools, win, cx| {
                this.reveal_section(WorkspaceSection::Tools, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealPlan, win, cx| {
                this.reveal_section(WorkspaceSection::Plan, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealSqlDiff, win, cx| {
                this.reveal_section(WorkspaceSection::SqlDiff, win, cx);
            }))
            .on_action(cx.listener(|this, _: &RevealHistory, win, cx| {
                this.reveal_section(WorkspaceSection::History, win, cx);
            }))
            .on_action(cx.listener(|this, _: &LayoutDataGripStudio, win, cx| {
                this.switch_layout_preset("datagrip-studio", win, cx);
            }))
            .on_action(cx.listener(|this, _: &LayoutVsCodeMinimal, win, cx| {
                this.switch_layout_preset("vscode-minimal", win, cx);
            }))
            .on_action(cx.listener(|this, _: &LayoutSideBySide, win, cx| {
                this.switch_layout_preset("side-by-side", win, cx);
            }))
            .on_action(cx.listener(|this, _: &LayoutDbaSplit, win, cx| {
                this.switch_layout_preset("dba-split", win, cx);
            }))
            .on_action(cx.listener(|this, _: &RunActiveQuery, win, cx| this.run_active_query(win, cx)))
            .on_action(cx.listener(|this, _: &ExplainActiveQuery, win, cx| {
                this.explain_active_query(win, cx);
            }))
            .on_action(cx.listener(|this, _: &CommitStagedChanges, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.request_commit(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &DiscardStagedChanges, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.discard_staged(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &RefreshActiveCatalog, win, cx| {
                if let Some(cid) = this.active_connection_id {
                    this.connect_profile(cid, false, win, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ui_components::input::Undo, window, cx| {
                if !this.any_text_input_focused(window, cx)
                    && let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.undo_staged(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenKeyboardShortcuts, win, cx| {
                if !this.has_modal_open() {
                    this.capture_previous_focus(win, cx);
                }
                this.show_shortcuts_modal = true;
                this.focus_handle.focus(win);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ExpandViewerScopes, _, cx| {
                this.inspector_collapsed_scopes.clear();
                this.ddl_collapsed_scopes.clear();
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.expand_all_scopes(cx));
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CollapseViewerScopes, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    grid.update(cx, |g, cx| g.collapse_all_scopes(cx));
                }
                let insp_val = this.inspector_input.read(cx).value().to_string();
                let (_, insp_scopes) = build_syntax_folded_lines(&insp_val, Some("json"), &HashSet::new());
                this.inspector_collapsed_scopes = insp_scopes.into_iter().collect();
                let ddl_val = this.ddl_editor.read(cx).value().to_string();
                let ddl_hint = {
                    let trimmed = ddl_val.trim_start();
                    if trimmed.starts_with("// MongoDB") || trimmed.starts_with('{') {
                        Some("json")
                    } else if trimmed.starts_with('#') {
                        Some("yaml")
                    } else {
                        Some("sql")
                    }
                };
                let (_, ddl_scopes) = build_syntax_folded_lines(&ddl_val, ddl_hint, &HashSet::new());
                this.ddl_collapsed_scopes = ddl_scopes.into_iter().collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, win, cx| {
                this.show_updates_modal = true;
                this.trigger_update_check(false, win, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ViewReleaseNotes, win, cx| {
                this.open_release_notes_modal(win, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenDiagnostics, win, cx| {
                this.sample_memory();
                this.tools_subtab = ToolsSubTab::Diagnostics;
                this.reveal_section(WorkspaceSection::Tools, win, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, win, cx| {
                this.adjust_ui_zoom(0.05, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, win, cx| {
                this.adjust_ui_zoom(-0.05, win, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetZoom, win, cx| {
                this.prefs.ui_scale = 1.0;
                this.ui_scale_slider.update(cx, |s, cx| s.set_value(1.0, win, cx));
                this.apply_preferences(cx);
                this.status_notice = "UI zoom reset to 100%.".to_string();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let mut changed = false;
                    if this.context_menu.is_some() {
                        this.context_menu = None;
                        changed = true;
                    }
                    if this.color_picker.is_some() {
                        this.color_picker = None;
                        changed = true;
                    }
                    if this.show_console_info_popover {
                        this.show_console_info_popover = false;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }),
            )
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            // Bound actions run before raw key handlers. Keep the root tab
            // order out of overlays that implement their own focus traversal.
            .when(self.pending_close.is_some() || self.sheet.is_some() || self.connection_modal.is_some(), |root| {
                root.on_action(cx.listener(|this, _: &ui_components::Tab, w, cx| {
                    this.tab_in_overlay(false, w, cx);
                })).on_action(cx.listener(|this, _: &ui_components::TabPrev, w, cx| {
                    this.tab_in_overlay(true, w, cx);
                }))
            })
            // The dialog's visible choice owns Enter and Space, even if a
            // pointer press focused a button without completing the click.
            .when(self.pending_close.is_some(), |root| {
                root.capture_key_down(cx.listener(Self::handle_workspace_key_down))
            })
            .on_key_down(cx.listener(Self::handle_workspace_key_down))
    }

    fn workspace_overlays(&mut self, root: gpui::Stateful<gpui::Div>, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let active = if self.show_search_everywhere {
            self.search_window
        } else {
            cx.active_window().filter(|w| self.panel_windows.iter().any(|p| p.handle == *w))
                .unwrap_or(self.main_window.window_handle())
        };
        if window.window_handle() != active {
            return root;
        }
        let theme = self.theme.clone();
        root
            // 4. Overlays / Modals
            .when(self.sheet.is_some(), |root| root.child(self.render_sheet(window, cx)))
            .when(self.show_search_everywhere, |root| {
                root.child(self.render_search_everywhere_modal(&theme, window, cx))
            })
            .when(self.show_shortcuts_modal, |root| {
                root.child(self.render_shortcuts_modal(&theme, window, cx))
            })
            .when(self.show_updates_modal, |root| {
                root.child(self.render_updates_modal(&theme, window, cx))
            })
            .when_some(self.post_update_notes_modal.clone(), |root, notes| {
                root.child(self.render_release_notes_modal(&theme, notes, window, cx))
            })
            .when_some(self.crash_report_modal.clone(), |root, report| {
                root.child(self.render_crash_report_modal(&theme, report, window, cx))
            })
            .when(self.connection_modal.is_some(), |root| {
                root.child(self.render_connection_modal(&theme, window, cx))
            })
            .when_some(self.pending_close.as_ref(), |root, request| {
                root.child(self.close_prompt(request, cx))
            })
            .when(self.save_query_modal.is_some(), |root| {
                root.child(self.render_save_query_modal(&theme, cx))
            })
            .when(self.table_designer_modal.is_some(), |root| {
                root.child(self.render_table_designer_modal(&theme, window, cx))
            })
            .when_some(self.commit_diff_modal.clone(), |root, stmts| {
                root.child(self.render_commit_diff_modal(&theme, stmts, window, cx))
            })
            .when_some(self.destructive_sql_modal.clone(), |root, modal| {
                root.child(self.render_destructive_sql_modal(&theme, modal, window, cx))
            })
            .when_some(self.context_menu.clone(), |root, cm| {
                root.child(self.render_workspace_context_menu(cm, &theme, window, cx))
            })
            .when(self.color_picker.is_some(), |root| {
                root.child(self.render_color_picker_popover(&theme, window, cx))
            })
    }
}

