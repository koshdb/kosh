use gpui::{
    App, AppContext, Context, Corner, Div, Entity, EntityId, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollHandle, ScrollWheelEvent,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, anchored,
    deferred, div, img, prelude::FluentBuilder as _, px, rems,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use sysinfo::{Pid, ProcessesToUpdate, System};
use uuid::Uuid;
use kosh_core::{
    CatalogSnapshot, CellCoord, ConnectionProfile, EngineKind, EnvironmentTag,
    ForeignKeyInfo, QueryResult, RoutineInfo, RoutineKind, TableInfo, TableKind, TableRef,
    TlsMode, Value, format_sql_pretty, routine_template, synthesize_table_ddl,
    validate_query_syntax,
};
use kosh_drivers::{ConnectionManager, ObjectKind, extract_first_statement};
use kosh_extensions::{
    KoshThemeSpec, ExtensionHost, GridTextAlign, GridTypeStyles, KeymapConfig,
    SHORTCUT_DESCRIPTORS, ShortcutCategory, UiPreferences, canonical_from_event_with_ctrl,
};
use kosh_ui::{
    ActiveTheme as _, Disableable as _, FocusableExt as _, Icon, IconName, Sizable as _, Size,
    TitleBar,
    button::{Button, ButtonVariants as _},
    command_palette::{PaletteEntry, fuzzy_match_score, fuzzy_matches, score_palette_match, shortcut_badge},
    Placement,
    dock::{DockArea, DockItem, DockPlacement, FocusedPanelRegion, PanelStyle, PanelView},
    h_flex,
    input::{Input, InputEvent, InputState, TabSize},
    scroll::{ScrollableElement as _, Scrollbar, ScrollbarShow},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    tooltip::Tooltip,
    v_flex,
};

use crate::app_menus::*;
use crate::completion::{CompletionSnapshot, KoshCompletionProvider};
use crate::data_grid::{DataGridEvent, DataGridView, GridMetricsConfig};
use crate::diagnostics::{
    CrashReport, DiagnosticSeverity, DiagnosticsStore, build_github_issue_url,
    format_crash_report_markdown, record_diag_error, record_diag_info, set_diag_active_engine,
};
use crate::layout_state::{
    PersistedWindowBounds, WorkspaceLayoutSnapshot, dock_state_contains_required_panels,
    save_workspace_layout,
};
use crate::modals::{
    ConnectionModalState, TableDesignerModalState, ThemeCreatorState, modal_backdrop, modal_card,
    render_engine_pills,
};
use crate::panels::{WorkspaceDockPanel, WorkspaceSection};
use crate::saved_queries::{
    AutoFormatMode, SavedQuery, auto_format_text, load_saved_queries, save_saved_queries,
    suggest_query_name,
};
use crate::structured_viewer::{
    build_json_tree_lines, build_syntax_folded_lines, render_fold_line_row_opts,
};
use crate::theme_bridge::{
    DataTypeCategory, GRID_COLOR_PRESETS, GlobalKeymap, ResolvedKoshTheme,
    apply_theme_and_prefs, column_type_visual, engine_color, engine_icon, environment_color,
    hex_hsla, primary_mod_held, r_lg, r_md, r_pill, r_sm, r_xs, resolve_grid_color, shortcut_label,
    shortcut_matches, style_for_category, style_for_category_mut, sync_window_backdrop,
};
use crate::updater::{AutoUpdater, PostUpdateNotes, ReleaseInfo, UpdateStatus};

/// Render the embedded metallic Kosh application icon badge inside native modals.
fn kosh_app_icon_badge(size_px: f32) -> impl IntoElement {
    img(gpui::ImageSource::Resource(gpui::Resource::Embedded(
        "kosh-app-icon.png".into(),
    )))
        .size(px(size_px))
        .rounded(px(size_px * 0.22))
        .flex_shrink_0()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryEntry {
    timestamp: String,
    engine: String,
    sql_preview: String,
    #[serde(default)]
    sql: String,
    duration_ms: f64,
    rows: usize,
    ok: bool,
    error: Option<String>,
}

struct QueryTab {
    id: Uuid,
    title: String,
    connection_id: Option<Uuid>,
    table_context: Option<(Uuid, Option<String>, String)>,
    file_path: Option<PathBuf>,
    saved_query_id: Option<Uuid>,
    saved_snapshot: String,
    dirty: bool,
    engine: EngineKind,
    editor: Entity<InputState>,
    grid: Entity<DataGridView>,
    explain_text: String,
    diagnostic: String,
    diagnostic_ok: bool,
    last_error: Option<String>,
    _subs: Vec<Subscription>,
}

struct SaveQueryModalState {
    existing_id: Option<Uuid>,
    tab_idx: usize,
    name_input: Entity<InputState>,
    folder_input: Entity<InputState>,
}

#[derive(Clone, Debug)]
struct CellInspectorState {
    coord: CellCoord,
    column_name: String,
    data_type: String,
    raw_value: Value,
}

#[derive(Clone, Debug)]
struct CachedTablePage {
    result: QueryResult,
    fks: Vec<ForeignKeyInfo>,
    cached_at: std::time::Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SearchMode {
    Everything,
    QuickOpen,
    ConsoleTabs,
    PanelTabs,
}

#[derive(Clone)]
enum SearchAction {
    ActivateConsoleTab(Uuid, usize),
    ActivatePanelTab(EntityId, usize, String),
    OpenFile(PathBuf),
    OpenTable(Uuid, TableInfo),
    OpenRoutine(Uuid, RoutineInfo),
    ConnectProfile(Uuid),
    SwitchTheme(String),
    ApplyLayout(String),
    InsertSql(String),
    RevealSection(WorkspaceSection),
    OpenSavedQuery(Uuid),
    SaveQuery,
    SaveQueryAs,
    FormatSql,
    RunQuery,
    NewConsole,
    NewConnection,
    OpenDesigner,
    GenerateUuid,
    ToggleShortcuts,
    ToggleDock(DockPlacement),
    CheckUpdates,
    OpenReleaseNotesModal,
    OpenDiagnosticsPanel,
}

#[derive(Clone)]
struct SearchCandidate {
    entry: PaletteEntry,
    action: SearchAction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CustomizeTab {
    Appearance,
    DataGrid,
    Fonts,
    Shortcuts,
    ThemeStudio,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ColorPickerTarget {
    ThemeField(&'static str),
    GridTypeColor(DataTypeCategory),
}

struct ActiveColorPicker {
    target: ColorPickerTarget,
    title: &'static str,
    hue: f32,
    sat: f32,
    light: f32,
    position: Point<Pixels>,
    hex_input: Entity<InputState>,
    _sub: Subscription,
}

#[derive(Clone)]
enum WorkspaceMenuTarget {
    QueryTab(usize),
    ExplorerConnection(Uuid),
    ExplorerTable(Uuid, TableInfo),
    ExplorerView(Uuid, TableInfo),
}

#[derive(Clone)]
struct WorkspaceContextMenu {
    position: Point<Pixels>,
    target: WorkspaceMenuTarget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolsSubTab {
    MicroTools,
    RhaiExtensions,
    Diagnostics,
}

pub struct KoshWorkspace {
    focus_handle: FocusHandle,
    manager: Arc<ConnectionManager>,
    extensions: Arc<ExtensionHost>,
    diagnostics: Arc<DiagnosticsStore>,
    updater: Arc<AutoUpdater>,
    prefs: UiPreferences,
    keymap: KeymapConfig,
    recording_shortcut_id: Option<String>,
    theme: ResolvedKoshTheme,
    completion_snapshot: Arc<RwLock<CompletionSnapshot>>,
    completion_provider: Rc<KoshCompletionProvider>,

    // Connections & Introspection
    profiles: Vec<ConnectionProfile>,
    active_connection_id: Option<Uuid>,
    active_table_context: Option<(Uuid, Option<String>, String)>,
    catalogs: HashMap<Uuid, Arc<CatalogSnapshot>>,
    table_cache: HashMap<(Uuid, Option<String>, String), CachedTablePage>,
    loading_tabs: HashSet<Uuid>,
    connecting_ids: HashSet<Uuid>,
    expanded_nodes: HashSet<String>,
    explorer_filter: Entity<InputState>,
    explorer_scroll: ScrollHandle,
    explorer_row_positions: Rc<RefCell<HashMap<String, usize>>>,
    explorer_anim_gen: u64,

    // Query Tabs
    tabs: Vec<QueryTab>,
    active_tab_idx: usize,
    console_tab_scroll: ScrollHandle,
    tab_anim_gen: u64,

    // Native Docking Area & Dock Panels (react-dockable + DataGrip)
    dock_area: Entity<DockArea>,
    dock_panels: HashMap<&'static str, Arc<dyn PanelView>>,
    last_window_bounds: Option<PersistedWindowBounds>,
    layout_save_gen: u64,

    // Saved Queries
    saved_queries: Vec<SavedQuery>,
    save_query_modal: Option<SaveQueryModalState>,

    // Inspector & DDL (syntax-highlighted + collapsible scopes)
    inspector_cell: Option<CellInspectorState>,
    inspector_input: Entity<InputState>,
    inspector_json_mode: bool,
    inspector_collapsed_scopes: HashSet<String>,
    syncing_inspector: bool,
    ddl_editor: Entity<InputState>,
    ddl_fold_mode: bool,
    ddl_collapsed_scopes: HashSet<String>,
    wrap_fold_lines: bool,

    // Appearance, Fonts & Theme Studio
    customize_tab: CustomizeTab,
    expanded_type_style_cat: Option<DataTypeCategory>,
    fonts_preloaded: bool,
    available_fonts: Vec<String>,
    font_filter_input: Entity<InputState>,
    theme_creator: ThemeCreatorState,
    ui_font_size_slider: Entity<SliderState>,
    font_size_slider: Entity<SliderState>,
    row_height_slider: Entity<SliderState>,
    radius_slider: Entity<SliderState>,
    panel_gap_slider: Entity<SliderState>,
    opacity_slider: Entity<SliderState>,
    blur_slider: Entity<SliderState>,
    focus_width_slider: Entity<SliderState>,
    page_size_slider: Entity<SliderState>,
    timeout_slider: Entity<SliderState>,
    history_limit_slider: Entity<SliderState>,
    ui_scale_slider: Entity<SliderState>,
    needs_backdrop_sync: bool,

    // Built-in Micro-Tools, Pure-Rust Rhai Console & Diagnostics
    tools_subtab: ToolsSubTab,
    tool_input: Entity<InputState>,
    tool_output: String,
    tool_format_mode: AutoFormatMode,
    tool_format_badge: String,
    tool_format_ok: bool,
    tool_uuid: String,
    tool_epoch: String,
    tool_iso: String,
    script_console_input: Entity<InputState>,
    script_output_log: String,
    ext_create_name_input: Entity<InputState>,
    ext_install_source_input: Entity<InputState>,

    // Non-macOS fallback menu bar + Search & Modals
    #[cfg(not(target_os = "macos"))]
    non_mac_menu_bar: Entity<kosh_ui::menu::AppMenuBar>,
    show_search_everywhere: bool,
    search_mode: SearchMode,
    search_input: Entity<InputState>,
    search_scroll: ScrollHandle,
    search_selected_idx: usize,
    cached_workspace_files: Vec<PathBuf>,
    cached_workspace_files_at: Option<std::time::Instant>,
    cached_search_results: Vec<SearchCandidate>,
    show_hidden_connections: bool,
    hovered_connection_id: Option<Uuid>,
    show_shortcuts_modal: bool,
    show_updates_modal: bool,
    available_release: Option<ReleaseInfo>,
    post_update_notes_modal: Option<PostUpdateNotes>,
    crash_report_modal: Option<CrashReport>,
    connection_modal: Option<ConnectionModalState>,
    table_designer_modal: Option<TableDesignerModalState>,
    commit_diff_modal: Option<Vec<String>>,
    context_menu: Option<WorkspaceContextMenu>,
    color_picker: Option<ActiveColorPicker>,
    previous_focus: Option<FocusHandle>,

    // Metrics & History
    history: Vec<HistoryEntry>,
    status_notice: String,
    rss_mb: f64,
    _subscriptions: Vec<Subscription>,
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
        if !kosh_ui_assets::BUNDLED_UI_FONTS.contains(&prefs.ui_font_family.as_str())
            && !kosh_ui_assets::BUNDLED_MONO_FONTS.contains(&prefs.ui_font_family.as_str())
        {
            prefs.ui_font_family = "IBM Plex Sans".to_string();
        }
        if !kosh_ui_assets::BUNDLED_MONO_FONTS.contains(&prefs.mono_font_family.as_str()) {
            prefs.mono_font_family = "Lilex".to_string();
        }
        if prefs.ui_scale <= 0.1 {
            prefs.ui_scale = 1.0;
        }
        let keymap = extensions.load_keymap();
        cx.set_global(GlobalKeymap(keymap.clone()));
        let theme_spec = extensions.theme_by_id(&prefs.active_theme_id);
        apply_theme_and_prefs(&theme_spec, &prefs, cx);
        let theme = ResolvedKoshTheme::from_spec_with_opacity(
            theme_spec.clone(),
            prefs.background_opacity,
        );

        let mut profiles = load_saved_profiles(extensions.config_dir());
        if profiles.is_empty() {
            let demo_sqlite_path = extensions.config_dir().join("kosh_sample_playground.sqlite");
            let mut sqlite_demo =
                ConnectionProfile::new("Kosh Sample SQLite", EngineKind::Sqlite);
            sqlite_demo.file_path = Some(demo_sqlite_path.to_string_lossy().to_string());
            sqlite_demo.database = demo_sqlite_path.to_string_lossy().to_string();
            sqlite_demo
                .options
                .insert("seed_sample".to_string(), "true".to_string());

            let demo_duckdb_path = extensions.config_dir().join("kosh_analytics.duckdb");
            let mut duck_demo = ConnectionProfile::new("Kosh Analytics DuckDB", EngineKind::DuckDb);
            duck_demo.file_path = Some(demo_duckdb_path.to_string_lossy().to_string());
            duck_demo.database = demo_duckdb_path.to_string_lossy().to_string();
            profiles = vec![sqlite_demo, duck_demo];
            save_profiles(extensions.config_dir(), &profiles);
        }

        for drv in extensions.external_drivers() {
            manager.register_external_driver(drv);
        }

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

        let explorer_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter objects...")
                .clean_on_escape()
        });
        let inspector_input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("json")
                .line_number(true)
                .default_value("// Select a cell in the Data Grid to inspect, edit, or view FK links.")
        });
        let ddl_editor = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("sql")
                .line_number(true)
                .default_value("-- Select any Table, View, or Routine in Explorer to inspect its DDL.")
        });
        let script_console_input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor("text")
                .line_number(true)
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
                .line_number(true)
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
        for f in kosh_ui_assets::BUNDLED_UI_FONTS
            .iter()
            .chain(kosh_ui_assets::BUNDLED_MONO_FONTS.iter())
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

        let mut subs = Vec::new();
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
        subs.push(cx.subscribe_in(&search_input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.search_selected_idx = 0;
                this.search_scroll.set_offset(Point::default());
                this.refresh_search_results(cx);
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
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| {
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
        let sections = [
            WorkspaceSection::Explorer,
            WorkspaceSection::QueryEditor,
            WorkspaceSection::DataGrid,
            WorkspaceSection::Plan,
            WorkspaceSection::SqlDiff,
            WorkspaceSection::History,
            WorkspaceSection::Inspector,
            WorkspaceSection::Ddl,
            WorkspaceSection::Customize,
            WorkspaceSection::Tools,
        ];
        let mut dock_panels: HashMap<&'static str, Arc<dyn PanelView>> = HashMap::new();
        for sec in sections {
            let panel = cx.new(|cx| WorkspaceDockPanel::new(sec, ws_weak.clone(), cx));
            let reg_panel = panel.clone();
            kosh_ui::dock::register_panel(cx, sec.panel_id_name(), move |_, _, _, _, _| {
                Box::new(reg_panel.clone())
            });
            let legacy_name = sec.panel_id_name().replacen("Kosh", "DBSutra", 1);
            let reg_legacy = panel.clone();
            kosh_ui::dock::register_panel(cx, &legacy_name, move |_, _, _, _, _| {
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
                dock_state_contains_required_panels(
                    state,
                    &[WorkspaceSection::QueryEditor.panel_id_name()],
                )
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

        let last_window_bounds = Some(PersistedWindowBounds::from(window.window_bounds()));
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
            |this, _, ev: &kosh_ui::dock::DockEvent, window, cx| {
                if matches!(ev, kosh_ui::dock::DockEvent::LayoutChanged) {
                    this.schedule_layout_save(window, cx);
                }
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

        let saved_queries = load_saved_queries(extensions.config_dir());
        let initial_probe = {
            let raw = tool_input.read(cx).value().to_string();
            auto_format_text(&raw, AutoFormatMode::Auto)
        };

        let prev_crash = diagnostics.take_previous_crash();
        let post_update_notes = updater.check_post_update_notes();
        let auto_check_on_launch = prefs.auto_check_updates;

        let max_history_limit = prefs.max_history_entries;
        let now = chrono::Utc::now();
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
            active_connection_id: initial_conn_id,
            active_table_context: None,
            catalogs: load_initial_cached_catalogs(extensions.config_dir(), initial_conn_id),
            table_cache: HashMap::new(),
            loading_tabs: HashSet::new(),
            connecting_ids: HashSet::new(),
            expanded_nodes: HashSet::new(),
            explorer_filter,
            explorer_scroll: ScrollHandle::new(),
            explorer_row_positions: Rc::new(RefCell::new(HashMap::new())),
            explorer_anim_gen: 0,
            tabs: vec![tab1],
            active_tab_idx: 0,
            console_tab_scroll: ScrollHandle::new(),
            tab_anim_gen: 0,
            dock_area,
            dock_panels,
            last_window_bounds,
            layout_save_gen: 0,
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
            customize_tab: CustomizeTab::Appearance,
            expanded_type_style_cat: None,
            fonts_preloaded: false,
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
            non_mac_menu_bar: kosh_ui::menu::AppMenuBar::new(window, cx),
            show_search_everywhere: false,
            search_mode: SearchMode::Everything,
            search_input,
            search_scroll: ScrollHandle::new(),
            search_selected_idx: 0,
            cached_workspace_files: Vec::new(),
            cached_workspace_files_at: None,
            cached_search_results: Vec::new(),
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
            context_menu: None,
            color_picker: None,
            previous_focus: None,
            history: load_history(extensions.config_dir(), max_history_limit),
            status_notice: "Connecting to Kosh Sample SQLite...".to_string(),
            rss_mb: read_process_rss_mb(),
            _subscriptions: subs,
        };

        ws.expanded_nodes.insert("exp:saved-queries".to_string());
        if let Some(id) = initial_conn_id {
            ws.expanded_nodes.insert(format!("conn:{id}"));
            if ws.prefs.explorer_detailed {
                ws.expand_default_detailed_nodes(id);
            }
            let is_sample_sqlite = ws
                .profiles
                .iter()
                .find(|p| p.id == id)
                .is_some_and(|p| p.engine == EngineKind::Sqlite && p.name.contains("Sample"));
            ws.connect_profile(id, is_sample_sqlite, window, cx);
        }

        if auto_check_on_launch {
            ws.schedule_background_update_check(window, cx);
        }
        if saved_layout.is_none() {
            ws.schedule_layout_save(window, cx);
        }

        ws
    }

    fn apply_layout_to_dock_area(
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
            match preset {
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
                    let root = DockItem::h_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::Explorer)], &weak, window, cx)
                                .size(px(250.0)),
                            center_right,
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(root, window, cx);
                }
                "side-by-side" => {
                    let root = DockItem::h_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::Explorer)], &weak, window, cx)
                                .size(px(240.0)),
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
                            DockItem::tabs(
                                vec![p(WorkspaceSection::Inspector), p(WorkspaceSection::Customize)],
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
                    area.set_center(root, window, cx);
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
                    let root = DockItem::h_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::Explorer)], &weak, window, cx)
                                .size(px(250.0)),
                            main_v,
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(root, window, cx);
                }
                _ => {
                    // "datagrip-studio" default: every panel lives in the dockable center Split tree so ALL panels (including Explorer) can be dragged, split, stacked, or re-docked anywhere.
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
                    let root = DockItem::h_split(
                        vec![
                            DockItem::tabs(vec![p(WorkspaceSection::Explorer)], &weak, window, cx)
                                .size(px(255.0)),
                            middle_v,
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
                            .size(px(330.0)),
                        ],
                        &weak,
                        window,
                        cx,
                    );
                    area.set_center(root, window, cx);
                }
            }
        });
    }

    fn capture_layout_snapshot(&self, window: Option<&Window>, cx: &App) -> WorkspaceLayoutSnapshot {
        let window_bounds = window
            .map(|w| PersistedWindowBounds::from(w.window_bounds()))
            .or(self.last_window_bounds);
        let dock_area = Some(self.dock_area.read(cx).dump(cx));
        WorkspaceLayoutSnapshot {
            version: crate::layout_state::WORKSPACE_LAYOUT_VERSION,
            window_bounds,
            dock_area,
        }
    }

    fn persist_workspace_layout_now(&mut self, window: Option<&Window>, cx: &App) {
        if let Some(w) = window {
            self.last_window_bounds = Some(PersistedWindowBounds::from(w.window_bounds()));
        }
        let snap = self.capture_layout_snapshot(window, cx);
        let _ = save_workspace_layout(self.extensions.config_dir(), &snap);
    }

    fn schedule_layout_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout_save_gen = self.layout_save_gen.wrapping_add(1);
        let gen_token = self.layout_save_gen;
        cx.spawn_in(window, async move |this, cx| {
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
        self.prefs.layout_preset = preset.to_string();
        Self::apply_layout_to_dock_area(&self.dock_area, &self.dock_panels, preset, window, cx);
        self.dock_area.update(cx, |area, cx| {
            area.focus_panel_by_name(WorkspaceSection::QueryEditor.panel_id_name(), window, cx);
        });
        let _ = self.extensions.save_preferences(&self.prefs);
        self.persist_workspace_layout_now(Some(window), cx);
        self.status_notice = format!("Workspace layout: {preset}");
        cx.notify();
    }

    fn preferred_siblings_for(section: WorkspaceSection) -> &'static [&'static str] {
        match section {
            WorkspaceSection::Explorer => const { &[WorkspaceSection::Explorer.panel_id_name()] },
            WorkspaceSection::QueryEditor => const {
                &[
                    WorkspaceSection::QueryEditor.panel_id_name(),
                    WorkspaceSection::Ddl.panel_id_name(),
                    WorkspaceSection::Tools.panel_id_name(),
                ]
            },
            WorkspaceSection::DataGrid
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

    pub fn reveal_section(&self, section: WorkspaceSection, window: &mut Window, cx: &mut Context<Self>) {
        let name = section.panel_id_name();
        let panel = self.dock_panels.get(name).cloned();
        let siblings = Self::preferred_siblings_for(section);
        self.dock_area.update(cx, |area, cx| {
            if !area.focus_panel_by_name(name, window, cx)
                && let Some(panel) = panel
            {
                area.add_panel_with_preferred_siblings(panel, siblings, window, cx);
                area.focus_panel_by_name(name, window, cx);
            }
        });
        if matches!(section, WorkspaceSection::QueryEditor | WorkspaceSection::DataGrid)
            && let Some(h) = self.section_focus_handle(section, cx)
        {
            h.focus(window);
        }
    }

    pub fn reveal_section_preserving_focus(
        &self,
        section: WorkspaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = section.panel_id_name();
        let panel = self.dock_panels.get(name).cloned();
        let siblings = Self::preferred_siblings_for(section);
        let prev_focus = window.focused(cx);
        self.dock_area.update(cx, |area, cx| {
            if !area.reveal_panel_preserving_focus(name, window, cx)
                && let Some(panel) = panel
            {
                area.add_panel_with_preferred_siblings(panel, siblings, window, cx);
                area.reveal_panel_preserving_focus(name, window, cx);
            }
        });
        if let Some(prev) = prev_focus {
            window.focus(&prev);
        }
    }

    pub fn section_focus_handle(&self, section: WorkspaceSection, cx: &App) -> Option<FocusHandle> {
        match section {
            WorkspaceSection::QueryEditor => {
                self.tabs.get(self.active_tab_idx).map(|t| t.editor.focus_handle(cx))
            }
            WorkspaceSection::DataGrid => {
                self.tabs.get(self.active_tab_idx).map(|t| t.grid.focus_handle(cx))
            }
            WorkspaceSection::Inspector => Some(self.inspector_input.focus_handle(cx)),
            WorkspaceSection::Ddl => Some(self.ddl_editor.focus_handle(cx)),
            _ => None,
        }
    }

    pub fn panel_dynamic_title(&self, section: WorkspaceSection, cx: &App) -> String {
        match section {
            WorkspaceSection::SqlDiff => {
                let n = self
                    .tabs
                    .get(self.active_tab_idx)
                    .map(|t| t.grid.read(cx).staged_change_count())
                    .unwrap_or(0);
                if n > 0 {
                    format!("SQL Diff ({n})")
                } else {
                    "SQL Diff".to_string()
                }
            }
            WorkspaceSection::History => format!("History ({})", self.history.len()),
            _ => section.title_label().to_string(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_tab(
        title: impl Into<String>,
        connection_id: Option<Uuid>,
        engine: EngineKind,
        initial_sql: &str,
        theme: &ResolvedKoshTheme,
        prefs: &UiPreferences,
        completion_provider: &Rc<KoshCompletionProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> QueryTab {
        let lang = match engine.query_language() {
            kosh_core::QueryLanguage::Sql => "sql",
            kosh_core::QueryLanguage::MongoJson => "json",
            kosh_core::QueryLanguage::RedisCommand => "plaintext",
        };
        let editor = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .code_editor(lang)
                .line_number(prefs.show_line_numbers)
                .searchable(true)
                .tab_size(TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .default_value(initial_sql.to_string());
            state.lsp.completion_provider = Some(completion_provider.clone());
            state
        });

        let grid = cx.new(|cx| {
            DataGridView::new(
                engine.clone(),
                GridMetricsConfig {
                    theme: theme.clone(),
                    row_height: prefs.grid_row_height,
                    show_null_badges: prefs.show_null_badges,
                    pin_serial_column: prefs.pin_serial_column,
                    show_column_types: prefs.show_column_types,
                    type_styles: prefs.grid_type_styles.clone(),
                },
                window,
                cx,
            )
        });

        let tab_id = Uuid::new_v4();
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&editor, window, move |this, ed, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => {
                    let text = ed.read(cx).value();
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        let diag = validate_query_syntax(&tab.engine, text.as_str());
                        tab.diagnostic = diag.summary;
                        tab.diagnostic_ok = diag.valid;
                        tab.dirty = text.as_str() != tab.saved_snapshot;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { secondary: true } => {
                    this.run_active_query(window, cx);
                }
                _ => {}
            }
        }));

        subs.push(cx.subscribe_in(&grid, window, |this, _, ev: &DataGridEvent, window, cx| {
            match ev {
                DataGridEvent::InspectCell {
                    coord,
                    column_name,
                    data_type,
                    value,
                } => {
                    let edit_text = match value {
                        Value::Json(j) => serde_json::from_str::<serde_json::Value>(j.as_ref())
                            .and_then(|v| serde_json::to_string_pretty(&v))
                            .unwrap_or_else(|_| value.as_edit_string()),
                        other => other.as_edit_string(),
                    };
                    let is_json = matches!(value, Value::Json(_))
                        || ((edit_text.trim_start().starts_with('{')
                            || edit_text.trim_start().starts_with('['))
                            && serde_json::from_str::<serde_json::Value>(&edit_text).is_ok());
                    this.inspector_cell = Some(CellInspectorState {
                        coord: *coord,
                        column_name: column_name.clone(),
                        data_type: data_type.clone(),
                        raw_value: value.clone(),
                    });
                    this.inspector_json_mode = is_json;
                    this.inspector_collapsed_scopes.clear();
                    this.syncing_inspector = true;
                    this.inspector_input.update(cx, |ed, cx| {
                        ed.set_value(edit_text, window, cx);
                    });
                    this.syncing_inspector = false;
                    // Keep keyboard focus cleanly inside DataGrid so navigation & inline editing continue without interruption.
                    this.reveal_section_preserving_focus(WorkspaceSection::Inspector, window, cx);
                    cx.notify();
                }
                DataGridEvent::CommitSql(stmts) => {
                    this.commit_diff_modal = Some(stmts.clone());
                    cx.notify();
                }
                DataGridEvent::StatusNotice(msg) => {
                    this.status_notice = msg.clone();
                    cx.notify();
                }
                DataGridEvent::NavigateForeignKey { fk, value } => {
                    this.navigate_foreign_key(fk.clone(), value.clone(), window, cx);
                }
                DataGridEvent::RefreshRequested => {
                    this.run_active_query(window, cx);
                }
                DataGridEvent::PageRequested(delta) => {
                    this.status_notice = if *delta > 0 {
                        "Tip: increase Page Limit slider in UI Studio or use OFFSET in SQL.".to_string()
                    } else {
                        "At beginning of result set.".to_string()
                    };
                    cx.notify();
                }
                DataGridEvent::PinSerialChanged(pinned) => {
                    this.prefs.pin_serial_column = *pinned;
                    this.status_notice = if *pinned {
                        "Pinned Sl. No. (#) column to left edge.".to_string()
                    } else {
                        "Unpinned Sl. No. (#) column (scrolls with grid).".to_string()
                    };
                    this.apply_preferences(cx);
                }
                DataGridEvent::ShowColumnTypesChanged(show) => {
                    this.prefs.show_column_types = *show;
                    this.status_notice = if *show {
                        "Showing column data types in Data Grid headers.".to_string()
                    } else {
                        "Hid column data types from Data Grid headers.".to_string()
                    };
                    this.apply_preferences(cx);
                }
                DataGridEvent::OpenTypeStyleConfig => {
                    this.customize_tab = CustomizeTab::DataGrid;
                    this.reveal_section(WorkspaceSection::Customize, window, cx);
                    cx.notify();
                }
            }
        }));

        let diag = validate_query_syntax(&engine, initial_sql);
        QueryTab {
            id: tab_id,
            title: title.into(),
            connection_id,
            table_context: None,
            file_path: None,
            saved_query_id: None,
            saved_snapshot: initial_sql.to_string(),
            dirty: false,
            engine,
            editor,
            grid,
            explain_text: String::new(),
            diagnostic: diag.summary,
            diagnostic_ok: diag.valid,
            last_error: None,
            _subs: subs,
        }
    }

    fn fks_for_result(&self, conn_id: Uuid, res: &kosh_core::QueryResult) -> Vec<ForeignKeyInfo> {
        let Some(cat) = self.catalogs.get(&conn_id) else {
            return Vec::new();
        };
        if let Some(src) = &res.source_table
            && let Some(t) = cat.find_table(src.schema.as_deref(), &src.name)
        {
            return t.foreign_keys.clone();
        }
        // Heuristic fallback for SELECT/JOIN queries: match unique FK column names when exact table matches
        if let Some((_, schema, tbl_name)) = &self.active_table_context
            && let Some(t) = cat.find_table(schema.as_deref(), tbl_name)
        {
            return t.foreign_keys.clone();
        }
        let mut inferred = Vec::new();
        for (_, t) in cat.all_tables() {
            for fk in &t.foreign_keys {
                if res.columns.iter().any(|c| c.name.eq_ignore_ascii_case(&fk.column))
                    && !inferred.iter().any(|f: &ForeignKeyInfo| f.column == fk.column)
                {
                    inferred.push(fk.clone());
                }
            }
        }
        inferred
    }

    fn navigate_foreign_key(
        &mut self,
        fk: ForeignKeyInfo,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = format!("{}={}", fk.ref_table, value.display_inline(18));
        self.navigate_to_table_with_values(
            None,
            fk.ref_schema,
            fk.ref_table,
            fk.ref_column,
            vec![value],
            Some(label),
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn navigate_to_table_with_values(
        &mut self,
        explicit_conn_id: Option<Uuid>,
        target_schema: Option<String>,
        target_table: String,
        filter_col: String,
        values: Vec<Value>,
        custom_title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conn_id) = explicit_conn_id
            .or_else(|| self.tabs.get(self.active_tab_idx).and_then(|t| t.connection_id))
            .or(self.active_connection_id)
        else {
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            return;
        };

        let engine = session.engine().clone();
        let ref_table = engine.quote_table_ref(target_schema.as_deref(), &target_table);
        let ref_col = engine.quote_identifier(&filter_col);
        let limit = self.prefs.page_size;
        let sql = match build_fk_where_clause(&ref_col, &values) {
            Some(cond) => format!("SELECT * FROM {ref_table} WHERE {cond} LIMIT {limit};"),
            None => format!("SELECT * FROM {ref_table} LIMIT {limit};"),
        };

        let title = custom_title.unwrap_or_else(|| {
            if values.len() == 1 {
                format!("{target_table}={}", values[0].display_inline(16))
            } else if values.len() > 1 {
                format!("{target_table} ({} matches)", values.len())
            } else {
                target_table.clone()
            }
        });

        let mut new_tab = Self::build_tab(
            title,
            Some(conn_id),
            engine.clone(),
            &sql,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        new_tab.table_context = Some((conn_id, target_schema, target_table.clone()));
        self.tabs.push(new_tab);
        let ix = self.tabs.len() - 1;
        self.activate_console_tab(ix, true, window, cx);
        self.status_notice = format!("Navigating relation -> {target_table}.{filter_col}");
        self.run_active_query(window, cx);
    }

    fn apply_preferences(&mut self, cx: &mut Context<Self>) {
        let spec = self.extensions.theme_by_id(&self.prefs.active_theme_id);
        apply_theme_and_prefs(&spec, &self.prefs, cx);
        self.theme = ResolvedKoshTheme::from_spec_with_opacity(spec, self.prefs.background_opacity);
        self.sync_grid_prefs(cx);
        let _ = self.extensions.save_preferences(&self.prefs);
        cx.notify();
    }

    fn preview_theme_creator_live(&mut self, cx: &mut Context<Self>) {
        let base = self.extensions.theme_by_id(&self.prefs.active_theme_id);
        let spec = self.theme_creator.to_spec(&base, cx);
        apply_theme_and_prefs(&spec, &self.prefs, cx);
        self.theme = ResolvedKoshTheme::from_spec_with_opacity(spec, self.prefs.background_opacity);
        self.sync_grid_prefs(cx);
        cx.notify();
    }

    fn save_theme_creator_pack(&mut self, cx: &mut Context<Self>) {
        let base = self.extensions.theme_by_id(&self.prefs.active_theme_id);
        let spec = self.theme_creator.to_spec(&base, cx);
        match self.extensions.save_custom_theme(&spec) {
            Ok(dir) => {
                self.prefs.active_theme_id = spec.id.clone();
                self.apply_preferences(cx);
                self.status_notice = format!("Saved custom theme to {}", dir.display());
            }
            Err(err) => {
                self.status_notice = format!("Theme save failed: {err:#}");
            }
        }
        cx.notify();
    }

    fn sync_grid_prefs(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let theme = self.theme.clone();
            let row_h = self.prefs.grid_row_height;
            let show_null = self.prefs.show_null_badges;
            let pin_serial = self.prefs.pin_serial_column;
            let show_types = self.prefs.show_column_types;
            let type_styles = self.prefs.grid_type_styles.clone();
            tab.grid.update(cx, |g, cx| {
                g.set_theme_and_metrics(
                    GridMetricsConfig {
                        theme,
                        row_height: row_h,
                        show_null_badges: show_null,
                        pin_serial_column: pin_serial,
                        show_column_types: show_types,
                        type_styles,
                    },
                    cx,
                );
            });
        }
    }

    fn record_history_entry(&mut self, entry: HistoryEntry) {
        let limit = self.prefs.max_history_entries.clamp(1, 5000);
        self.history.insert(0, entry);
        self.history.truncate(limit);
        save_history(self.extensions.config_dir(), &self.history, limit);
    }

    fn select_theme(&mut self, theme_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.active_theme_id = theme_id.to_string();
        let spec = self.extensions.theme_by_id(theme_id);
        self.theme_creator.load_from_spec(&spec, window, cx);
        self.apply_preferences(cx);
    }

    fn select_ui_font(&mut self, font_name: &str, cx: &mut Context<Self>) {
        kosh_ui_assets::Assets::ensure_font_family_registered(font_name, cx);
        self.prefs.ui_font_family = font_name.to_string();
        self.prefs.fonts_customized = true;
        self.apply_preferences(cx);
    }

    fn select_mono_font(&mut self, font_name: &str, cx: &mut Context<Self>) {
        kosh_ui_assets::Assets::ensure_font_family_registered(font_name, cx);
        self.prefs.mono_font_family = font_name.to_string();
        self.prefs.fonts_customized = true;
        self.apply_preferences(cx);
    }

    fn ensure_all_fonts_registered(&mut self, cx: &mut Context<Self>) {
        if self.fonts_preloaded {
            return;
        }
        self.fonts_preloaded = true;
        for f in &self.available_fonts {
            kosh_ui_assets::Assets::ensure_font_family_registered(f, cx);
        }
    }

    fn ensure_catalog_loaded(&mut self, cid: Uuid) {
        if self.catalogs.contains_key(&cid) {
            return;
        }
        if let Some(cat) = load_single_cached_catalog(self.extensions.config_dir(), cid) {
            self.catalogs.insert(cid, cat);
        }
    }

    fn ensure_all_cached_catalogs_loaded(&mut self) {
        let dir = self.extensions.config_dir();
        let ids: Vec<Uuid> = self.profiles.iter().map(|p| p.id).collect();
        for cid in ids {
            if !self.catalogs.contains_key(&cid)
                && let Some(cat) = load_single_cached_catalog(dir, cid)
            {
                self.catalogs.insert(cid, cat);
            }
        }
    }

    fn sync_keymap(&mut self, cx: &mut Context<Self>) {
        cx.set_global(GlobalKeymap(self.keymap.clone()));
        let _ = self.extensions.save_keymap(&self.keymap);
        cx.notify();
    }

    fn sync_completion_context(&self) {
        let mut snap = self.completion_snapshot.write();
        if let Some(conn_id) = self.active_connection_id {
            if let Some(p) = self.profiles.iter().find(|p| p.id == conn_id) {
                snap.engine = p.engine.clone();
            }
            snap.catalog = self.catalogs.get(&conn_id).cloned();
        }
        snap.extra_snippets = self.extensions.snippets_for_autocomplete();
    }

    fn connect_profile(
        &mut self,
        profile_id: Uuid,
        run_active_tab_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.connecting_ids.contains(&profile_id) {
            return;
        }
        let Some(mut profile) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        if profile.query_timeout_secs == 0 {
            profile.query_timeout_secs = self.prefs.query_timeout_secs.max(5);
        }
        self.active_connection_id = Some(profile_id);
        self.connecting_ids.insert(profile_id);
        self.expanded_nodes.insert(format!("conn:{profile_id}"));
        self.status_notice = format!("Connecting to {}...", profile.name);
        set_diag_active_engine(Some(profile.engine.display_name()));
        record_diag_info("connect", format!("Connecting to {} ({})", profile.name, profile.engine.display_name()));
        cx.notify();

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mgr = manager.clone();
            let prof = profile.clone();
            let outcome = run_on_tokio(manager.runtime(), async move {
                let session = mgr.connect(&prof).await?;
                let catalog = session.introspect_catalog().await?;
                Ok::<_, anyhow::Error>(catalog)
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.connecting_ids.remove(&profile_id);
                match outcome {
                    Ok(catalog) => {
                        let summary_product = catalog.server_product.clone();
                        let summary_version = catalog.server_version.clone();
                        let arc_cat = Arc::new(catalog);
                        this.catalogs.insert(profile_id, arc_cat.clone());
                        save_single_cached_catalog(this.extensions.config_dir(), profile_id, &arc_cat);
                        if let Some(db) = arc_cat.databases.first() {
                            this.expanded_nodes.insert(format!("db:{profile_id}:{}", db.name));
                            if let Some(sc) = db.schemas.first() {
                                this.expanded_nodes
                                    .insert(format!("schema:{profile_id}:{}:{}", db.name, sc.name));
                            }
                        }
                        if this.prefs.explorer_detailed {
                            this.expand_default_detailed_nodes(profile_id);
                        }
                        this.sync_completion_context();
                        this.rss_mb = read_process_rss_mb();
                        this.status_notice = format!(
                            "Connected: {} ({} {})",
                            profile.name, summary_product, summary_version
                        );
                        if run_active_tab_after {
                            this.run_active_query(window, cx);
                        }
                    }
                    Err(err) => {
                        let summary = format!("Connection failed ({}): {err:#}", profile.name);
                        record_diag_error("connect", &summary, Some(&format!("{err:?}")));
                        this.status_notice = summary;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = tab.connection_id.or(self.active_connection_id);
        let Some(conn_id) = conn_id else {
            self.status_notice = "Select or connect to a database first.".to_string();
            cx.notify();
            return;
        };
        let Some(session) = self.manager.get_session(conn_id) else {
            self.connect_profile(conn_id, true, window, cx);
            return;
        };

        let sql = tab.editor.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let max_rows = self.prefs.page_size;
        let engine = session.engine().clone();
        self.loading_tabs.insert(tab_id);
        tab.grid.update(cx, |g, cx| g.set_loading(Some("Executing query...".to_string()), cx));
        self.status_notice = "Executing query...".to_string();
        cx.notify();

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sql_clone = sql.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                sess.execute(&sql_clone, max_rows).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_tabs.remove(&tab_id);
                this.rss_mb = read_process_rss_mb();
                let preview: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
                let short_preview: String = preview.chars().take(90).collect();
                let now = chrono::Local::now().format("%H:%M:%S").to_string();

                match res {
                    Ok(mut query_result) => {
                        if query_result.source_table.is_none()
                            && engine.query_language() == kosh_core::QueryLanguage::Sql
                        {
                            query_result.source_table = infer_single_source_table(&sql);
                        }
                        if let Some(tbl) = query_result.source_table.clone()
                            && !query_result.columns.iter().any(|c| c.is_primary_key)
                            && let Some(cat) = this.catalogs.get(&conn_id)
                            && let Some(tinfo) = cat.find_table(tbl.schema.as_deref(), &tbl.name)
                        {
                            for col in &mut query_result.columns {
                                if tinfo.columns.iter().any(|c| {
                                    c.is_primary_key && c.name.eq_ignore_ascii_case(&col.name)
                                }) {
                                    col.is_primary_key = true;
                                }
                            }
                        }

                        let elapsed = query_result.execution_time_ms;
                        let rows = query_result.grid.row_count;
                        let fks = this.fks_for_result(conn_id, &query_result);
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.last_error = None;
                            tab.grid.update(cx, |g, cx| {
                                g.set_loading(None, cx);
                                g.set_result_with_fks(engine.clone(), query_result, fks, cx);
                            });
                        }
                        this.record_history_entry(HistoryEntry {
                            timestamp: now,
                            engine: engine.short_badge().to_string(),
                            sql_preview: short_preview,
                            sql: sql.clone(),
                            duration_ms: elapsed,
                            rows,
                            ok: true,
                            error: None,
                        });
                        this.reveal_section(WorkspaceSection::DataGrid, window, cx);
                        this.status_notice = format!("Executed in {elapsed:.2} ms ({rows} rows)");
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.last_error = Some(msg.clone());
                            tab.grid.update(cx, |g, cx| g.set_loading(None, cx));
                        }
                        this.record_history_entry(HistoryEntry {
                            timestamp: now,
                            engine: engine.short_badge().to_string(),
                            sql_preview: short_preview,
                            sql: sql.clone(),
                            duration_ms: 0.0,
                            rows: 0,
                            ok: false,
                            error: Some(msg.clone()),
                        });
                        record_diag_error("query", format!("Query failed ({}): {msg}", engine.display_name()), None);
                        this.status_notice = format!("Query error: {msg}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn format_active_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let engine = tab.engine.clone();
            let raw = tab.editor.read(cx).value().to_string();
            let formatted = if engine.query_language() == kosh_core::QueryLanguage::MongoJson {
                let res = auto_format_text(&raw, AutoFormatMode::Auto);
                if res.ok { res.formatted } else { format_sql_pretty(&raw) }
            } else {
                format_sql_pretty(&raw)
            };
            tab.editor.update(cx, |ed, cx| {
                ed.set_value(formatted, window, cx);
            });
            self.status_notice = "Formatted query SQL / JSON.".to_string();
            cx.notify();
        }
    }

    fn save_active_query(&mut self, force_modal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_idx = self.active_tab_idx;
        let sql = tab.editor.read(cx).value().to_string();
        let existing_id = if force_modal { None } else { tab.saved_query_id };

        if let Some(qid) = existing_id
            && let Some(entry) = self.saved_queries.iter_mut().find(|q| q.id == qid)
        {
            entry.sql = sql.clone();
            entry.engine = tab.engine.clone();
            entry.connection_id = tab.connection_id;
            entry.updated_at = chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let name = entry.name.clone();
            let _ = save_saved_queries(self.extensions.config_dir(), &self.saved_queries);
            if let Some(tab) = self.tabs.get_mut(tab_idx) {
                tab.title = name.clone();
                tab.saved_snapshot = sql;
                tab.dirty = false;
            }
            self.status_notice = format!("Saved query \"{name}\".");
            cx.notify();
            return;
        }

        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let existing_entry = tab
            .saved_query_id
            .and_then(|id| self.saved_queries.iter().find(|q| q.id == id));
        let default_name = existing_entry
            .map(|q| q.name.clone())
            .unwrap_or_else(|| suggest_query_name(&sql, &tab.title));
        let default_folder = existing_entry
            .map(|q| q.folder.clone())
            .unwrap_or_else(|| "General".to_string());

        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Query name (e.g. Active Users Last 7d)")
                .default_value(default_name)
        });
        let folder_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Folder / Group (e.g. Analytics, Billing)")
                .default_value(default_folder)
        });
        let focus_target = name_input.clone();
        self.save_query_modal = Some(SaveQueryModalState {
            existing_id,
            tab_idx,
            name_input,
            folder_input,
        });
        focus_target.update(cx, |inp, cx| inp.focus(window, cx));
        cx.notify();
    }

    fn confirm_save_query_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.save_query_modal.take() else {
            return;
        };
        let raw_name = modal.name_input.read(cx).value().trim().to_string();
        let raw_folder = modal.folder_input.read(cx).value().trim().to_string();
        let tab_idx = modal.tab_idx.min(self.tabs.len().saturating_sub(1));
        let Some(tab) = self.tabs.get(tab_idx) else {
            self.close_all_modals(window, cx);
            return;
        };
        let sql = tab.editor.read(cx).value().to_string();
        let name = if raw_name.is_empty() {
            suggest_query_name(&sql, &tab.title)
        } else {
            raw_name
        };
        let folder = if raw_folder.is_empty() {
            "General".to_string()
        } else {
            raw_folder
        };
        let engine = tab.engine.clone();
        let connection_id = tab.connection_id;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

        let saved_id = if let Some(eid) = modal.existing_id
            && let Some(entry) = self.saved_queries.iter_mut().find(|q| q.id == eid)
        {
            entry.name = name.clone();
            entry.folder = folder;
            entry.engine = engine;
            entry.connection_id = connection_id;
            entry.sql = sql.clone();
            entry.updated_at = now;
            eid
        } else {
            let entry = SavedQuery {
                id: Uuid::new_v4(),
                name: name.clone(),
                folder,
                engine,
                connection_id,
                sql: sql.clone(),
                updated_at: now,
            };
            let id = entry.id;
            self.saved_queries.insert(0, entry);
            id
        };

        let _ = save_saved_queries(self.extensions.config_dir(), &self.saved_queries);
        if let Some(tab) = self.tabs.get_mut(tab_idx) {
            tab.saved_query_id = Some(saved_id);
            tab.title = name.clone();
            tab.saved_snapshot = sql;
            tab.dirty = false;
        }
        self.expanded_nodes.insert("exp:saved-queries".to_string());
        self.status_notice = format!("Saved query \"{name}\".");
        if let Some(prev) = self.previous_focus.take() {
            prev.focus(window);
        }
        cx.notify();
    }

    fn open_saved_query_in_tab(&mut self, query_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = self.saved_queries.iter().find(|q| q.id == query_id).cloned() else {
            return;
        };
        if let Some(existing_ix) = self.tabs.iter().position(|t| t.saved_query_id == Some(q.id)) {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(existing_ix, true, window, cx);
            self.status_notice = format!("Focused saved query \"{}\".", q.name);
            cx.notify();
            return;
        }

        let conn_id = q
            .connection_id
            .filter(|cid| self.profiles.iter().any(|p| p.id == *cid))
            .or(self.active_connection_id);
        let mut tab = Self::build_tab(
            q.name.clone(),
            conn_id,
            q.engine.clone(),
            &q.sql,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        tab.saved_query_id = Some(q.id);
        tab.saved_snapshot = q.sql.clone();
        tab.dirty = false;
        self.tabs.push(tab);
        let ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(ix, true, window, cx);
        self.status_notice = format!("Opened saved query \"{}\".", q.name);
        cx.notify();
    }

    fn delete_saved_query(&mut self, query_id: Uuid, cx: &mut Context<Self>) {
        let Some(pos) = self.saved_queries.iter().position(|q| q.id == query_id) else {
            return;
        };
        let removed = self.saved_queries.remove(pos);
        for tab in &mut self.tabs {
            if tab.saved_query_id == Some(query_id) {
                tab.saved_query_id = None;
                tab.dirty = true;
            }
        }
        let _ = save_saved_queries(self.extensions.config_dir(), &self.saved_queries);
        self.status_notice = format!("Deleted saved query \"{}\".", removed.name);
        cx.notify();
    }

    fn run_tool_formatter(&mut self, mode: AutoFormatMode, window: &mut Window, cx: &mut Context<Self>) {
        self.tool_format_mode = mode;
        let raw = self.tool_input.read(cx).value().to_string();
        let outcome = auto_format_text(&raw, mode);
        self.tool_format_badge = outcome.detected_label.to_string();
        self.tool_format_ok = outcome.ok;
        self.tool_output = outcome.summary.clone();
        if outcome.ok {
            self.tool_input.update(cx, |ed, cx| {
                ed.set_value(outcome.formatted, window, cx);
            });
        }
        self.status_notice = outcome.summary;
        cx.notify();
    }

    fn explain_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = tab.connection_id.or(self.active_connection_id);
        let Some(session) = conn_id.and_then(|id| self.manager.get_session(id)) else {
            self.status_notice = "Connect to a database first before running Explain.".to_string();
            cx.notify();
            return;
        };
        let raw_sql = tab.editor.read(cx).value().to_string();
        let stmt = extract_first_statement(&raw_sql);
        if stmt.is_empty() {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.explain_text =
                    "-- Empty SQL buffer. Write a query to inspect its execution plan."
                        .to_string();
            }
            self.status_notice = "Write a SQL query first to explain.".to_string();
            self.reveal_section(WorkspaceSection::Plan, window, cx);
            cx.notify();
            return;
        }
        self.status_notice = "Generating execution plan...".to_string();
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let plan =
                run_on_tokio(manager.runtime(), async move { sess.explain(&stmt).await }).await;

            let _ = this.update_in(cx, |this, window, cx| {
                let ok = plan.is_ok();
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.explain_text = match plan {
                        Ok(txt) => txt,
                        Err(e) => format!("Explain failed: {e:#}"),
                    };
                }
                this.status_notice = if ok {
                    "Execution plan updated.".to_string()
                } else {
                    "Execution plan error (see Plan panel).".to_string()
                };
                this.reveal_section(WorkspaceSection::Plan, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn animate_scroll_handle_to_child(
        &mut self,
        is_console_tab: bool,
        target_child_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let gen_val = if is_console_tab {
            self.tab_anim_gen = self.tab_anim_gen.wrapping_add(1);
            self.tab_anim_gen
        } else {
            self.explorer_anim_gen = self.explorer_anim_gen.wrapping_add(1);
            self.explorer_anim_gen
        };
        let handle = if is_console_tab {
            self.console_tab_scroll.clone()
        } else {
            self.explorer_scroll.clone()
        };

        cx.spawn_in(window, async move |this, cx| {
            // Allow one paint pass so newly created tabs or expanded Explorer rows register bounds.
            if handle.bounds_for_item(target_child_ix).is_none() {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
            }
            let metrics = cx.update(|_, _| {
                let vp = handle.bounds();
                let item = handle.bounds_for_item(target_child_ix)?;
                let max_off = handle.max_offset();
                let cur = handle.offset();
                if is_console_tab {
                    let cur_x = f32::from(cur.x);
                    let min_x = -f32::from(max_off.width).max(0.0);
                    let vp_l = f32::from(vp.left());
                    let vp_r = f32::from(vp.right());
                    let item_l = f32::from(item.left()) + cur_x;
                    let item_r = f32::from(item.right()) + cur_x;
                    let pad = 16.0;
                    let target_x = if item_l < vp_l + pad {
                        (cur_x + (vp_l + pad - item_l)).clamp(min_x, 0.0)
                    } else if item_r > vp_r - pad {
                        (cur_x - (item_r - (vp_r - pad))).clamp(min_x, 0.0)
                    } else {
                        cur_x
                    };
                    Some((cur_x, target_x))
                } else {
                    let cur_y = f32::from(cur.y);
                    let min_y = -f32::from(max_off.height).max(0.0);
                    let vp_t = f32::from(vp.top());
                    let vp_b = f32::from(vp.bottom());
                    let item_t = f32::from(item.top()) + cur_y;
                    let item_b = f32::from(item.bottom()) + cur_y;
                    let pad = 12.0;
                    let target_y = if item_t < vp_t + pad || item_b > vp_b - pad {
                        let vp_mid = (vp_t + vp_b) * 0.5;
                        let item_mid = (f32::from(item.top()) + f32::from(item.bottom())) * 0.5;
                        (vp_mid - item_mid).clamp(min_y, 0.0)
                    } else {
                        cur_y
                    };
                    Some((cur_y, target_y))
                }
            });

            let Ok(Some((start, end))) = metrics else {
                return;
            };
            if (end - start).abs() < 1.0 {
                return;
            }

            const FRAMES: usize = 12;
            for step in 1..=FRAMES {
                cx.background_executor()
                    .timer(Duration::from_millis(14))
                    .await;
                let t = step as f32 / FRAMES as f32;
                let eased = 1.0 - (1.0 - t).powi(3);
                let val = start + (end - start) * eased;
                let keep_going = cx.update(|_, cx| {
                    let still_current = this
                        .read_with(cx, |ws, _| {
                            if is_console_tab {
                                ws.tab_anim_gen == gen_val
                            } else {
                                ws.explorer_anim_gen == gen_val
                            }
                        })
                        .unwrap_or(false);
                    if !still_current {
                        return false;
                    }
                    let mut off = handle.offset();
                    if is_console_tab {
                        off.x = px(val);
                    } else {
                        off.y = px(val);
                    }
                    handle.set_offset(off);
                    let _ = this.update(cx, |_, cx| cx.notify());
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn animate_explorer_to_context(
        &mut self,
        conn_id: Option<Uuid>,
        table_ctx: Option<&(Uuid, Option<String>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cid) = conn_id {
            self.expanded_nodes.insert(format!("conn:{cid}"));
            if self.prefs.explorer_detailed
                && let Some((_, sc_opt, tn)) = table_ctx
                && let Some(cat) = self.catalogs.get(&cid).cloned()
            {
                let engine = self
                    .profiles
                    .iter()
                    .find(|p| p.id == cid)
                    .map(|p| p.engine.clone())
                    .unwrap_or(EngineKind::PostgreSql);
                let uses_schemas = matches!(
                    engine,
                    EngineKind::PostgreSql | EngineKind::DuckDb | EngineKind::SqlServer | EngineKind::Sqlite | EngineKind::LibSql
                );
                self.expanded_nodes.insert(format!("det:{cid}:dbs"));
                for db in &cat.databases {
                    for sc in &db.schemas {
                        if let Some(target_sc) = sc_opt
                            && !target_sc.is_empty()
                            && sc.name != *target_sc
                        {
                            continue;
                        }
                        let in_tbl = sc.tables.iter().find(|t| t.name == *tn);
                        let in_vw = sc.views.iter().find(|v| v.name == *tn);
                        if in_tbl.is_none() && in_vw.is_none() {
                            continue;
                        }
                        self.expanded_nodes.insert(format!("det:{cid}:db:{}", db.name));
                        if uses_schemas {
                            self.expanded_nodes.insert(format!("det:{cid}:db:{}:schemas", db.name));
                        }
                        let sc_key = format!("det:{cid}:db:{}:sc:{}", db.name, sc.name);
                        self.expanded_nodes.insert(sc_key.clone());
                        if let Some(t) = in_tbl {
                            let cat_suffix = if t.kind == TableKind::ExternalTable {
                                "ftables"
                            } else {
                                "tables"
                            };
                            self.expanded_nodes.insert(format!("{sc_key}:{cat_suffix}"));
                        }
                        if let Some(v) = in_vw {
                            let cat_suffix = if v.kind == TableKind::MaterializedView {
                                "mviews"
                            } else {
                                "views"
                            };
                            self.expanded_nodes.insert(format!("{sc_key}:{cat_suffix}"));
                        }
                    }
                }
            }
        }
        let ex_name = WorkspaceSection::Explorer.panel_id_name();
        let ex_panel = self.dock_panels.get(ex_name).cloned();
        self.dock_area.update(cx, |area, cx| {
            if !area.reveal_panel_preserving_focus(ex_name, window, cx)
                && let Some(p) = ex_panel
            {
                area.add_panel_with_preferred_siblings(p, &[ex_name], window, cx);
                area.reveal_panel_preserving_focus(ex_name, window, cx);
            }
        });
        cx.notify();

        let keys: Vec<String> = if let Some((cid, sc, tn)) = table_ctx {
            vec![
                format!("tbl:{cid}:{}:{tn}", sc.as_deref().unwrap_or("")),
                format!("tbl:{cid}::{tn}"),
                format!("conn:{cid}"),
            ]
        } else if let Some(cid) = conn_id {
            vec![format!("conn:{cid}")]
        } else {
            return;
        };

        let positions = self.explorer_row_positions.clone();
        // Wait 1 paint frame if newly expanded, then find index & animate smoothly.
        let exact_ix = {
            let map = positions.borrow();
            keys.iter().find_map(|k| map.get(k).copied())
        };
        if let Some(ix) = exact_ix {
            self.animate_scroll_handle_to_child(false, ix, window, cx);
            return;
        }
        self.explorer_anim_gen = self.explorer_anim_gen.wrapping_add(1);
        let gen_val = self.explorer_anim_gen;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(28))
                .await;
            let found_ix = {
                let map = positions.borrow();
                keys.iter().find_map(|k| map.get(k).copied())
            };
            if let Some(ix) = found_ix {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.explorer_anim_gen == gen_val {
                        this.animate_scroll_handle_to_child(false, ix, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn activate_console_tab(
        &mut self,
        ix: usize,
        sync_explorer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.tabs.len() {
            return;
        }
        self.active_tab_idx = ix;
        let conn_id = self.tabs[ix].connection_id;
        let tbl_ctx = self.tabs[ix].table_context.clone();
        if let Some(cid) = conn_id {
            self.active_connection_id = Some(cid);
        }
        self.active_table_context = tbl_ctx.clone();
        self.sync_completion_context();
        self.animate_scroll_handle_to_child(true, ix, window, cx);
        if sync_explorer {
            self.animate_explorer_to_context(conn_id, tbl_ctx.as_ref(), window, cx);
        }
        cx.notify();
    }

    fn find_table_tab_ix(&self, conn_id: Uuid, schema: &Option<String>, tname: &str) -> Option<usize> {
        self.tabs.iter().rposition(|t| {
            matches!(
                &t.table_context,
                Some((cid, sc, tn))
                    if *cid == conn_id && tn == tname && (sc == schema || sc.is_none() || schema.is_none())
            )
        })
    }

    fn open_table_data(
        &mut self,
        conn_id: Uuid,
        table: &TableInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let schema = table.schema.clone();
        let tname = table.name.clone();
        let fks = table.foreign_keys.clone();
        let page_size = self.prefs.page_size;
        let cache_key = (conn_id, schema.clone(), tname.clone());
        let cached = self.table_cache.get(&cache_key).cloned();

        let Some(session) = self.manager.get_session(conn_id) else {
            if let Some(entry) = cached {
                let eng = self
                    .profiles
                    .iter()
                    .find(|p| p.id == conn_id)
                    .map(|p| p.engine.clone())
                    .unwrap_or(EngineKind::Sqlite);
                self.status_notice = format!("Showing cached {tname} while connecting...");
                let target_ix = if let Some(ix) = self.find_table_tab_ix(conn_id, &schema, &tname) {
                    ix
                } else {
                    let mut tab = Self::build_tab(
                        format!("{} ({})", tname, eng.short_badge()),
                        Some(conn_id),
                        eng.clone(),
                        "",
                        &self.theme,
                        &self.prefs,
                        &self.completion_provider,
                        window,
                        cx,
                    );
                    tab.table_context = Some(cache_key);
                    self.tabs.push(tab);
                    self.tabs.len() - 1
                };
                self.tabs[target_ix].grid.update(cx, |g, cx| {
                    g.set_result_with_fks(eng, entry.result, entry.fks, cx);
                });
                self.activate_console_tab(target_ix, true, window, cx);
                self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            }
            self.connect_profile(conn_id, false, window, cx);
            return;
        };
        let engine = session.engine().clone();

        let ddl = synthesize_table_ddl(&engine, table);
        self.ddl_editor
            .update(cx, |ed, cx| ed.set_value(ddl, window, cx));
        self.active_table_context = Some((conn_id, schema.clone(), tname.clone()));

        // Reuse the latest existing console tab for this table & scroll smoothly into view
        let existing_ix = self.find_table_tab_ix(conn_id, &schema, &tname);
        let target_ix = if let Some(ix) = existing_ix {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(ix, true, window, cx);
            ix
        } else {
            let sql_preview = if engine.query_language() == kosh_core::QueryLanguage::Sql {
                format!(
                    "SELECT * FROM {} LIMIT {page_size};",
                    engine.quote_table_ref(schema.as_deref(), &tname)
                )
            } else if engine == EngineKind::MongoDb {
                format!("{{\n  \"find\": \"{tname}\",\n  \"filter\": {{}},\n  \"limit\": {page_size}\n}}")
            } else {
                format!("SCAN 0 MATCH {tname} COUNT {page_size}")
            };

            let mut new_tab = Self::build_tab(
                format!("{} ({})", tname, engine.short_badge()),
                Some(conn_id),
                engine.clone(),
                &sql_preview,
                &self.theme,
                &self.prefs,
                &self.completion_provider,
                window,
                cx,
            );
            new_tab.table_context = Some((conn_id, schema.clone(), tname.clone()));
            self.tabs.push(new_tab);
            let new_ix = self.tabs.len() - 1;
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(new_ix, true, window, cx);
            new_ix
        };

        let tab_id = self.tabs[target_ix].id;
        let is_fresh_cache = cached
            .as_ref()
            .is_some_and(|c| c.cached_at.elapsed() < Duration::from_secs(3));
        if let Some(entry) = cached {
            self.tabs[target_ix].grid.update(cx, |g, cx| {
                g.set_result_with_fks(engine.clone(), entry.result, entry.fks, cx);
                if !is_fresh_cache {
                    g.set_loading(Some(format!("Refreshing {tname}...")), cx);
                }
            });
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            if is_fresh_cache {
                self.status_notice = format!("Opened {tname} (instant cache)");
                cx.notify();
                return;
            }
        } else {
            self.tabs[target_ix].grid.update(cx, |g, cx| {
                g.set_loading(Some(format!("Loading {tname}...")), cx);
            });
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            self.status_notice = format!("Loading {tname}...");
        }
        self.loading_tabs.insert(tab_id);
        cx.notify();

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sc = schema.clone();
            let tn = tname.clone();
            let page = run_on_tokio(manager.runtime(), async move {
                sess.fetch_table_page(sc.as_deref(), &tn, 0, page_size).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.loading_tabs.remove(&tab_id);
                this.rss_mb = read_process_rss_mb();
                match page {
                    Ok(res) => {
                        let count = res.grid.row_count;
                        let ms = res.execution_time_ms;
                        if this.table_cache.len() >= 24
                            && let Some(oldest_k) = this
                                .table_cache
                                .iter()
                                .min_by_key(|(_, v)| v.cached_at)
                                .map(|(k, _)| k.clone())
                        {
                            this.table_cache.remove(&oldest_k);
                        }
                        this.table_cache.insert(
                            cache_key.clone(),
                            CachedTablePage {
                                result: res.clone(),
                                fks: fks.clone(),
                                cached_at: std::time::Instant::now(),
                            },
                        );
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.grid.update(cx, |g, cx| {
                                g.set_loading(None, cx);
                                g.set_result_with_fks(engine, res, fks, cx);
                            });
                        }
                        this.reveal_section(WorkspaceSection::DataGrid, window, cx);
                        this.status_notice = format!("Loaded {tname}: {count} rows ({ms:.2} ms)");
                    }
                    Err(err) => {
                        if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.grid.update(cx, |g, cx| g.set_loading(None, cx));
                        }
                        this.status_notice = format!("Failed loading {tname}: {err:#}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_routine_ddl(
        &mut self,
        conn_id: Uuid,
        routine: &RoutineInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = self
            .profiles
            .iter()
            .find(|p| p.id == conn_id)
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);

        if let Some(def) = &routine.definition {
            self.ddl_editor
                .update(cx, |ed, cx| ed.set_value(def.clone(), window, cx));
            self.reveal_section(WorkspaceSection::Ddl, window, cx);
            cx.notify();
            return;
        }

        let Some(session) = self.manager.get_session(conn_id) else {
            return;
        };
        let schema = routine.schema.clone();
        let name = routine.name.clone();
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let sc = schema.clone();
            let nm = name.clone();
            let ddl = run_on_tokio(manager.runtime(), async move {
                sess.get_object_ddl(ObjectKind::Routine, sc.as_deref(), &nm)
                    .await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let text = ddl.unwrap_or_else(|_| routine_template(&engine, &name));
                this.ddl_editor
                    .update(cx, |ed, cx| ed.set_value(text, window, cx));
                this.reveal_section(WorkspaceSection::Ddl, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn execute_commit_statements(&mut self, stmts: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        let tab_id = tab.id;
        let conn_id = tab.connection_id.or(self.active_connection_id);
        let Some(session) = conn_id.and_then(|id| self.manager.get_session(id)) else {
            return;
        };

        self.commit_diff_modal = None;
        self.status_notice = format!("Committing {} statement(s)...", stmts.len());
        cx.notify();

        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            let sess = session.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                sess.execute_batch_statements(&stmts).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(count) => {
                        if let Some(tab) = this.tabs.iter().find(|t| t.id == tab_id) {
                            tab.grid.update(cx, |g, cx| g.discard_staged(cx));
                        }
                        this.status_notice = format!("Committed {count} change(s) cleanly.");
                        this.run_active_query(window, cx);
                    }
                    Err(err) => {
                        this.status_notice = format!("Commit failed (rolled back): {err:#}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn new_console_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conn_id = self.active_connection_id;
        let engine = conn_id
            .and_then(|id| self.profiles.iter().find(|p| p.id == id))
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::Sqlite);
        let idx = self.tabs.len() + 1;
        let sample = engine.sample_query();
        let tab = Self::build_tab(
            format!("Console {idx}"),
            conn_id,
            engine,
            sample,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        self.tabs.push(tab);
        let new_ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(new_ix, false, window, cx);
    }

    fn open_diagnostic_query_tab(
        &mut self,
        title: impl Into<String>,
        conn_id: Uuid,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = title.into();
        if let Some(ix) = self.tabs.iter().position(|t| {
            t.table_context.is_none()
                && t.connection_id == Some(conn_id)
                && t.title == title
        }) {
            self.tabs[ix]
                .editor
                .update(cx, |ed, cx| ed.set_value(sql, window, cx));
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            self.activate_console_tab(ix, false, window, cx);
            self.run_active_query(window, cx);
            return;
        }

        let engine = self
            .profiles
            .iter()
            .find(|p| p.id == conn_id)
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);
        let tab = Self::build_tab(
            title,
            Some(conn_id),
            engine,
            &sql,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        self.tabs.push(tab);
        let ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.reveal_section(WorkspaceSection::DataGrid, window, cx);
        self.activate_console_tab(ix, false, window, cx);
        self.run_active_query(window, cx);
    }

    fn open_file_in_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(existing_ix) = self
            .tabs
            .iter()
            .rposition(|t| t.file_path.as_ref() == Some(&path))
        {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            self.activate_console_tab(existing_ix, false, window, cx);
            self.status_notice = format!("Switched to {}", path.display());
            cx.notify();
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            self.status_notice = format!("Could not read {}", path.display());
            cx.notify();
            return;
        };
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(256 * 1024)]).to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let engine = if ext == "json" {
            EngineKind::MongoDb
        } else {
            EngineKind::Sqlite
        };
        let mut tab = Self::build_tab(
            name,
            self.active_connection_id,
            engine,
            &text,
            &self.theme,
            &self.prefs,
            &self.completion_provider,
            window,
            cx,
        );
        tab.file_path = Some(path.clone());
        if ext != "sql" && ext != "json" {
            tab.editor.update(cx, |ed, cx| {
                let mut next = InputState::new(window, cx)
                    .code_editor(if ext == "json" { "json" } else { "text" })
                    .line_number(self.prefs.show_line_numbers)
                    .searchable(true)
                    .default_value(text.clone());
                next.lsp.completion_provider = Some(self.completion_provider.clone());
                *ed = next;
            });
        }
        self.tabs.push(tab);
        let new_ix = self.tabs.len() - 1;
        self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
        self.activate_console_tab(new_ix, false, window, cx);
        self.status_notice = format!("Opened {}", path.display());
        cx.notify();
    }

    fn insert_snippet_into_active(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            tab.editor.update(cx, |ed, cx| {
                let current = ed.value().to_string();
                let next = if current.trim().is_empty() {
                    sql.to_string()
                } else {
                    format!("{current}\n\n{sql}")
                };
                ed.set_value(next, window, cx);
            });
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            cx.notify();
        }
    }

    fn run_script_console(&mut self, cx: &mut Context<Self>) {
        let code = self.script_console_input.read(cx).value().to_string();
        match self.extensions.eval_script(&code) {
            Ok(out) => {
                self.script_output_log = out;
                self.sync_completion_context();
                self.status_notice = "Pure-Rust Rhai script executed cleanly.".to_string();
            }
            Err(err) => {
                self.script_output_log = format!("Rhai Error:\n{err:#}");
                self.status_notice = "Rhai script error — check Tools & Rhai.".to_string();
            }
        }
        cx.notify();
    }

    fn search_placeholder_for_mode(mode: SearchMode) -> &'static str {
        match mode {
            SearchMode::Everything => "Search commands, tables, console tabs, themes, dock panels...",
            SearchMode::QuickOpen => "Filter database tables, collections, views, routines, files...",
            SearchMode::ConsoleTabs => "Filter open query & table console tabs...",
            SearchMode::PanelTabs => "Filter dock panels (Explorer, Console, Data Grid, Inspector, DDL, Themes, Tools)...",
        }
    }

    fn open_search_with_mode(
        &mut self,
        mode: SearchMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let was_open = self.show_search_everywhere;
        self.show_search_everywhere = true;
        self.search_mode = mode;
        self.search_selected_idx = 0;
        self.search_scroll.set_offset(Point::default());

        if matches!(mode, SearchMode::QuickOpen | SearchMode::Everything) {
            self.ensure_all_cached_catalogs_loaded();
            let needs_scan = self
                .cached_workspace_files_at
                .is_none_or(|t| t.elapsed() > Duration::from_secs(12));
            if needs_scan {
                self.cached_workspace_files = self.scan_workspace_files();
                self.cached_workspace_files_at = Some(std::time::Instant::now());
            }
        }

        let placeholder = Self::search_placeholder_for_mode(mode);
        self.search_input.update(cx, |inp, cx| {
            inp.set_placeholder(placeholder, window, cx);
            if !was_open {
                inp.set_value("", window, cx);
            }
            inp.focus(window, cx);
        });
        self.refresh_search_results(cx);
        cx.notify();
    }

    fn refresh_search_results(&mut self, cx: &App) {
        self.cached_search_results = self.search_candidates(cx);
        if self.search_selected_idx >= self.cached_search_results.len() {
            self.search_selected_idx = self.cached_search_results.len().saturating_sub(1);
        }
    }

    fn scan_workspace_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut roots = vec![self.extensions.extensions_dir().to_path_buf()];
        if let Ok(cwd) = std::env::current_dir() {
            roots.push(cwd);
        }
        fn walk_dir(dir: &std::path::Path, depth: usize, out: &mut Vec<PathBuf>) {
            if depth > 2 || out.len() >= 120 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for ent in entries.flatten() {
                if out.len() >= 120 {
                    break;
                }
                let p = ent.path();
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with('.') || matches!(name, "target" | "dist" | "node_modules") {
                    continue;
                }
                if p.is_dir() {
                    walk_dir(&p, depth + 1, out);
                } else if matches!(
                    p.extension().and_then(|e| e.to_str()).unwrap_or(""),
                    "sql" | "json" | "rhai" | "toml" | "rs" | "md" | "yaml" | "yml" | "xml"
                ) {
                    out.push(p);
                }
            }
        }
        for root in roots {
            walk_dir(&root, 0, &mut files);
        }
        files
    }

    fn search_candidates(&self, cx: &App) -> Vec<SearchCandidate> {
        let query = self.search_input.read(cx).value().to_string();
        let mut all = Vec::new();

        // 1. Open SQL / Query Console Tabs (ConsoleTabs & Everything ONLY — never mixed into PanelTabs)
        if matches!(self.search_mode, SearchMode::ConsoleTabs | SearchMode::Everything) {
            for (ix, tab) in self.tabs.iter().enumerate().rev() {
                let conn_label = tab
                    .connection_id
                    .and_then(|cid| self.profiles.iter().find(|p| p.id == cid))
                    .map(|p| p.name.as_str())
                    .unwrap_or("Detached");
                let active_tag = if ix == self.active_tab_idx {
                    " · Active"
                } else {
                    ""
                };
                let sub = match &tab.table_context {
                    Some((_, Some(sc), tn)) => format!(
                        "Tab #{idx} · {conn_label} · {sc}.{tn} ({badge}){active_tag}",
                        idx = ix + 1,
                        badge = tab.engine.short_badge(),
                    ),
                    Some((_, None, tn)) => format!(
                        "Tab #{idx} · {conn_label} · {tn} ({badge}){active_tag}",
                        idx = ix + 1,
                        badge = tab.engine.short_badge(),
                    ),
                    None => format!(
                        "Tab #{idx} · {conn_label} · {badge}{active_tag}",
                        idx = ix + 1,
                        badge = tab.engine.short_badge(),
                    ),
                };
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("sqltab-{}-{}", ix, tab.id),
                        "Console Tab",
                        tab.title.clone(),
                        sub,
                    ),
                    action: SearchAction::ActivateConsoleTab(tab.id, ix),
                });
            }
        }

        // 2. Dock Panel Tabs (PanelTabs & Everything ONLY — strictly Dock Panels, never SQL Console tabs)
        if matches!(self.search_mode, SearchMode::PanelTabs | SearchMode::Everything) {
            let panel_tabs = self.dock_area.read(cx).all_panel_tab_locations(cx);
            for (pid, dock_label, group_ix, tab_ix, pname, is_active) in panel_tabs.into_iter().rev() {
                let label = crate::panels::WorkspaceSection::from_panel_id_name(&pname)
                    .map(|sec| self.panel_dynamic_title(sec, cx))
                    .unwrap_or_else(|| pname.clone());
                let status_str = if is_active { " · Active" } else { "" };
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("pan-{group_ix}-{tab_ix}-{pname}"),
                        "Dock Panel",
                        label,
                        format!(
                            "{dock_label} · Tab #{pos}{status_str} ({pname})",
                            pos = tab_ix + 1
                        ),
                    ),
                    action: SearchAction::ActivatePanelTab(pid, tab_ix, pname),
                });
            }
        }

        // 3. Tables, Collections, Views & Routines (QuickOpen & Everything)
        if matches!(self.search_mode, SearchMode::QuickOpen | SearchMode::Everything) {
            for prof in &self.profiles {
                if let Some(cat) = self.catalogs.get(&prof.id) {
                    for (schema, t) in cat.all_tables() {
                        let cat_label = match t.kind {
                            TableKind::Collection => "Collection",
                            TableKind::MaterializedView => "MatView",
                            TableKind::View => "View",
                            TableKind::ExternalTable => "Foreign",
                            TableKind::Table => "Table",
                        };
                        let item_noun = if t.kind == TableKind::Collection { "fields" } else { "cols" };
                        all.push(SearchCandidate {
                            entry: PaletteEntry::new(
                                format!("tbl-{}-{}", prof.id, t.name),
                                cat_label,
                                t.name.clone(),
                                format!("{} · {schema} · {} {item_noun}", prof.name, t.columns.len()),
                            ),
                            action: SearchAction::OpenTable(prof.id, t.clone()),
                        });
                    }
                    for (schema, r) in cat.all_routines() {
                        all.push(SearchCandidate {
                            entry: PaletteEntry::new(
                                format!("rtn-{}-{}", prof.id, r.name),
                                "Routine",
                                r.name.clone(),
                                format!("{} · {schema} · {}", prof.name, r.kind.label()),
                            ),
                            action: SearchAction::OpenRoutine(prof.id, r.clone()),
                        });
                    }
                }
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("conn-{}", prof.id),
                        "Connection",
                        prof.name.clone(),
                        format!("{} · {}", prof.engine.display_name(), prof.environment.label()),
                    ),
                    action: SearchAction::ConnectProfile(prof.id),
                });
            }
        }

        // 4. Saved Queries & Cached Workspace Files (QuickOpen & Everything)
        if matches!(self.search_mode, SearchMode::QuickOpen | SearchMode::Everything) {
            for q in &self.saved_queries {
                let conn_hint = q
                    .connection_id
                    .and_then(|cid| self.profiles.iter().find(|p| p.id == cid))
                    .map(|p| p.name.as_str())
                    .unwrap_or("Unbound");
                let sub = format!(
                    "{} · {} · {}",
                    q.folder,
                    q.engine.short_badge(),
                    conn_hint
                );
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("sq-{}", q.id),
                        "Saved Query",
                        q.name.clone(),
                        sub,
                    ),
                    action: SearchAction::OpenSavedQuery(q.id),
                });
            }
        }

        // 5. Cached Workspace Files (QuickOpen)
        if self.search_mode == SearchMode::QuickOpen {
            for path in &self.cached_workspace_files {
                let title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                let sub = path.display().to_string();
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("file-{}", sub), "File", title, sub),
                    action: SearchAction::OpenFile(path.clone()),
                });
            }
        }

        // Full Commands / Layouts / Themes / Extension Commands (Cmd+K)
        if self.search_mode == SearchMode::Everything {
            all.extend([
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-run", "Command", "Run Query", "Execute SQL / query in active console").shortcut("cmd-enter"),
                    action: SearchAction::RunQuery,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-save", "Command", "Save Active Query", "Save current console query cleanly to Explorer").shortcut("cmd-s"),
                    action: SearchAction::SaveQuery,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-save-as", "Command", "Save Query As...", "Save a copy under a new name or folder").shortcut("cmd-shift-s"),
                    action: SearchAction::SaveQueryAs,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-fmt", "Command", "Format SQL / JSON", "Prettify current query editor text").shortcut("cmd-shift-f"),
                    action: SearchAction::FormatSql,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-tab", "Command", "New Query Console", "Open a new query editor tab").shortcut("cmd-t"),
                    action: SearchAction::NewConsole,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-conn", "Command", "New Database Connection", "Connect PostgreSQL, MySQL, MongoDB, DuckDB, etc."),
                    action: SearchAction::NewConnection,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-design", "Command", "Open Visual Table Designer", "Create DDL table visually"),
                    action: SearchAction::OpenDesigner,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-uuid", "Tool", "Generate UUID v4", "Generate UUID and copy to clipboard"),
                    action: SearchAction::GenerateUuid,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-exp", "Panel", "Focus Database Explorer", "Reveal & focus Database Explorer").shortcut("cmd-b"),
                    action: SearchAction::ToggleDock(DockPlacement::Left),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-bot", "Panel", "Focus Results Data Grid", "Reveal & focus Data Grid").shortcut("cmd-j"),
                    action: SearchAction::ToggleDock(DockPlacement::Bottom),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-right", "Panel", "Focus Inspector & FK Relations", "Reveal & focus Inspector").shortcut("cmd-i"),
                    action: SearchAction::ToggleDock(DockPlacement::Right),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("cmd-keys", "Help", "Keyboard Shortcuts", "View all IDE shortcuts").shortcut("cmd-/"),
                    action: SearchAction::ToggleShortcuts,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("pan-insp", "Panel", "Open Cell Inspector & Relations", "Inspect cell values & jump FKs"),
                    action: SearchAction::RevealSection(WorkspaceSection::Inspector),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("pan-cust", "Panel", "Open Theme Studio & Font Settings", "Customize colors, fonts, rounding, gaps"),
                    action: SearchAction::RevealSection(WorkspaceSection::Customize),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("pan-tool", "Panel", "Open Micro-Tools & Rhai Console", "JSON/SQL formatter, timestamp, Rhai scripting"),
                    action: SearchAction::RevealSection(WorkspaceSection::Tools),
                },
                SearchCandidate {
                    entry: PaletteEntry::new("app-upd", "Application", "Check for Updates...", "Check GitHub Releases & install updates with live progress"),
                    action: SearchAction::CheckUpdates,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("app-relnotes", "Application", "What's New / Release Notes", "View latest changelog and release highlights"),
                    action: SearchAction::OpenReleaseNotesModal,
                },
                SearchCandidate {
                    entry: PaletteEntry::new("app-diag", "Diagnostics", "Diagnostics, Crash Logs & Bug Report", "Inspect driver errors, stack traces, and report GitHub issues"),
                    action: SearchAction::OpenDiagnosticsPanel,
                },
            ]);

            for (pid, pname, pdesc) in [
                ("datagrip-studio", "Layout: DataGrip Studio", "Explorer Left + Editor/Grid Split + Right Studio"),
                ("vscode-minimal", "Layout: VS Code Minimal", "Explorer Left + Full Editor + Bottom Results"),
                ("side-by-side", "Layout: Side-by-Side Split", "SQL Editor beside Data Grid horizontally"),
                ("dba-split", "Layout: DBA Split", "Top Editor + Bottom Grid & Inspector Split"),
            ] {
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(format!("lay-{pid}"), "Layout", pname, pdesc),
                    action: SearchAction::ApplyLayout(pid.to_string()),
                });
            }

            for t in self.extensions.themes() {
                let desc = format!(
                    "{} · {}",
                    t.situation_hint(),
                    if t.is_dark { "Dark" } else { "Light" }
                );
                all.push(SearchCandidate {
                    entry: PaletteEntry::new(
                        format!("thm-{}", t.id),
                        "Theme",
                        format!("Theme: {}", t.name),
                        desc,
                    ),
                    action: SearchAction::SwitchTheme(t.id),
                });
            }

            for cmd in self.extensions.commands() {
                if let Some(tpl) = cmd.sql_template {
                    all.push(SearchCandidate {
                        entry: PaletteEntry::new(cmd.id, cmd.category, cmd.title, "Extension SQL template"),
                        action: SearchAction::InsertSql(tpl),
                    });
                }
            }
        }

        let mut scored: Vec<(i32, usize, SearchCandidate)> = all
            .into_iter()
            .enumerate()
            .filter_map(|(pos, c)| score_palette_match(&query, &c.entry).map(|s| (s, pos, c)))
            .collect();
        // Keep latest-first ordering (`pos` ascending because latest items were appended first) among equal scores.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.into_iter().take(100).map(|(_, _, c)| c).collect()
    }

    fn execute_search_action(&mut self, action: SearchAction, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search_everywhere = false;
        match action {
            SearchAction::ActivateConsoleTab(tab_id, fallback_ix) => {
                // If duplicate title/tabs exist, always resolve the latest matching tab index.
                let latest_title = self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .or_else(|| self.tabs.get(fallback_ix))
                    .map(|t| t.title.clone());
                let resolved_ix = self
                    .tabs
                    .iter()
                    .rposition(|t| t.id == tab_id)
                    .or_else(|| {
                        latest_title.and_then(|title| self.tabs.iter().rposition(|t| t.title == title))
                    })
                    .unwrap_or_else(|| fallback_ix.min(self.tabs.len().saturating_sub(1)));
                self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
                self.activate_console_tab(resolved_ix, true, window, cx);
            }
            SearchAction::ActivatePanelTab(pid, tab_ix, pname) => {
                let switched = self.dock_area.update(cx, |area, cx| {
                    area.focus_tab_panel_item(pid, tab_ix, window, cx)
                        || area.focus_panel_by_name(&pname, window, cx)
                });
                if !switched {
                    self.dock_area
                        .update(cx, |area, cx| area.focus_panel_by_name(&pname, window, cx));
                }
            }
            SearchAction::OpenFile(path) => self.open_file_in_tab(path, window, cx),
            SearchAction::OpenTable(cid, tbl) => self.open_table_data(cid, &tbl, window, cx),
            SearchAction::OpenRoutine(cid, rtn) => self.open_routine_ddl(cid, &rtn, window, cx),
            SearchAction::ConnectProfile(cid) => self.connect_profile(cid, false, window, cx),
            SearchAction::SwitchTheme(tid) => self.select_theme(&tid, window, cx),
            SearchAction::ApplyLayout(pid) => self.switch_layout_preset(&pid, window, cx),
            SearchAction::InsertSql(sql) => self.insert_snippet_into_active(&sql, window, cx),
            SearchAction::RevealSection(sec) => self.reveal_section(sec, window, cx),
            SearchAction::OpenSavedQuery(qid) => self.open_saved_query_in_tab(qid, window, cx),
            SearchAction::SaveQuery => {
                self.save_active_query(false, window, cx);
                return;
            }
            SearchAction::SaveQueryAs => {
                self.save_active_query(true, window, cx);
                return;
            }
            SearchAction::FormatSql => self.format_active_sql(window, cx),
            SearchAction::RunQuery => self.run_active_query(window, cx),
            SearchAction::NewConsole => self.new_console_tab(window, cx),
            SearchAction::NewConnection => {
                self.open_connection_modal_focused(window, cx);
                return;
            }
            SearchAction::OpenDesigner => {
                self.open_table_designer_modal_focused(window, cx);
                return;
            }
            SearchAction::GenerateUuid => self.generate_uuid_tool(cx),
            SearchAction::ToggleShortcuts => {
                self.show_shortcuts_modal = !self.show_shortcuts_modal;
                if self.show_shortcuts_modal {
                    self.focus_handle.focus(window);
                }
            }
            SearchAction::ToggleDock(pl) => {
                if self.dock_area.read(cx).has_dock(pl) {
                    self.dock_area.update(cx, |d, cx| d.toggle_dock(pl, window, cx));
                } else {
                    let sec = match pl {
                        DockPlacement::Left => WorkspaceSection::Explorer,
                        DockPlacement::Bottom => WorkspaceSection::DataGrid,
                        DockPlacement::Right => WorkspaceSection::Inspector,
                        DockPlacement::Center => WorkspaceSection::QueryEditor,
                    };
                    self.reveal_section(sec, window, cx);
                }
            }
            SearchAction::CheckUpdates => {
                self.show_updates_modal = true;
                self.trigger_update_check(false, window, cx);
            }
            SearchAction::OpenReleaseNotesModal => {
                self.open_release_notes_modal(window, cx);
            }
            SearchAction::OpenDiagnosticsPanel => {
                self.tools_subtab = ToolsSubTab::Diagnostics;
                self.reveal_section(WorkspaceSection::Tools, window, cx);
            }
        }
        cx.notify();
    }

    fn generate_uuid_tool(&mut self, cx: &mut Context<Self>) {
        let u = Uuid::new_v4().to_string();
        self.tool_uuid = u.clone();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(u.clone()));
        self.status_notice = format!("Copied UUID v4: {u}");
        cx.notify();
    }

    fn has_modal_open(&self) -> bool {
        self.show_search_everywhere
            || self.show_shortcuts_modal
            || self.show_updates_modal
            || self.post_update_notes_modal.is_some()
            || self.crash_report_modal.is_some()
            || self.connection_modal.is_some()
            || self.save_query_modal.is_some()
            || self.table_designer_modal.is_some()
            || self.commit_diff_modal.is_some()
    }

    fn save_connection_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.connection_modal.take() {
            let is_edit = m.editing_profile_id.is_some();
            let profile = m.build_profile(cx);
            let id = profile.id;
            if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
                *existing = profile;
                let mgr = self.manager.clone();
                let mgr_async = mgr.clone();
                mgr.block_on(async move {
                    let _ = mgr_async.disconnect(id).await;
                });
                self.catalogs.remove(&id);
                remove_single_cached_catalog(self.extensions.config_dir(), id);
            } else {
                self.profiles.push(profile);
            }
            save_profiles(self.extensions.config_dir(), &self.profiles);
            self.status_notice = if is_edit {
                "Updated connection & encrypted credentials.".to_string()
            } else {
                "Saved connection securely.".to_string()
            };
            self.connect_profile(id, false, window, cx);
        }
    }

    fn open_edit_connection_modal(
        &mut self,
        profile_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prof) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        self.context_menu = None;
        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let modal = ConnectionModalState::from_profile(&prof, window, cx);
        let name_inp = modal.name_input.clone();
        self.connection_modal = Some(modal);
        name_inp.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn toggle_connection_hidden(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        self.context_menu = None;
        let mut next_hidden = false;
        let mut name = String::new();
        if let Some(prof) = self.profiles.iter_mut().find(|p| p.id == profile_id) {
            prof.hidden = !prof.hidden;
            next_hidden = prof.hidden;
            name = prof.name.clone();
        }
        if name.is_empty() {
            return;
        }
        if next_hidden && !self.show_hidden_connections {
            self.expanded_nodes.remove(&format!("conn:{profile_id}"));
            if self.active_connection_id == Some(profile_id) {
                self.active_connection_id = self
                    .profiles
                    .iter()
                    .find(|p| !p.hidden)
                    .map(|p| p.id);
                self.sync_completion_context();
            }
        }
        save_profiles(self.extensions.config_dir(), &self.profiles);
        self.status_notice = if next_hidden {
            format!("Hidden connection \"{name}\" from Explorer.")
        } else {
            format!("Restored connection \"{name}\" to Explorer.")
        };
        cx.notify();
    }

    fn duplicate_connection(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        self.context_menu = None;
        let Some(mut clone) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        clone.id = Uuid::new_v4();
        clone.name = format!("{} (Copy)", clone.name);
        clone.hidden = false;
        let cloned_name = clone.name.clone();
        self.profiles.push(clone);
        save_profiles(self.extensions.config_dir(), &self.profiles);
        self.status_notice = format!("Duplicated connection \"{cloned_name}\".");
        cx.notify();
    }

    fn remove_connection(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        self.context_menu = None;
        let Some(idx) = self.profiles.iter().position(|p| p.id == profile_id) else {
            return;
        };
        let removed = self.profiles.remove(idx);
        let mgr = self.manager.clone();
        let mgr_async = mgr.clone();
        mgr.block_on(async move {
            let _ = mgr_async.disconnect(profile_id).await;
        });
        self.connecting_ids.remove(&profile_id);
        self.catalogs.remove(&profile_id);
        self.expanded_nodes.remove(&format!("conn:{profile_id}"));
        remove_single_cached_catalog(self.extensions.config_dir(), profile_id);
        save_profiles(self.extensions.config_dir(), &self.profiles);
        if self.active_connection_id == Some(profile_id) {
            self.active_connection_id = self
                .profiles
                .iter()
                .find(|p| !p.hidden)
                .or_else(|| self.profiles.first())
                .map(|p| p.id);
            self.sync_completion_context();
        }
        self.status_notice = format!("Removed connection \"{}\" and purged credentials.", removed.name);
        cx.notify();
    }

    fn cycle_modal_focus(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        enum Target {
            Input(Entity<InputState>),
            Handle(FocusHandle),
        }
        impl Target {
            fn is_focused(&self, window: &Window, cx: &App) -> bool {
                match self {
                    Target::Input(inp) => inp.read(cx).focus_handle(cx).is_focused(window),
                    Target::Handle(h) => h.is_focused(window),
                }
            }
            fn focus(&self, window: &mut Window, cx: &mut App) {
                match self {
                    Target::Input(inp) => inp.update(cx, |s, cx| s.focus(window, cx)),
                    Target::Handle(h) => h.focus(window),
                }
            }
        }

        let targets: Vec<Target> = if self.show_search_everywhere {
            vec![Target::Input(self.search_input.clone())]
        } else if let Some(m) = &self.connection_modal {
            let input_handles: Vec<(FocusHandle, Entity<InputState>)> = vec![
                (m.uri_input.read(cx).focus_handle(cx), m.uri_input.clone()),
                (m.name_input.read(cx).focus_handle(cx), m.name_input.clone()),
                (m.db_input.read(cx).focus_handle(cx), m.db_input.clone()),
                (m.host_input.read(cx).focus_handle(cx), m.host_input.clone()),
                (m.port_input.read(cx).focus_handle(cx), m.port_input.clone()),
                (m.user_input.read(cx).focus_handle(cx), m.user_input.clone()),
                (m.pass_input.read(cx).focus_handle(cx), m.pass_input.clone()),
                (m.file_input.read(cx).focus_handle(cx), m.file_input.clone()),
            ];
            m.visible_focus_handles(cx)
                .into_iter()
                .map(|h| {
                    if let Some((_, inp)) = input_handles.iter().find(|(ih, _)| *ih == h) {
                        Target::Input(inp.clone())
                    } else {
                        Target::Handle(h)
                    }
                })
                .collect()
        } else if let Some(m) = &self.table_designer_modal {
            vec![
                Target::Input(m.table_name_input.clone()),
                Target::Input(m.new_col_name_input.clone()),
                Target::Input(m.new_col_type_input.clone()),
            ]
        } else {
            self.focus_handle.focus(window);
            return;
        };

        if targets.is_empty() {
            return;
        }
        let cur = targets.iter().position(|t| t.is_focused(window, cx));
        let next = match cur {
            Some(i) => {
                if reverse {
                    if i == 0 { targets.len() - 1 } else { i - 1 }
                } else {
                    (i + 1) % targets.len()
                }
            }
            None => 0,
        };
        targets[next].focus(window, cx);
        cx.notify();
    }

    fn close_all_modals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search_everywhere = false;
        self.show_shortcuts_modal = false;
        self.show_updates_modal = false;
        self.post_update_notes_modal = None;
        self.crash_report_modal = None;
        self.connection_modal = None;
        self.save_query_modal = None;
        self.table_designer_modal = None;
        self.commit_diff_modal = None;
        self.context_menu = None;
        self.color_picker = None;
        self.recording_shortcut_id = None;
        if let Some(prev) = self.previous_focus.take() {
            prev.focus(window);
        } else if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            tab.editor.update(cx, |ed, cx| ed.focus(window, cx));
        } else {
            self.focus_handle.focus(window);
        }
        cx.notify();
    }

    fn any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        if self.explorer_filter.read(cx).focus_handle(cx).is_focused(window)
            || self.inspector_input.read(cx).focus_handle(cx).is_focused(window)
            || self.ddl_editor.read(cx).focus_handle(cx).is_focused(window)
            || self.font_filter_input.read(cx).focus_handle(cx).is_focused(window)
            || self.tool_input.read(cx).focus_handle(cx).is_focused(window)
            || self.script_console_input.read(cx).focus_handle(cx).is_focused(window)
            || self.search_input.read(cx).focus_handle(cx).is_focused(window)
            || self.save_query_modal.as_ref().is_some_and(|m| {
                m.name_input.read(cx).focus_handle(cx).is_focused(window)
                    || m.folder_input.read(cx).focus_handle(cx).is_focused(window)
            })
        {
            return true;
        }
        if let Some(tab) = self.tabs.get(self.active_tab_idx)
            && tab.editor.read(cx).focus_handle(cx).is_focused(window)
        {
            return true;
        }
        false
    }

    fn open_connection_modal_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let modal = ConnectionModalState::new(window, cx);
        let uri_inp = modal.uri_input.clone();
        self.connection_modal = Some(modal);
        uri_inp.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn open_table_designer_modal_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let eng = self
            .tabs
            .get(self.active_tab_idx)
            .map(|t| t.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);
        let modal = TableDesignerModalState::new(eng, window, cx);
        let tbl_inp = modal.table_name_input.clone();
        self.table_designer_modal = Some(modal);
        tbl_inp.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn handle_workspace_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;
        let cmd_or_ctrl = primary_mod_held(mods);

        // Live shortcut recorder when user clicked a shortcut binding button
        if let Some(target_id) = self.recording_shortcut_id.clone() {
            if key == "escape" {
                self.recording_shortcut_id = None;
                self.status_notice = "Cancelled shortcut edit.".to_string();
            } else if let Some(binding) =
                canonical_from_event_with_ctrl(key, cmd_or_ctrl, mods.control, mods.shift, mods.alt)
            {
                self.keymap.set_binding(&target_id, binding.clone());
                self.recording_shortcut_id = None;
                self.sync_keymap(cx);
                self.status_notice = format!("Bound {target_id} -> {}", self.keymap.display_for(&target_id));
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }

        // Strict modal focus trap & overlay keyboard containment
        if self.has_modal_open() {
            if key == "tab" {
                self.cycle_modal_focus(mods.shift, window, cx);
                cx.stop_propagation();
                return;
            }
            if shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape" {
                self.close_all_modals(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.save_query_modal.is_some() && key == "enter" {
                self.confirm_save_query_modal(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.connection_modal.is_some() {
                let ext = self.manager.list_external_drivers();
                let mut submit_conn = false;
                let mut handled_conn = false;
                if let Some(m) = &mut self.connection_modal {
                    if cmd_or_ctrl && key == "enter" {
                        submit_conn = true;
                        handled_conn = true;
                    } else if m.engine_focus.is_focused(window) {
                        match key {
                            "left" | "up" => {
                                m.cycle_engine(-1, &ext, window, cx);
                                handled_conn = true;
                            }
                            "right" | "down" => {
                                m.cycle_engine(1, &ext, window, cx);
                                handled_conn = true;
                            }
                            _ => {}
                        }
                    } else if m.env_focus.is_focused(window) {
                        match key {
                            "left" | "up" => {
                                m.cycle_environment(-1);
                                handled_conn = true;
                            }
                            "right" | "down" => {
                                m.cycle_environment(1);
                                handled_conn = true;
                            }
                            _ => {}
                        }
                    } else if m.tls_focus.is_focused(window) {
                        match key {
                            "left" | "up" => {
                                m.cycle_tls(-1);
                                handled_conn = true;
                            }
                            "right" | "down" => {
                                m.cycle_tls(1);
                                handled_conn = true;
                            }
                            _ => {}
                        }
                    } else if m.ro_focus.is_focused(window) && matches!(key, "space" | " " | "enter") {
                        m.read_only = !m.read_only;
                        handled_conn = true;
                    } else if key == "enter" {
                        if m.uri_input.read(cx).focus_handle(cx).is_focused(window) {
                            m.apply_uri(window, cx);
                            handled_conn = true;
                        } else {
                            submit_conn = true;
                            handled_conn = true;
                        }
                    }
                }
                if submit_conn {
                    self.save_connection_modal(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if handled_conn {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(m) = &mut self.table_designer_modal {
                if cmd_or_ctrl && key == "enter" {
                    let ddl = m.preview_ddl(cx);
                    self.table_designer_modal = None;
                    self.insert_snippet_into_active(&ddl, window, cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "enter"
                    && (m.new_col_name_input.read(cx).focus_handle(cx).is_focused(window)
                        || m.new_col_type_input.read(cx).focus_handle(cx).is_focused(window))
                {
                    m.add_column(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(stmts) = self.commit_diff_modal.clone() && key == "enter" {
                self.execute_commit_statements(stmts, window, cx);
                cx.stop_propagation();
                return;
            }
            if self.show_search_everywhere {
                match key {
                    "down" => {
                        let count = self.cached_search_results.len();
                        if count > 0 {
                            self.search_selected_idx = (self.search_selected_idx + 1).min(count - 1);
                            self.search_scroll.scroll_to_item(self.search_selected_idx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "up" => {
                        self.search_selected_idx = self.search_selected_idx.saturating_sub(1);
                        self.search_scroll.scroll_to_item(self.search_selected_idx);
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    "tab" => {
                        let reverse = ev.keystroke.modifiers.shift;
                        let next_mode = match (self.search_mode, reverse) {
                            (SearchMode::Everything, false) => SearchMode::QuickOpen,
                            (SearchMode::QuickOpen, false) => SearchMode::ConsoleTabs,
                            (SearchMode::ConsoleTabs, false) => SearchMode::PanelTabs,
                            (SearchMode::PanelTabs, false) => SearchMode::Everything,
                            (SearchMode::Everything, true) => SearchMode::PanelTabs,
                            (SearchMode::PanelTabs, true) => SearchMode::ConsoleTabs,
                            (SearchMode::ConsoleTabs, true) => SearchMode::QuickOpen,
                            (SearchMode::QuickOpen, true) => SearchMode::Everything,
                        };
                        self.open_search_with_mode(next_mode, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    "enter" => {
                        if let Some(item) = self.cached_search_results.get(self.search_selected_idx).cloned() {
                            self.execute_search_action(item.action, window, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
                let toggled_mode = if shortcut_matches(cx, "quick_open", &ev.keystroke) {
                    Some(SearchMode::QuickOpen)
                } else if shortcut_matches(cx, "search_panel_tabs", &ev.keystroke) {
                    Some(SearchMode::PanelTabs)
                } else if shortcut_matches(cx, "search_everywhere", &ev.keystroke) {
                    Some(SearchMode::Everything)
                } else {
                    None
                };
                if let Some(mode) = toggled_mode {
                    if self.search_mode == mode {
                        self.close_all_modals(window, cx);
                    } else {
                        self.open_search_with_mode(mode, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
            }
            // Swallow non-input workspace shortcuts while a modal is active.
            return;
        }

        if shortcut_matches(cx, "cancel_or_close", &ev.keystroke) || key == "escape" {
            if self.color_picker.is_some() {
                self.color_picker = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.context_menu.is_some() {
                self.context_menu = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if let Some(tab) = self.tabs.get(self.active_tab_idx)
                && !self.any_text_input_focused(window, cx)
            {
                tab.grid.update(cx, |g, cx| g.cancel_inline_edit(window, cx));
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        if shortcut_matches(cx, "grid_undo", &ev.keystroke)
            && !self.any_text_input_focused(window, cx)
            && let Some(tab) = self.tabs.get(self.active_tab_idx)
        {
            tab.grid.update(cx, |g, cx| g.undo_staged(cx));
            cx.stop_propagation();
            return;
        }

        let opt_arrow_panel = !cmd_or_ctrl && !mods.shift && !mods.control && mods.alt;
        if shortcut_matches(cx, "focus_panel_left", &ev.keystroke) {
            self.dock_area
                .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Left, window, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_panel_right", &ev.keystroke) {
            self.dock_area
                .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Right, window, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_panel_up", &ev.keystroke) {
            self.dock_area
                .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Top, window, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_panel_down", &ev.keystroke) {
            self.dock_area
                .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Bottom, window, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_next_panel", &ev.keystroke)
            || (key == "f6" && !mods.shift && !cmd_or_ctrl && !mods.alt)
            || (opt_arrow_panel && key == "down")
        {
            self.dock_area.update(cx, |d, cx| d.focus_next_panel(false, window, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_prev_panel", &ev.keystroke)
            || (key == "f6" && mods.shift && !cmd_or_ctrl && !mods.alt)
            || (opt_arrow_panel && key == "up")
        {
            self.dock_area.update(cx, |d, cx| d.focus_next_panel(true, window, cx));
            cx.stop_propagation();
            return;
        }

        if shortcut_matches(cx, "quick_open", &ev.keystroke) {
            self.open_search_with_mode(SearchMode::QuickOpen, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "search_panel_tabs", &ev.keystroke) {
            self.open_search_with_mode(SearchMode::PanelTabs, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "save_query_as", &ev.keystroke) {
            self.save_active_query(true, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "save_query", &ev.keystroke) {
            self.save_active_query(false, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "search_everywhere", &ev.keystroke) {
            self.open_search_with_mode(SearchMode::Everything, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "run_query", &ev.keystroke) {
            self.run_active_query(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "explain_query", &ev.keystroke) {
            self.explain_active_query(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "format_sql", &ev.keystroke) {
            self.format_active_sql(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "toggle_left_dock", &ev.keystroke) {
            if self.dock_area.read(cx).has_dock(DockPlacement::Left) {
                self.dock_area
                    .update(cx, |d, cx| d.toggle_dock(DockPlacement::Left, window, cx));
            } else {
                self.reveal_section(WorkspaceSection::Explorer, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "toggle_bottom_dock", &ev.keystroke) {
            if self.dock_area.read(cx).has_dock(DockPlacement::Bottom) {
                self.dock_area
                    .update(cx, |d, cx| d.toggle_dock(DockPlacement::Bottom, window, cx));
            } else {
                self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "toggle_right_dock", &ev.keystroke) {
            if self.dock_area.read(cx).has_dock(DockPlacement::Right) {
                self.dock_area
                    .update(cx, |d, cx| d.toggle_dock(DockPlacement::Right, window, cx));
            } else {
                self.reveal_section(WorkspaceSection::Inspector, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_sql_editor", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
            if let Some(tab) = self.tabs.get(self.active_tab_idx) {
                tab.editor.update(cx, |ed, cx| ed.focus(window, cx));
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_data_grid", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::DataGrid, window, cx);
            if let Some(tab) = self.tabs.get(self.active_tab_idx) {
                tab.grid
                    .update(cx, |g, inner_cx| g.focus_handle(inner_cx).focus(window));
            }
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "focus_explorer", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::Explorer, window, cx);
            self.explorer_filter.update(cx, |inp, cx| inp.focus(window, cx));
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "open_theme_studio", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::Customize, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "open_connection_modal", &ev.keystroke) {
            self.open_connection_modal_focused(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "open_tools_drawer", &ev.keystroke) {
            self.reveal_section(WorkspaceSection::Tools, window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "new_query_tab", &ev.keystroke) {
            self.new_console_tab(window, cx);
            cx.stop_propagation();
            return;
        }
        if shortcut_matches(cx, "close_active_tab", &ev.keystroke) {
            if self.tabs.len() > 1 {
                self.tabs.remove(self.active_tab_idx);
                if self.active_tab_idx >= self.tabs.len() {
                    self.active_tab_idx = self.tabs.len() - 1;
                }
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        // Standard Ctrl+Tab, Mod+Alt+Left/Right, & Option+Left/Right tab switching in focused panel
        let ctrl_tab = mods.control && !mods.platform && !mods.alt && key == "tab";
        let opt_tab = !cmd_or_ctrl && !mods.shift && !mods.control && mods.alt && (key == "left" || key == "right");
        if ctrl_tab
            || opt_tab
            || shortcut_matches(cx, "next_tab", &ev.keystroke)
            || shortcut_matches(cx, "prev_tab", &ev.keystroke)
        {
            let reverse = (ctrl_tab && mods.shift)
                || (opt_tab && key == "left")
                || shortcut_matches(cx, "prev_tab", &ev.keystroke);
            let handled_dock_tabs = self
                .dock_area
                .update(cx, |d, cx| d.switch_tab_in_focused_panel(reverse, window, cx))
                .map(|n| n > 1)
                .unwrap_or(false);
            if !handled_dock_tabs && self.tabs.len() > 1 {
                let next_ix = if reverse {
                    if self.active_tab_idx == 0 {
                        self.tabs.len() - 1
                    } else {
                        self.active_tab_idx - 1
                    }
                } else {
                    (self.active_tab_idx + 1) % self.tabs.len()
                };
                self.activate_console_tab(next_ix, true, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if cmd_or_ctrl
            && !mods.shift
            && !mods.alt
            && let Ok(digit) = key.parse::<usize>()
            && (1..=9).contains(&digit)
        {
            let ix = digit - 1;
            let switched = self
                .dock_area
                .update(cx, |d, cx| d.select_tab_in_focused_panel(ix, window, cx));
            if !switched && ix < self.tabs.len() {
                self.activate_console_tab(ix, true, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if cmd_or_ctrl && matches!(key, "/" | "i") {
            if key == "i" {
                self.reveal_section(WorkspaceSection::Inspector, window, cx);
            } else {
                self.show_shortcuts_modal = !self.show_shortcuts_modal;
                if self.show_shortcuts_modal {
                    self.focus_handle.focus(window);
                }
                cx.notify();
            }
            cx.stop_propagation();
        }
    }

    pub fn render_dock_section(
        &mut self,
        section: WorkspaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        match section {
            WorkspaceSection::Explorer => self.render_explorer_pane(&theme, window, cx).into_any_element(),
            WorkspaceSection::QueryEditor => self.render_editor_pane(&theme, window, cx).into_any_element(),
            WorkspaceSection::DataGrid => {
                if let Some(tab) = self.tabs.get(self.active_tab_idx) {
                    div().size_full().overflow_hidden().child(tab.grid.clone()).into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            WorkspaceSection::Plan => {
                let has_plan = self
                    .tabs
                    .get(self.active_tab_idx)
                    .is_some_and(|t| !t.explain_text.trim().is_empty());
                let plan_txt = self
                    .tabs
                    .get(self.active_tab_idx)
                    .map(|t| t.explain_text.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        "Click 'Explain' in the SQL Console toolbar or 'Run Explain' above to view the execution plan."
                            .to_string()
                    });
                let (lines, _) = build_syntax_folded_lines(&plan_txt, None, &HashSet::new());
                let mono = cx.theme().mono_font_family.clone();
                let r_b = r_xs(cx);
                let plan_copy = plan_txt.clone();
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(gpui::transparent_black())
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_secondary)
                                    .child(if has_plan {
                                        "Execution Plan"
                                    } else {
                                        "Execution Plan (Not run)"
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("plan-wrap-btn")
                                            .with_size(Size::XSmall)
                                            .label("Wrap")
                                            .map(|b| if self.wrap_fold_lines { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.wrap_fold_lines = !this.wrap_fold_lines;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("plan-run-btn")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("Run Explain")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.explain_active_query(window, cx);
                                            })),
                                    )
                                    .when(has_plan, |bar| {
                                        bar.child(
                                            Button::new("plan-copy-btn")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .label("Copy Plan")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui::ClipboardItem::new_string(
                                                            plan_copy.clone(),
                                                        ),
                                                    );
                                                    this.status_notice =
                                                        "Copied execution plan.".to_string();
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            ),
                    )
                    .child({
                        let wrap = self.wrap_fold_lines;
                        v_flex()
                            .id("plan-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .py_1()
                            .pb_4()
                            .pr_3()
                            .map(|el| {
                                if wrap {
                                    el.overflow_y_scrollbar()
                                } else {
                                    el.overflow_scrollbar()
                                }
                            })
                            .children(lines.iter().enumerate().map(|(ix, line)| {
                                render_fold_line_row_opts(
                                    line,
                                    ix,
                                    &theme,
                                    mono.clone(),
                                    cx.theme().mono_font_size,
                                    r_b,
                                    wrap,
                                    |_, _, _| {},
                                )
                            }))
                    })
                    .into_any_element()
            }
            WorkspaceSection::SqlDiff => {
                let (stmts, diff_err, staged_count, target_tbl) =
                    match self.tabs.get(self.active_tab_idx) {
                        Some(t) => {
                            let g = t.grid.read(cx);
                            let count = g.staged_change_count();
                            let tbl = g.source_table_name();
                            match g.preview_staged_sql() {
                                Ok(s) => (s, None, count, tbl),
                                Err(e) => (Vec::new(), Some(e), count, tbl),
                            }
                        }
                        None => (Vec::new(), None, 0, None),
                    };
                let txt = if !stmts.is_empty() {
                    stmts.join("\n")
                } else if let Some(err) = diff_err.filter(|_| staged_count > 0) {
                    format!(
                        "-- {staged_count} staged cell edit(s) pending, cannot generate single-table SQL:\n-- {err}"
                    )
                } else {
                    "-- No pending grid mutations.\n-- Double-click any cell (or press Enter / Edit) to modify cells and preview SQL here."
                        .to_string()
                };
                let (lines, _) = build_syntax_folded_lines(&txt, Some("sql"), &HashSet::new());
                let mono = cx.theme().mono_font_family.clone();
                let r_b = r_xs(cx);
                let active_grid = self.tabs.get(self.active_tab_idx).map(|t| t.grid.clone());
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .when(!stmts.is_empty() || staged_count > 0, |col| {
                        let stmts_exec = stmts.clone();
                        let txt_copy = txt.clone();
                        let grid_discard = active_grid.clone();
                        let tbl_suffix = target_tbl
                            .as_ref()
                            .map(|n| format!(" · {n}"))
                            .unwrap_or_default();
                        col.child(
                            h_flex()
                                .w_full()
                                .px_2()
                                .py_1()
                                .border_b_1()
                                .border_color(theme.border)
                                .bg(gpui::transparent_black())
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.warning)
                                        .child(if !stmts.is_empty() {
                                            format!(
                                                "{} pending SQL statement(s){tbl_suffix}",
                                                stmts.len()
                                            )
                                        } else {
                                            format!("{staged_count} pending cell edit(s){tbl_suffix}")
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .when(!stmts.is_empty(), |bar| {
                                            bar.child(
                                                Button::new("diff-copy-btn")
                                                    .ghost()
                                                    .with_size(Size::XSmall)
                                                    .label("Copy SQL")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.write_to_clipboard(
                                                            gpui::ClipboardItem::new_string(
                                                                txt_copy.clone(),
                                                            ),
                                                        );
                                                        this.status_notice =
                                                            "Copied SQL Diff statements."
                                                                .to_string();
                                                        cx.notify();
                                                    })),
                                            )
                                        })
                                        .when_some(grid_discard, |bar, g| {
                                            bar.child(
                                                Button::new("diff-discard-btn")
                                                    .ghost()
                                                    .with_size(Size::XSmall)
                                                    .label("Discard")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        g.update(cx, |grid, cx| {
                                                            grid.discard_staged(cx);
                                                        });
                                                        this.status_notice =
                                                            "Discarded pending grid mutations."
                                                                .to_string();
                                                        cx.notify();
                                                    })),
                                            )
                                        })
                                        .when(!stmts.is_empty(), |bar| {
                                            bar.child(
                                                Button::new("diff-commit-btn")
                                                    .primary()
                                                    .with_size(Size::XSmall)
                                                    .label("Commit Transaction")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.execute_commit_statements(
                                                                stmts_exec.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        }),
                                ),
                        )
                    })
                    .child({
                        let wrap = self.wrap_fold_lines;
                        v_flex()
                            .id("diff-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .py_1()
                            .pb_4()
                            .pr_3()
                            .map(|el| {
                                if wrap {
                                    el.overflow_y_scrollbar()
                                } else {
                                    el.overflow_scrollbar()
                                }
                            })
                            .children(lines.iter().enumerate().map(|(ix, line)| {
                                render_fold_line_row_opts(
                                    line,
                                    ix,
                                    &theme,
                                    mono.clone(),
                                    cx.theme().mono_font_size,
                                    r_b,
                                    wrap,
                                    |_, _, _| {},
                                )
                            }))
                    })
                    .into_any_element()
            }
            WorkspaceSection::History => {
                let limit = self.prefs.max_history_entries;
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(gpui::transparent_black())
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "Query History ({} / {} retained)",
                                        self.history.len(),
                                        limit
                                    )),
                            )
                            .when(!self.history.is_empty(), |bar| {
                                bar.child(
                                    Button::new("hist-clear-btn")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("Clear")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.history.clear();
                                            save_history(
                                                this.extensions.config_dir(),
                                                &this.history,
                                                this.prefs.max_history_entries,
                                            );
                                            this.status_notice =
                                                "Cleared persisted query history.".to_string();
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        v_flex()
                            .id("hist-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .p_1p5()
                            .pb_4()
                            .gap_1()
                            .when(self.history.is_empty(), |col| {
                                col.child(
                                    div()
                                        .p_2()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .child("No query history recorded yet."),
                                )
                            })
                            .children(self.history.iter().enumerate().map(|(ix, h)| {
                                let sql_to_load = if h.sql.is_empty() {
                                    h.sql_preview.clone()
                                } else {
                                    h.sql.clone()
                                };
                                div()
                                    .id(("hist-entry", ix))
                                    .w_full()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(r_xs(cx))
                                    .bg(theme.bg_surface)
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.bg_elevated))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                                            let sql_val = sql_to_load.clone();
                                            tab.editor.update(cx, |ed, cx| {
                                                ed.set_value(sql_val, window, cx);
                                            });
                                            this.reveal_section(
                                                WorkspaceSection::QueryEditor,
                                                window,
                                                cx,
                                            );
                                            this.status_notice =
                                                "Loaded query from history into SQL Console."
                                                    .to_string();
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .justify_between()
                                            .gap_2()
                                            .text_xs()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .text_color(theme.text_muted)
                                                            .child(h.timestamp.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(theme.accent)
                                                            .child(h.engine.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(cx.theme().mono_font_family.clone())
                                                            .text_color(if h.ok {
                                                                theme.text_primary
                                                            } else {
                                                                theme.danger
                                                            })
                                                            .truncate()
                                                            .child(h.sql_preview.clone()),
                                                    ),
                                            )
                                            .child(div().flex_none().text_color(theme.text_muted).child(
                                                if h.ok {
                                                    format!(
                                                        "{} rows · {:.1} ms",
                                                        h.rows, h.duration_ms
                                                    )
                                                } else {
                                                    h.error
                                                        .clone()
                                                        .unwrap_or_else(|| "ERR".to_string())
                                                },
                                            )),
                                    )
                            })),
                    )
                    .into_any_element()
            }
            WorkspaceSection::Inspector => self.render_inspector_panel(&theme, cx).into_any_element(),
            WorkspaceSection::Ddl => {
                let ddl_val = self.ddl_editor.read(cx).value().to_string();
                let mono = cx.theme().mono_font_family.clone();
                let r_b = r_xs(cx);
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
                let (fold_lines, all_scopes) =
                    build_syntax_folded_lines(&ddl_val, ddl_hint, &self.ddl_collapsed_scopes);
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        Button::new("ddl-mode-edit")
                                            .with_size(Size::XSmall)
                                            .label("Editor")
                                            .map(|b| if !self.ddl_fold_mode { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ddl_fold_mode = false;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ddl-mode-fold")
                                            .with_size(Size::XSmall)
                                            .label("Scope View")
                                            .map(|b| if self.ddl_fold_mode { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ddl_fold_mode = true;
                                                cx.notify();
                                            })),
                                    )
                                    .when(self.ddl_fold_mode, |bar| {
                                        let all_s = all_scopes.clone();
                                        bar.child(
                                            Button::new("ddl-wrap-btn")
                                                .with_size(Size::XSmall)
                                                .label("Wrap")
                                                .map(|b| if self.wrap_fold_lines { b.primary() } else { b.ghost() })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.wrap_fold_lines = !this.wrap_fold_lines;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("ddl-exp-all")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .label("Expand All")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.ddl_collapsed_scopes.clear();
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("ddl-col-all")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .label("Collapse All")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.ddl_collapsed_scopes =
                                                        all_s.iter().cloned().collect();
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("ddl-format-btn")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("Format")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let raw = this.ddl_editor.read(cx).value().to_string();
                                                let out = auto_format_text(&raw, AutoFormatMode::Auto);
                                                let formatted = if out.ok {
                                                    out.formatted
                                                } else {
                                                    format_sql_pretty(&raw)
                                                };
                                                this.ddl_editor.update(cx, |ed, cx| {
                                                    ed.set_value(formatted, window, cx);
                                                });
                                                this.status_notice = "Formatted DDL / Schema view.".to_string();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ddl-to-console")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("Copy to Console")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let ddl = this.ddl_editor.read(cx).value().to_string();
                                                this.insert_snippet_into_active(&ddl, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .when(!self.ddl_fold_mode, |col| {
                        col.child(
                            div()
                                .flex_1()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    Input::new(&self.ddl_editor)
                                        .appearance(false)
                                        .h_full()
                                        .bordered(false),
                                ),
                        )
                    })
                    .when(self.ddl_fold_mode, |col| {
                        let ws_ent = cx.entity().clone();
                        let wrap = self.wrap_fold_lines;
                        col.child(
                            v_flex()
                                .id("ddl-fold-scroll")
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .py_1()
                                .pb_4()
                                .pr_3()
                                .map(|el| {
                                    if wrap {
                                        el.overflow_y_scrollbar()
                                    } else {
                                        el.overflow_scrollbar()
                                    }
                                })
                                .children(fold_lines.iter().enumerate().map(|(ix, line)| {
                                    let we = ws_ent.clone();
                                    render_fold_line_row_opts(
                                        line,
                                        ix,
                                        &theme,
                                        mono.clone(),
                                        cx.theme().mono_font_size,
                                        r_b,
                                        wrap,
                                        move |sid, _, cx| {
                                            we.update(cx, |this, cx| {
                                                if !this.ddl_collapsed_scopes.insert(sid.clone()) {
                                                    this.ddl_collapsed_scopes.remove(&sid);
                                                }
                                                cx.notify();
                                            });
                                        },
                                    )
                                })),
                        )
                    })
                    .into_any_element()
            }
            WorkspaceSection::Customize => {
                if self.customize_tab == CustomizeTab::Fonts {
                    self.ensure_all_fonts_registered(cx);
                }
                self.render_customize_panel(&theme, window, cx).into_any_element()
            }
            WorkspaceSection::Tools => self.render_tools_and_extensions_panel(&theme, cx).into_any_element(),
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
        let active_profile = self
            .active_connection_id
            .and_then(|id| self.profiles.iter().find(|p| p.id == id))
            .cloned();

        let (
            active_diag,
            active_diag_ok,
            active_sel_summary,
            active_staged_n,
            active_rows,
            active_cols,
            active_latency,
        ) = if let Some(tab) = self.tabs.get(self.active_tab_idx) {
            let grid = tab.grid.read(cx);
            (
                tab.diagnostic.clone(),
                tab.diagnostic_ok,
                grid.selection_summary(),
                grid.staged_change_count(),
                grid.visible_row_count(),
                grid.col_count(),
                grid.result().execution_time_ms,
            )
        } else {
            (String::new(), true, String::new(), 0, 0, 0, 0.0)
        };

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

        v_flex()
            .id("kosh-workspace-root")
            .key_context("KoshWorkspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .text_color(theme.text_primary)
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
                let _ = this.extensions.reload_all();
                for drv in this.extensions.external_drivers() {
                    this.manager.register_external_driver(drv);
                }
                this.sync_completion_context();
                this.apply_preferences(cx);
                this.status_notice = "Reloaded extensions & Rhai scripts.".to_string();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseActiveQueryTab, win, cx| {
                if this.tabs.len() > 1 {
                    this.tabs.remove(this.active_tab_idx);
                    let next = this.active_tab_idx.min(this.tabs.len() - 1);
                    this.activate_console_tab(next, true, win, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FormatActiveSql, win, cx| this.format_active_sql(win, cx)))
            .on_action(cx.listener(|this, _: &BatchEditSelection, win, cx| {
                this.reveal_section(WorkspaceSection::DataGrid, win, cx);
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.begin_edit_selection(win, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &SetSelectionNull, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.set_selected_cells_null(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionTsv, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.copy_selection_tsv(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionCsv, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.copy_selection_csv(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionJson, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.copy_selection_json(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CopySelectionMarkdown, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.copy_selection_markdown(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &PasteSelectionTsv, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.paste_tsv_into_selection(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &StageAddRow, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.stage_add_row(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &StageDeleteRows, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.stage_delete_selected_rows(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &UndoStagedGridChange, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.undo_staged(cx));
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
                let handled = this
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
                let handled = this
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
                this.dock_area.update(cx, |d, cx| d.focus_next_panel(false, win, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusPrevDockPanel, win, cx| {
                this.dock_area.update(cx, |d, cx| d.focus_next_panel(true, win, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelLeft, win, cx| {
                this.dock_area
                    .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Left, win, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelRight, win, cx| {
                this.dock_area
                    .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Right, win, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelUp, win, cx| {
                this.dock_area
                    .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Top, win, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusDockPanelDown, win, cx| {
                this.dock_area
                    .update(cx, |d, cx| d.focus_panel_in_direction(Placement::Bottom, win, cx));
            }))
            .on_action(cx.listener(|this, _: &RevealExplorer, win, cx| {
                this.reveal_section(WorkspaceSection::Explorer, win, cx);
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
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.request_commit(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &DiscardStagedChanges, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.discard_staged(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &RefreshActiveCatalog, win, cx| {
                if let Some(cid) = this.active_connection_id {
                    this.connect_profile(cid, false, win, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &kosh_ui::input::Undo, window, cx| {
                if !this.any_text_input_focused(window, cx)
                    && let Some(tab) = this.tabs.get(this.active_tab_idx)
                {
                    tab.grid.update(cx, |g, cx| g.undo_staged(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenKeyboardShortcuts, win, cx| {
                if !this.has_modal_open() {
                    this.previous_focus = win.focused(cx);
                }
                this.show_shortcuts_modal = true;
                this.focus_handle.focus(win);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ExpandViewerScopes, _, cx| {
                this.inspector_collapsed_scopes.clear();
                this.ddl_collapsed_scopes.clear();
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.expand_all_scopes(cx));
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CollapseViewerScopes, _, cx| {
                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                    tab.grid.update(cx, |g, cx| g.collapse_all_scopes(cx));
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
                    if this.context_menu.is_some() {
                        this.context_menu = None;
                        cx.notify();
                    }
                }),
            )
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .on_key_down(cx.listener(Self::handle_workspace_key_down))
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
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme.accent)
                                .child("KOSH"),
                        );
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
                                        .items_center()
                                        .child(div().w(px(6.0)).h(px(6.0)).rounded(r_pill(cx)).bg(env_col))
                                        .child(
                                            div()
                                                .text_xs()
                                                .truncate()
                                                .text_color(theme.text_secondary)
                                                .child(format!(
                                                    "{} · {}",
                                                    prof.name,
                                                    prof.engine.short_badge()
                                                )),
                                        ),
                                )
                            }),
                        )
                        // Center IDE-native Quick Open / Search Everywhere Trigger
                        .child(
                            h_flex()
                                .id("tb-search-everywhere")
                                .flex_1()
                                .min_w(px(140.0))
                                .max_w(px(360.0))
                                .h(px(24.0))
                                .px_2()
                                .gap_1p5()
                                .items_center()
                                .justify_between()
                                .rounded(r_md(cx))
                                .bg(theme.bg_base.opacity(0.78))
                                .border_1()
                                .border_color(theme.border.opacity(0.9))
                                .hover(|s| s.bg(theme.bg_surface).border_color(theme.accent.opacity(0.85)))
                                .cursor_pointer()
                                .tooltip(|window, cx| {
                                    Tooltip::new("Search Everywhere (⌘K) · Quick Open (⌘P) · Switch Panels (⇧⌘P)")
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_search_with_mode(SearchMode::Everything, window, cx);
                                }))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .text_color(theme.text_muted)
                                                .child(Icon::new(IconName::Search).size(px(12.5))),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_size(rems(0.82))
                                                .truncate()
                                                .text_color(theme.text_muted)
                                                .child("Search commands, tables, tabs..."),
                                        ),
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
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_shrink_0()
                                .items_center()
                                .child(
                                    Button::new("tb-new-conn")
                                        .outline()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Plus)
                                        .label("DB")
                                        .tooltip("New Database Connection")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_modal_focused(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("tb-new-console")
                                        .outline()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Plus)
                                        .label("Tab")
                                        .tooltip("New Query Console Tab")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.new_console_tab(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("tb-layout-cycle")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label(format!("Layout: {}", self.prefs.layout_preset))
                                        .tooltip("Switch Workspace Layout Preset")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let next = match this.prefs.layout_preset.as_str() {
                                                "datagrip-studio" => "vscode-minimal",
                                                "vscode-minimal" => "side-by-side",
                                                "side-by-side" => "dba-split",
                                                _ => "datagrip-studio",
                                            };
                                            this.switch_layout_preset(next, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("tb-shortcuts")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("?")
                                        .tooltip(format!(
                                            "Keyboard Shortcuts ({})",
                                            shortcut_label(cx, "shortcuts_help")
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if this.show_shortcuts_modal {
                                                this.close_all_modals(window, cx);
                                            } else {
                                                if !this.has_modal_open() {
                                                    this.previous_focus = window.focused(cx);
                                                }
                                                this.show_shortcuts_modal = true;
                                                this.focus_handle.focus(window);
                                                cx.notify();
                                            }
                                        })),
                                ),
                        )
                }),
            )
            // 2. Full-Width Drag-and-Drop DockArea Workspace (Every panel including Explorer is dockable)
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(self.dock_area.clone()),
            )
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
                            .when(!active_sel_summary.is_empty(), |h| {
                                h.child(
                                    div()
                                        .px_1p5()
                                        .rounded(r_xs(cx))
                                        .bg(theme.accent_muted)
                                        .text_color(theme.selection_border)
                                        .child(active_sel_summary),
                                )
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
                            .child(
                                div()
                                    .text_color(if active_diag_ok {
                                        theme.success
                                    } else {
                                        theme.warning
                                    })
                                    .child(active_diag),
                            )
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
                            .child(
                                div()
                                    .id("sb-zoom-pill")
                                    .cursor_pointer()
                                    .text_color(theme.text_muted)
                                    .hover(|s| s.text_color(theme.text_primary))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.prefs.ui_scale = 1.0;
                                        this.ui_scale_slider.update(cx, |s, cx| s.set_value(1.0, window, cx));
                                        this.apply_preferences(cx);
                                    }))
                                    .child(format!("Zoom {:.0}%", self.prefs.ui_scale * 100.0)),
                            )
                            .child({
                                let err_n = self.diagnostics.error_count();
                                let col = if err_n > 0 { theme.danger } else { theme.text_muted };
                                div()
                                    .id("sb-diag-pill")
                                    .cursor_pointer()
                                    .text_color(col)
                                    .hover(|s| s.text_color(theme.text_primary))
                                    .on_click(cx.listener(|this, _, window, cx| {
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
                                    .text_color(theme.text_muted)
                                    .child(format!("RAM {:.0} MB", self.rss_mb)),
                            ),
                    ),
            )
            // 4. Overlays / Modals
            .when(self.show_search_everywhere, |root| {
                root.child(self.render_search_everywhere_modal(&theme, window, cx))
            })
            .when(self.show_shortcuts_modal, |root| {
                root.child(self.render_shortcuts_modal(&theme, window, cx))
            })
            .when(self.show_updates_modal, |root| {
                root.child(self.render_updates_modal(&theme, cx))
            })
            .when_some(self.post_update_notes_modal.clone(), |root, notes| {
                root.child(self.render_release_notes_modal(&theme, notes, cx))
            })
            .when_some(self.crash_report_modal.clone(), |root, report| {
                root.child(self.render_crash_report_modal(&theme, report, cx))
            })
            .when(self.connection_modal.is_some(), |root| {
                root.child(self.render_connection_modal(&theme, window, cx))
            })
            .when(self.save_query_modal.is_some(), |root| {
                root.child(self.render_save_query_modal(&theme, cx))
            })
            .when(self.table_designer_modal.is_some(), |root| {
                root.child(self.render_table_designer_modal(&theme, cx))
            })
            .when_some(self.commit_diff_modal.clone(), |root, stmts| {
                root.child(self.render_commit_diff_modal(&theme, stmts, cx))
            })
            .when_some(self.context_menu.clone(), |root, cm| {
                root.child(self.render_workspace_context_menu(cm, &theme, window, cx))
            })
            .when(self.color_picker.is_some(), |root| {
                root.child(self.render_color_picker_popover(&theme, window, cx))
            })
    }
}

impl KoshWorkspace {
    fn render_explorer_pane(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let filter_text = self
            .explorer_filter
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let hidden_count = self.profiles.iter().filter(|p| p.hidden).count();
        let mut flat_items: Vec<gpui::AnyElement> = Vec::new();
        let mut row_pos: HashMap<String, usize> = HashMap::new();

        for prof in &self.profiles {
            if prof.hidden && !self.show_hidden_connections {
                continue;
            }
            let cid = prof.id;
            let is_hidden_prof = prof.hidden;
            let is_connected = self.manager.is_connected(cid);
            let is_connecting = self.connecting_ids.contains(&cid);
            let is_active = self.active_connection_id == Some(cid);
            let is_hovered_row = self.hovered_connection_id == Some(cid);
            let conn_key = format!("conn:{cid}");
            let is_expanded = self.expanded_nodes.contains(&conn_key);
            let catalog = if is_expanded || !filter_text.is_empty() {
                self.catalogs.get(&cid).cloned()
            } else {
                None
            };
            let env_col = hex_hsla(prof.environment.accent_hex());
            let badge_label = prof.engine.short_badge().to_string();
            let prof_name = prof.name.clone();
            let conn_fh = window
                .use_keyed_state(("exp-conn-fh", cid.as_u128() as u64), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            let conn_focused = conn_fh.is_focused(window);
            let conn_fh_click = conn_fh.clone();
            let conn_key_kb = conn_key.clone();

            row_pos.insert(conn_key.clone(), flat_items.len());
            flat_items.push(
                h_flex()
                    .id(("conn-row", cid.as_u128() as u64))
                    .track_focus(&conn_fh)
                    .w_full()
                    .pl(px(4.0))
                    .pr_1p5()
                    .py_1()
                    .gap_1()
                    .rounded(r_xs(cx))
                    .when(is_hidden_prof, |row| row.opacity(0.65))
                    .bg(if is_active { theme.accent_muted } else { gpui::transparent_black() })
                    .hover(|s| s.bg(theme.bg_elevated))
                    .focus_ring(conn_focused, px(0.), window, cx)
                    .cursor_pointer()
                    .items_center()
                    .justify_between()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            if this.hovered_connection_id != Some(cid) {
                                this.hovered_connection_id = Some(cid);
                                cx.notify();
                            }
                        } else if this.hovered_connection_id == Some(cid) {
                            this.hovered_connection_id = None;
                            cx.notify();
                        }
                    }))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.ensure_catalog_loaded(cid);
                            if this.manager.is_connected(cid) || this.catalogs.contains_key(&cid) {
                                this.active_connection_id = Some(cid);
                                if !this.expanded_nodes.insert(conn_key_kb.clone()) {
                                    this.expanded_nodes.remove(&conn_key_kb);
                                } else if this.prefs.explorer_detailed {
                                    this.expand_default_detailed_nodes(cid);
                                }
                                this.sync_completion_context();
                                cx.notify();
                            } else {
                                this.connect_profile(cid, false, window, cx);
                            }
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&conn_fh_click);
                        this.ensure_catalog_loaded(cid);
                        if this.manager.is_connected(cid) {
                            this.active_connection_id = Some(cid);
                            if !this.expanded_nodes.insert(conn_key.clone()) {
                                this.expanded_nodes.remove(&conn_key);
                            } else if this.prefs.explorer_detailed {
                                this.expand_default_detailed_nodes(cid);
                            }
                            this.sync_completion_context();
                            cx.notify();
                        } else {
                            this.connect_profile(cid, false, window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.context_menu = Some(WorkspaceContextMenu {
                                position: ev.position,
                                target: WorkspaceMenuTarget::ExplorerConnection(cid),
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(14.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(theme.text_secondary)
                                    .child(
                                        Icon::new(if is_expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .size(px(13.5)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(6.5))
                                    .h(px(6.5))
                                    .flex_shrink_0()
                                    .rounded(r_pill(cx))
                                    .bg(if is_connected {
                                        theme.success
                                    } else if is_connecting {
                                        theme.warning
                                    } else {
                                        theme.text_muted
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(engine_color(&prof.engine))
                                    .child(Icon::new(engine_icon(&prof.engine)).size(px(14.5))),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_1()
                                    .rounded(r_xs(cx))
                                    .bg(env_col.opacity(0.18))
                                    .border_1()
                                    .border_color(env_col.opacity(0.45))
                                    .text_color(env_col)
                                    .text_size(rems(0.82))
                                    .line_height(rems(1.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(badge_label),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(rems(0.88))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(prof_name),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .when(is_hidden_prof, |h| {
                                h.child(
                                    div()
                                        .px_1()
                                        .rounded(r_xs(cx))
                                        .bg(theme.text_muted.opacity(0.16))
                                        .text_color(theme.text_muted)
                                        .text_size(rems(0.76))
                                        .child("hidden"),
                                )
                            })
                            .when(is_connecting, |h| {
                                h.child(
                                    div()
                                        .px_1()
                                        .rounded(r_xs(cx))
                                        .bg(theme.warning.opacity(0.18))
                                        .text_color(theme.warning)
                                        .text_size(rems(0.84))
                                        .child("connecting..."),
                                )
                            })
                            .when(!is_hovered_row && !is_connected && !is_connecting && catalog.is_some(), |h| {
                                h.child(
                                    div()
                                        .text_size(rems(0.84))
                                        .text_color(theme.text_muted)
                                        .child("cached"),
                                )
                            })
                            .when(is_hovered_row, |row| {
                                row.child(
                                    h_flex()
                                        .id(("conn-actions", cid.as_u128() as u64))
                                        .gap_0p5()
                                        .items_center()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .child(
                                            Button::new(("conn-edit", cid.as_u128() as u64))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Settings2)
                                                .tooltip("Edit Connection")
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.open_edit_connection_modal(cid, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(("conn-hide", cid.as_u128() as u64))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(if is_hidden_prof {
                                                    IconName::Eye
                                                } else {
                                                    IconName::EyeOff
                                                })
                                                .tooltip(if is_hidden_prof {
                                                    "Unhide Connection"
                                                } else {
                                                    "Hide Connection from Explorer"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_connection_hidden(cid, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(("conn-del", cid.as_u128() as u64))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Close)
                                                .tooltip("Remove Connection")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_connection(cid, cx);
                                                })),
                                        ),
                                )
                            }),
                    )
                    .into_any_element(),
            );

            if is_expanded && let Some(cat) = catalog {
                if self.prefs.explorer_detailed {
                    self.push_detailed_explorer_for_profile(
                        prof,
                        &cat,
                        &filter_text,
                        theme,
                        cx,
                        &mut flat_items,
                        &mut row_pos,
                    );
                } else if matches!(prof.engine, EngineKind::Redis | EngineKind::Valkey) {
                    self.push_redis_keyspaces(
                        cid,
                        &prof.engine,
                        &cat,
                        &filter_text,
                        theme,
                        cx,
                        &mut flat_items,
                        false,
                    );
                } else {
                    let eng_col = engine_color(&prof.engine);
                    let eng_ico = engine_icon(&prof.engine);
                    let multi_schema = prof.engine.explorer_uses_schemas();
                    for db in &cat.databases {
                        for sc in &db.schemas {
                            let heading = if prof.engine == EngineKind::MongoDb {
                                db.name.clone()
                            } else if multi_schema || sc.name != db.name {
                                format!("{} / {}", db.name, sc.name)
                            } else {
                                db.name.clone()
                            };
                            flat_items.push(
                                h_flex()
                                    .w_full()
                                    .h(px(22.0))
                                    .pl(px(4.0))
                                    .pr_2()
                                    .gap_1()
                                    .items_center()
                                    .child(Self::explorer_depth_guides(1, theme))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(eng_col)
                                            .child(Icon::new(eng_ico.clone()).size(px(13.0))),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(0.86))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_muted)
                                            .truncate()
                                            .child(heading),
                                    )
                                    .into_any_element(),
                            );

                            for tbl in &sc.tables {
                                if !filter_text.is_empty()
                                    && !fuzzy_matches(&filter_text, &tbl.name)
                                    && !fuzzy_matches(&filter_text, &format!("{}.{}", sc.name, tbl.name))
                                {
                                    continue;
                                }
                                let idx = flat_items.len();
                                flat_items.push(self.explorer_table_row(
                                    theme,
                                    cx,
                                    cid,
                                    &sc.name,
                                    tbl,
                                    2,
                                    false,
                                    None,
                                    &mut row_pos,
                                    idx,
                                ));
                            }

                            for vw in &sc.views {
                                if !filter_text.is_empty()
                                    && !fuzzy_matches(&filter_text, &vw.name)
                                    && !fuzzy_matches(&filter_text, &format!("{}.{}", sc.name, vw.name))
                                {
                                    continue;
                                }
                                let idx = flat_items.len();
                                flat_items.push(self.explorer_view_row(
                                    theme,
                                    cx,
                                    cid,
                                    &sc.name,
                                    vw,
                                    2,
                                    &mut row_pos,
                                    idx,
                                ));
                            }

                            for rtn in &sc.routines {
                                if !filter_text.is_empty()
                                    && !fuzzy_matches(&filter_text, &rtn.name)
                                    && !fuzzy_matches(&filter_text, &format!("{}.{}", sc.name, rtn.name))
                                {
                                    continue;
                                }
                                flat_items.push(self.explorer_routine_row(
                                    theme,
                                    cx,
                                    cid,
                                    &sc.name,
                                    rtn,
                                    2,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if flat_items.is_empty() && hidden_count > 0 {
            flat_items.push(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_3()
                    .gap_2()
                    .items_center()
                    .text_size(rems(0.84))
                    .text_color(theme.text_muted)
                    .child(format!("{hidden_count} hidden connections"))
                    .child(
                        Button::new("exp-reveal-hidden-inline")
                            .outline()
                            .with_size(Size::XSmall)
                            .icon(IconName::Eye)
                            .label("Show")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_hidden_connections = true;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }

        // Saved Queries library inside Explorer
        let sq_group_key = "exp:saved-queries".to_string();
        let sq_expanded = self.expanded_nodes.contains(&sq_group_key) || !filter_text.is_empty();
        let matching_queries: Vec<SavedQuery> = self
            .saved_queries
            .iter()
            .filter(|q| {
                filter_text.is_empty()
                    || fuzzy_matches(&filter_text, &q.name)
                    || fuzzy_matches(&filter_text, &q.folder)
                    || fuzzy_matches(&filter_text, &q.sql)
            })
            .cloned()
            .collect();
        if !self.saved_queries.is_empty() || filter_text.is_empty() {
            row_pos.insert(sq_group_key.clone(), flat_items.len());
            let sq_count = matching_queries.len();
            flat_items.push(
                h_flex()
                    .id("exp-saved-queries-hdr")
                    .w_full()
                    .pl(px(6.0))
                    .pr_2()
                    .py_1()
                    .mt_1()
                    .border_t_1()
                    .border_color(theme.border.opacity(0.65))
                    .gap_1p5()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_elevated))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let key = "exp:saved-queries".to_string();
                        if !this.expanded_nodes.insert(key.clone()) {
                            this.expanded_nodes.remove(&key);
                        }
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Icon::new(if sq_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(12.0))
                                .text_color(theme.text_muted),
                            )
                            .child(
                                Icon::new(IconName::BookOpen)
                                    .size(px(13.0))
                                    .text_color(theme.accent),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.84))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_secondary)
                                    .truncate()
                                    .child(format!("Saved Queries ({sq_count})")),
                            ),
                    )
                    .child(
                        Button::new("exp-save-active-query")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(IconName::Plus)
                            .label("Save")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.save_active_query(true, window, cx);
                            })),
                    )
                    .into_any_element(),
            );

            if sq_expanded {
                if matching_queries.is_empty() {
                    flat_items.push(
                        div()
                            .w_full()
                            .pl(px(26.0))
                            .pr_2()
                            .py_1()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("No saved queries yet. Press Save or Cmd/Ctrl+S.")
                            .into_any_element(),
                    );
                } else {
                    for q in matching_queries {
                        let qid = q.id;
                        let eng_col = engine_color(&q.engine);
                        let badge = q.engine.short_badge().to_string();
                        let qname = q.name.clone();
                        let qfolder = q.folder.clone();
                        let is_open = self
                            .tabs
                            .get(self.active_tab_idx)
                            .and_then(|t| t.saved_query_id)
                            == Some(qid);
                        flat_items.push(
                            h_flex()
                                .id(("exp-sq", qid.as_u128() as u64))
                                .w_full()
                                .pl(px(22.0))
                                .pr_2()
                                .py_1()
                                .gap_1p5()
                                .rounded(r_xs(cx))
                                .items_center()
                                .justify_between()
                                .bg(if is_open {
                                    theme.accent_muted
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(theme.bg_elevated))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_saved_query_in_tab(qid, window, cx);
                                }))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .px_1()
                                                .rounded(r_xs(cx))
                                                .bg(eng_col.opacity(0.16))
                                                .text_size(rems(0.72))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(eng_col)
                                                .child(badge),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(rems(0.84))
                                                .text_color(theme.text_primary)
                                                .child(qname),
                                        )
                                        .when(!qfolder.is_empty() && qfolder != "General", |h| {
                                            h.child(
                                                div()
                                                    .text_size(rems(0.72))
                                                    .text_color(theme.text_muted)
                                                    .child(qfolder),
                                            )
                                        }),
                                )
                                .child(
                                    Button::new(("exp-sq-del", qid.as_u128() as u64))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Delete)
                                        .tooltip("Delete saved query")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.delete_saved_query(qid, cx);
                                        })),
                                )
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        *self.explorer_row_positions.borrow_mut() = row_pos;

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .px_1p5()
                    .py_1()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(gpui::transparent_black())
                    .child(
                        div().flex_1().child(
                            Input::new(&self.explorer_filter)
                                .with_size(Size::XSmall)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .size(px(12.0))
                                        .text_color(theme.text_muted),
                                )
                                .cleanable(true),
                        ),
                    )
                    .when(hidden_count > 0, |row| {
                        row.child(
                            Button::new("exp-hidden-toggle")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(if self.show_hidden_connections {
                                    IconName::Eye
                                } else {
                                    IconName::EyeOff
                                })
                                .label(format!("{hidden_count}"))
                                .tooltip(if self.show_hidden_connections {
                                    "Hide hidden connections"
                                } else {
                                    "Show hidden connections"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_hidden_connections = !this.show_hidden_connections;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("exp-mode-toggle")
                            .outline()
                            .with_size(Size::XSmall)
                            .icon(if self.prefs.explorer_detailed {
                                IconName::Layers
                            } else {
                                IconName::Columns3
                            })
                            .label(if self.prefs.explorer_detailed { "Full" } else { "Simple" })
                            .tooltip("Toggle Explorer tree between Simple and Complete Details")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefs.explorer_detailed = !this.prefs.explorer_detailed;
                                if this.prefs.explorer_detailed {
                                    let ids: Vec<Uuid> = this.profiles.iter().map(|p| p.id).collect();
                                    for cid in ids {
                                        if this.expanded_nodes.contains(&format!("conn:{cid}")) {
                                            this.expand_default_detailed_nodes(cid);
                                        }
                                    }
                                }
                                this.apply_preferences(cx);
                            })),
                    )
                    .child(
                        Button::new("exp-add")
                            .outline()
                            .with_size(Size::XSmall)
                            .icon(IconName::Plus)
                            .tooltip("New Database Connection")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_connection_modal_focused(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id("explorer-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.explorer_scroll)
                            .py_1()
                            .pb_4()
                            .pl_0()
                            .pr_3()
                            .gap_0()
                            .children(flat_items),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .w(px(14.0))
                            .child(
                                Scrollbar::vertical(&self.explorer_scroll)
                                    .scrollbar_show(ScrollbarShow::Always),
                            ),
                    ),
            )
    }

    fn expand_default_detailed_nodes(&mut self, cid: Uuid) {
        self.expanded_nodes.insert(format!("det:{cid}:dbs"));
        let Some(cat) = self.catalogs.get(&cid) else {
            return;
        };
        let engine = self
            .profiles
            .iter()
            .find(|p| p.id == cid)
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);
        let uses_schemas = engine.explorer_uses_schemas();
        if let Some(db) = cat.databases.first() {
            self.expanded_nodes.insert(format!("det:{cid}:db:{}", db.name));
            if uses_schemas {
                self.expanded_nodes
                    .insert(format!("det:{cid}:db:{}:schemas", db.name));
            }
            let target_sc = db
                .schemas
                .iter()
                .find(|s| s.name == "public" || s.name == "main" || s.name == "dbo")
                .or_else(|| db.schemas.first());
            if let Some(sc) = target_sc {
                self.expanded_nodes
                    .insert(format!("det:{cid}:db:{}:sc:{}", db.name, sc.name));
            }
        }
    }

    fn explorer_depth_guides(depth: u16, theme: &ResolvedKoshTheme) -> gpui::AnyElement {
        if depth == 0 {
            return div().w(px(2.0)).h_full().flex_shrink_0().into_any_element();
        }
        let guide_col = theme.border.opacity(0.65);
        h_flex()
            .h_full()
            .flex_shrink_0()
            .children((0..depth).map(|_| {
                div()
                    .w(px(12.0))
                    .h_full()
                    .flex()
                    .justify_center()
                    .child(div().w(px(1.0)).h_full().bg(guide_col))
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn explorer_folder_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        node_key: String,
        id_str: String,
        depth: u16,
        icon: IconName,
        icon_color: gpui::Hsla,
        label: String,
        count: Option<usize>,
    ) -> gpui::AnyElement {
        let is_open = self.expanded_nodes.contains(&node_key);
        h_flex()
            .id(SharedString::from(id_str))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.expanded_nodes.insert(node_key.clone()) {
                    this.expanded_nodes.remove(&node_key);
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(
                        div()
                            .w(px(14.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.text_secondary)
                            .child(
                                Icon::new(if is_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(13.5)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(18.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(icon_color)
                            .child(Icon::new(icon).size(px(14.5))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_primary)
                            .truncate()
                            .child(label),
                    ),
            )
            .when_some(count, |h, n| {
                h.child(
                    div()
                        .flex_shrink_0()
                        .ml_1p5()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(r_xs(cx))
                        .bg(icon_color.opacity(0.14))
                        .text_size(rems(0.84))
                        .line_height(rems(1.0))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(icon_color)
                        .child(format!("{n}")),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn explorer_action_leaf(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        id_str: String,
        depth: u16,
        icon: IconName,
        icon_color: gpui::Hsla,
        label: String,
        badge: Option<String>,
        conn_id: Uuid,
        tab_title: String,
        sql: Option<String>,
    ) -> gpui::AnyElement {
        h_flex()
            .id(SharedString::from(id_str))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .when(sql.is_some(), |el| el.cursor_pointer())
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(sql_q) = sql.clone() {
                    this.open_diagnostic_query_tab(tab_title.clone(), conn_id, sql_q, window, cx);
                }
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(div().w(px(2.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(icon_color)
                            .child(Icon::new(icon).size(px(13.5))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_secondary)
                            .truncate()
                            .child(label),
                    ),
            )
            .when_some(badge, |h, b| {
                h.child(
                    div()
                        .flex_shrink_0()
                        .ml_1p5()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(r_xs(cx))
                        .bg(icon_color.opacity(0.12))
                        .text_size(rems(0.84))
                        .line_height(rems(1.0))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(icon_color)
                        .child(b),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn explorer_table_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        cid: Uuid,
        sc_name: &str,
        tbl: &TableInfo,
        depth: u16,
        expandable: bool,
        det_tbl_key: Option<String>,
        row_pos: &mut HashMap<String, usize>,
        idx: usize,
    ) -> gpui::AnyElement {
        let is_active_tbl = matches!(
            &self.active_table_context,
            Some((ac, asc, atn))
                if *ac == cid
                    && atn == &tbl.name
                    && (asc.is_none()
                        || asc.as_deref() == tbl.schema.as_deref()
                        || asc.as_deref() == Some(sc_name))
        );
        row_pos.insert(
            format!("tbl:{cid}:{}:{}", tbl.schema.as_deref().unwrap_or(sc_name), tbl.name),
            idx,
        );
        row_pos.insert(format!("tbl:{cid}::{}", tbl.name), idx);

        let tbl_clone = tbl.clone();
        let tbl_rclick = tbl.clone();
        let fk_count = tbl.foreign_keys.len();
        let row_label = match (tbl.kind, tbl.row_count_estimate) {
            (TableKind::Collection, Some(n)) => format!("{} ({n} docs)", tbl.name),
            (_, Some(n)) => format!("{} ({n})", tbl.name),
            (_, None) => tbl.name.clone(),
        };
        let (obj_icon, obj_color) = match tbl.kind {
            TableKind::Collection => (IconName::DbCollection, hex_hsla("#10B981")),
            TableKind::ExternalTable => (IconName::Link2, hex_hsla("#14B8A6")),
            _ => (IconName::Table2, theme.accent),
        };
        let is_open = det_tbl_key
            .as_ref()
            .is_some_and(|k| self.expanded_nodes.contains(k));
        let id_prefix = if det_tbl_key.is_some() { "det-tbl" } else { "tbl" };

        h_flex()
            .id(SharedString::from(format!(
                "{id_prefix}-{cid}-{sc_name}-{}",
                tbl.name
            )))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .bg(if is_active_tbl {
                theme.selection_bg
            } else {
                gpui::transparent_black()
            })
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_data(cid, &tbl_clone, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = Some(WorkspaceContextMenu {
                        position: ev.position,
                        target: WorkspaceMenuTarget::ExplorerTable(cid, tbl_rclick.clone()),
                    });
                    cx.notify();
                }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(if expandable {
                        let key_opt = det_tbl_key.clone();
                        div()
                            .id(SharedString::from(format!(
                                "det-tbl-exp-{cid}-{sc_name}-{}",
                                tbl.name
                            )))
                            .w(px(14.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.text_secondary)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(key) = &key_opt
                                    && !this.expanded_nodes.insert(key.clone())
                                {
                                    this.expanded_nodes.remove(key);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(if is_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(13.5)),
                            )
                            .into_any_element()
                    } else {
                        div().w(px(2.0)).h_full().flex_shrink_0().into_any_element()
                    })
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(obj_color)
                            .child(Icon::new(obj_icon).size(px(14.0))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_primary)
                            .font_weight(if is_active_tbl {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .truncate()
                            .child(row_label),
                    ),
            )
            .when(fk_count > 0, |h| {
                h.child(
                    h_flex()
                        .flex_shrink_0()
                        .ml_1p5()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(r_xs(cx))
                        .bg(theme.success.opacity(0.16))
                        .gap_0p5()
                        .items_center()
                        .text_size(rems(0.84))
                        .line_height(rems(1.0))
                        .text_color(theme.success)
                        .child(Icon::new(IconName::Link2).size(px(11.0)))
                        .child(format!("{fk_count}")),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn explorer_view_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        cid: Uuid,
        sc_name: &str,
        vw: &TableInfo,
        depth: u16,
        row_pos: &mut HashMap<String, usize>,
        idx: usize,
    ) -> gpui::AnyElement {
        row_pos.insert(
            format!("tbl:{cid}:{}:{}", vw.schema.as_deref().unwrap_or(sc_name), vw.name),
            idx,
        );
        row_pos.insert(format!("tbl:{cid}::{}", vw.name), idx);
        let vw_clone = vw.clone();
        let vw_rclick = vw.clone();
        let badge = if vw.kind == TableKind::MaterializedView { "MV" } else { "V" };
        let teal = hex_hsla("#14B8A6");
        h_flex()
            .id(SharedString::from(format!(
                "vw-{cid}-{sc_name}-{badge}-{}",
                vw.name
            )))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_data(cid, &vw_clone, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = Some(WorkspaceContextMenu {
                        position: ev.position,
                        target: WorkspaceMenuTarget::ExplorerView(cid, vw_rclick.clone()),
                    });
                    cx.notify();
                }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(div().w(px(2.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(teal)
                            .child(Icon::new(IconName::Eye).size(px(14.0))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_secondary)
                            .truncate()
                            .child(vw.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .ml_1p5()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(r_xs(cx))
                    .bg(teal.opacity(0.14))
                    .text_size(rems(0.84))
                    .line_height(rems(1.0))
                    .text_color(teal)
                    .child(badge),
            )
            .into_any_element()
    }

    fn explorer_routine_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        cid: Uuid,
        sc_name: &str,
        rtn: &RoutineInfo,
        depth: u16,
    ) -> gpui::AnyElement {
        let rtn_clone = rtn.clone();
        let icon = if rtn.kind == RoutineKind::Aggregate {
            IconName::Sigma
        } else {
            IconName::Play
        };
        let violet = hex_hsla("#8B5CF6");
        h_flex()
            .id(SharedString::from(format!(
                "rtn-{cid}-{sc_name}-{}-{}",
                rtn.kind.label(),
                rtn.name
            )))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_routine_ddl(cid, &rtn_clone, window, cx);
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(div().w(px(2.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(violet)
                            .child(Icon::new(icon).size(px(13.5))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_secondary)
                            .truncate()
                            .child(rtn.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .ml_1p5()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(r_xs(cx))
                    .bg(violet.opacity(0.14))
                    .text_size(rems(0.84))
                    .line_height(rems(1.0))
                    .text_color(violet)
                    .child(rtn.kind.label().to_string()),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn push_redis_keyspaces(
        &self,
        cid: Uuid,
        engine: &EngineKind,
        cat: &CatalogSnapshot,
        filter_text: &str,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        flat_items: &mut Vec<gpui::AnyElement>,
        detailed: bool,
    ) {
        let eng_col = engine_color(engine);
        let root_depth = if detailed {
            let ks_root_key = format!("det:{cid}:dbs");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                ks_root_key.clone(),
                format!("det-ks-{cid}"),
                1,
                IconName::DbKeyspace,
                eng_col,
                "Keyspaces".to_string(),
                Some(cat.databases.len()),
            ));
            if !self.expanded_nodes.contains(&ks_root_key) {
                return;
            }
            2
        } else {
            1
        };

        for db in &cat.databases {
            let db_key = format!("det:{cid}:db:{}", db.name);
            let total_keys: usize = db
                .schemas
                .iter()
                .flat_map(|s| s.key_namespaces.iter())
                .map(|ns| ns.estimated_count)
                .sum();
            let show_db = if detailed {
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    db_key.clone(),
                    format!("det-rdb-{cid}-{}", db.name),
                    root_depth,
                    IconName::DbKeyspace,
                    eng_col,
                    db.name.clone(),
                    Some(total_keys),
                ));
                self.expanded_nodes.contains(&db_key)
            } else {
                flat_items.push(
                    h_flex()
                        .w_full()
                        .h(px(22.0))
                        .pl(px(4.0))
                        .pr_2()
                        .gap_1()
                        .items_center()
                        .child(Self::explorer_depth_guides(root_depth, theme))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(eng_col)
                                .child(Icon::new(IconName::DbKeyspace).size(px(13.0))),
                        )
                        .child(
                            div()
                                .text_size(rems(0.86))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .truncate()
                                .child(format!("{} · {total_keys} keys", db.name)),
                        )
                        .into_any_element(),
                );
                true
            };
            if !show_db {
                continue;
            }

            let prefix_depth = root_depth + 1;
            for sc in &db.schemas {
                for (ns_ix, ns) in sc.key_namespaces.iter().enumerate() {
                    let matching: Vec<(usize, &String, &str)> = ns
                        .sample_keys
                        .iter()
                        .enumerate()
                        .filter_map(|(k_ix, key)| {
                            if !filter_text.is_empty() && !fuzzy_matches(filter_text, key) {
                                return None;
                            }
                            let ktype = ns
                                .key_types
                                .get(k_ix)
                                .map(|s| s.as_str())
                                .unwrap_or("KEY");
                            Some((k_ix, key, ktype))
                        })
                        .collect();

                    if !filter_text.is_empty() && matching.is_empty() {
                        continue;
                    }

                    let ns_key = format!("det:{cid}:db:{}:ns:{}", db.name, ns.prefix);
                    let ns_open = if filter_text.is_empty() {
                        flat_items.push(self.explorer_folder_row(
                            theme,
                            cx,
                            ns_key.clone(),
                            format!("det-rns-{cid}-{}-{ns_ix}", db.name),
                            prefix_depth,
                            IconName::DbKeyspace,
                            hex_hsla("#F59E0B"),
                            ns.prefix.clone(),
                            Some(ns.estimated_count),
                        ));
                        self.expanded_nodes.contains(&ns_key)
                    } else {
                        true
                    };

                    if ns_open {
                        let key_depth = if filter_text.is_empty() {
                            prefix_depth + 1
                        } else {
                            prefix_depth
                        };
                        for (k_ix, key_name, ktype) in matching {
                            let col = redis_key_type_color(ktype, theme);
                            let q = redis_inspect_query(key_name, ktype);
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-rkey-{cid}-{}-{ns_ix}-{k_ix}", db.name),
                                key_depth,
                                IconName::KeyRound,
                                col,
                                key_name.clone(),
                                Some(ktype.to_string()),
                                cid,
                                format!("Key: {key_name}"),
                                Some(q),
                            ));
                        }
                    }
                }
            }

            if detailed {
                let diag_key = format!("det:{cid}:db:{}:tools", db.name);
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    diag_key.clone(),
                    format!("det-rdiag-{cid}-{}", db.name),
                    prefix_depth,
                    IconName::Play,
                    hex_hsla("#06B6D4"),
                    "Keyspace Diagnostics".to_string(),
                    None,
                ));
                if self.expanded_nodes.contains(&diag_key) {
                    for (topic, label, col) in [
                        ("keyspace_stats", "Keyspace Summary (INFO keyspace)", hex_hsla("#06B6D4")),
                        ("memory_stats", "Memory Stats (MEMORY STATS)", hex_hsla("#8B5CF6")),
                        ("slowlog", "Slowlog Entries (SLOWLOG GET)", hex_hsla("#F59E0B")),
                    ] {
                        if let Some(q) = diagnostic_sql_for(engine, topic, Some(&db.name), None) {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-rtool-{cid}-{}-{topic}", db.name),
                                prefix_depth + 1,
                                IconName::Play,
                                col,
                                label.to_string(),
                                Some("CMD".to_string()),
                                cid,
                                label.to_string(),
                                Some(q),
                            ));
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_detailed_explorer_for_profile(
        &self,
        prof: &ConnectionProfile,
        cat: &CatalogSnapshot,
        filter_text: &str,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        flat_items: &mut Vec<gpui::AnyElement>,
        row_pos: &mut HashMap<String, usize>,
    ) {
        let cid = prof.id;
        let engine = &prof.engine;
        let eng_col = engine_color(engine);
        let eng_ico = engine_icon(engine);

        if matches!(engine, EngineKind::Redis | EngineKind::Valkey) {
            self.push_redis_keyspaces(cid, engine, cat, filter_text, theme, cx, flat_items, true);
            if !filter_text.is_empty() {
                return;
            }
            let admin_key = format!("det:{cid}:admin");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                admin_key.clone(),
                format!("det-admin-{cid}"),
                1,
                IconName::Settings2,
                hex_hsla("#EC4899"),
                "Cluster & Server".to_string(),
                None,
            ));
            if self.expanded_nodes.contains(&admin_key) {
                for (topic, label) in [
                    ("sessions", "Connected Clients (CLIENT LIST)"),
                    ("variables", "Live Config (CONFIG GET *)"),
                    ("memory_stats", "Memory Usage"),
                    ("slowlog", "Slowlog History"),
                ] {
                    if let Some(sql) = diagnostic_sql_for(engine, topic, None, None) {
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-adm-{cid}-{topic}"),
                            2,
                            IconName::Play,
                            theme.accent,
                            label.to_string(),
                            Some("CMD".to_string()),
                            cid,
                            format!("{}: {label}", prof.name),
                            Some(sql),
                        ));
                    }
                }
            }
            flat_items.push(self.explorer_action_leaf(
                theme,
                cx,
                format!("det-root-sysinfo-{cid}"),
                1,
                IconName::Info,
                theme.selection_border,
                "Server Info (INFO server)".to_string(),
                None,
                cid,
                format!("{}: Server Info", prof.name),
                diagnostic_sql_for(engine, "system_info", None, None),
            ));
            return;
        }

        if !filter_text.is_empty() {
            for db in &cat.databases {
                for sc in &db.schemas {
                    for tbl in &sc.tables {
                        if fuzzy_matches(filter_text, &tbl.name)
                            || fuzzy_matches(filter_text, &format!("{}.{}", sc.name, tbl.name))
                        {
                            let idx = flat_items.len();
                            flat_items.push(self.explorer_table_row(
                                theme, cx, cid, &sc.name, tbl, 1, false, None, row_pos, idx,
                            ));
                        }
                    }
                    for vw in &sc.views {
                        if fuzzy_matches(filter_text, &vw.name)
                            || fuzzy_matches(filter_text, &format!("{}.{}", sc.name, vw.name))
                        {
                            let idx = flat_items.len();
                            flat_items.push(self.explorer_view_row(
                                theme, cx, cid, &sc.name, vw, 1, row_pos, idx,
                            ));
                        }
                    }
                    for rtn in &sc.routines {
                        if fuzzy_matches(filter_text, &rtn.name) {
                            flat_items.push(self.explorer_routine_row(
                                theme, cx, cid, &sc.name, rtn, 1,
                            ));
                        }
                    }
                }
            }
            return;
        }

        let dbs_label = if matches!(engine, EngineKind::Sqlite | EngineKind::LibSql) {
            "Catalogs"
        } else {
            "Databases"
        };
        let dbs_key = format!("det:{cid}:dbs");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            dbs_key.clone(),
            format!("det-dbs-{cid}"),
            1,
            IconName::Database,
            eng_col,
            dbs_label.to_string(),
            Some(cat.databases.len()),
        ));

        if self.expanded_nodes.contains(&dbs_key) {
            let uses_schemas = engine.explorer_uses_schemas();
            for db in &cat.databases {
                let db_key = format!("det:{cid}:db:{}", db.name);
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    db_key.clone(),
                    format!("det-db-{cid}-{}", db.name),
                    2,
                    eng_ico.clone(),
                    eng_col,
                    db.name.clone(),
                    None,
                ));
                if !self.expanded_nodes.contains(&db_key) {
                    continue;
                }

                if uses_schemas {
                    let schemas_key = format!("det:{cid}:db:{}:schemas", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        schemas_key.clone(),
                        format!("det-schemas-{cid}-{}", db.name),
                        3,
                        IconName::Layers,
                        hex_hsla("#6366F1"),
                        "Schemas".to_string(),
                        Some(db.schemas.len()),
                    ));
                    if self.expanded_nodes.contains(&schemas_key) {
                        for sc in &db.schemas {
                            let sc_key = format!("det:{cid}:db:{}:sc:{}", db.name, sc.name);
                            flat_items.push(self.explorer_folder_row(
                                theme,
                                cx,
                                sc_key.clone(),
                                format!("det-sc-{cid}-{}-{}", db.name, sc.name),
                                4,
                                IconName::Layers,
                                hex_hsla("#818CF8"),
                                sc.name.clone(),
                                None,
                            ));
                            if self.expanded_nodes.contains(&sc_key) {
                                self.push_detailed_schema_contents(
                                    cid,
                                    engine,
                                    &db.name,
                                    sc,
                                    &sc_key,
                                    5,
                                    matches!(engine, EngineKind::PostgreSql),
                                    theme,
                                    cx,
                                    flat_items,
                                    row_pos,
                                );
                            }
                        }
                    }
                } else {
                    for sc in &db.schemas {
                        let sc_key = format!("det:{cid}:db:{}:sc:{}", db.name, sc.name);
                        self.push_detailed_schema_contents(
                            cid,
                            engine,
                            &db.name,
                            sc,
                            &sc_key,
                            3,
                            false,
                            theme,
                            cx,
                            flat_items,
                            row_pos,
                        );
                    }
                    if *engine == EngineKind::MongoDb {
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-mongo-dbstats-{cid}-{}", db.name),
                            3,
                            IconName::ChartPie,
                            hex_hsla("#0EA5E9"),
                            "Database Stats (dbStats)".to_string(),
                            Some("JSON".to_string()),
                            cid,
                            format!("dbStats ({})", db.name),
                            diagnostic_sql_for(engine, "db_stats", Some(&db.name), None),
                        ));
                    }
                    if matches!(engine, EngineKind::MySql | EngineKind::MariaDb) || !db.events.is_empty() {
                        let ev_key = format!("det:{cid}:db:{}:events", db.name);
                        flat_items.push(self.explorer_folder_row(
                            theme,
                            cx,
                            ev_key.clone(),
                            format!("det-evts-{cid}-{}", db.name),
                            3,
                            IconName::DbEvent,
                            theme.warning,
                            "Scheduled Events".to_string(),
                            Some(db.events.len()),
                        ));
                        if self.expanded_nodes.contains(&ev_key) {
                            let sql = diagnostic_sql_for(engine, "events", Some(&db.name), None);
                            for ev in &db.events {
                                flat_items.push(self.explorer_action_leaf(
                                    theme,
                                    cx,
                                    format!("det-evt-{cid}-{}-{}", db.name, ev.name),
                                    4,
                                    IconName::DbEvent,
                                    theme.warning,
                                    ev.name.clone(),
                                    ev.status.clone(),
                                    cid,
                                    format!("Events ({})", db.name),
                                    sql.clone(),
                                ));
                            }
                            if let Some(q) = sql {
                                flat_items.push(self.explorer_action_leaf(
                                    theme,
                                    cx,
                                    format!("det-evt-all-{cid}-{}", db.name),
                                    4,
                                    IconName::Play,
                                    theme.accent,
                                    "Query Scheduled Events".to_string(),
                                    Some("SQL".to_string()),
                                    cid,
                                    "Events".to_string(),
                                    Some(q),
                                ));
                            }
                        }
                    }
                }

                if matches!(engine, EngineKind::PostgreSql) {
                    let evtrg_key = format!("det:{cid}:db:{}:evtrg", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        evtrg_key.clone(),
                        format!("det-evtrg-{cid}-{}", db.name),
                        3,
                        IconName::DbEvent,
                        hex_hsla("#F97316"),
                        "Event Triggers".to_string(),
                        Some(db.event_triggers.len()),
                    ));
                    if self.expanded_nodes.contains(&evtrg_key) {
                        let sql = diagnostic_sql_for(engine, "event_triggers", None, None);
                        for et in &db.event_triggers {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-evtrg-item-{cid}-{}", et.name),
                                4,
                                IconName::DbEvent,
                                theme.warning,
                                et.name.clone(),
                                Some(et.event.clone()),
                                cid,
                                "Event Triggers".to_string(),
                                sql.clone(),
                            ));
                        }
                        if let Some(q) = sql {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-evtrg-q-{cid}"),
                                4,
                                IconName::Play,
                                theme.accent,
                                "Inspect Event Triggers".to_string(),
                                Some("SQL".to_string()),
                                cid,
                                "Event Triggers".to_string(),
                                Some(q),
                            ));
                        }
                    }

                    let ext_key = format!("det:{cid}:db:{}:ext", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        ext_key.clone(),
                        format!("det-ext-{cid}-{}", db.name),
                        3,
                        IconName::Puzzle,
                        theme.success,
                        "Extensions".to_string(),
                        Some(db.extensions.len()),
                    ));
                    if self.expanded_nodes.contains(&ext_key) {
                        let sql = diagnostic_sql_for(engine, "extensions", None, None);
                        for ext in &db.extensions {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-ext-item-{cid}-{}", ext.name),
                                4,
                                IconName::Puzzle,
                                theme.success,
                                ext.name.clone(),
                                ext.version.clone(),
                                cid,
                                "Extensions".to_string(),
                                sql.clone(),
                            ));
                        }
                        if let Some(q) = sql {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-ext-q-{cid}"),
                                4,
                                IconName::Play,
                                theme.accent,
                                "Inspect Available Extensions".to_string(),
                                Some("SQL".to_string()),
                                cid,
                                "Extensions".to_string(),
                                Some(q),
                            ));
                        }
                    }

                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-storage-{cid}-{}", db.name),
                        3,
                        IconName::HardDrive,
                        hex_hsla("#0EA5E9"),
                        "Storage & Tablespaces".to_string(),
                        None,
                        cid,
                        "Storage & Sizes".to_string(),
                        diagnostic_sql_for(engine, "storage", Some(&db.name), None),
                    ));
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-db-sysinfo-{cid}-{}", db.name),
                        3,
                        IconName::Info,
                        theme.selection_border,
                        "System Info".to_string(),
                        None,
                        cid,
                        "System Info".to_string(),
                        diagnostic_sql_for(engine, "system_info", Some(&db.name), None),
                    ));

                    let roles_key = format!("det:{cid}:db:{}:roles", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        roles_key.clone(),
                        format!("det-roles-{cid}-{}", db.name),
                        3,
                        IconName::DbShield,
                        theme.success,
                        "Roles".to_string(),
                        Some(cat.roles.len()),
                    ));
                    if self.expanded_nodes.contains(&roles_key) {
                        let sql = diagnostic_sql_for(engine, "roles", None, None);
                        for r in &cat.roles {
                            let badge = if r.is_superuser {
                                "superuser"
                            } else if r.can_login {
                                "login"
                            } else {
                                "nologin"
                            };
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-role-item-{cid}-{}", r.name),
                                4,
                                IconName::DbShield,
                                theme.success,
                                r.name.clone(),
                                Some(badge.to_string()),
                                cid,
                                "Roles".to_string(),
                                sql.clone(),
                            ));
                        }
                        if let Some(q) = sql {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-roles-q-{cid}"),
                                4,
                                IconName::Play,
                                theme.accent,
                                "Inspect All Roles".to_string(),
                                Some("SQL".to_string()),
                                cid,
                                "Roles".to_string(),
                                Some(q),
                            ));
                        }
                    }
                }
            }
        }

        if !matches!(engine, EngineKind::PostgreSql)
            && (matches!(engine, EngineKind::MySql | EngineKind::MariaDb | EngineKind::MongoDb | EngineKind::SqlServer)
                || !cat.roles.is_empty())
        {
            let users_label = match engine {
                EngineKind::MySql | EngineKind::MariaDb => "Users & Grants",
                EngineKind::SqlServer => "Logins & Users",
                _ => "Users",
            };
            let users_key = format!("det:{cid}:users");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                users_key.clone(),
                format!("det-users-{cid}"),
                1,
                IconName::DbShield,
                theme.success,
                users_label.to_string(),
                if cat.roles.is_empty() { None } else { Some(cat.roles.len()) },
            ));
            if self.expanded_nodes.contains(&users_key) {
                let sql = diagnostic_sql_for(engine, "roles", None, None);
                for u in &cat.roles {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-user-item-{cid}-{}", u.name),
                        2,
                        IconName::DbShield,
                        theme.text_secondary,
                        u.name.clone(),
                        if u.is_superuser { Some("admin".to_string()) } else { None },
                        cid,
                        users_label.to_string(),
                        sql.clone(),
                    ));
                }
                if let Some(q) = sql {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-users-q-{cid}"),
                        2,
                        IconName::Play,
                        theme.accent,
                        format!("Inspect {users_label}"),
                        Some(if *engine == EngineKind::MongoDb { "JSON" } else { "SQL" }.to_string()),
                        cid,
                        users_label.to_string(),
                        Some(q),
                    ));
                }
            }
        }

        let admin_label = match engine {
            EngineKind::MongoDb => "Operations & Status",
            EngineKind::Sqlite | EngineKind::LibSql => "Pragmas & Storage",
            _ => "Administer",
        };
        let admin_topics: &[(&str, &str)] = if *engine == EngineKind::MongoDb {
            &[
                ("sessions", "Active Operations (currentOp)"),
                ("server_status", "Server Status (serverStatus)"),
                ("host_info", "Host Info (hostInfo)"),
            ]
        } else {
            &[
                ("sessions", "Session Manager"),
                ("locks", "Locks"),
                ("variables", "Server Variables"),
                ("storage", "Storage & Sizes"),
            ]
        };
        let admin_key = format!("det:{cid}:admin");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            admin_key.clone(),
            format!("det-admin-{cid}"),
            1,
            IconName::Settings2,
            hex_hsla("#EC4899"),
            admin_label.to_string(),
            None,
        ));
        if self.expanded_nodes.contains(&admin_key) {
            for (topic, label) in admin_topics {
                if let Some(sql) = diagnostic_sql_for(engine, topic, None, None) {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-adm-{cid}-{topic}"),
                        2,
                        IconName::Play,
                        theme.accent,
                        (*label).to_string(),
                        None,
                        cid,
                        format!("{}: {label}", prof.name),
                        Some(sql),
                    ));
                }
            }
        }

        flat_items.push(self.explorer_action_leaf(
            theme,
            cx,
            format!("det-root-sysinfo-{cid}"),
            1,
            IconName::Info,
            theme.selection_border,
            if *engine == EngineKind::MongoDb {
                "Build Info".to_string()
            } else {
                "System Info".to_string()
            },
            None,
            cid,
            format!("{}: System Info", prof.name),
            diagnostic_sql_for(engine, "system_info", None, None),
        ));
    }

    #[allow(clippy::too_many_arguments)]
    fn push_detailed_schema_contents(
        &self,
        cid: Uuid,
        engine: &EngineKind,
        db_name: &str,
        sc: &kosh_core::SchemaInfo,
        sc_key: &str,
        depth: u16,
        schema_rich: bool,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        flat_items: &mut Vec<gpui::AnyElement>,
        row_pos: &mut HashMap<String, usize>,
    ) {
        let base_tables: Vec<&TableInfo> = sc
            .tables
            .iter()
            .filter(|t| t.kind != TableKind::ExternalTable)
            .collect();
        let foreign_tables: Vec<&TableInfo> = sc
            .tables
            .iter()
            .filter(|t| t.kind == TableKind::ExternalTable)
            .collect();
        let plain_views: Vec<&TableInfo> = sc
            .views
            .iter()
            .filter(|v| v.kind != TableKind::MaterializedView)
            .collect();
        let mat_views: Vec<&TableInfo> = sc
            .views
            .iter()
            .filter(|v| v.kind == TableKind::MaterializedView)
            .collect();

        let all_indexes: Vec<(&TableInfo, &kosh_core::IndexInfo)> = sc
            .tables
            .iter()
            .flat_map(|t| t.indexes.iter().map(move |ix| (t, ix)))
            .collect();
        let all_triggers: Vec<(&TableInfo, &kosh_core::TriggerInfo)> = sc
            .tables
            .iter()
            .flat_map(|t| t.triggers.iter().map(move |tr| (t, tr)))
            .collect();

        let funcs: Vec<&RoutineInfo> = sc
            .routines
            .iter()
            .filter(|r| r.kind != RoutineKind::Aggregate)
            .collect();
        let aggs: Vec<&RoutineInfo> = sc
            .routines
            .iter()
            .filter(|r| r.kind == RoutineKind::Aggregate)
            .collect();

        let is_mongo = *engine == EngineKind::MongoDb;
        let is_clickhouse = *engine == EngineKind::ClickHouse;
        let is_duckdb = *engine == EngineKind::DuckDb;
        let container_label = if is_mongo { "Collections" } else { "Tables" };
        let container_icon = if is_mongo { IconName::DbCollection } else { IconName::Table2 };
        let container_color = if is_mongo { hex_hsla("#10B981") } else { theme.accent };

        let tbls_key = format!("{sc_key}:tables");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            tbls_key.clone(),
            format!("det-f-tbls-{cid}-{db_name}-{}", sc.name),
            depth,
            container_icon,
            container_color,
            container_label.to_string(),
            Some(base_tables.len()),
        ));
        if self.expanded_nodes.contains(&tbls_key) {
            for tbl in base_tables {
                let det_tbl_key = format!("{sc_key}:tbl:{}", tbl.name);
                let idx = flat_items.len();
                flat_items.push(self.explorer_table_row(
                    theme,
                    cx,
                    cid,
                    &sc.name,
                    tbl,
                    depth + 1,
                    true,
                    Some(det_tbl_key.clone()),
                    row_pos,
                    idx,
                ));
                if self.expanded_nodes.contains(&det_tbl_key) {
                    let cols_key = format!("{det_tbl_key}:cols");
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        cols_key.clone(),
                        format!("det-tcols-{cid}-{}-{}", sc.name, tbl.name),
                        depth + 2,
                        if is_mongo { IconName::Braces } else { IconName::Columns3 },
                        if is_mongo { hex_hsla("#38BDF8") } else { theme.accent },
                        if is_mongo { "Document Fields".to_string() } else { "Columns".to_string() },
                        Some(tbl.columns.len()),
                    ));
                    if self.expanded_nodes.contains(&cols_key) {
                        for col in &tbl.columns {
                            let badge = if col.is_primary_key {
                                format!("{} · PK", col.data_type)
                            } else if !col.nullable {
                                format!("{} · NN", col.data_type)
                            } else {
                                col.data_type.clone()
                            };
                            let (col_icon, col_color) = column_type_visual(
                                &col.data_type,
                                col.is_primary_key,
                                theme,
                                &self.prefs.grid_type_styles,
                            );
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-col-{cid}-{}-{}-{}", sc.name, tbl.name, col.name),
                                depth + 3,
                                col_icon,
                                col_color,
                                col.name.clone(),
                                Some(badge),
                                cid,
                                tbl.name.clone(),
                                None,
                            ));
                        }
                    }

                    let idx_key = format!("{det_tbl_key}:idx");
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        idx_key.clone(),
                        format!("det-tidx-{cid}-{}-{}", sc.name, tbl.name),
                        depth + 2,
                        IconName::Zap,
                        theme.warning,
                        "Indexes".to_string(),
                        Some(tbl.indexes.len()),
                    ));
                    if self.expanded_nodes.contains(&idx_key) {
                        for ix in &tbl.indexes {
                            let cols = if ix.columns.is_empty() {
                                if ix.unique { "UNIQUE" } else { "INDEX" }.to_string()
                            } else {
                                ix.columns.join(", ")
                            };
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-ix-{cid}-{}-{}-{}", sc.name, tbl.name, ix.name),
                                depth + 3,
                                IconName::Zap,
                                theme.warning,
                                ix.name.clone(),
                                Some(cols),
                                cid,
                                ix.name.clone(),
                                None,
                            ));
                        }
                    }

                    if !is_mongo && !is_clickhouse {
                        let fk_key = format!("{det_tbl_key}:fk");
                        flat_items.push(self.explorer_folder_row(
                            theme,
                            cx,
                            fk_key.clone(),
                            format!("det-tfk-{cid}-{}-{}", sc.name, tbl.name),
                            depth + 2,
                            IconName::Link2,
                            theme.success,
                            "Foreign Keys".to_string(),
                            Some(tbl.foreign_keys.len()),
                        ));
                        if self.expanded_nodes.contains(&fk_key) {
                            for fk in &tbl.foreign_keys {
                                flat_items.push(self.explorer_action_leaf(
                                    theme,
                                    cx,
                                    format!("det-fk-{cid}-{}-{}-{}", sc.name, tbl.name, fk.name),
                                    depth + 3,
                                    IconName::Link2,
                                    theme.success,
                                    fk.name.clone(),
                                    Some(format!("{} -> {}.{}", fk.column, fk.ref_table, fk.ref_column)),
                                    cid,
                                    fk.name.clone(),
                                    None,
                                ));
                            }
                        }

                        if !is_duckdb {
                            let trg_key = format!("{det_tbl_key}:trg");
                            flat_items.push(self.explorer_folder_row(
                                theme,
                                cx,
                                trg_key.clone(),
                                format!("det-ttrg-{cid}-{}-{}", sc.name, tbl.name),
                                depth + 2,
                                IconName::Zap,
                                hex_hsla("#F97316"),
                                "Triggers".to_string(),
                                Some(tbl.triggers.len()),
                            ));
                            if self.expanded_nodes.contains(&trg_key) {
                                for tr in &tbl.triggers {
                                    flat_items.push(self.explorer_action_leaf(
                                        theme,
                                        cx,
                                        format!("det-tr-{cid}-{}-{}-{}", sc.name, tbl.name, tr.name),
                                        depth + 3,
                                        IconName::Zap,
                                        hex_hsla("#F97316"),
                                        tr.name.clone(),
                                        Some(format!("{} {}", tr.timing, tr.event)),
                                        cid,
                                        tr.name.clone(),
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        if schema_rich {
            let ftbls_key = format!("{sc_key}:ftables");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                ftbls_key.clone(),
                format!("det-f-ftbls-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Link2,
                hex_hsla("#14B8A6"),
                "Foreign Tables".to_string(),
                Some(foreign_tables.len()),
            ));
            if self.expanded_nodes.contains(&ftbls_key) {
                for ft in foreign_tables {
                    let idx = flat_items.len();
                    flat_items.push(self.explorer_table_row(
                        theme, cx, cid, &sc.name, ft, depth + 1, false, None, row_pos, idx,
                    ));
                }
            }
        }

        let views_key = format!("{sc_key}:views");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            views_key.clone(),
            format!("det-f-views-{cid}-{db_name}-{}", sc.name),
            depth,
            IconName::Eye,
            hex_hsla("#14B8A6"),
            "Views".to_string(),
            Some(plain_views.len()),
        ));
        if self.expanded_nodes.contains(&views_key) {
            for vw in plain_views {
                let idx = flat_items.len();
                flat_items.push(self.explorer_view_row(
                    theme, cx, cid, &sc.name, vw, depth + 1, row_pos, idx,
                ));
            }
        }

        if schema_rich || is_clickhouse {
            let mviews_key = format!("{sc_key}:mviews");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                mviews_key.clone(),
                format!("det-f-mviews-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Eye,
                hex_hsla("#14B8A6"),
                "Materialized Views".to_string(),
                Some(mat_views.len()),
            ));
            if self.expanded_nodes.contains(&mviews_key) {
                for mv in mat_views {
                    let idx = flat_items.len();
                    flat_items.push(self.explorer_view_row(
                        theme, cx, cid, &sc.name, mv, depth + 1, row_pos, idx,
                    ));
                }
            }
        }

        let idxs_key = format!("{sc_key}:indexes");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            idxs_key.clone(),
            format!("det-f-idxs-{cid}-{db_name}-{}", sc.name),
            depth,
            IconName::Zap,
            theme.warning,
            if is_mongo { "All Indexes".to_string() } else { "Indexes".to_string() },
            Some(all_indexes.len()),
        ));
        if self.expanded_nodes.contains(&idxs_key) {
            for (tbl, ix) in all_indexes {
                let badge = if ix.columns.is_empty() {
                    tbl.name.clone()
                } else {
                    format!("{} · {}", tbl.name, ix.columns.join(", "))
                };
                flat_items.push(self.explorer_action_leaf(
                    theme,
                    cx,
                    format!("det-sidx-{cid}-{}-{}-{}", sc.name, tbl.name, ix.name),
                    depth + 1,
                    IconName::Zap,
                    theme.warning,
                    ix.name.clone(),
                    Some(badge),
                    cid,
                    ix.name.clone(),
                    None,
                ));
            }
        }

        if !is_mongo {
            let funcs_label = if matches!(engine, EngineKind::MySql | EngineKind::MariaDb | EngineKind::SqlServer) {
                "Procedures & Functions"
            } else if is_duckdb {
                "Macros & Functions"
            } else {
                "Functions"
            };
            let funcs_key = format!("{sc_key}:funcs");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                funcs_key.clone(),
                format!("det-f-funcs-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Play,
                hex_hsla("#8B5CF6"),
                funcs_label.to_string(),
                Some(funcs.len()),
            ));
            if self.expanded_nodes.contains(&funcs_key) {
                for rtn in funcs {
                    flat_items.push(self.explorer_routine_row(
                        theme, cx, cid, &sc.name, rtn, depth + 1,
                    ));
                }
            }

            if !schema_rich && !is_clickhouse && !is_duckdb {
                let trgs_key = format!("{sc_key}:triggers");
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    trgs_key.clone(),
                    format!("det-f-trgs-{cid}-{db_name}-{}", sc.name),
                    depth,
                    IconName::Zap,
                    hex_hsla("#F97316"),
                    "Triggers".to_string(),
                    Some(all_triggers.len()),
                ));
                if self.expanded_nodes.contains(&trgs_key) {
                    for (tbl, tr) in all_triggers {
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-strg-{cid}-{}-{}-{}", sc.name, tbl.name, tr.name),
                            depth + 1,
                            IconName::Zap,
                            hex_hsla("#F97316"),
                            tr.name.clone(),
                            Some(tbl.name.clone()),
                            cid,
                            tr.name.clone(),
                            tr.definition.clone(),
                        ));
                    }
                }
            }

            if !is_clickhouse && (schema_rich || is_duckdb || !sc.sequences.is_empty()) {
                let seqs_key = format!("{sc_key}:sequences");
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    seqs_key.clone(),
                    format!("det-f-seqs-{cid}-{db_name}-{}", sc.name),
                    depth,
                    IconName::DbSequence,
                    hex_hsla("#EC4899"),
                    "Sequences".to_string(),
                    Some(sc.sequences.len()),
                ));
                if self.expanded_nodes.contains(&seqs_key) {
                    for seq in &sc.sequences {
                        let sql = diagnostic_sql_for(engine, "sequence", Some(&sc.name), Some(&seq.name));
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-seq-{cid}-{}-{}", sc.name, seq.name),
                            depth + 1,
                            IconName::DbSequence,
                            hex_hsla("#EC4899"),
                            seq.name.clone(),
                            seq.data_type.clone(),
                            cid,
                            format!("Seq: {}", seq.name),
                            sql,
                        ));
                    }
                }
            }
        }

        if schema_rich {
            let types_key = format!("{sc_key}:types");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                types_key.clone(),
                format!("det-f-types-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::DbType,
                hex_hsla("#A855F7"),
                "Data types".to_string(),
                Some(sc.data_types.len()),
            ));
            if self.expanded_nodes.contains(&types_key) {
                for dt in &sc.data_types {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-dt-{cid}-{}-{}", sc.name, dt.name),
                        depth + 1,
                        IconName::DbType,
                        hex_hsla("#A855F7"),
                        dt.name.clone(),
                        Some(dt.kind.clone()),
                        cid,
                        dt.name.clone(),
                        diagnostic_sql_for(engine, "data_types", Some(&sc.name), Some(&dt.name)),
                    ));
                }
            }

            let aggs_key = format!("{sc_key}:aggs");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                aggs_key.clone(),
                format!("det-f-aggs-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Sigma,
                hex_hsla("#8B5CF6"),
                "Aggregate functions".to_string(),
                Some(aggs.len()),
            ));
            if self.expanded_nodes.contains(&aggs_key) {
                for rtn in aggs {
                    flat_items.push(self.explorer_routine_row(
                        theme, cx, cid, &sc.name, rtn, depth + 1,
                    ));
                }
            }
        }
    }

    fn render_editor_pane(
        &self,
        theme: &ResolvedKoshTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_tab = self.tabs.get(self.active_tab_idx);
        let breadcrumb = active_tab
            .map(|t| {
                let conn_name = t
                    .connection_id
                    .and_then(|cid| self.profiles.iter().find(|p| p.id == cid))
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Unbound".to_string());
                match &self.active_table_context {
                    Some((_, Some(sc), tbl)) => format!("{conn_name}  >  {sc}  >  {tbl}"),
                    Some((_, None, tbl)) => format!("{conn_name}  >  {tbl}"),
                    None => format!("{conn_name}  >  {}", t.title),
                }
            })
            .unwrap_or_else(|| "Kosh SQL Console".to_string());

        let tabs_count = self.tabs.len();
        let active_tab_idx = self.active_tab_idx;
        let console_pill_r = r_pill(cx);

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .h(px(32.0))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .bg(gpui::transparent_black())
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .id("console-tab-scroll")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.console_tab_scroll)
                            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                                let delta = match ev.delta {
                                    ScrollDelta::Pixels(p) => {
                                        if f32::from(p.x).abs() > f32::from(p.y).abs() {
                                            f32::from(p.x)
                                        } else {
                                            f32::from(p.y)
                                        }
                                    }
                                    ScrollDelta::Lines(l) => {
                                        (if l.x.abs() > l.y.abs() { l.x } else { l.y }) * 32.0
                                    }
                                };
                                if delta.abs() > 0.01 {
                                    let mut cur = this.console_tab_scroll.offset();
                                    let min_x =
                                        -f32::from(this.console_tab_scroll.max_offset().width)
                                            .max(0.0);
                                    cur.x = px((f32::from(cur.x) + delta).clamp(min_x, 0.0));
                                    this.console_tab_scroll.set_offset(cur);
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            }))
                            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                                let is_cur = ix == active_tab_idx;
                                let is_tab_loading = self.loading_tabs.contains(&tab.id);
                                let title = tab.title.clone();
                                let show_sep = !is_cur && ix + 1 < tabs_count && ix + 1 != active_tab_idx;
                                let pill_bg = if is_cur {
                                    theme.accent.opacity(0.16)
                                } else {
                                    gpui::transparent_black()
                                };
                                let pill_border = if is_cur {
                                    theme.accent.opacity(0.45)
                                } else {
                                    gpui::transparent_black()
                                };
                                let tab_chip = h_flex()
                                    .id(("tab-item", ix))
                                    .relative()
                                    .h(px(22.0))
                                    .flex_shrink_0()
                                    .items_center()
                                    .px_2p5()
                                    .gap_1p5()
                                    .rounded(console_pill_r)
                                    .border_1()
                                    .border_color(pill_border)
                                    .bg(pill_bg)
                                    .when(!is_cur, |d| {
                                        d.hover(|s| s.bg(theme.bg_surface))
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.activate_console_tab(ix, true, window, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.context_menu = Some(WorkspaceContextMenu {
                                                position: ev.position,
                                                target: WorkspaceMenuTarget::QueryTab(ix),
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .when(is_tab_loading, |h| {
                                        h.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(r_pill(cx))
                                                .bg(theme.warning),
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(rems(0.88))
                                                    .font_weight(if is_cur {
                                                        gpui::FontWeight::SEMIBOLD
                                                    } else {
                                                        gpui::FontWeight::NORMAL
                                                    })
                                                    .text_color(if is_cur {
                                                        theme.selection_border
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(title),
                                            )
                                            .when(tab.dirty, |h| {
                                                h.child(
                                                    div()
                                                        .w(px(6.0))
                                                        .h(px(6.0))
                                                        .rounded(r_pill(cx))
                                                        .bg(theme.accent),
                                                )
                                            }),
                                    )
                                    .when(tabs_count > 1, |h| {
                                        h.child(
                                            div()
                                                .id(("close-tab", ix))
                                                .text_size(rems(0.86))
                                                .text_color(theme.text_muted)
                                                .hover(|s| s.text_color(theme.danger))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    if this.tabs.len() > 1 {
                                                        this.tabs.remove(ix);
                                                        let next = this
                                                            .active_tab_idx
                                                            .min(this.tabs.len() - 1);
                                                        this.activate_console_tab(next, true, window, cx);
                                                    }
                                                }))
                                                .child("×"),
                                        )
                                    });
                                if show_sep {
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1()
                                        .child(tab_chip)
                                        .child(
                                            div()
                                                .w(px(1.0))
                                                .h(px(12.0))
                                                .bg(theme.border),
                                        )
                                        .into_any_element()
                                } else {
                                    tab_chip.into_any_element()
                                }
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_shrink_0()
                            .items_center()
                            .child(
                                Button::new("run-query-btn")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(if active_tab.is_some_and(|t| self.loading_tabs.contains(&t.id)) {
                                        IconName::LoaderCircle
                                    } else {
                                        IconName::Play
                                    })
                                    .label(if active_tab.is_some_and(|t| self.loading_tabs.contains(&t.id)) {
                                        "Running..."
                                    } else {
                                        "Run"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.run_active_query(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("save-query-btn")
                                    .with_size(Size::XSmall)
                                    .label(if active_tab.is_some_and(|t| t.dirty) {
                                        "Save*"
                                    } else {
                                        "Save"
                                    })
                                    .map(|b| {
                                        if active_tab.is_some_and(|t| t.dirty) {
                                            b.outline()
                                        } else {
                                            b.ghost()
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_active_query(false, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("format-sql-btn")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("Format")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.format_active_sql(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("explain-btn")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("Explain")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.explain_active_query(window, cx);
                                    })),
                            ),
                    ),
            )
            // Subtle DataGrip/VSCode Breadcrumb bar
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_0p5()
                    .bg(theme.bg_base)
                    .border_b_1()
                    .border_color(theme.border)
                    .justify_between()
                    .child(div().text_xs().text_color(theme.text_muted).child(breadcrumb))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{} run · {} save · {} format",
                                shortcut_label(cx, "run_query"),
                                shortcut_label(cx, "save_query"),
                                shortcut_label(cx, "format_sql"),
                            )),
                    ),
            )
            .when_some(active_tab, |col, tab| {
                col.when_some(tab.last_error.as_ref(), |col, err| {
                    col.child(
                        div()
                            .w_full()
                            .px_3()
                            .py_1()
                            .bg(theme.deleted_row_bg)
                            .border_b_1()
                            .border_color(theme.danger)
                            .text_xs()
                            .text_color(theme.danger)
                            .child(err.clone()),
                    )
                })
                .child(
                    div().flex_1().w_full().overflow_hidden().child(
                        Input::new(&tab.editor)
                            .appearance(false)
                            .h_full()
                            .bordered(false),
                    ),
                )
            })
    }

    fn render_inspector_panel(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fk_relations = if let Some((cid, sc, tbl_name)) = &self.active_table_context
            && let Some(cat) = self.catalogs.get(cid)
        {
            let outbound = cat
                .find_table(sc.as_deref(), tbl_name)
                .map(|t| t.foreign_keys.clone())
                .unwrap_or_default();
            let inbound = cat.inbound_foreign_keys(sc.as_deref(), tbl_name);
            Some((*cid, tbl_name.clone(), outbound, inbound))
        } else {
            None
        };

        let insp_text = self.inspector_input.read(cx).value().to_string();
        let (insp_lines, insp_scopes) = if self.inspector_json_mode {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&insp_text) {
                build_json_tree_lines(&parsed, &self.inspector_collapsed_scopes)
            } else {
                build_syntax_folded_lines(&insp_text, None, &self.inspector_collapsed_scopes)
            }
        } else {
            (Vec::new(), Vec::new())
        };
        let mono = cx.theme().mono_font_family.clone();
        let r_b = r_xs(cx);

        // Flush panel layout with hairline dividers (no nested wrapper boxes wasting space)
        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .mr_2()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(rems(0.88))
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(match &self.inspector_cell {
                                        Some(cell) => format!(
                                            "{} [{}] · R{}:C{}",
                                            cell.column_name,
                                            cell.data_type,
                                            cell.coord.row + 1,
                                            cell.coord.col + 1
                                        ),
                                        None => "Cell Inspector".to_string(),
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .flex_shrink_0()
                            .items_center()
                            .child(
                                Button::new("insp-mode-raw")
                                    .with_size(Size::XSmall)
                                    .label("Edit")
                                    .map(|b| if !self.inspector_json_mode { b.primary() } else { b.ghost() })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspector_json_mode = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("insp-mode-json")
                                    .with_size(Size::XSmall)
                                    .label("Scopes")
                                    .map(|b| if self.inspector_json_mode { b.primary() } else { b.ghost() })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspector_json_mode = true;
                                        cx.notify();
                                    })),
                            )
                            .when(self.inspector_json_mode, |h| {
                                let all_s = insp_scopes.clone();
                                h.child(
                                    Button::new("insp-wrap-btn")
                                        .with_size(Size::XSmall)
                                        .label("Wrap")
                                        .map(|b| if self.wrap_fold_lines { b.primary() } else { b.ghost() })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.wrap_fold_lines = !this.wrap_fold_lines;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("insp-exp-all")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Plus)
                                        .tooltip("Expand All Scopes")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.inspector_collapsed_scopes.clear();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("insp-col-all")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Minus)
                                        .tooltip("Collapse All Scopes")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.inspector_collapsed_scopes =
                                                all_s.iter().cloned().collect();
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(self.inspector_cell.is_some(), |h| {
                                h.child(
                                    Button::new("insp-set-null")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("NULL")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(cell) = &mut this.inspector_cell {
                                                let coord = cell.coord;
                                                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                                                    tab.grid.update(cx, |g, cx| {
                                                        g.set_cell_value_from_inspector(coord, "", true, cx);
                                                        cell.raw_value = g.effective_cell_value(coord.row, coord.col);
                                                    });
                                                }
                                                this.syncing_inspector = true;
                                                this.inspector_input.update(cx, |ed, cx| {
                                                    ed.set_value("[NULL]".to_string(), window, cx);
                                                });
                                                this.syncing_inspector = false;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("apply-insp")
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Check)
                                        .label("Stage")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(cell) = &mut this.inspector_cell {
                                                let txt =
                                                    this.inspector_input.read(cx).value().to_string();
                                                let is_null = txt.trim() == "[NULL]";
                                                let coord = cell.coord;
                                                if let Some(tab) = this.tabs.get(this.active_tab_idx) {
                                                    tab.grid.update(cx, |g, cx| {
                                                        g.set_cell_value_from_inspector(
                                                            coord, &txt, is_null, cx,
                                                        );
                                                        cell.raw_value = g.effective_cell_value(coord.row, coord.col);
                                                    });
                                                }
                                                cx.notify();
                                            }
                                        })),
                                )
                            }),
                    ),
            )
            .when(!self.inspector_json_mode, |col| {
                col.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            Input::new(&self.inspector_input)
                                .appearance(false)
                                .h_full()
                                .bordered(false),
                        ),
                )
            })
            .when(self.inspector_json_mode, |col| {
                let ws_ent = cx.entity().clone();
                let wrap = self.wrap_fold_lines;
                col.child(
                    v_flex()
                        .id("insp-scope-scroll")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .py_1()
                        .pb_4()
                        .pr_3()
                        .map(|el| {
                            if wrap {
                                el.overflow_y_scrollbar()
                            } else {
                                el.overflow_scrollbar()
                            }
                        })
                        .children(insp_lines.iter().enumerate().map(|(ix, line)| {
                            let we = ws_ent.clone();
                            render_fold_line_row_opts(
                                line,
                                ix,
                                theme,
                                mono.clone(),
                                cx.theme().mono_font_size,
                                r_b,
                                wrap,
                                move |sid, _, cx| {
                                    we.update(cx, |this, cx| {
                                        if !this.inspector_collapsed_scopes.insert(sid.clone()) {
                                            this.inspector_collapsed_scopes.remove(&sid);
                                        }
                                        cx.notify();
                                    });
                                },
                            )
                        })),
                )
            })
            .when_some(fk_relations, |col, (cid, tbl_name, outbound, inbound)| {
                col.when(!outbound.is_empty() || !inbound.is_empty(), |col| {
                    col.child(
                        v_flex()
                            .id("insp-rel-scroll")
                            .max_h(px(210.0))
                            .px_2()
                            .py_1p5()
                            .pb_3()
                            .gap_1()
                            .bg(gpui::transparent_black())
                            .border_t_1()
                            .border_color(theme.border)
                            .overflow_y_scrollbar()
                            .child(
                                div()
                                    .text_size(rems(0.84))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_secondary)
                                    .child(format!("RELATIONS FOR {tbl_name}")),
                            )
                            .children(outbound.into_iter().enumerate().map(|(i, fk)| {
                                let fk_jump = fk.clone();
                                let cur_cell = self.inspector_cell.clone();
                                let fallback_row = cur_cell.as_ref().map(|c| c.coord.row);
                                let selected_vals = self
                                    .tabs
                                    .get(self.active_tab_idx)
                                    .map(|tab| tab.grid.read(cx).selected_column_values_for(&fk.column, fallback_row))
                                    .unwrap_or_default();
                                let jump_count = selected_vals.len();
                                let is_active_fk_col = cur_cell
                                    .as_ref()
                                    .is_some_and(|c| c.column_name.eq_ignore_ascii_case(&fk.column));
                                let distinct_opts = if is_active_fk_col {
                                    if let Some((tab, cell)) = self.tabs.get(self.active_tab_idx).zip(cur_cell.as_ref()) {
                                        tab.grid.read(cx).column_distinct_preview(cell.coord.col, 6)
                                    } else {
                                        Vec::new()
                                    }
                                } else {
                                    Vec::new()
                                };
                                v_flex()
                                    .id(("insp-out-fk", i))
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_2()
                                            .text_size(rems(0.88))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_color(theme.text_primary)
                                                    .child(format!("{} -> {}.{}", fk.column, fk.ref_table, fk.ref_column)),
                                            )
                                            .when(!selected_vals.is_empty(), |h| {
                                                let vals_jump = selected_vals.clone();
                                                let label = if jump_count > 1 {
                                                    format!("Jump ({jump_count})")
                                                } else {
                                                    "Jump".to_string()
                                                };
                                                h.child(
                                                    Button::new(("insp-fk-go", i))
                                                        .ghost()
                                                        .with_size(Size::XSmall)
                                                        .icon(IconName::ExternalLink)
                                                        .label(label)
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            this.navigate_to_table_with_values(
                                                                Some(cid),
                                                                fk_jump.ref_schema.clone(),
                                                                fk_jump.ref_table.clone(),
                                                                fk_jump.ref_column.clone(),
                                                                vals_jump.clone(),
                                                                None,
                                                                window,
                                                                cx,
                                                            );
                                                        })),
                                                )
                                            }),
                                    )
                                    .when(is_active_fk_col && !distinct_opts.is_empty(), |col| {
                                        let active_coord = cur_cell.as_ref().map(|c| c.coord);
                                        col.child(
                                            h_flex()
                                                .flex_wrap()
                                                .gap_1()
                                                .children(distinct_opts.into_iter().enumerate().map(|(oi, opt_val)| {
                                                    let ov = opt_val.clone();
                                                    Button::new(("insp-fk-pick", (i << 8) | oi))
                                                        .ghost()
                                                        .with_size(Size::XSmall)
                                                        .label(opt_val)
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            if let Some(coord) = active_coord
                                                                && let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                            {
                                                                tab.grid.update(cx, |g, cx| {
                                                                    g.set_cell_value_from_inspector(coord, &ov, false, cx);
                                                                    if let Some(c) = &mut this.inspector_cell {
                                                                        c.raw_value = g.effective_cell_value(coord.row, coord.col);
                                                                    }
                                                                });
                                                                this.syncing_inspector = true;
                                                                this.inspector_input.update(cx, |ed, cx| {
                                                                    ed.set_value(ov.clone(), window, cx);
                                                                });
                                                                this.syncing_inspector = false;
                                                                cx.notify();
                                                            }
                                                        }))
                                                })),
                                        )
                                    })
                            }))
                            .children(inbound.into_iter().enumerate().map(|(i, (src_tbl, fk))| {
                                let (src_schema, target_tbl_name) = match src_tbl.split_once('.') {
                                    Some((sc, tn)) => (Some(sc.to_string()), tn.to_string()),
                                    None => (None, src_tbl.clone()),
                                };
                                let fallback_row = self.inspector_cell.as_ref().map(|c| c.coord.row);
                                let match_vals = self
                                    .tabs
                                    .get(self.active_tab_idx)
                                    .map(|tab| tab.grid.read(cx).selected_column_values_for(&fk.ref_column, fallback_row))
                                    .unwrap_or_default();
                                let match_count = match_vals.len();
                                let fk_col_name = fk.column.clone();
                                let open_label = if match_count > 1 {
                                    format!("Open ({match_count})")
                                } else {
                                    "Open".to_string()
                                };
                                h_flex()
                                    .id(("insp-in-fk", i))
                                    .justify_between()
                                    .items_center()
                                    .gap_2()
                                    .text_size(rems(0.88))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(theme.text_muted)
                                            .child(format!("{src_tbl}.{} -> {}", fk.column, fk.ref_column)),
                                    )
                                    .child(
                                        Button::new(("insp-in-go", i))
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .icon(IconName::FolderOpen)
                                            .label(open_label)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(cat) = this.catalogs.get(&cid)
                                                    && let Some(t) = cat.find_table(src_schema.as_deref(), &target_tbl_name).cloned()
                                                {
                                                    if !match_vals.is_empty() {
                                                        this.navigate_to_table_with_values(
                                                            Some(cid),
                                                            t.schema.clone(),
                                                            t.name.clone(),
                                                            fk_col_name.clone(),
                                                            match_vals.clone(),
                                                            None,
                                                            window,
                                                            cx,
                                                        );
                                                    } else {
                                                        this.open_table_data(cid, &t, window, cx);
                                                    }
                                                }
                                            })),
                                    )
                            })),
                    )
                })
            })
    }

    fn render_customize_panel(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let themes = self.extensions.themes();
        let font_filter = self.font_filter_input.read(cx).value().trim().to_ascii_lowercase();
        let matching_fonts: Vec<String> = if font_filter.is_empty() {
            self.available_fonts.iter().take(28).cloned().collect()
        } else {
            let mut scored_fonts: Vec<(i32, &String)> = self
                .available_fonts
                .iter()
                .filter_map(|f| fuzzy_match_score(&font_filter, f).map(|s| (s, f)))
                .collect();
            scored_fonts.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
            scored_fonts.into_iter().take(28).map(|(_, f)| f.clone()).collect()
        };

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .p_1p5()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.subtab_button("ct-app", "Appearance", self.customize_tab == CustomizeTab::Appearance, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::Appearance;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-grid", "Grid", self.customize_tab == CustomizeTab::DataGrid, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::DataGrid;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-font", "Fonts", self.customize_tab == CustomizeTab::Fonts, cx.listener(|this, _, _, cx| {
                        this.ensure_all_fonts_registered(cx);
                        this.customize_tab = CustomizeTab::Fonts;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-keys", "Shortcuts", self.customize_tab == CustomizeTab::Shortcuts, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::Shortcuts;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-theme", "Themes", self.customize_tab == CustomizeTab::ThemeStudio, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::ThemeStudio;
                        cx.notify();
                    }))),
            )
            .child(match self.customize_tab {
                CustomizeTab::Appearance => v_flex()
                    .id("cust-app-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p_0()
                    .pb_6()
                    .gap_0()
                    .child(self.setting_card(
                        "Workspace Layout",
                        "Arrange docked Explorer, Editor, Grid, and Inspector panels in one click.",
                        theme,
                        cx,
                        |card| {
                            card.child(
                                h_flex().flex_wrap().gap_1().children(
                                    [
                                        ("datagrip-studio", "DataGrip Studio"),
                                        ("vscode-minimal", "VS Code Minimal"),
                                        ("side-by-side", "Side-by-Side"),
                                        ("dba-split", "DBA Focus"),
                                    ]
                                    .into_iter()
                                    .map(|(id, label)| {
                                        let active = self.prefs.layout_preset == id;
                                        let pid = id.to_string();
                                        let btn = Button::new(SharedString::from(format!("lay-pick-{id}")))
                                            .compact()
                                            .with_size(Size::XSmall)
                                            .label(label);
                                        (if active { btn.primary() } else { btn.outline() }).on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.switch_layout_preset(&pid, window, cx)
                                            }),
                                        )
                                    }),
                                ),
                            )
                        },
                    ))
                    .child(self.setting_card(
                        "Typography & Scaling",
                        "Adjust interface size, full-window zoom, and SQL/grid readability.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "UI Font Size",
                                "Controls sidebars, tabs, menus, and setting labels",
                                format!("{:.1} px", self.prefs.ui_font_size),
                                &self.ui_font_size_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "UI Scale (Zoom · ⌘/Ctrl + / -)",
                                "Global DPI scaling across every pane and toolbar",
                                format!("{:.0}%", self.prefs.ui_scale * 100.0),
                                &self.ui_scale_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "Code & Grid Font",
                                "Monospace size for SQL console and table cells",
                                format!("{:.1} px", self.prefs.editor_font_size),
                                &self.font_size_slider,
                                theme,
                                cx,
                            ))
                        },
                    ))
                    .child(self.setting_card(
                        "Surfaces, Geometry & Backdrop",
                        "Shape panel corners, spacing between docks, and background translucency.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "Corner Rounding",
                                "Radius for buttons, inputs, tabs, and docked cards (0 px = square)",
                                format!("{:.0} px", self.prefs.border_radius),
                                &self.radius_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "Panel Gap",
                                "Spacing gutter separating docked panels",
                                format!("{:.0} px", self.prefs.panel_gap),
                                &self.panel_gap_slider,
                                theme,
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .gap_1()
                                    .pt_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.text_primary)
                                            .child("Window Backdrop Mode"),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(0.74))
                                            .text_color(theme.text_muted)
                                            .child("Switch between solid opaque panels, blurred frost, or native OS vibrancy."),
                                    )
                                    .child(
                                        h_flex().flex_wrap().gap_1().children(
                                            [
                                                ("opaque", "Opaque"),
                                                ("transparent", "Transparent + Blur"),
                                                ("vibrant", "macOS Vibrancy"),
                                            ]
                                            .into_iter()
                                            .map(|(mode, label)| {
                                                let active = self.prefs.window_backdrop == mode;
                                                let mode_s = mode.to_string();
                                                let btn = Button::new(SharedString::from(format!("bd-mode-{mode}")))
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .label(label);
                                                (if active { btn.primary() } else { btn.outline() }).on_click(
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.prefs.window_backdrop = mode_s.clone();
                                                        if mode_s == "opaque" {
                                                            this.prefs.background_opacity = 1.0;
                                                            this.prefs.window_blur_radius = 0.0;
                                                            this.opacity_slider
                                                                .update(cx, |s, cx| s.set_value(1.0, window, cx));
                                                            this.blur_slider
                                                                .update(cx, |s, cx| s.set_value(0.0, window, cx));
                                                        } else {
                                                            if this.prefs.background_opacity > 0.96 {
                                                                this.prefs.background_opacity = 0.78;
                                                                this.opacity_slider
                                                                    .update(cx, |s, cx| s.set_value(0.78, window, cx));
                                                            }
                                                            if this.prefs.window_blur_radius < 1.0 {
                                                                this.prefs.window_blur_radius = 28.0;
                                                                this.blur_slider
                                                                    .update(cx, |s, cx| s.set_value(28.0, window, cx));
                                                            }
                                                        }
                                                        this.needs_backdrop_sync = true;
                                                        this.apply_preferences(cx);
                                                    }),
                                                )
                                            }),
                                        ),
                                    ),
                            )
                            .child(self.slider_row(
                                "Window Opacity",
                                "Panel surface opacity (100% = fully opaque; lower reveals wallpaper)",
                                format!("{:.0}%", self.prefs.background_opacity * 100.0),
                                &self.opacity_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "Backdrop Blur",
                                "OS compositor blur intensity behind translucent windows",
                                format!("{:.0} px", self.prefs.window_blur_radius),
                                &self.blur_slider,
                                theme,
                                cx,
                            ))
                        },
                    ))
                    .child(self.setting_card(
                        "Focus & Navigation Clarity",
                        "Highlight the active panel cleanly on top of all splitters and tabs.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "Focus Ring Width",
                                "Top-layer active outline width (use arrow keys or drag)",
                                format!("{:.1} px", self.prefs.focus_border_width),
                                &self.focus_width_slider,
                                theme,
                                cx,
                            ))
                            .child(self.toggle_setting_row(
                                "sw-focus-ind",
                                "Active Panel & Tab Focus Indicator",
                                "Draw unobstructed outline around whichever dock panel has focus",
                                self.prefs.show_focus_indicator,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.show_focus_indicator = *checked;
                                    this.apply_preferences(cx);
                                }),
                            ))
                            .child(self.toggle_setting_row(
                                "sw-explorer-detailed",
                                "Complete Details Explorer Tree",
                                "Show full Catalog -> Schema -> Tables -> Columns & Indexes hierarchy",
                                self.prefs.explorer_detailed,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.explorer_detailed = *checked;
                                    if this.prefs.explorer_detailed {
                                        let ids: Vec<Uuid> = this.profiles.iter().map(|p| p.id).collect();
                                        for cid in ids {
                                            if this.expanded_nodes.contains(&format!("conn:{cid}")) {
                                                this.expand_default_detailed_nodes(cid);
                                            }
                                        }
                                    }
                                    this.apply_preferences(cx);
                                }),
                            ))
                        },
                    ))
                    .child(self.setting_card(
                        "Query Limits & Updates",
                        "Safety timeouts, local history size, and automatic release channel settings.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "Query Timeout",
                                "Cancel slow queries automatically after this duration",
                                format!("{} s", self.prefs.query_timeout_secs),
                                &self.timeout_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "History Retain Limit",
                                "Maximum recent queries kept for instant search",
                                format!("{} queries", self.prefs.max_history_entries),
                                &self.history_limit_slider,
                                theme,
                                cx,
                            ))
                            .child(self.toggle_setting_row(
                                "sw-auto-updates",
                                "Check for Updates Automatically",
                                "Notify when a newer signed build is published on GitHub",
                                self.prefs.auto_check_updates,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.auto_check_updates = *checked;
                                    this.apply_preferences(cx);
                                }),
                            ))
                            .child(self.toggle_setting_row(
                                "sw-beta-updates",
                                "Include Beta Channel Releases",
                                "Receive early beta releases and preview features",
                                self.prefs.include_beta_updates,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.include_beta_updates = *checked;
                                    this.apply_preferences(cx);
                                }),
                            ))
                            .child(
                                h_flex().pt_1().justify_end().child(
                                    Button::new("cust-check-updates")
                                        .outline()
                                        .compact()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Zap)
                                        .label("Check for Updates Now")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.show_updates_modal = true;
                                            this.trigger_update_check(false, window, cx);
                                        })),
                                ),
                            )
                        },
                    ))
                    .into_any_element(),

                CustomizeTab::DataGrid => {
                    let mut type_rows: Vec<gpui::AnyElement> = Vec::new();
                    for cat in DataTypeCategory::all().iter().copied() {
                        let st = style_for_category(&self.prefs.grid_type_styles, cat).clone();
                        let (cat_icon, cat_col) = column_type_visual(
                            cat.id(),
                            false,
                            theme,
                            &self.prefs.grid_type_styles,
                        );
                        let is_color_tray_open = self.expanded_type_style_cat == Some(cat);
                        let is_custom_hex = st.color.trim().starts_with('#');
                        let resolved_col = resolve_grid_color(&st.color, theme);
                        let initial_hex = hsla_to_hex(resolved_col);
                        let active_color_name: String = if is_custom_hex {
                            st.color.trim().to_ascii_uppercase()
                        } else {
                            GRID_COLOR_PRESETS
                                .iter()
                                .find(|&&(tok, _, _)| st.color.eq_ignore_ascii_case(tok))
                                .map(|&(_, lbl, _)| lbl.to_string())
                                .unwrap_or_else(|| "Auto".to_string())
                        };
                        let sw_fh = window
                            .use_keyed_state(
                                SharedString::from(format!("fh-gc-trig-{}", cat.id())),
                                cx,
                                |_, cx| cx.focus_handle().tab_stop(true),
                            )
                            .read(cx)
                            .clone();
                        let sw_focused = sw_fh.is_focused(window);
                        let sw_fh_click = sw_fh.clone();

                        let mut tray_presets: Vec<gpui::AnyElement> = Vec::new();
                        if is_color_tray_open {
                            for &(tok, lbl, swatch_hex) in GRID_COLOR_PRESETS {
                                let active = st.color.eq_ignore_ascii_case(tok);
                                let dot = if tok == "auto" {
                                    theme.text_primary
                                } else {
                                    hex_hsla(swatch_hex)
                                };
                                let tok_s = tok.to_string();
                                let pfh = window
                                    .use_keyed_state(
                                        SharedString::from(format!(
                                            "fh-gc-{}-{tok}",
                                            cat.id()
                                        )),
                                        cx,
                                        |_, cx| cx.focus_handle().tab_stop(true),
                                    )
                                    .read(cx)
                                    .clone();
                                let pf_focused = pfh.is_focused(window);
                                let pfh_click = pfh.clone();
                                let tok_kb = tok_s.clone();

                                tray_presets.push(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "gc-{}-{tok}",
                                            cat.id()
                                        )))
                                        .track_focus(&pfh)
                                        .h(px(20.0))
                                        .px_1p5()
                                        .gap_1()
                                        .items_center()
                                        .rounded(r_xs(cx))
                                        .cursor_pointer()
                                        .bg(if active {
                                            dot.opacity(0.18)
                                        } else {
                                            theme.bg_base.opacity(0.75)
                                        })
                                        .border_1()
                                        .border_color(if active { dot } else { theme.border })
                                        .hover(|s| s.border_color(dot.opacity(0.7)))
                                        .focus_ring(pf_focused, px(0.), window, cx)
                                        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                                            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                                cx.stop_propagation();
                                                style_for_category_mut(
                                                    &mut this.prefs.grid_type_styles,
                                                    cat,
                                                )
                                                .color = tok_kb.clone();
                                                this.apply_preferences(cx);
                                            }
                                        }))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            window.focus(&pfh_click);
                                            style_for_category_mut(
                                                &mut this.prefs.grid_type_styles,
                                                cat,
                                            )
                                            .color = tok_s.clone();
                                            this.apply_preferences(cx);
                                        }))
                                        .child(
                                            div()
                                                .size(px(8.0))
                                                .rounded(r_pill(cx))
                                                .bg(dot),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.78))
                                                .text_color(if active {
                                                    theme.text_primary
                                                } else {
                                                    theme.text_muted
                                                })
                                                .child(lbl),
                                        )
                                        .into_any_element(),
                                );
                            }
                        }

                        type_rows.push(
                            v_flex()
                                .id(SharedString::from(format!("gtype-{}", cat.id())))
                                .w_full()
                                .px_3()
                                .py_1p5()
                                .gap_1p5()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.5))
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .justify_between()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w(px(96.0))
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_color(cat_col)
                                                        .child(Icon::new(cat_icon).size(px(13.5))),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(theme.text_primary)
                                                        .child(cat.label()),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .flex_shrink_0()
                                                .flex_wrap()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    h_flex().flex_shrink_0().gap_0p5().children(
                                                        [
                                                            (GridTextAlign::Left, "L", "Align Left"),
                                                            (GridTextAlign::Center, "C", "Align Center"),
                                                            (GridTextAlign::Right, "R", "Align Right"),
                                                        ]
                                                        .into_iter()
                                                        .map(|(align, short_lbl, tip)| {
                                                            let active = st.align == align;
                                                            let btn = Button::new(SharedString::from(format!(
                                                                "ga-{}-{}",
                                                                cat.id(),
                                                                align.label()
                                                            )))
                                                            .compact()
                                                            .with_size(Size::XSmall)
                                                            .label(short_lbl)
                                                            .tooltip(tip);
                                                            (if active { btn.primary() } else { btn.outline() })
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    style_for_category_mut(
                                                                        &mut this.prefs.grid_type_styles,
                                                                        cat,
                                                                    )
                                                                    .align = align;
                                                                    this.apply_preferences(cx);
                                                                }))
                                                        }),
                                                    ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .id(SharedString::from(format!("gc-trig-{}", cat.id())))
                                                        .track_focus(&sw_fh)
                                                        .h(px(22.0))
                                                        .px_1p5()
                                                        .gap_1()
                                                        .items_center()
                                                        .rounded(r_xs(cx))
                                                        .cursor_pointer()
                                                        .bg(if is_color_tray_open {
                                                            resolved_col.opacity(0.18)
                                                        } else {
                                                            theme.bg_surface.opacity(0.75)
                                                        })
                                                        .border_1()
                                                        .border_color(if is_color_tray_open {
                                                            resolved_col
                                                        } else {
                                                            theme.border
                                                        })
                                                        .hover(|s| s.border_color(theme.accent))
                                                        .focus_ring(sw_focused, px(0.), window, cx)
                                                        .tooltip(|window, cx| {
                                                            Tooltip::new("Toggle color presets (Enter/Space)")
                                                                .build(window, cx)
                                                        })
                                                        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                                                            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                                                cx.stop_propagation();
                                                                this.expanded_type_style_cat =
                                                                    if this.expanded_type_style_cat == Some(cat) {
                                                                        None
                                                                    } else {
                                                                        Some(cat)
                                                                    };
                                                                cx.notify();
                                                            }
                                                        }))
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            window.focus(&sw_fh_click);
                                                            this.expanded_type_style_cat =
                                                                if this.expanded_type_style_cat == Some(cat) {
                                                                    None
                                                                } else {
                                                                    Some(cat)
                                                                };
                                                            cx.notify();
                                                        }))
                                                        .child(
                                                            div()
                                                                .size(px(8.0))
                                                                .rounded(r_pill(cx))
                                                                .bg(resolved_col),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(rems(0.78))
                                                                .text_color(theme.text_primary)
                                                                .child(active_color_name),
                                                        )
                                                        .child(
                                                            Icon::new(if is_color_tray_open {
                                                                IconName::ChevronUp
                                                            } else {
                                                                IconName::ChevronDown
                                                            })
                                                            .size(px(10.0))
                                                            .text_color(theme.text_muted),
                                                        ),
                                                )
                                                .child({
                                                    let init_h = initial_hex.clone();
                                                    Button::new(SharedString::from(format!("gc-pick-{}", cat.id())))
                                                        .outline()
                                                        .compact()
                                                        .with_size(Size::XSmall)
                                                        .icon(IconName::Palette)
                                                        .tooltip("Open Visual Color Picker or Enter Hex")
                                                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                                            let p = ev.position();
                                                            let pos = if f32::from(p.x) <= 1.0 && f32::from(p.y) <= 1.0 {
                                                                let vp = window.viewport_size();
                                                                gpui::point(vp.width * 0.5 - px(138.0), vp.height * 0.4)
                                                            } else {
                                                                p
                                                            };
                                                            this.open_color_picker(
                                                                ColorPickerTarget::GridTypeColor(cat),
                                                                cat.label(),
                                                                &init_h,
                                                                pos,
                                                                window,
                                                                cx,
                                                            );
                                                        }))
                                                }),
                                        ),
                                )
                                .when(is_color_tray_open, |col| {
                                    col.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1()
                                            .pt_1()
                                            .items_center()
                                            .children(tray_presets),
                                    )
                                })
                                .into_any_element(),
                        );
                    }

                    v_flex()
                        .id("cust-grid-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .p_0()
                        .pb_6()
                        .gap_0()
                        .child(self.setting_card(
                            "Data Grid Layout & Display",
                            "Control table density, paging size, pinned serial gutter, and NULL styling.",
                            theme,
                            cx,
                            |card| {
                                card.child(self.slider_row(
                                    "Grid Row Height",
                                    "Vertical height of each spreadsheet row in the Data Grid",
                                    format!("{:.0} px", self.prefs.grid_row_height),
                                    &self.row_height_slider,
                                    theme,
                                    cx,
                                ))
                                .child(self.slider_row(
                                    "Page Limit",
                                    "Default rows loaded per table preview or pagination fetch",
                                    format!("{} rows", self.prefs.page_size),
                                    &self.page_size_slider,
                                    theme,
                                    cx,
                                ))
                                .child(self.toggle_setting_row(
                                    "sw-col-types",
                                    "Show Column Types in Header",
                                    "Display SQL/BSON data type badge directly beneath column names",
                                    self.prefs.show_column_types,
                                    theme,
                                    cx.listener(|this, checked, _, cx| {
                                        this.prefs.show_column_types = *checked;
                                        this.apply_preferences(cx);
                                    }),
                                ))
                                .child(self.toggle_setting_row(
                                    "sw-pin-serial",
                                    "Pin Sl. No. (#) Column",
                                    "Keep row numbers frozen with a solid opaque backing while scrolling right",
                                    self.prefs.pin_serial_column,
                                    theme,
                                    cx.listener(|this, checked, _, cx| {
                                        this.prefs.pin_serial_column = *checked;
                                        this.apply_preferences(cx);
                                    }),
                                ))
                                .child(self.toggle_setting_row(
                                    "sw-null-badges",
                                    "NULL Pill Badges",
                                    "Render SQL NULL cells as subtle high-contrast pill tags",
                                    self.prefs.show_null_badges,
                                    theme,
                                    cx.listener(|this, checked, _, cx| {
                                        this.prefs.show_null_badges = *checked;
                                        this.apply_preferences(cx);
                                    }),
                                ))
                            },
                        ))
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_1p5()
                                .px_3()
                                .pt_2p5()
                                .pb_1p5()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.65))
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(rems(0.76))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_secondary)
                                                .child("COLUMN TYPE ALIGNMENT & COLORS"),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.74))
                                                .text_color(theme.text_muted)
                                                .child("Pick alignment and expand presets or open custom color picker."),
                                        ),
                                )
                                .child(
                                    Button::new("reset-grid-types")
                                        .outline()
                                        .compact()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Undo2)
                                        .label("Reset Defaults")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.prefs.grid_type_styles = GridTypeStyles::default();
                                            this.apply_preferences(cx);
                                        })),
                                ),
                        )
                        .children(type_rows)
                        .into_any_element()
                }

                CustomizeTab::Fonts => v_flex()
                    .id("cust-font-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p_0()
                    .pb_6()
                    .gap_0()
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .gap_1()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.65))
                            .text_xs()
                            .child(
                                div()
                                    .font_family(SharedString::from(self.prefs.ui_font_family.clone()))
                                    .truncate()
                                    .child(format!(
                                        "Active UI: {}",
                                        if self.prefs.ui_font_family == ".SystemUIFont" {
                                            "System Native (.SystemUIFont)"
                                        } else {
                                            &self.prefs.ui_font_family
                                        }
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(SharedString::from(self.prefs.mono_font_family.clone()))
                                    .text_color(theme.accent)
                                    .truncate()
                                    .child(format!(
                                        "Code/Mono ({}): SELECT id, 'UTF-8 +/- alpha' FROM shifts;",
                                        self.prefs.mono_font_family
                                    )),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .pt_2p5()
                            .pb_2()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.65))
                            .child(
                                div()
                                    .text_size(rems(0.76))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_secondary)
                                    .child("BUILT-IN FONTS (PREVIEW & ASSIGN)"),
                            )
                            .child(Input::new(&self.font_filter_input).with_size(Size::XSmall)),
                    )
                    .children(matching_fonts.into_iter().enumerate().map(|(ix, fname)| {
                        let f_ui = fname.clone();
                        let f_mono = fname.clone();
                        let is_mono_built_in = kosh_ui_assets::BUNDLED_MONO_FONTS
                            .contains(&fname.as_str());
                        let ui_active = self.prefs.ui_font_family == fname;
                        let mono_active = self.prefs.mono_font_family == fname;
                        let preview_name = if fname == ".SystemUIFont" {
                            "System Native"
                        } else {
                            fname.as_str()
                        };
                        let preview_sample = if is_mono_built_in {
                            format!("{preview_name} · SELECT 123, 'UTF-8'")
                        } else {
                            format!("{preview_name} · Crisp Native UI")
                        };
                        h_flex()
                            .id(("kosh-font", ix))
                            .w_full()
                            .flex_wrap()
                            .px_3()
                            .py_1p5()
                            .justify_between()
                            .items_center()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.45))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(110.0))
                                    .text_xs()
                                    .font_family(SharedString::from(fname.clone()))
                                    .truncate()
                                    .child(preview_sample),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_1()
                                    .child({
                                        let b = Button::new(("set-ui-f", ix))
                                            .compact()
                                            .with_size(Size::XSmall)
                                            .label("UI");
                                        (if ui_active { b.primary() } else { b.outline() })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_ui_font(&f_ui, cx);
                                            }))
                                    })
                                    .when(is_mono_built_in, |row| {
                                        row.child({
                                            let b = Button::new(("set-mo-f", ix))
                                                .compact()
                                                .with_size(Size::XSmall)
                                                .label("Mono");
                                            (if mono_active { b.primary() } else { b.outline() })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.select_mono_font(&f_mono, cx);
                                                }))
                                        })
                                    }),
                            )
                    }))
                    .into_any_element(),

                CustomizeTab::Shortcuts => self
                    .render_shortcut_editor(theme, "studio-kb", cx)
                    .into_any_element(),

                CustomizeTab::ThemeStudio => v_flex()
                    .id("cust-theme-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p_0()
                    .pb_6()
                    .gap_0()
                    .child(self.render_theme_gallery_group("DARK & OLED DISPLAYS", &themes, true, theme, window, cx))
                    .child(self.render_theme_gallery_group("LIGHT & DAYLIGHT DISPLAYS", &themes, false, theme, window, cx))
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(rems(0.76))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_secondary)
                                    .child("THEME CREATOR STUDIO (LIVE PREVIEW)"),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(div().flex_1().child(Input::new(&self.theme_creator.name_input).with_size(Size::XSmall)))
                                    .child(
                                        Switch::new("tc-dark-sw")
                                            .with_size(Size::Small)
                                            .checked(self.theme_creator.is_dark)
                                            .label("Dark")
                                            .on_click(cx.listener(|this, v, _, cx| {
                                                this.theme_creator.is_dark = *v;
                                                this.preview_theme_creator_live(cx);
                                            })),
                                    ),
                            )
                            .child(Input::new(&self.theme_creator.id_input).with_size(Size::XSmall))
                            .child(self.color_swatch_row("bg_base", "Background", &self.theme_creator.bg_base_input, theme, window, cx))
                            .child(self.color_swatch_row("bg_sidebar", "Sidebar / Dock", &self.theme_creator.bg_sidebar_input, theme, window, cx))
                            .child(self.color_swatch_row("bg_surface", "Surface", &self.theme_creator.bg_surface_input, theme, window, cx))
                            .child(self.color_swatch_row("border", "Border", &self.theme_creator.border_input, theme, window, cx))
                            .child(self.color_swatch_row("accent", "Accent", &self.theme_creator.accent_input, theme, window, cx))
                            .child(self.color_swatch_row("text_primary", "Text Primary", &self.theme_creator.text_primary_input, theme, window, cx))
                            .child(self.color_swatch_row("selection_bg", "Selection", &self.theme_creator.selection_bg_input, theme, window, cx))
                            .child(self.color_swatch_row("success", "Success", &self.theme_creator.success_input, theme, window, cx))
                            .child(self.color_swatch_row("warning", "Warning", &self.theme_creator.warning_input, theme, window, cx))
                            .child(self.color_swatch_row("danger", "Danger", &self.theme_creator.danger_input, theme, window, cx))
                            .child(
                                Button::new("save-custom-theme-btn")
                                    .primary()
                                    .with_size(Size::Small)
                                    .label("Save Custom Theme Pack")
                                    .on_click(cx.listener(|this, _, _, cx| this.save_theme_creator_pack(cx))),
                            ),
                    )
                    .into_any_element(),
            })
    }

    fn color_swatch_row(
        &self,
        field_key: &'static str,
        label: &'static str,
        input: &Entity<InputState>,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hex = input.read(cx).value().to_string();
        let active = self
            .color_picker
            .as_ref()
            .is_some_and(|p| p.target == ColorPickerTarget::ThemeField(field_key));
        let initial_hex = hex.clone();
        let kb_hex = initial_hex.clone();
        let sw_fh = window
            .use_keyed_state(
                SharedString::from(format!("fh-tc-sw-{field_key}")),
                cx,
                |_, cx| cx.focus_handle().tab_stop(true),
            )
            .read(cx)
            .clone();
        let sw_focused = sw_fh.is_focused(window);
        let sw_fh_click = sw_fh.clone();

        h_flex()
            .flex_wrap()
            .gap_1p5()
            .items_center()
            .justify_between()
            .child(
                div()
                    .w(px(86.0))
                    .min_w(px(72.0))
                    .truncate()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(label),
            )
            .child(
                div()
                    .id(SharedString::from(format!("tc-swatch-{field_key}")))
                    .track_focus(&sw_fh)
                    .w(px(26.0))
                    .h(px(20.0))
                    .flex_shrink_0()
                    .rounded(r_xs(cx))
                    .border_1()
                    .border_color(if active { theme.accent } else { theme.border })
                    .bg(hex_hsla(&hex))
                    .focus_ring(sw_focused, px(0.), window, cx)
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.accent))
                    .tooltip(|window, cx| {
                        Tooltip::new("Click or press Enter/Space to pick color").build(window, cx)
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            let vp = window.viewport_size();
                            this.open_color_picker(
                                ColorPickerTarget::ThemeField(field_key),
                                label,
                                &kb_hex,
                                gpui::point(vp.width * 0.5 - px(138.0), vp.height * 0.4),
                                window,
                                cx,
                            );
                        }
                    }))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        window.focus(&sw_fh_click);
                        let p = ev.position();
                        let pos = if f32::from(p.x) <= 1.0 && f32::from(p.y) <= 1.0 {
                            let vp = window.viewport_size();
                            gpui::point(vp.width * 0.5 - px(138.0), vp.height * 0.4)
                        } else {
                            p
                        };
                        this.open_color_picker(
                            ColorPickerTarget::ThemeField(field_key),
                            label,
                            &initial_hex,
                            pos,
                            window,
                            cx,
                        );
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(76.0))
                    .child(Input::new(input).with_size(Size::XSmall)),
            )
    }

    fn open_color_picker(
        &mut self,
        target: ColorPickerTarget,
        title: &'static str,
        initial_hex: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (h, s, l) = hex_to_hsl_tuple(initial_hex);
        let init_text = if parse_hex_rgb(initial_hex).is_some() {
            let clean = initial_hex.trim().to_ascii_uppercase();
            if clean.starts_with('#') {
                clean
            } else {
                format!("#{clean}")
            }
        } else {
            hsl_to_hex(h, s, l)
        };
        let hex_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("#RRGGBB")
                .default_value(init_text)
        });
        let sub = cx.subscribe_in(&hex_input, window, move |this, entity, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Change) {
                let raw = entity.read(cx).value().to_string();
                if let Some((r, g, b)) = parse_hex_rgb(&raw) {
                    let (nh, ns, nl) = rgb_to_hsl(r, g, b);
                    let hex_norm = format!("#{:02X}{:02X}{:02X}", r, g, b);
                    if let Some(picker) = &mut this.color_picker {
                        picker.hue = nh;
                        picker.sat = ns;
                        picker.light = nl;
                    }
                    this.apply_color_picker_hex_with_window(target, hex_norm, window, cx);
                }
            }
        });
        self.color_picker = Some(ActiveColorPicker {
            target,
            title,
            hue: h,
            sat: s,
            light: l,
            position,
            hex_input,
            _sub: sub,
        });
        cx.notify();
    }

    fn set_color_picker_hsl(
        &mut self,
        hue: f32,
        sat: f32,
        light: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let h = hue.rem_euclid(360.0);
        let s = sat.clamp(0.0, 1.0);
        let l = light.clamp(0.0, 1.0);
        let hex = hsl_to_hex(h, s, l);
        let Some(target) = self.color_picker.as_ref().map(|p| p.target) else {
            return;
        };
        if let Some(picker) = &mut self.color_picker {
            picker.hue = h;
            picker.sat = s;
            picker.light = l;
            picker
                .hex_input
                .update(cx, |inp, cx| inp.set_value(hex.clone(), window, cx));
        }
        self.apply_color_picker_hex_with_window(target, hex, window, cx);
    }

    fn apply_color_picker_hex_with_window(
        &mut self,
        target: ColorPickerTarget,
        hex: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            ColorPickerTarget::ThemeField(field_key) => {
                let target_input = match field_key {
                    "bg_base" => Some(self.theme_creator.bg_base_input.clone()),
                    "bg_sidebar" => Some(self.theme_creator.bg_sidebar_input.clone()),
                    "bg_surface" => Some(self.theme_creator.bg_surface_input.clone()),
                    "border" => Some(self.theme_creator.border_input.clone()),
                    "accent" => Some(self.theme_creator.accent_input.clone()),
                    "text_primary" => Some(self.theme_creator.text_primary_input.clone()),
                    "selection_bg" => Some(self.theme_creator.selection_bg_input.clone()),
                    "success" => Some(self.theme_creator.success_input.clone()),
                    "warning" => Some(self.theme_creator.warning_input.clone()),
                    "danger" => Some(self.theme_creator.danger_input.clone()),
                    _ => None,
                };
                if let Some(inp) = target_input {
                    inp.update(cx, |s, cx| s.set_value(hex, window, cx));
                    self.preview_theme_creator_live(cx);
                }
            }
            ColorPickerTarget::GridTypeColor(cat) => {
                style_for_category_mut(&mut self.prefs.grid_type_styles, cat).color = hex;
                self.apply_preferences(cx);
            }
        }
        cx.notify();
    }

    fn render_color_picker_popover(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(picker) = &self.color_picker else {
            return div().into_any_element();
        };
        let target = picker.target;
        let hue = picker.hue;
        let sat = picker.sat;
        let light = picker.light;
        let current_hex = hsl_to_hex(hue, sat, light);
        let current_col = hex_hsla(&current_hex);
        let vp = window.viewport_size();
        let pos = picker.position;

        let sats = [0.22_f32, 0.36, 0.50, 0.66, 0.80, 0.92, 1.0];
        let lights = [0.84_f32, 0.70, 0.56, 0.42, 0.28];
        let hues: [f32; 18] = [
            0.0, 20.0, 40.0, 60.0, 80.0, 100.0, 120.0, 140.0, 160.0, 180.0, 200.0, 220.0,
            240.0, 260.0, 280.0, 300.0, 320.0, 340.0,
        ];
        let grays: [f32; 10] = [0.05, 0.12, 0.20, 0.30, 0.42, 0.54, 0.66, 0.78, 0.90, 0.98];

        let card = v_flex()
            .id("ws-color-picker-card")
            .occlude()
            .relative()
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .w(px(276.0))
            .p_2p5()
            .gap_2()
            .rounded(r_lg(cx))
            .bg(theme.bg_popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                gpui::canvas(
                    |bounds, _, cx| {
                        let mut region = cx
                            .try_global::<FocusedPanelRegion>()
                            .copied()
                            .unwrap_or_default();
                        region.overlay_bounds = Some(bounds);
                        cx.set_global(region);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(r_xs(cx))
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(current_col),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_primary)
                                    .child(format!("Color · {}", picker.title)),
                            ),
                    )
                    .child(
                        Button::new("cp-close")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.color_picker = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(3.0))
                    .children(lights.into_iter().enumerate().map(|(li, l_step)| {
                        h_flex()
                            .gap(px(3.0))
                            .children(sats.into_iter().enumerate().map(|(si, s_step)| {
                                let tile_hex = hsl_to_hex(hue, s_step, l_step);
                                let selected = (s_step - sat).abs() < 0.08
                                    && (l_step - light).abs() < 0.08;
                                div()
                                    .id(("cp-sl", (li * 16 + si) as u64))
                                    .flex_1()
                                    .h(px(20.0))
                                    .rounded(r_xs(cx))
                                    .bg(hex_hsla(&tile_hex))
                                    .border_1()
                                    .border_color(if selected {
                                        hex_hsla("#FFFFFF")
                                    } else {
                                        theme.border.opacity(0.4)
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_color_picker_hsl(hue, s_step, l_step, window, cx);
                                    }))
                            }))
                    })),
            )
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(rems(0.76))
                            .text_color(theme.text_muted)
                            .child("Hue Spectrum"),
                    )
                    .child(
                        h_flex().gap(px(2.0)).children(hues.into_iter().enumerate().map(|(hi, h_deg)| {
                            let h_hex = hsl_to_hex(h_deg, 0.90, 0.56);
                            let active = (h_deg - hue).abs() < 12.0;
                            div()
                                .id(("cp-hue", hi))
                                .flex_1()
                                .h(px(14.0))
                                .rounded(px(2.0))
                                .bg(hex_hsla(&h_hex))
                                .border_1()
                                .border_color(if active {
                                    hex_hsla("#FFFFFF")
                                } else {
                                    gpui::transparent_black()
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let ns = if sat < 0.08 { 0.85 } else { sat };
                                    this.set_color_picker_hsl(h_deg, ns, light, window, cx);
                                }))
                        })),
                    )
                    .child(
                        h_flex().gap(px(2.0)).children(grays.into_iter().enumerate().map(|(gi, l_val)| {
                            let g_hex = hsl_to_hex(0.0, 0.0, l_val);
                            let active = sat < 0.08 && (l_val - light).abs() < 0.06;
                            div()
                                .id(("cp-gray", gi))
                                .flex_1()
                                .h(px(12.0))
                                .rounded(px(2.0))
                                .bg(hex_hsla(&g_hex))
                                .border_1()
                                .border_color(if active {
                                    theme.accent
                                } else {
                                    theme.border.opacity(0.45)
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_color_picker_hsl(hue, 0.0, l_val, window, cx);
                                }))
                        })),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .text_size(rems(0.78))
                            .text_color(theme.text_secondary)
                            .child(format!("H {:.0}° · S {:.0}% · L {:.0}%", hue, sat * 100.0, light * 100.0))
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .child(
                                        Button::new("cp-l-minus")
                                            .outline()
                                            .with_size(Size::XSmall)
                                            .label("Darker")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_color_picker_hsl(hue, sat, light - 0.08, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("cp-l-plus")
                                            .outline()
                                            .with_size(Size::XSmall)
                                            .label("Lighter")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_color_picker_hsl(hue, sat, light + 0.08, window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().flex_1().child(Input::new(&picker.hex_input).with_size(Size::XSmall)))
                    .when_some(
                        match target {
                            ColorPickerTarget::GridTypeColor(cat) => Some(cat),
                            _ => None,
                        },
                        |row, cat| {
                            row.child(
                                Button::new("cp-auto-reset")
                                    .outline()
                                    .with_size(Size::XSmall)
                                    .label("Auto")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        style_for_category_mut(&mut this.prefs.grid_type_styles, cat)
                                            .color = "auto".to_string();
                                        this.color_picker = None;
                                        this.apply_preferences(cx);
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("cp-done")
                            .primary()
                            .with_size(Size::XSmall)
                            .label("Done")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.color_picker = None;
                                cx.notify();
                            })),
                    ),
            );

        deferred(
            anchored().position(Point::default()).child(
                div()
                    .id("ws-color-picker-backdrop")
                    .w(vp.width)
                    .h(vp.height)
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.color_picker = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            this.color_picker = None;
                            cx.notify();
                        }),
                    )
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(
                        anchored()
                            .position(pos)
                            .anchor(Corner::TopLeft)
                            .snap_to_window_with_margin(px(8.0))
                            .child(card),
                    ),
            ),
        )
        .with_priority(4)
        .into_any_element()
    }

    fn render_theme_gallery_group(
        &self,
        heading: &str,
        themes: &[KoshThemeSpec],
        want_dark: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_canonical = KoshThemeSpec::canonical_id(&self.prefs.active_theme_id);
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for t in themes.iter().filter(|t| t.is_dark == want_dark).cloned() {
            let active = t.id == self.prefs.active_theme_id || t.id == active_canonical;
            let hint = t.situation_hint();
            let tid = t.id.clone();
            let tid_kb = t.id.clone();
            let th_fh = window
                .use_keyed_state(
                    SharedString::from(format!("fh-theme-{}", t.id)),
                    cx,
                    |_, cx| cx.focus_handle().tab_stop(true),
                )
                .read(cx)
                .clone();
            let th_focused = th_fh.is_focused(window);
            let th_fh_click = th_fh.clone();

            rows.push(
                h_flex()
                    .id(SharedString::from(format!("theme-pick-{}", t.id)))
                    .track_focus(&th_fh)
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.4))
                    .bg(if active { theme.accent_muted } else { gpui::transparent_black() })
                    .focus_ring(th_focused, px(0.), window, cx)
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.bg(theme.bg_elevated)
                        }
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.select_theme(&tid_kb, window, cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&th_fh_click);
                        this.select_theme(&tid, window, cx);
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .flex_none()
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).border_1().border_color(theme.border).bg(hex_hsla(&t.bg_base)))
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).border_1().border_color(theme.border).bg(hex_hsla(&t.bg_surface)))
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).bg(hex_hsla(&t.border)))
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).bg(hex_hsla(&t.accent))),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .truncate()
                                    .child(t.name),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(rems(0.76))
                            .text_color(if active { theme.text_primary } else { theme.text_muted })
                            .child(hint),
                    )
                    .into_any_element(),
            );
        }

        v_flex()
            .w_full()
            .gap_0()
            .border_b_1()
            .border_color(theme.border.opacity(0.65))
            .child(
                div()
                    .px_3()
                    .pt_2p5()
                    .pb_1()
                    .text_size(rems(0.76))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.text_secondary)
                    .child(heading.to_string()),
            )
            .children(rows)
    }

    fn render_tools_and_extensions_panel(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let exts = self.extensions.loaded_extensions();
        let ext_dir = self.extensions.extensions_dir().display().to_string();

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .p_1p5()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.subtab_button("tt-micro", "DB Micro-Tools", self.tools_subtab == ToolsSubTab::MicroTools, cx.listener(|this, _, _, cx| {
                        this.tools_subtab = ToolsSubTab::MicroTools;
                        cx.notify();
                    })))
                    .child(self.subtab_button("tt-rhai", "Extensions & Rhai", self.tools_subtab == ToolsSubTab::RhaiExtensions, cx.listener(|this, _, _, cx| {
                        this.tools_subtab = ToolsSubTab::RhaiExtensions;
                        cx.notify();
                    })))
                    .child(self.subtab_button("tt-diag", "Diagnostics", self.tools_subtab == ToolsSubTab::Diagnostics, cx.listener(|this, _, _, cx| {
                        this.tools_subtab = ToolsSubTab::Diagnostics;
                        cx.notify();
                    }))),
            )
            .child(match self.tools_subtab {
                ToolsSubTab::MicroTools => v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .px_2()
                            .py_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .gap_1()
                                    .justify_between()
                                    .items_center()
                                    .child(div().min_w_0().flex_1().text_xs().font_family(cx.theme().mono_font_family.clone()).truncate().child(self.tool_uuid.clone()))
                                    .child(
                                        Button::new("tool-new-uuid")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("New UUID + Copy")
                                            .on_click(cx.listener(|this, _, _, cx| this.generate_uuid_tool(cx))),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .gap_1()
                                    .justify_between()
                                    .items_center()
                                    .child(div().min_w_0().flex_1().truncate().text_xs().text_color(theme.text_muted).child(format!("Epoch: {} · {}", self.tool_epoch, self.tool_iso)))
                                    .child(
                                        Button::new("tool-now-ts")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("Now + Copy")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let now = chrono::Utc::now();
                                                this.tool_epoch = now.timestamp().to_string();
                                                this.tool_iso = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.tool_iso.clone()));
                                                this.status_notice = format!("Copied ISO timestamp: {}", this.tool_iso);
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .flex_wrap()
                            .px_2()
                            .py_1p5()
                            .gap_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("AUTO FORMATTER"))
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(r_xs(cx))
                                            .bg(if self.tool_format_ok { theme.accent.opacity(0.18) } else { theme.warning.opacity(0.18) })
                                            .text_size(rems(0.72))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(if self.tool_format_ok { theme.selection_border } else { theme.warning })
                                            .child(self.tool_format_badge.clone()),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("tool-fmt-auto")
                                            .with_size(Size::XSmall)
                                            .label("Auto Format")
                                            .map(|b| if self.tool_format_mode == AutoFormatMode::Auto { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_tool_formatter(AutoFormatMode::Auto, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("tool-fmt-json")
                                            .with_size(Size::XSmall)
                                            .label("JSON")
                                            .map(|b| if self.tool_format_mode == AutoFormatMode::Json { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_tool_formatter(AutoFormatMode::Json, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("tool-fmt-sql")
                                            .with_size(Size::XSmall)
                                            .label("SQL")
                                            .map(|b| if self.tool_format_mode == AutoFormatMode::Sql { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_tool_formatter(AutoFormatMode::Sql, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("tool-fmt-min")
                                            .with_size(Size::XSmall)
                                            .label("Minify")
                                            .map(|b| if self.tool_format_mode == AutoFormatMode::Minify { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_tool_formatter(AutoFormatMode::Minify, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("tool-fmt-copy")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .icon(IconName::Copy)
                                            .tooltip("Copy formatted output")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let txt = this.tool_input.read(cx).value().to_string();
                                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(txt));
                                                this.status_notice = "Copied formatted payload to clipboard.".to_string();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("tool-fmt-console")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("To Console")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let txt = this.tool_input.read(cx).value().to_string();
                                                this.insert_snippet_into_active(&txt, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(260.0))
                            .w_full()
                            .overflow_hidden()
                            .child(
                                Input::new(&self.tool_input)
                                    .appearance(false)
                                    .h_full()
                                    .bordered(false),
                            ),
                    )
                    .when(!self.tool_output.is_empty(), |col| {
                        col.child(
                            div()
                                .flex_shrink_0()
                                .px_2p5()
                                .py_1()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(if self.tool_format_ok { theme.success } else { theme.warning })
                                .child(self.tool_output.clone()),
                        )
                    })
                    .into_any_element(),

                ToolsSubTab::RhaiExtensions => v_flex()
                    .id("ext-scroll")
                    .flex_1()
                    .min_h_0()
                    .pb_6()
                    .overflow_y_scrollbar()
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("EXTENSIONS & DRIVERS"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("ext-open-dir")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("Open Folder")
                                            .on_click(cx.listener(|this, _, _, _| {
                                                open_path_in_os(this.extensions.extensions_dir());
                                            })),
                                    )
                                    .child(
                                        Button::new("ext-reload")
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .label("Reload")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let _ = this.extensions.reload_all();
                                                for drv in this.extensions.external_drivers() {
                                                    this.manager.register_external_driver(drv);
                                                }
                                                this.sync_completion_context();
                                                this.apply_preferences(cx);
                                                let _ = window;
                                                this.status_notice = "Reloaded extensions & Rhai scripts.".to_string();
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(div().px_2().py_1().border_b_1().border_color(theme.border).text_xs().text_color(theme.text_muted).child(format!("Dir: {ext_dir}")))
                    .child(
                        v_flex()
                            .p_2()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(theme.bg_surface)
                            .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("CREATE OR INSTALL NATIVE EXTENSION"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(div().flex_1().child(Input::new(&self.ext_create_name_input).with_size(Size::XSmall)))
                                    .child(
                                        Button::new("ext-create-btn")
                                            .primary()
                                            .with_size(Size::XSmall)
                                            .icon(IconName::Plus)
                                            .label("Create Starter")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.create_new_extension_from_input(window, cx);
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(div().flex_1().child(Input::new(&self.ext_install_source_input).with_size(Size::XSmall)))
                                    .child(
                                        Button::new("ext-install-btn")
                                            .outline()
                                            .with_size(Size::XSmall)
                                            .label("Install URL / Path")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.install_extension_from_input(window, cx);
                                            })),
                                    ),
                            )
                            .child(div().text_xs().text_color(theme.text_muted).child("Drop an extension.toml + init.rhai folder or paste https://github.com/owner/repo.")),
                    )
                    .children(exts.into_iter().map(|ext| {
                        let id = ext.manifest.id.clone();
                        let id_rm = id.clone();
                        let enabled = ext.manifest.enabled;
                        v_flex()
                            .px_2()
                            .py_1()
                            .gap_0p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(div().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).child(format!("{} v{}", ext.manifest.name, ext.manifest.version)))
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(
                                                Button::new(SharedString::from(format!("ext-rm-{id_rm}")))
                                                    .ghost()
                                                    .with_size(Size::XSmall)
                                                    .label("Remove")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        let _ = this.extensions.remove_extension(&id_rm);
                                                        this.sync_completion_context();
                                                        this.apply_preferences(cx);
                                                        this.status_notice = "Removed extension.".to_string();
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(Switch::new(SharedString::from(format!("ext-sw-{id}"))).with_size(Size::Small).checked(enabled).on_click(cx.listener(move |this, val, _, cx| {
                                                let _ = this.extensions.set_extension_enabled(&id, *val);
                                                this.sync_completion_context();
                                                this.apply_preferences(cx);
                                                cx.notify();
                                            }))),
                                    ),
                            )
                            .child(div().text_xs().text_color(theme.text_muted).child(ext.manifest.description))
                    }))
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("RHAI RUNTIME CONSOLE"))
                            .child(
                                Button::new("run-rhai-btn")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .label("Run Rhai")
                                    .on_click(cx.listener(|this, _, _, cx| this.run_script_console(cx))),
                            ),
                    )
                    .child(
                        div().h(px(140.0)).w_full().child(
                            Input::new(&self.script_console_input)
                                .appearance(false)
                                .h_full()
                                .bordered(false),
                        ),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1p5()
                            .border_t_1()
                            .border_color(theme.border)
                            .bg(theme.bg_base)
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(theme.success)
                            .child(self.script_output_log.clone()),
                    )
                    .into_any_element(),

                ToolsSubTab::Diagnostics => self.render_diagnostics_subtab(theme, cx).into_any_element(),
            })
    }

    fn subtab_button(
        &self,
        id: &'static str,
        label: &str,
        active: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let btn = Button::new(id)
            .with_size(Size::XSmall)
            .label(label.to_string())
            .on_click(on_click);
        if active { btn } else { btn.ghost() }
    }

    fn setting_card(
        &self,
        title: &str,
        description: &str,
        theme: &ResolvedKoshTheme,
        _cx: &App,
        build: impl FnOnce(Div) -> Div,
    ) -> Div {
        let base = v_flex()
            .w_full()
            .px_3()
            .py_2p5()
            .gap_2()
            .border_b_1()
            .border_color(theme.border.opacity(0.65))
            .child(
                v_flex()
                    .gap_0p5()
                    .pb_0p5()
                    .child(
                        div()
                            .text_size(rems(0.76))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child(title.to_ascii_uppercase()),
                    )
                    .when(!description.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(rems(0.74))
                                .text_color(theme.text_muted)
                                .child(description.to_string()),
                        )
                    }),
            );
        build(base)
    }

    fn toggle_setting_row(
        &self,
        id: &'static str,
        title: &str,
        subtitle: &str,
        checked: bool,
        theme: &ResolvedKoshTheme,
        on_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let on_click = std::rc::Rc::new(on_click);
        let on_click_lbl = on_click.clone();
        h_flex()
            .w_full()
            .py_0p5()
            .gap_2()
            .justify_between()
            .items_center()
            .child(
                v_flex()
                    .id(SharedString::from(format!("{id}-lbl")))
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        on_click_lbl(&!checked, window, cx);
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .text_size(rems(0.75))
                            .text_color(theme.text_muted)
                            .child(subtitle.to_string()),
                    ),
            )
            .child(
                Switch::new(id)
                    .with_size(Size::Small)
                    .checked(checked)
                    .tooltip(subtitle.to_string())
                    .on_click(move |v, window, cx| on_click(v, window, cx)),
            )
    }

    fn slider_row(
        &self,
        label: &str,
        hint: &str,
        value_label: String,
        slider_state: &Entity<SliderState>,
        theme: &ResolvedKoshTheme,
        cx: &App,
    ) -> impl IntoElement {
        v_flex()
            .w_full()
            .py_0p5()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .truncate()
                                    .child(label.to_string()),
                            )
                            .when(!hint.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(rems(0.74))
                                        .text_color(theme.text_muted)
                                        .child(hint.to_string()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(theme.accent_muted)
                            .text_size(rems(0.76))
                            .font_family(cx.theme().mono_font_family.clone())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.selection_border)
                            .child(value_label),
                    ),
            )
            .child(div().w_full().px_0p5().child(Slider::new(slider_state)))
    }

    fn render_search_everywhere_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = &self.cached_search_results;
        let total_matches = items.len();
        let list_h = px(360.0).min((window.viewport_size().height - px(240.0)).max(px(160.0)));
        let (modal_heading, modal_subtitle) = match self.search_mode {
            SearchMode::Everything => (
                "SEARCH EVERYWHERE",
                "Commands, tables, query tabs, dock panels, themes, and extensions",
            ),
            SearchMode::QuickOpen => (
                "QUICK OPEN · DATABASE OBJECTS & FILES",
                "Open tables, collections, views, stored routines, connections, or workspace files",
            ),
            SearchMode::ConsoleTabs => (
                "SWITCH QUERY CONSOLE TABS",
                "Jump directly to any open SQL / query / table tab",
            ),
            SearchMode::PanelTabs => (
                "SWITCH DOCK PANEL TABS",
                "Focus Dock Panels (Explorer, Console, Data Grid, Inspector, DDL, Themes, Tools)",
            ),
        };
        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            660.0,
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .justify_between()
                        .items_start()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(modal_heading),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.76))
                                                .text_color(theme.text_muted)
                                                .truncate()
                                                .child(modal_subtitle),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .items_center()
                                        .children(
                                            [
                                                (SearchMode::Everything, "All", IconName::Search),
                                                (SearchMode::QuickOpen, "Quick Open", IconName::Table2),
                                                (SearchMode::ConsoleTabs, "Console Tabs", IconName::SquareTerminal),
                                                (SearchMode::PanelTabs, "Panel Tabs", IconName::LayoutDashboard),
                                            ]
                                            .into_iter()
                                            .map(|(m, lbl, ic)| {
                                                let active = self.search_mode == m;
                                                let b = Button::new(SharedString::from(format!("se-m-{lbl}")))
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .icon(ic)
                                                    .label(lbl);
                                                (if active { b.primary() } else { b.outline() }).on_click(
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.open_search_with_mode(m, window, cx);
                                                    }),
                                                )
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-se")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    Input::new(&self.search_input)
                        .with_size(Size::Small)
                        .prefix(
                            Icon::new(IconName::Search)
                                .size(px(13.0))
                                .text_color(theme.text_muted),
                        )
                        .cleanable(true),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(list_h)
                        .overflow_hidden()
                        .child(
                            v_flex()
                                .id("se-list-scroll")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.search_scroll)
                                .pr(px(12.0))
                                .pb_3()
                                .gap_0p5()
                                .when(items.is_empty(), |col| {
                                    col.child(
                                        v_flex()
                                            .py_8()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_secondary)
                                                    .child("No matching items in this category"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(rems(0.76))
                                                    .text_color(theme.text_muted)
                                                    .child("Press Tab to switch search mode or clear your filter text."),
                                            ),
                                    )
                                })
                                .children(items.iter().enumerate().map(|(ix, cand)| {
                                    let active = ix == self.search_selected_idx;
                                    let act = cand.action.clone();
                                    h_flex()
                                        .id(("se-item", ix))
                                        .w_full()
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_3()
                                        .justify_between()
                                        .items_center()
                                        .rounded(r_sm(cx))
                                        .bg(if active { theme.selection_bg } else { theme.bg_modal })
                                        .border_1()
                                        .border_color(if active {
                                            theme.selection_border.opacity(0.6)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .hover(|s| s.bg(theme.bg_header))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.execute_search_action(act.clone(), window, cx);
                                        }))
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded(r_xs(cx))
                                                        .bg(theme.accent_muted)
                                                        .text_color(theme.selection_border)
                                                        .text_size(rems(0.78))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .child(cand.entry.category.clone()),
                                                )
                                                .child(
                                                    v_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .text_size(rems(0.86))
                                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                                .truncate()
                                                                .child(cand.entry.title.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(rems(0.78))
                                                                .text_color(theme.text_muted)
                                                                .truncate()
                                                                .child(cand.entry.subtitle.clone()),
                                                        ),
                                                ),
                                        )
                                        .when_some(cand.entry.shortcut.clone(), |h, keys| {
                                            h.child(shortcut_badge(keys.as_ref(), theme.bg_elevated, theme.border, theme.text_secondary))
                                        })
                                })),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .w(px(12.0))
                                .child(
                                    Scrollbar::vertical(&self.search_scroll)
                                        .scrollbar_show(ScrollbarShow::Always),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .justify_between()
                        .items_center()
                        .text_size(rems(0.75))
                        .text_color(theme.text_muted)
                        .child(format!("{total_matches} matches"))
                        .child("↑↓ Navigate · ↵ Open · ⇥ Switch Mode · Esc Close"),
                ),
        ))
        .into_any_element()
    }

    fn render_shortcut_editor(
        &self,
        theme: &ResolvedKoshTheme,
        id_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let categories = [
            ShortcutCategory::General,
            ShortcutCategory::Editor,
            ShortcutCategory::Navigation,
            ShortcutCategory::DataGrid,
        ];

        v_flex()
            .id(SharedString::from(format!("{id_prefix}-scroll")))
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_0()
            .pr_4()
            .pb_6()
            .gap_0()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.65))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("Click or press Enter on any pill to record a new key binding (Esc cancels)."),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-reset-all")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("Reset All Defaults")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.keymap.reset_all();
                                this.recording_shortcut_id = None;
                                this.sync_keymap(cx);
                                this.status_notice = "Restored all default keyboard shortcuts.".to_string();
                            })),
                    ),
            )
            .children(categories.into_iter().map(|cat| {
                let items: Vec<_> = SHORTCUT_DESCRIPTORS
                    .iter()
                    .filter(|d| d.category == cat)
                    .collect();

                v_flex()
                    .w_full()
                    .gap_0()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.65))
                    .child(
                        div()
                            .px_3()
                            .pt_2p5()
                            .pb_1()
                            .text_size(rems(0.76))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child(cat.label().to_ascii_uppercase()),
                    )
                    .children(items.into_iter().map(|desc| {
                        let is_recording = self
                            .recording_shortcut_id
                            .as_deref()
                            == Some(desc.id);
                        let is_modified = self.keymap.binding(desc.id) != desc.default_binding;
                        let display_keys = if is_recording {
                            "Press keys...".to_string()
                        } else {
                            self.keymap.display_for(desc.id)
                        };
                        let action_id = desc.id.to_string();
                        let reset_id = desc.id.to_string();

                        h_flex()
                            .id(SharedString::from(format!("{id_prefix}-{}", desc.id)))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .justify_between()
                            .items_center()
                            .border_b_1()
                            .border_color(if is_recording {
                                theme.accent
                            } else {
                                theme.border.opacity(0.4)
                            })
                            .bg(if is_recording {
                                theme.accent_muted
                            } else {
                                gpui::transparent_black()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(0.88))
                                    .text_color(theme.text_primary)
                                    .child(desc.label),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1p5()
                                    .items_center()
                                    .when(is_modified, |h| {
                                        h.child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-rst-{}",
                                                desc.id
                                            )))
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .icon(IconName::Undo2)
                                            .tooltip("Restore default binding")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.keymap.reset_default(&reset_id);
                                                this.recording_shortcut_id = None;
                                                this.sync_keymap(cx);
                                            })),
                                        )
                                    })
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "{id_prefix}-bind-{}",
                                            desc.id
                                        )))
                                        .outline()
                                        .with_size(Size::XSmall)
                                        .label(display_keys)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.recording_shortcut_id.as_deref()
                                                == Some(action_id.as_str())
                                            {
                                                this.recording_shortcut_id = None;
                                            } else {
                                                this.recording_shortcut_id =
                                                    Some(action_id.clone());
                                            }
                                            cx.notify();
                                        })),
                                    ),
                            )
                    }))
            }))
    }

    fn render_workspace_context_menu(
        &self,
        cm: WorkspaceContextMenu,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        type WorkspaceMenuAction =
            Box<dyn Fn(&mut KoshWorkspace, &mut Window, &mut Context<KoshWorkspace>) + 'static>;
        let menu_entry = |id: &'static str,
                          label: SharedString,
                          hint: String,
                          danger: bool,
                          action: WorkspaceMenuAction| {
            h_flex()
                .id(id)
                .w_full()
                .px_2p5()
                .py_1()
                .justify_between()
                .items_center()
                .gap_4()
                .rounded(r_xs(cx))
                .cursor_pointer()
                .hover(|s| s.bg(theme.selection_bg))
                .text_size(rems(0.88))
                .text_color(if danger { theme.danger } else { theme.text_primary })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        action(this, window, cx);
                    }),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(!hint.is_empty(), |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(theme.bg_modal)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(rems(0.84))
                            .line_height(rems(1.0))
                            .whitespace_nowrap()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(theme.text_muted)
                            .child(hint),
                    )
                })
        };
        let sep = || div().my_1().h(px(1.0)).w_full().bg(theme.border);

        let mut card = v_flex()
            .id("ws-context-menu-card")
            .occlude()
            .relative()
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .w(px(264.0))
            .p_1p5()
            .gap_0p5()
            .rounded(r_lg(cx))
            .bg(theme.bg_popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                gpui::canvas(
                    |bounds, _, cx| {
                        let mut region = cx
                            .try_global::<FocusedPanelRegion>()
                            .copied()
                            .unwrap_or_default();
                        region.overlay_bounds = Some(bounds);
                        cx.set_global(region);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );

        match cm.target {
            WorkspaceMenuTarget::QueryTab(ix) => {
                let can_close = self.tabs.len() > 1;
                card = card
                    .child(menu_entry(
                        "wctx-tab-new",
                        "New Query Console".into(),
                        shortcut_label(cx, "new_query_tab"),
                        false,
                        Box::new(|this, window, cx| this.new_console_tab(window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-tab-dup",
                        "Duplicate Tab".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            if let Some(src) = this.tabs.get(ix) {
                                let title = format!("{} Copy", src.title);
                                let cid = src.connection_id;
                                let tbl_ctx = src.table_context.clone();
                                let eng = src.engine.clone();
                                let sql = src.editor.read(cx).value().to_string();
                                let mut new_tab = Self::build_tab(
                                    title,
                                    cid,
                                    eng,
                                    &sql,
                                    &this.theme,
                                    &this.prefs,
                                    &this.completion_provider,
                                    window,
                                    cx,
                                );
                                new_tab.table_context = tbl_ctx;
                                this.tabs.push(new_tab);
                                let new_ix = this.tabs.len() - 1;
                                this.activate_console_tab(new_ix, true, window, cx);
                            }
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-tab-fmt",
                        "Format SQL".into(),
                        shortcut_label(cx, "format_sql"),
                        false,
                        Box::new(move |this, window, cx| {
                            this.active_tab_idx = ix.min(this.tabs.len().saturating_sub(1));
                            this.format_active_sql(window, cx);
                        }),
                    ))
                    .when(can_close, |c| {
                        c.child(sep())
                            .child(menu_entry(
                                "wctx-tab-close",
                                "Close Tab".into(),
                                shortcut_label(cx, "close_active_tab"),
                                true,
                                Box::new(move |this, _, cx| {
                                    if this.tabs.len() > 1 && ix < this.tabs.len() {
                                        this.tabs.remove(ix);
                                        if this.active_tab_idx >= this.tabs.len() {
                                            this.active_tab_idx = this.tabs.len() - 1;
                                        }
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(menu_entry(
                                "wctx-tab-close-others",
                                "Close Other Tabs".into(),
                                String::new(),
                                true,
                                Box::new(move |this, _, cx| {
                                    if ix < this.tabs.len() {
                                        let kept = this.tabs.remove(ix);
                                        this.tabs = vec![kept];
                                        this.active_tab_idx = 0;
                                        cx.notify();
                                    }
                                }),
                            ))
                    });
            }
            WorkspaceMenuTarget::ExplorerConnection(cid) => {
                let is_hidden_conn = self
                    .profiles
                    .iter()
                    .find(|p| p.id == cid)
                    .is_some_and(|p| p.hidden);
                card = card
                    .child(menu_entry(
                        "wctx-conn-refresh",
                        "Connect / Refresh Schema".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.connect_profile(cid, false, window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-conn-console",
                        "New Query Console Here".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            this.active_connection_id = Some(cid);
                            this.new_console_tab(window, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-edit",
                        "Edit Connection...".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            this.open_edit_connection_modal(cid, window, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-hide",
                        if is_hidden_conn {
                            "Unhide Connection".into()
                        } else {
                            "Hide Connection from Explorer".into()
                        },
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            this.toggle_connection_hidden(cid, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-dup",
                        "Duplicate Connection".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            this.duplicate_connection(cid, cx);
                        }),
                    ))
                    .child(sep())
                    .child(menu_entry(
                        "wctx-conn-disc",
                        "Disconnect Session".into(),
                        String::new(),
                        true,
                        Box::new(move |this, _, cx| {
                            let mgr = this.manager.clone();
                            let mgr_async = mgr.clone();
                            mgr.block_on(async move {
                                let _ = mgr_async.disconnect(cid).await;
                            });
                            this.catalogs.remove(&cid);
                            this.expanded_nodes.remove(&format!("conn:{cid}"));
                            this.status_notice = "Disconnected session.".to_string();
                            cx.notify();
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-remove",
                        "Remove Connection".into(),
                        String::new(),
                        true,
                        Box::new(move |this, _, cx| {
                            this.remove_connection(cid, cx);
                        }),
                    ));
            }
            WorkspaceMenuTarget::ExplorerTable(cid, tbl) => {
                let tbl_open = tbl.clone();
                let tbl_sql = tbl.clone();
                let tbl_ddl = tbl.clone();
                let tbl_copy_name = tbl.clone();
                let tbl_copy_ddl = tbl;
                card = card
                    .child(menu_entry(
                        "wctx-tbl-open",
                        "Open Table Data".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.open_table_data(cid, &tbl_open, window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-tbl-sel",
                        "Insert SELECT Query".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            if let Some(sess) = this.manager.get_session(cid) {
                                let q = format!(
                                    "SELECT * FROM {} LIMIT 100;",
                                    sess.engine().quote_table_ref(tbl_sql.schema.as_deref(), &tbl_sql.name)
                                );
                                this.insert_snippet_into_active(&q, window, cx);
                            }
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-tbl-ddl",
                        "Inspect DDL in Panel".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            if let Some(sess) = this.manager.get_session(cid) {
                                let ddl = synthesize_table_ddl(sess.engine(), &tbl_ddl);
                                this.ddl_editor.update(cx, |ed, cx| ed.set_value(ddl, window, cx));
                                this.reveal_section(WorkspaceSection::Ddl, window, cx);
                            }
                        }),
                    ))
                    .child(sep())
                    .child(menu_entry(
                        "wctx-tbl-cp-name",
                        "Copy Qualified Name".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            let name = match &tbl_copy_name.schema {
                                Some(sc) => format!("{sc}.{}", tbl_copy_name.name),
                                None => tbl_copy_name.name.clone(),
                            };
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.clone()));
                            this.status_notice = format!("Copied {name}");
                            cx.notify();
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-tbl-cp-ddl",
                        "Copy CREATE TABLE DDL".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            if let Some(sess) = this.manager.get_session(cid) {
                                let ddl = synthesize_table_ddl(sess.engine(), &tbl_copy_ddl);
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(ddl));
                                this.status_notice = format!("Copied DDL for {}", tbl_copy_ddl.name);
                                cx.notify();
                            }
                        }),
                    ));
            }
            WorkspaceMenuTarget::ExplorerView(cid, vw) => {
                let vw_open = vw.clone();
                let vw_name = vw.name.clone();
                card = card
                    .child(menu_entry(
                        "wctx-vw-open",
                        "Open View Data".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.open_table_data(cid, &vw_open, window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-vw-cp",
                        "Copy View Name".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(vw_name.clone()));
                            this.status_notice = format!("Copied {vw_name}");
                            cx.notify();
                        }),
                    ));
            }
        }

        let vp = window.viewport_size();
        deferred(
            anchored()
                .position(gpui::point(px(0.0), px(0.0)))
                .child(
                    div()
                        .id("ws-context-backdrop")
                        .w(vp.width)
                        .h(vp.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                cx.notify();
                            }),
                        )
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            anchored()
                                .position(cm.position)
                                .anchor(Corner::TopLeft)
                                .snap_to_window_with_margin(px(8.0))
                                .child(card),
                        ),
                ),
        )
        .with_priority(4)
    }

    fn render_shortcuts_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let modal_h = px(540.0).min((window.viewport_size().height - px(80.0)).max(px(240.0)));
        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            600.0,
            v_flex()
                .h(modal_h)
                .min_h_0()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("Kosh Keyboard Shortcuts (Customizable)"),
                        )
                        .child(
                            Button::new("close-kb-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(self.render_shortcut_editor(theme, "modal-kb", cx)),
        ))
        .into_any_element()
    }

    fn render_connection_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(modal) = &self.connection_modal else {
            return div().into_any_element();
        };
        let ext_drivers = self.manager.list_external_drivers();
        let brand = engine_color(&modal.engine);
        let eng_icon = engine_icon(&modal.engine);
        let eng_focused = modal.engine_focus.is_focused(window);
        let env_focused = modal.env_focus.is_focused(window);
        let tls_focused = modal.tls_focus.is_focused(window);
        let ro_focused = modal.ro_focus.is_focused(window);
        let save_focused = modal.save_focus.is_focused(window);

        let field_label = |txt: &'static str| {
            div()
                .text_size(rems(0.86))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(txt)
        };
        let db_label = match modal.engine {
            EngineKind::MongoDb => "Default Database",
            EngineKind::Redis | EngineKind::Valkey => "Logical DB Index",
            _ => "Database / Schema",
        };
        let seg_r = r_sm(cx);

        let body_max_h = (f32::from(window.viewport_size().height) - 210.0).clamp(180.0, 460.0);
        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            680.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .pb_1()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.65))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded(r_md(cx))
                                        .bg(brand.opacity(0.16))
                                        .border_1()
                                        .border_color(brand.opacity(0.45))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(brand)
                                        .child(Icon::new(eng_icon).size(px(16.0))),
                                )
                                .child(
                                    v_flex()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .text_size(rems(0.92))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(if modal.editing_profile_id.is_some() {
                                                    "Edit Database Connection"
                                                } else {
                                                    "New Database Connection"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.84))
                                                .text_color(theme.text_muted)
                                                .child(format!(
                                                    "{} · Configure host credentials or parse a connection URI",
                                                    modal.engine.display_name()
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-conn-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .id("conn-modal-body-scroll")
                        .max_h(px(body_max_h))
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .pr_4()
                        .pb_3()
                        .gap_2p5()
                        .child(
                            v_flex()
                                .id("conn-engine-group")
                                .track_focus(&modal.engine_focus)
                                .gap_1p5()
                                .p_2()
                                .rounded(r_md(cx))
                                .bg(theme.bg_base.opacity(0.55))
                        .border_1()
                        .border_color(if eng_focused {
                            theme.accent
                        } else {
                            theme.border.opacity(0.6)
                        })
                        .focus_ring(eng_focused, px(0.), window, cx)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(field_label("Database Engine"))
                                .child(
                                    div()
                                        .text_size(rems(0.82))
                                        .text_color(if eng_focused {
                                            theme.accent
                                        } else {
                                            theme.text_muted
                                        })
                                        .child("← / → arrows or click"),
                                ),
                        )
                        .child(render_engine_pills(
                            &modal.engine,
                            &ext_drivers,
                            theme,
                            cx,
                            {
                                let ws = cx.entity().clone();
                                Rc::new(move |eng, window, cx| {
                                    ws.update(cx, |this, cx| {
                                        if let Some(m) = &mut this.connection_modal {
                                            m.select_engine(eng, window, cx);
                                            cx.notify();
                                        }
                                    });
                                })
                            },
                        )),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(field_label("Quick Connection URI"))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(div().flex_1().child(Input::new(&modal.uri_input).with_size(Size::Small)))
                                .child(
                                    Button::new("parse-uri-btn")
                                        .outline()
                                        .with_size(Size::Small)
                                        .icon(IconName::Zap)
                                        .label("Parse URI")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(m) = &mut this.connection_modal {
                                                m.apply_uri(window, cx);
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2p5()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(field_label("Connection Name"))
                                .child(Input::new(&modal.name_input).with_size(Size::Small)),
                        )
                        .child(
                            v_flex()
                                .w(px(195.0))
                                .gap_1()
                                .child(field_label(db_label))
                                .child(Input::new(&modal.db_input).with_size(Size::Small)),
                        ),
                )
                .when(!modal.engine.is_embedded(), |col| {
                    col.child(
                        h_flex()
                            .gap_2p5()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(field_label("Host"))
                                    .child(Input::new(&modal.host_input).with_size(Size::Small)),
                            )
                            .child(
                                v_flex()
                                    .w(px(110.0))
                                    .gap_1()
                                    .child(field_label("Port"))
                                    .child(Input::new(&modal.port_input).with_size(Size::Small)),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2p5()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(field_label("Username"))
                                    .child(Input::new(&modal.user_input).with_size(Size::Small)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(field_label("Password / Token"))
                                    .child(Input::new(&modal.pass_input).with_size(Size::Small)),
                            ),
                    )
                })
                .when(modal.engine.is_embedded() || modal.engine == EngineKind::LibSql, |col| {
                    col.child(
                        v_flex()
                            .gap_1()
                            .child(field_label("Database File Path (or :memory:)"))
                            .child(Input::new(&modal.file_input).with_size(Size::Small)),
                    )
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2p5()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .id("conn-env-group")
                                .track_focus(&modal.env_focus)
                                .p(px(2.0))
                                .gap_0p5()
                                .rounded(seg_r)
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(if env_focused { theme.accent } else { theme.border })
                                .focus_ring(env_focused, px(0.), window, cx)
                                .children(
                                    [
                                        EnvironmentTag::Local,
                                        EnvironmentTag::Development,
                                        EnvironmentTag::Staging,
                                        EnvironmentTag::Production,
                                    ]
                                    .into_iter()
                                    .map(|tag| {
                                        let active = modal.environment == tag;
                                        let dot = environment_color(tag, theme);
                                        h_flex()
                                            .id(SharedString::from(format!("env-{}", tag.label())))
                                            .h(px(22.0))
                                            .px_2()
                                            .gap_1()
                                            .items_center()
                                            .rounded(r_xs(cx))
                                            .cursor_pointer()
                                            .bg(if active {
                                                dot.opacity(0.20)
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .border_1()
                                            .border_color(if active {
                                                dot.opacity(0.75)
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .hover(|s| {
                                                s.bg(if active { dot.opacity(0.24) } else { theme.bg_header })
                                            })
                                            .text_size(rems(0.84))
                                            .font_weight(if active {
                                                gpui::FontWeight::SEMIBOLD
                                            } else {
                                                gpui::FontWeight::MEDIUM
                                            })
                                            .text_color(if active {
                                                theme.text_primary
                                            } else {
                                                theme.text_secondary
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(m) = &mut this.connection_modal {
                                                    m.environment = tag;
                                                    cx.notify();
                                                }
                                            }))
                                            .child(div().size(px(6.0)).rounded(r_pill(cx)).bg(dot))
                                            .child(tag.label())
                                    }),
                                ),
                        )
                        .child(
                            h_flex()
                                .id("conn-tls-group")
                                .track_focus(&modal.tls_focus)
                                .p(px(2.0))
                                .gap_0p5()
                                .items_center()
                                .rounded(seg_r)
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(if tls_focused { theme.accent } else { theme.border })
                                .focus_ring(tls_focused, px(0.), window, cx)
                                .child(
                                    div()
                                        .px_1p5()
                                        .flex()
                                        .items_center()
                                        .text_color(theme.text_muted)
                                        .child(Icon::new(IconName::DbShield).size(px(13.0))),
                                )
                                .children(
                                    [TlsMode::Disable, TlsMode::Prefer, TlsMode::Require]
                                        .into_iter()
                                        .map(|tls| {
                                            let active = modal.tls_mode == tls;
                                            div()
                                                .id(SharedString::from(format!("tls-{}", tls.as_str())))
                                                .h(px(22.0))
                                                .px_2()
                                                .flex()
                                                .items_center()
                                                .rounded(r_xs(cx))
                                                .cursor_pointer()
                                                .bg(if active {
                                                    theme.selection_bg
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .border_1()
                                                .border_color(if active {
                                                    theme.selection_border
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .hover(|s| s.bg(theme.bg_header))
                                                .text_size(rems(0.84))
                                                .font_weight(if active {
                                                    gpui::FontWeight::SEMIBOLD
                                                } else {
                                                    gpui::FontWeight::MEDIUM
                                                })
                                                .text_color(if active {
                                                    theme.text_primary
                                                } else {
                                                    theme.text_secondary
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(m) = &mut this.connection_modal {
                                                        m.tls_mode = tls;
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(tls.as_str())
                                        }),
                                ),
                        )
                        .child(
                            h_flex()
                                .id("conn-ro-group")
                                .track_focus(&modal.ro_focus)
                                .h(px(26.0))
                                .px_2()
                                .rounded(seg_r)
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(if ro_focused {
                                    theme.accent
                                } else if modal.read_only {
                                    theme.warning.opacity(0.65)
                                } else {
                                    theme.border
                                })
                                .focus_ring(ro_focused, px(0.), window, cx)
                                .items_center()
                                .child(
                                    Switch::new("conn-ro-sw")
                                        .with_size(Size::Small)
                                        .checked(modal.read_only)
                                        .label("Read-Only")
                                        .on_click(cx.listener(|this, val, _, cx| {
                                            if let Some(m) = &mut this.connection_modal {
                                                m.read_only = *val;
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                        ),
                )
                .when_some(modal.status.as_ref(), |col, (is_err, msg)| {
                    let tone = if *is_err { theme.danger } else { theme.success };
                    let icon = if *is_err {
                        IconName::CircleX
                    } else {
                        IconName::CircleCheck
                    };
                    col.child(
                        h_flex()
                            .px_2p5()
                            .py_1p5()
                            .gap_1p5()
                            .items_center()
                            .rounded(r_sm(cx))
                            .bg(tone.opacity(0.14))
                            .border_1()
                            .border_color(tone.opacity(0.5))
                            .text_size(rems(0.86))
                            .text_color(tone)
                            .child(Icon::new(icon).size(px(14.0)))
                            .child(msg.clone()),
                    )
                })
                .child(
                    h_flex()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border.opacity(0.65))
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(rems(0.84))
                                .text_color(theme.text_muted)
                                .child("Tab navigate · Enter save & connect · Esc cancel"),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("cancel-conn-modal")
                                        .outline()
                                        .with_size(Size::Small)
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_all_modals(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .track_focus(&modal.save_focus)
                                        .rounded(r_sm(cx))
                                        .focus_ring(save_focused, px(0.), window, cx)
                                        .child(
                                            Button::new("save-and-connect")
                                                .primary()
                                                .tab_stop(false)
                                                .with_size(Size::Small)
                                                .icon(IconName::Check)
                                                .label(if modal.editing_profile_id.is_some() {
                                                    "Save Changes"
                                                } else {
                                                    "Save & Connect"
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.save_connection_modal(window, cx);
                                                })),
                                        ),
                                ),
                        ),
                ),
        ))
        .into_any_element()
    }

    fn render_table_designer_modal(
        &mut self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(modal) = &mut self.table_designer_modal else {
            return div().into_any_element();
        };
        let ddl_preview = modal.preview_ddl(cx);
        let cols = modal.draft.columns.clone();

        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            640.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .text_color(engine_color(&modal.engine))
                                        .child(Icon::new(engine_icon(&modal.engine)).size(px(15.0))),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child("Visual DDL Table Designer"),
                                ),
                        )
                        .child(
                            Button::new("close-td-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().text_xs().child("Table Name:"))
                        .child(div().flex_1().child(Input::new(&modal.table_name_input).with_size(Size::Small))),
                )
                .child(
                    v_flex()
                        .p_2()
                        .gap_1()
                        .rounded(r_md(cx))
                        .bg(theme.bg_surface)
                        .border_1()
                        .border_color(theme.border)
                        .children(cols.into_iter().enumerate().map(|(i, c)| {
                            h_flex()
                                .justify_between()
                                .text_xs()
                                .child(format!(
                                    "{} · {} {}{}",
                                    c.name,
                                    c.data_type,
                                    if c.is_primary_key { "[PK] " } else { "" },
                                    if !c.nullable { "NOT NULL" } else { "NULL" }
                                ))
                                .child(
                                    Button::new(SharedString::from(format!("rm-col-{i}")))
                                        .outline()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Minus)
                                        .label("Remove")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(m) = &mut this.table_designer_modal
                                                && i < m.draft.columns.len()
                                            {
                                                m.draft.columns.remove(i);
                                                cx.notify();
                                            }
                                        })),
                                )
                        })),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&modal.new_col_name_input).with_size(Size::Small)))
                        .child(div().w(px(140.0)).child(Input::new(&modal.new_col_type_input).with_size(Size::Small)))
                        .child(
                            Switch::new("td-pk-sw")
                                .with_size(Size::Small)
                                .checked(modal.new_col_pk)
                                .label("PK")
                                .on_click(cx.listener(|this, v, _, cx| {
                                    if let Some(m) = &mut this.table_designer_modal {
                                        m.new_col_pk = *v;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("td-add-col")
                                .outline()
                                .with_size(Size::Small)
                                .icon(IconName::Plus)
                                .label("Column")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(m) = &mut this.table_designer_modal {
                                        m.add_column(window, cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .p_2()
                        .pr_4()
                        .max_h(px(220.0))
                        .overflow_scrollbar()
                        .rounded(r_sm(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(ddl_preview.clone()),
                )
                .child(
                    h_flex().justify_end().gap_2().child(
                        Button::new("td-insert-sql")
                            .primary()
                            .with_size(Size::Small)
                            .icon(IconName::Check)
                            .label("Open DDL in Console")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.table_designer_modal = None;
                                this.insert_snippet_into_active(&ddl_preview, window, cx);
                            })),
                    ),
                ),
        ))
        .into_any_element()
    }

    fn adjust_ui_zoom(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.prefs.ui_scale + delta).clamp(0.85, 1.5);
        self.prefs.ui_scale = (next * 20.0).round() / 20.0;
        let scaled = self.prefs.ui_scale;
        self.ui_scale_slider
            .update(cx, |s, cx| s.set_value(scaled, window, cx));
        self.apply_preferences(cx);
        self.status_notice = format!("UI scale set to {:.0}%", scaled * 100.0);
        cx.notify();
    }

    fn open_release_notes_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_modal_open() && self.context_menu.is_none() && self.color_picker.is_none() {
            self.previous_focus = window.focused(cx);
        }
        let ver = self
            .available_release
            .as_ref()
            .map(|r| r.version.clone())
            .unwrap_or_else(|| self.updater.current_version().to_string());
        let html_url = self
            .available_release
            .as_ref()
            .map(|r| r.html_url.clone())
            .unwrap_or_else(|| format!("https://github.com/koshdb/kosh/releases/tag/v{ver}"));
        let release_notes = self
            .available_release
            .as_ref()
            .map(|r| r.release_notes.clone())
            .unwrap_or_else(|| crate::updater::default_release_notes(&ver));
        self.post_update_notes_modal = Some(PostUpdateNotes {
            version: ver,
            previous_version: None,
            html_url,
            release_notes,
        });
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn schedule_background_update_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let include_beta = self.prefs.include_beta_updates;
        let updater = self.updater.clone();
        let manager = self.manager.clone();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(2))
                .await;
            let upd = updater.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                upd.check_for_updates(include_beta).await
            })
            .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if let Ok(Some(rel)) = res {
                    this.available_release = Some(rel.clone());
                    this.status_notice = format!(
                        "Update v{} available (click version badge in status bar)",
                        rel.version
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_update_check(
        &mut self,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let include_beta = self.prefs.include_beta_updates;
        let updater = self.updater.clone();
        let manager = self.manager.clone();
        if !silent {
            self.status_notice = "Checking GitHub Releases for updates...".to_string();
        }
        cx.spawn_in(window, async move |this, cx| {
            let upd = updater.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                upd.check_for_updates(include_beta).await
            })
            .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                match res {
                    Ok(Some(rel)) => {
                        this.available_release = Some(rel.clone());
                        this.status_notice = format!("Update available: Kosh v{}", rel.version);
                    }
                    Ok(None) => {
                        this.available_release = None;
                        if !silent {
                            this.status_notice = format!(
                                "Kosh v{} is up to date.",
                                this.updater.current_version()
                            );
                        }
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        this.updater.set_status(UpdateStatus::Errored { message: msg.clone() });
                        record_diag_error("updater", format!("Update check failed: {msg}"), None);
                        if !silent {
                            this.status_notice = format!("Update check failed: {msg}");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_update_download_install(
        &mut self,
        info: ReleaseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let updater = self.updater.clone();
        let manager = self.manager.clone();
        self.status_notice = format!("Downloading Kosh v{}...", info.version);
        cx.notify();

        let upd_poll = updater.clone();
        let poll_task = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let st = upd_poll.status();
                let done = matches!(
                    st,
                    UpdateStatus::ReadyToRestart { .. }
                        | UpdateStatus::Errored { .. }
                        | UpdateStatus::Idle
                        | UpdateStatus::UpToDate { .. }
                );
                let _ = this.update_in(cx, |_, _, cx| cx.notify());
                if done {
                    break;
                }
            }
        });
        poll_task.detach();

        cx.spawn_in(window, async move |this, cx| {
            let upd = updater.clone();
            let rel = info.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                upd.download_and_install(&rel, |_| {}).await
            })
            .await;

            let _ = this.update_in(cx, |this, _window, cx| {
                match res {
                    Ok(UpdateStatus::ReadyToRestart {
                        version,
                        auto_relaunched,
                        staged_path,
                        ..
                    }) => {
                        if auto_relaunched {
                            this.status_notice = format!("Applying v{version} & relaunching...");
                            this.diagnostics.clear_running_marker();
                            cx.quit();
                        } else {
                            this.status_notice =
                                format!("Verified v{version} ready at {staged_path}");
                            this.show_updates_modal = true;
                        }
                    }
                    Ok(other) => {
                        this.status_notice = other.short_label();
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        this.updater
                            .set_status(UpdateStatus::Errored { message: msg.clone() });
                        record_diag_error("updater", format!("Update download failed: {msg}"), None);
                        this.status_notice = format!("Update failed: {msg}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn create_new_extension_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.ext_create_name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.status_notice = "Enter a name before creating a new extension.".to_string();
            cx.notify();
            return;
        }
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let id = format!("user.{}", slug.trim_matches('-'));
        match self.extensions.create_extension_scaffold(
            &id,
            &name,
            "Kosh User",
            kosh_extensions::ExtensionKind::RustScript,
        ) {
            Ok(dir) => {
                self.ext_create_name_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.sync_completion_context();
                self.apply_preferences(cx);
                open_path_in_os(&dir);
                self.status_notice = format!("Created & opened extension at {}", dir.display());
            }
            Err(err) => {
                self.status_notice = format!("Failed creating extension: {err:#}");
            }
        }
        cx.notify();
    }

    fn install_extension_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .ext_install_source_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw.is_empty() {
            self.status_notice =
                "Enter a GitHub repository URL or local folder containing extension.toml.".to_string();
            cx.notify();
            return;
        }

        let local_path = PathBuf::from(&raw);
        if local_path.exists() && local_path.is_dir() {
            match self.extensions.install_extension_from_folder(&local_path) {
                Ok(m) => {
                    self.ext_install_source_input
                        .update(cx, |i, cx| i.set_value("", window, cx));
                    for drv in self.extensions.external_drivers() {
                        self.manager.register_external_driver(drv);
                    }
                    self.sync_completion_context();
                    self.apply_preferences(cx);
                    self.status_notice = format!("Installed extension: {} v{}", m.name, m.version);
                }
                Err(err) => {
                    self.status_notice = format!("Extension install failed: {err:#}");
                }
            }
            cx.notify();
            return;
        }

        let ext_host = self.extensions.clone();
        let manager = self.manager.clone();
        let src = raw.clone();
        let src_err = src.clone();
        self.status_notice = format!("Downloading extension from {src}...");
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let host = ext_host.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                install_github_extension_archive(&src, &host).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(m) => {
                        this.ext_install_source_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        for drv in this.extensions.external_drivers() {
                            this.manager.register_external_driver(drv);
                        }
                        this.sync_completion_context();
                        this.apply_preferences(cx);
                        this.status_notice =
                            format!("Installed extension: {} v{}", m.name, m.version);
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        record_diag_error("extension", format!("Install failed ({src_err}): {msg}"), None);
                        this.status_notice = format!("Extension install failed: {msg}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_diagnostics_subtab(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let events = self.diagnostics.recent_events();
        let crashes = self.diagnostics.list_crash_reports();
        let diag_dir = self.diagnostics.root_dir().display().to_string();

        v_flex()
            .id("diag-scroll")
            .flex_1()
            .min_h_0()
            .pb_6()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child("DIAGNOSTICS & CRASH REPORTS"),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("diag-open-dir")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("Open Folder")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        open_path_in_os(this.diagnostics.root_dir());
                                    })),
                            )
                            .child(
                                Button::new("diag-copy-rep")
                                    .outline()
                                    .with_size(Size::XSmall)
                                    .label("Copy Bundle")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let rep = this
                                            .diagnostics
                                            .export_current_diagnostics_report("Diagnostics Snapshot");
                                        let md = format_crash_report_markdown(&rep);
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(md));
                                        this.status_notice =
                                            "Copied sanitized diagnostic bundle to clipboard."
                                                .to_string();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("diag-gh-issue")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .label("Report Bug")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let rep = this
                                            .diagnostics
                                            .export_current_diagnostics_report("Bug / Error Report");
                                        open_url_in_os(&build_github_issue_url(&rep));
                                        this.status_notice =
                                            "Opened pre-filled GitHub issue on koshdb/kosh."
                                                .to_string();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(format!("Logs: {diag_dir}")),
            )
            .when(!crashes.is_empty(), |col| {
                col.child(
                    div()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.danger)
                        .child(format!("SAVED CRASH REPORTS ({})", crashes.len())),
                )
                .children(crashes.into_iter().take(6).enumerate().map(|(ix, rep)| {
                    let rep_open = rep.clone();
                    h_flex()
                        .id(("diag-crash-row", ix))
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.danger)
                                        .truncate()
                                        .child(rep.message),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .truncate()
                                        .child(format!("{} · {}", rep.timestamp_utc, rep.panic_location)),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("diag-view-crash-{ix}")))
                                .outline()
                                .with_size(Size::XSmall)
                                .label("Inspect")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.crash_report_modal = Some(rep_open.clone());
                                    this.focus_handle.focus(window);
                                    cx.notify();
                                })),
                        )
                }))
            })
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.text_secondary)
                    .child("RECENT SESSION EVENTS & ERRORS"),
            )
            .children(events.into_iter().take(40).map(|ev| {
                let sev_col = match ev.severity {
                    DiagnosticSeverity::Panic | DiagnosticSeverity::Error => theme.danger,
                    DiagnosticSeverity::Warn => theme.warning,
                    DiagnosticSeverity::Info => theme.text_muted,
                };
                v_flex()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(sev_col)
                                    .child(format!("[{}][{}]", ev.severity.badge(), ev.category)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.text_primary)
                                    .child(ev.summary),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(format!("{} · thread {}", ev.timestamp_utc, ev.thread)),
                    )
            }))
    }

    fn render_updates_modal(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let st = self.updater.status();
        let cur_ver = self.updater.current_version().to_string();
        let avail = self.available_release.clone();
        let staged_ready_path = match &st {
            UpdateStatus::ReadyToRestart {
                staged_path,
                auto_relaunched: false,
                ..
            } => Some(staged_path.clone()),
            _ => None,
        };
        let is_busy = matches!(
            &st,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Verifying { .. }
                | UpdateStatus::Installing { .. }
        );

        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            560.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(kosh_app_icon_badge(28.0))
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(format!("Kosh Auto-Update · Current v{cur_ver}")),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.74))
                                                .text_color(theme.text_muted)
                                                .child("SHA-256 verified installers · Automated swap & post-update release notes"),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-upd-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .p_2p5()
                        .gap_1p5()
                        .rounded(r_md(cx))
                        .bg(theme.bg_surface)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(match &st {
                                    UpdateStatus::Errored { .. } => theme.danger,
                                    UpdateStatus::ReadyToRestart { .. } | UpdateStatus::UpToDate { .. } => theme.success,
                                    _ => theme.text_primary,
                                })
                                .child(st.short_label()),
                        )
                        .when_some(
                            match &st {
                                UpdateStatus::Downloading { fraction, .. } => *fraction,
                                UpdateStatus::Verifying { .. } => Some(0.95),
                                UpdateStatus::Installing { .. } => Some(0.98),
                                UpdateStatus::ReadyToRestart { .. } => Some(1.0),
                                _ => None,
                            },
                            |col, frac| {
                                col.child(
                                    div()
                                        .w_full()
                                        .h(px(8.0))
                                        .rounded(r_pill(cx))
                                        .bg(theme.bg_base)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(frac.clamp(0.03, 1.0)))
                                                .bg(theme.accent),
                                        ),
                                )
                            },
                        )
                        .when_some(staged_ready_path.clone(), |col, staged| {
                            let reveal_dir = std::path::Path::new(&staged)
                                .parent()
                                .map(|p| p.to_path_buf())
                                .unwrap_or_else(|| std::path::PathBuf::from(&staged));
                            let open_target = std::path::PathBuf::from(&staged);
                            col.child(
                                v_flex()
                                    .p_2()
                                    .gap_1()
                                    .rounded(r_sm(cx))
                                    .bg(theme.accent_muted)
                                    .border_1()
                                    .border_color(theme.accent.opacity(0.45))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_primary)
                                            .child(format!("Verified update ready at: {staged}")),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .child(
                                                Button::new("upd-launch-staged")
                                                    .primary()
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .label("Launch / Open Update")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        open_path_in_os(&open_target);
                                                        this.diagnostics.clear_running_marker();
                                                        cx.quit();
                                                    })),
                                            )
                                            .child(
                                                Button::new("upd-reveal-staged")
                                                    .outline()
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .label("Reveal Folder")
                                                    .on_click(cx.listener(move |_, _, _, _| {
                                                        open_path_in_os(&reveal_dir);
                                                    })),
                                            ),
                                    ),
                            )
                        })
                        .when_some(avail.clone(), |col, rel| {
                            col.child(
                                div()
                                    .pt_1()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "Release {} · Asset: {}",
                                        rel.tag_name, rel.asset_name
                                    )),
                            )
                            .child(
                                div()
                                    .max_h(px(180.0))
                                    .overflow_y_scrollbar()
                                    .p_2()
                                    .pr_4()
                                    .rounded(r_sm(cx))
                                    .bg(theme.bg_base)
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_color(theme.text_secondary)
                                    .child(rel.release_notes),
                            )
                        })
                        .when_else(
                            matches!(&st, UpdateStatus::Errored { .. }),
                            |col| {
                                if let UpdateStatus::Errored { message } = &st {
                                    col.child(div().text_xs().text_color(theme.danger).child(message.clone()))
                                } else {
                                    col
                                }
                            },
                            |col| col,
                        ),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            Switch::new("upd-beta-sw")
                                .with_size(Size::Small)
                                .checked(self.prefs.include_beta_updates)
                                .label("Include Beta Channel")
                                .on_click(cx.listener(|this, v, _, cx| {
                                    this.prefs.include_beta_updates = *v;
                                    this.apply_preferences(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Button::new("upd-check-now")
                                        .outline()
                                        .disabled(is_busy)
                                        .with_size(Size::Small)
                                        .label("Check Again")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.trigger_update_check(false, window, cx);
                                        })),
                                )
                                .when_some(
                                    avail.filter(|_| staged_ready_path.is_none()),
                                    |h, rel| {
                                        h.child(
                                            Button::new("upd-dl-install")
                                                .primary()
                                                .disabled(is_busy)
                                                .with_size(Size::Small)
                                                .label(format!("Download & Install v{}", rel.version))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.trigger_update_download_install(
                                                        rel.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                        )
                                    },
                                ),
                        ),
                ),
        ))
        .into_any_element()
    }

    fn render_release_notes_modal(
        &self,
        theme: &ResolvedKoshTheme,
        notes: PostUpdateNotes,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let url_open = notes.html_url.clone();
        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            560.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(kosh_app_icon_badge(32.0))
                                .child(
                                    v_flex()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(format!("What's New in Kosh v{}", notes.version)),
                                        )
                                        .when_some(notes.previous_version, |col, prev| {
                                            col.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.success)
                                                    .child(format!("Updated cleanly from v{prev} -> v{}", notes.version)),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            Button::new("close-rn-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .max_h(px(280.0))
                        .overflow_y_scrollbar()
                        .p_3()
                        .pr_4()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(theme.text_primary)
                        .child(notes.release_notes),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("rn-open-gh")
                                .outline()
                                .with_size(Size::Small)
                                .label("View on GitHub")
                                .on_click(cx.listener(move |_, _, _, _| {
                                    open_url_in_os(&url_open);
                                })),
                        )
                        .child(
                            Button::new("rn-done")
                                .primary()
                                .with_size(Size::Small)
                                .label("Continue")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }

    fn render_crash_report_modal(
        &self,
        theme: &ResolvedKoshTheme,
        report: CrashReport,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let md_preview = format_crash_report_markdown(&report);
        let md_copy = md_preview.clone();
        let gh_url = build_github_issue_url(&report);
        let crash_dir = self.diagnostics.crashes_dir().to_path_buf();

        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            620.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(kosh_app_icon_badge(28.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.danger)
                                        .child("Kosh Crash & Fault Diagnostics"),
                                ),
                        )
                        .child(
                            Button::new("close-crash-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child("Passwords, connection tokens, and credentials are scrubbed automatically. Submit or copy this trace so we can fix it immediately."),
                )
                .child(
                    div()
                        .max_h(px(300.0))
                        .overflow_y_scrollbar()
                        .p_2p5()
                        .pr_4()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(theme.text_primary)
                        .child(md_preview),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            Button::new("crash-open-dir")
                                .ghost()
                                .with_size(Size::Small)
                                .label("Open Crash Folder")
                                .on_click(cx.listener(move |_, _, _, _| {
                                    open_path_in_os(&crash_dir);
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Button::new("crash-copy-md")
                                        .outline()
                                        .with_size(Size::Small)
                                        .label("Copy Report")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                md_copy.clone(),
                                            ));
                                            this.status_notice =
                                                "Copied sanitized crash report to clipboard."
                                                    .to_string();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("crash-submit-gh")
                                        .primary()
                                        .with_size(Size::Small)
                                        .label("Submit on GitHub")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            open_url_in_os(&gh_url);
                                            this.close_all_modals(window, cx);
                                        })),
                                ),
                        ),
                ),
        ))
        .into_any_element()
    }

    fn render_commit_diff_modal(
        &self,
        theme: &ResolvedKoshTheme,
        stmts: Vec<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preview = stmts.join("\n");
        let stmts_exec = stmts;
        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            580.0,
            v_flex()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(format!("Review & Commit {} SQL Statement(s)", stmts_exec.len())),
                )
                .child(
                    div()
                        .p_2p5()
                        .pr_4()
                        .max_h(px(300.0))
                        .overflow_scrollbar()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(preview),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cancel-commit")
                                .outline()
                                .with_size(Size::Small)
                                .icon(IconName::Close)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.commit_diff_modal = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("confirm-commit")
                                .primary()
                                .with_size(Size::Small)
                                .icon(IconName::Check)
                                .label("Execute Transaction")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.execute_commit_statements(stmts_exec.clone(), window, cx);
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }

    fn render_save_query_modal(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(m) = &self.save_query_modal else {
            return div().into_any_element();
        };
        let is_rename = m.existing_id.is_some();
        modal_backdrop(modal_card(
            theme.bg_modal,
            theme.border,
            460.0,
            v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(kosh_app_icon_badge(24.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child(if is_rename {
                                            "Save Query As..."
                                        } else {
                                            "Save Query to Workspace"
                                        }),
                                ),
                        )
                        .child(
                            Button::new("close-sq-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(theme.text_muted).child("Query Name"))
                        .child(Input::new(&m.name_input).with_size(Size::Small)),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(theme.text_muted).child("Folder / Group"))
                        .child(Input::new(&m.folder_input).with_size(Size::Small)),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("sq-cancel")
                                .outline()
                                .with_size(Size::Small)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        )
                        .child(
                            Button::new("sq-confirm")
                                .primary()
                                .with_size(Size::Small)
                                .icon(IconName::Check)
                                .label("Save Query")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_save_query_modal(window, cx);
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }
}

async fn run_on_tokio<F, T>(rt: &tokio::runtime::Runtime, fut: F) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    T: Send + 'static,
{
    match rt.spawn(fut).await {
        Ok(res) => res,
        Err(join_err) => {
            if join_err.is_panic() {
                let msg = if let Ok(p) = join_err.try_into_panic() {
                    if let Some(s) = p.downcast_ref::<&str>() {
                        (*s).to_string()
                    } else if let Some(s) = p.downcast_ref::<String>() {
                        s.clone()
                    } else {
                        "Unknown panic in background database task".to_string()
                    }
                } else {
                    "Panic in background database task".to_string()
                };
                tracing::error!("Recovered panic in async database task: {msg}");
                Err(anyhow::anyhow!(
                    "Database operation failed unexpectedly (panic recovered): {msg}"
                ))
            } else {
                Err(anyhow::anyhow!("Async database task cancelled: {join_err}"))
            }
        }
    }
}

fn starter_tab_for_engine(engine: &EngineKind) -> (&'static str, &'static str) {
    match engine {
        EngineKind::MongoDb => (
            "Playground.json",
            "// Press Cmd/Ctrl+Enter to run a MongoDB JSON command\n{\n  \"listCollections\": 1\n}",
        ),
        EngineKind::Redis | EngineKind::Valkey => ("Playground.cmd", "PING"),
        _ => (
            "Playground.sql",
            "-- Press Cmd/Ctrl+Enter to execute · Cmd/Ctrl+K Search Everywhere\n-- Click any table in Explorer or FK links to navigate relations!\nSELECT\n    o.id AS order_id,\n    o.customer_id,\n    c.full_name,\n    o.status,\n    o.total_amount,\n    o.ordered_at\nFROM orders o\nJOIN customers c ON c.id = o.customer_id\nORDER BY o.total_amount DESC;",
        ),
    }
}

fn catalog_cache_dir(config_dir: &std::path::Path) -> PathBuf {
    config_dir.join("catalog_cache")
}

fn migrate_legacy_catalog_cache_if_present(config_dir: &std::path::Path) {
    let legacy = config_dir.join("catalog_cache.json");
    if !legacy.exists() {
        return;
    }
    let dir = catalog_cache_dir(config_dir);
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(raw) = std::fs::read_to_string(&legacy)
        && let Ok(map) = serde_json::from_str::<HashMap<Uuid, CatalogSnapshot>>(&raw)
    {
        for (id, cat) in map {
            let p = dir.join(format!("{id}.json"));
            if !p.exists()
                && let Ok(json) = serde_json::to_string(&cat)
            {
                let _ = std::fs::write(p, json);
            }
        }
        let _ = std::fs::remove_file(&legacy);
    }
}

fn load_single_cached_catalog(
    config_dir: &std::path::Path,
    cid: Uuid,
) -> Option<Arc<CatalogSnapshot>> {
    migrate_legacy_catalog_cache_if_present(config_dir);
    let path = catalog_cache_dir(config_dir).join(format!("{cid}.json"));
    let raw = std::fs::read_to_string(path).ok()?;
    let cat: CatalogSnapshot = serde_json::from_str(&raw).ok()?;
    Some(Arc::new(cat))
}

fn load_initial_cached_catalogs(
    config_dir: &std::path::Path,
    initial_conn_id: Option<Uuid>,
) -> HashMap<Uuid, Arc<CatalogSnapshot>> {
    let mut map = HashMap::new();
    if let Some(cid) = initial_conn_id
        && let Some(cat) = load_single_cached_catalog(config_dir, cid)
    {
        map.insert(cid, cat);
    }
    map
}

fn save_single_cached_catalog(
    config_dir: &std::path::Path,
    cid: Uuid,
    cat: &CatalogSnapshot,
) {
    let dir = catalog_cache_dir(config_dir);
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{cid}.json"));
    if let Ok(json) = serde_json::to_string(cat) {
        let _ = std::fs::write(path, json);
    }
}

fn remove_single_cached_catalog(config_dir: &std::path::Path, cid: Uuid) {
    let path = catalog_cache_dir(config_dir).join(format!("{cid}.json"));
    let _ = std::fs::remove_file(path);
}

fn open_url_in_os(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
}

fn open_path_in_os(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

async fn install_github_extension_archive(
    source: &str,
    host: &ExtensionHost,
) -> anyhow::Result<kosh_extensions::ExtensionManifest> {
    let trimmed = source.trim().trim_end_matches('/');
    let repo_path = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
        .unwrap_or(trimmed);
    let mut segs = repo_path.split('/').filter(|s| !s.is_empty());
    let (Some(owner), Some(repo)) = (segs.next(), segs.next()) else {
        anyhow::bail!("Enter a valid folder path or GitHub repo URL (https://github.com/owner/repo).");
    };
    let repo = repo.trim_end_matches(".git");
    let client = reqwest::Client::builder()
        .user_agent("Kosh-Extension-Installer")
        .timeout(Duration::from_secs(30))
        .build()?;

    let mut archive_bytes = None;
    for branch in ["main", "master"] {
        let url = format!("https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/{branch}");
        if let Ok(resp) = client.get(&url).send().await
            && resp.status().is_success()
            && let Ok(bytes) = resp.bytes().await
        {
            archive_bytes = Some(bytes);
            break;
        }
    }
    let bytes = archive_bytes.ok_or_else(|| {
        anyhow::anyhow!("Could not download GitHub extension archive from '{owner}/{repo}'.")
    })?;

    let tmp_dir = std::env::temp_dir().join(format!("kosh-ext-{}", Uuid::new_v4()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir)?;

    let gz = flate2::read::GzDecoder::new(bytes.as_ref());
    let mut ar = tar::Archive::new(gz);
    ar.unpack(&tmp_dir)?;

    let ext_root = find_extension_manifest_root(&tmp_dir, 2).ok_or_else(|| {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        anyhow::anyhow!("Downloaded repository does not contain an extension.toml manifest.")
    })?;
    let res = host.install_extension_from_folder(&ext_root);
    let _ = std::fs::remove_dir_all(&tmp_dir);
    res
}

fn find_extension_manifest_root(dir: &std::path::Path, depth: usize) -> Option<PathBuf> {
    if dir.join("extension.toml").exists() {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir()
            && let Some(found) = find_extension_manifest_root(&p, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

fn load_saved_profiles(config_dir: &std::path::Path) -> Vec<ConnectionProfile> {
    crate::vault::CredentialVault::load_profiles(config_dir)
}

fn save_profiles(config_dir: &std::path::Path, profiles: &[ConnectionProfile]) {
    if let Err(err) = crate::vault::CredentialVault::save_profiles(config_dir, profiles) {
        tracing::error!("Failed saving connections safely: {err:#}");
    }
}

fn load_history(config_dir: &std::path::Path, max_entries: usize) -> Vec<HistoryEntry> {
    let limit = max_entries.clamp(1, 5000);
    let path = config_dir.join("history.json");
    if let Ok(raw) = std::fs::read_to_string(path)
        && let Ok(mut list) = serde_json::from_str::<Vec<HistoryEntry>>(&raw)
    {
        list.truncate(limit);
        return list;
    }
    Vec::new()
}

fn save_history(config_dir: &std::path::Path, history: &[HistoryEntry], max_entries: usize) {
    let limit = max_entries.clamp(1, 5000);
    let _ = std::fs::create_dir_all(config_dir);
    let path = config_dir.join("history.json");
    let slice = &history[..history.len().min(limit)];
    if let Ok(json) = serde_json::to_string_pretty(slice) {
        let _ = std::fs::write(path, json);
    }
}

/// Best-effort single-table inference for `SELECT ... FROM [schema.]table` queries so
/// console results unlock inline editing and SQL Diff generation while rejecting JOINs/UNIONs/GROUP BY.
fn infer_single_source_table(sql: &str) -> Option<TableRef> {
    let stmt = extract_first_statement(sql);
    let trimmed = stmt.trim();
    if trimmed.is_empty() {
        return None;
    }

    #[derive(Clone, Debug)]
    enum Tok {
        Word(String),
        Quoted(String),
        Dot,
        Comma,
        LParen,
        RParen,
        Other,
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0usize;
    let mut toks = Vec::new();
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '\'' {
            i += 1;
            let mut s = String::new();
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        s.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                s.push(chars[i]);
                i += 1;
            }
            toks.push(Tok::Quoted(s));
            continue;
        }
        if ch == '"' || ch == '`' {
            let q = ch;
            i += 1;
            let mut s = String::new();
            while i < chars.len() {
                if chars[i] == q {
                    if i + 1 < chars.len() && chars[i + 1] == q {
                        s.push(q);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                s.push(chars[i]);
                i += 1;
            }
            toks.push(Tok::Quoted(s));
            continue;
        }
        if ch == '[' {
            i += 1;
            let mut s = String::new();
            while i < chars.len() && chars[i] != ']' {
                s.push(chars[i]);
                i += 1;
            }
            if i < chars.len() && chars[i] == ']' {
                i += 1;
            }
            toks.push(Tok::Quoted(s));
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            toks.push(Tok::Word(chars[start..i].iter().collect()));
            continue;
        }
        match ch {
            '.' => toks.push(Tok::Dot),
            ',' => toks.push(Tok::Comma),
            '(' => toks.push(Tok::LParen),
            ')' => toks.push(Tok::RParen),
            _ => toks.push(Tok::Other),
        }
        i += 1;
    }

    match toks.first()? {
        Tok::Word(w) if w.eq_ignore_ascii_case("SELECT") => {}
        _ => return None,
    }

    let mut depth = 0usize;
    let mut from_pos = None;
    for (idx, tok) in toks.iter().enumerate() {
        match tok {
            Tok::LParen => depth += 1,
            Tok::RParen => depth = depth.saturating_sub(1),
            Tok::Word(w) if depth == 0 => {
                if w.eq_ignore_ascii_case("UNION")
                    || w.eq_ignore_ascii_case("INTERSECT")
                    || w.eq_ignore_ascii_case("EXCEPT")
                    || w.eq_ignore_ascii_case("JOIN")
                    || w.eq_ignore_ascii_case("GROUP")
                {
                    return None;
                }
                if w.eq_ignore_ascii_case("FROM") && from_pos.is_none() {
                    from_pos = Some(idx);
                }
            }
            _ => {}
        }
    }

    let mut cur = from_pos? + 1;
    let first_id = match toks.get(cur)? {
        Tok::Word(w) | Tok::Quoted(w) => w.clone(),
        _ => return None,
    };
    cur += 1;

    let (schema, name) = if matches!(toks.get(cur), Some(Tok::Dot)) {
        cur += 1;
        let second_id = match toks.get(cur)? {
            Tok::Word(w) | Tok::Quoted(w) => w.clone(),
            _ => return None,
        };
        cur += 1;
        (Some(first_id), second_id)
    } else {
        (None, first_id)
    };

    // Reject comma joins (`FROM a, b` or `FROM a AS x, b AS y`)
    let mut scan = cur;
    if let Some(Tok::Word(w)) = toks.get(scan) {
        if w.eq_ignore_ascii_case("AS") {
            scan += 2;
        } else if !matches!(
            w.to_ascii_uppercase().as_str(),
            "WHERE"
                | "ORDER"
                | "LIMIT"
                | "OFFSET"
                | "HAVING"
                | "FETCH"
                | "FOR"
                | "WINDOW"
                | "INNER"
                | "LEFT"
                | "RIGHT"
                | "FULL"
                | "CROSS"
                | "NATURAL"
                | "ON"
        ) {
            scan += 1;
        }
    }
    if matches!(toks.get(scan), Some(Tok::Comma)) {
        return None;
    }

    Some(TableRef::new(schema, name))
}

fn diagnostic_sql_for(
    engine: &EngineKind,
    topic: &str,
    schema: Option<&str>,
    name: Option<&str>,
) -> Option<String> {
    let q_ident = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    match (topic, engine) {
        ("sessions", EngineKind::PostgreSql) => Some(
            "SELECT pid, usename, datname, client_addr, state, wait_event, query_start, left(query, 120) AS query\nFROM pg_stat_activity\nORDER BY backend_start DESC;"
                .to_string(),
        ),
        ("sessions", EngineKind::MySql | EngineKind::MariaDb) => {
            Some("SHOW FULL PROCESSLIST;".to_string())
        }
        ("sessions", EngineKind::ClickHouse) => Some(
            "SELECT query_id, user, address, elapsed, read_rows, memory_usage, left(query, 120) AS query\nFROM system.processes;"
                .to_string(),
        ),
        ("sessions", EngineKind::SqlServer) => Some(
            "SELECT session_id, login_name, status, host_name, program_name, cpu_time, memory_usage\nFROM sys.dm_exec_sessions WHERE is_user_process = 1;"
                .to_string(),
        ),
        ("sessions", EngineKind::DuckDb) => Some(
            "SELECT name, value, description FROM duckdb_settings() WHERE name LIKE '%thread%' OR name LIKE '%memory%';"
                .to_string(),
        ),
        ("sessions", EngineKind::Sqlite | EngineKind::LibSql) => {
            Some("PRAGMA database_list;".to_string())
        }
        ("sessions", EngineKind::Redis | EngineKind::Valkey) => Some("CLIENT LIST".to_string()),
        ("sessions", EngineKind::MongoDb) => Some(r#"{"currentOp": 1}"#.to_string()),

        ("locks", EngineKind::PostgreSql) => Some(
            "SELECT l.locktype, l.mode, l.granted, a.pid, a.usename, left(a.query, 100) AS query\nFROM pg_locks l\nJOIN pg_stat_activity a ON a.pid = l.pid\nORDER BY l.granted ASC, l.pid LIMIT 200;"
                .to_string(),
        ),
        ("locks", EngineKind::MySql | EngineKind::MariaDb) => {
            Some("SELECT * FROM performance_schema.data_locks LIMIT 200;".to_string())
        }
        ("locks", EngineKind::SqlServer) => Some(
            "SELECT request_session_id, resource_type, request_mode, request_status FROM sys.dm_tran_locks;"
                .to_string(),
        ),

        ("variables", EngineKind::PostgreSql) => Some(
            "SELECT name, setting, unit, category, short_desc FROM pg_settings ORDER BY category, name LIMIT 300;"
                .to_string(),
        ),
        ("variables", EngineKind::MySql | EngineKind::MariaDb) => Some("SHOW VARIABLES;".to_string()),
        ("variables", EngineKind::Sqlite | EngineKind::LibSql) => {
            Some("PRAGMA compile_options;".to_string())
        }
        ("variables", EngineKind::DuckDb) => {
            Some("SELECT name, value, description FROM duckdb_settings() ORDER BY name;".to_string())
        }
        ("variables", EngineKind::ClickHouse) => Some(
            "SELECT name, value, changed, description FROM system.settings ORDER BY name LIMIT 300;"
                .to_string(),
        ),
        ("variables", EngineKind::SqlServer) => Some(
            "SELECT name, value, value_in_use, description FROM sys.configurations ORDER BY name;"
                .to_string(),
        ),
        ("variables", EngineKind::Redis | EngineKind::Valkey) => Some("CONFIG GET *".to_string()),

        ("storage", EngineKind::PostgreSql) => Some(
            "SELECT datname AS database, pg_size_pretty(pg_database_size(datname)) AS size, datcollate\nFROM pg_database\nORDER BY pg_database_size(datname) DESC;"
                .to_string(),
        ),
        ("storage", EngineKind::MySql | EngineKind::MariaDb) => Some(
            "SELECT TABLE_SCHEMA AS database_name, COUNT(*) AS tables, ROUND(SUM(DATA_LENGTH + INDEX_LENGTH) / 1024 / 1024, 2) AS size_mb\nFROM information_schema.TABLES\nGROUP BY TABLE_SCHEMA\nORDER BY size_mb DESC;"
                .to_string(),
        ),
        ("storage", EngineKind::DuckDb) => Some("CALL pragma_database_size();".to_string()),
        ("storage", EngineKind::Sqlite | EngineKind::LibSql) => Some("PRAGMA page_count;".to_string()),
        ("storage", EngineKind::ClickHouse) => Some(
            "SELECT database, count() AS parts, formatReadableSize(sum(bytes_on_disk)) AS disk_size\nFROM system.parts WHERE active GROUP BY database ORDER BY sum(bytes_on_disk) DESC;"
                .to_string(),
        ),
        ("storage", EngineKind::SqlServer) => {
            Some("SELECT name, size * 8 / 1024 AS size_mb, physical_name FROM sys.master_files;".to_string())
        }

        ("system_info", EngineKind::PostgreSql) => Some(
            "SELECT version() AS server_version, current_database() AS database, current_user AS active_user, inet_server_addr() AS host, pg_postmaster_start_time() AS started_at;"
                .to_string(),
        ),
        ("system_info", EngineKind::MySql | EngineKind::MariaDb) => Some(
            "SELECT VERSION() AS server_version, DATABASE() AS current_db, CURRENT_USER() AS active_user, @@hostname AS host;"
                .to_string(),
        ),
        ("system_info", EngineKind::Sqlite | EngineKind::LibSql) => {
            Some("SELECT sqlite_version() AS sqlite_version;".to_string())
        }
        ("system_info", EngineKind::DuckDb) => {
            Some("SELECT version() AS duckdb_version, current_database() AS current_db;".to_string())
        }
        ("system_info", EngineKind::ClickHouse) => {
            Some("SELECT version() AS version, uptime() AS uptime_seconds, hostName() AS host;".to_string())
        }
        ("system_info", EngineKind::SqlServer) => Some(
            "SELECT @@VERSION AS server_version, DB_NAME() AS current_db, SYSTEM_USER AS active_user;"
                .to_string(),
        ),
        ("system_info", EngineKind::MongoDb) => Some(r#"{"buildInfo": 1}"#.to_string()),
        ("system_info", EngineKind::Redis | EngineKind::Valkey) => Some("INFO server".to_string()),

        ("extensions", EngineKind::PostgreSql) => Some(
            "SELECT name, default_version, installed_version, comment\nFROM pg_available_extensions\nORDER BY installed_version IS NULL, name;"
                .to_string(),
        ),
        ("extensions", EngineKind::DuckDb) => Some(
            "SELECT extension_name, loaded, installed, install_path, description FROM duckdb_extensions() ORDER BY installed DESC, extension_name;"
                .to_string(),
        ),

        ("roles", EngineKind::PostgreSql) => Some(
            "SELECT rolname, rolsuper, rolinherit, rolcreaterole, rolcreatedb, rolcanlogin, rolconnlimit\nFROM pg_roles\nORDER BY rolname;"
                .to_string(),
        ),
        ("roles", EngineKind::MySql | EngineKind::MariaDb) => Some(
            "SELECT User, Host, plugin, account_locked, password_expired FROM mysql.user ORDER BY User, Host;"
                .to_string(),
        ),

        ("event_triggers", EngineKind::PostgreSql) => Some(
            "SELECT evtname, evtevent, evtowner::regrole, evtenabled, evttags\nFROM pg_event_trigger\nORDER BY evtname;"
                .to_string(),
        ),
        ("events", EngineKind::MySql | EngineKind::MariaDb) => Some("SHOW EVENTS;".to_string()),

        ("sequence", EngineKind::PostgreSql) => {
            let nm = name.unwrap_or("seq");
            if let Some(sc) = schema {
                Some(format!("SELECT * FROM {}.{};", q_ident(sc), q_ident(nm)))
            } else {
                Some(format!("SELECT * FROM {};", q_ident(nm)))
            }
        }
        ("sequence", EngineKind::DuckDb) => {
            let nm = name.unwrap_or("").replace('\'', "''");
            Some(format!("SELECT * FROM duckdb_sequences() WHERE sequence_name = '{nm}';"))
        }
        ("sequence", EngineKind::Sqlite | EngineKind::LibSql) => {
            let nm = name.unwrap_or("").replace('\'', "''");
            Some(format!("SELECT * FROM sqlite_sequence WHERE name = '{nm}';"))
        }

        ("data_types", EngineKind::PostgreSql) => {
            let sc = schema.unwrap_or("public").replace('\'', "''");
            Some(format!(
                "SELECT t.typname, t.typtype::text, format_type(t.oid, NULL) AS formatted\nFROM pg_type t\nJOIN pg_namespace n ON n.oid = t.typnamespace\nWHERE n.nspname = '{sc}' AND t.typtype IN ('c','d','e','r','m')\nORDER BY t.typname;"
            ))
        }

        ("db_stats", EngineKind::MongoDb) => Some(r#"{"dbStats": 1}"#.to_string()),
        ("server_status", EngineKind::MongoDb) => Some(r#"{"serverStatus": 1}"#.to_string()),
        ("host_info", EngineKind::MongoDb) => Some(r#"{"hostInfo": 1}"#.to_string()),
        ("roles", EngineKind::MongoDb) => Some(r#"{"usersInfo": 1}"#.to_string()),
        ("roles", EngineKind::SqlServer) => {
            Some("SELECT name, type_desc, is_disabled FROM sys.server_principals ORDER BY name;".to_string())
        }
        ("keyspace_stats", EngineKind::Redis | EngineKind::Valkey) => Some("INFO keyspace".to_string()),
        ("memory_stats", EngineKind::Redis | EngineKind::Valkey) => Some("MEMORY STATS".to_string()),
        ("slowlog", EngineKind::Redis | EngineKind::Valkey) => Some("SLOWLOG GET 25".to_string()),

        _ => None,
    }
}

fn redis_key_type_color(ktype: &str, theme: &ResolvedKoshTheme) -> gpui::Hsla {
    match ktype.trim().to_ascii_uppercase().as_str() {
        "STRING" => hex_hsla("#22D3EE"),
        "HASH" => hex_hsla("#10B981"),
        "LIST" => hex_hsla("#F59E0B"),
        "SET" => hex_hsla("#8B5CF6"),
        "ZSET" => hex_hsla("#EC4899"),
        "STREAM" => hex_hsla("#3B82F6"),
        "JSON" | "REJSON-RL" => hex_hsla("#A855F7"),
        _ => theme.accent,
    }
}

fn redis_inspect_query(key: &str, ktype: &str) -> String {
    let quoted = if key.contains(' ') || key.contains('"') {
        format!("\"{}\"", key.replace('"', "\\\""))
    } else {
        key.to_string()
    };
    match ktype.trim().to_ascii_uppercase().as_str() {
        "HASH" => format!("HGETALL {quoted}"),
        "LIST" => format!("LRANGE {quoted} 0 100"),
        "SET" => format!("SMEMBERS {quoted}"),
        "ZSET" => format!("ZRANGE {quoted} 0 100 WITHSCORES"),
        "STREAM" => format!("XRANGE {quoted} - + COUNT 50"),
        "JSON" | "REJSON-RL" => format!("JSON.GET {quoted}"),
        _ => format!("GET {quoted}"),
    }
}

fn build_fk_where_clause(quoted_col: &str, values: &[Value]) -> Option<String> {
    let mut literals: Vec<String> = Vec::new();
    for v in values {
        if v.is_null() {
            continue;
        }
        let lit = v.to_sql_literal();
        if !literals.contains(&lit) {
            literals.push(lit);
        }
    }
    match literals.len() {
        0 => None,
        1 => Some(format!("{quoted_col} = {}", literals[0])),
        _ => Some(format!("{quoted_col} IN ({})", literals.join(", "))),
    }
}

fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let s = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if s.len() == 6 && s.is_ascii() {
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some((r, g, b))
    } else if s.len() == 3 && s.is_ascii() {
        let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
        Some((r, g, b))
    } else {
        None
    }
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-5 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-5 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hex_to_hsl_tuple(raw: &str) -> (f32, f32, f32) {
    if let Some((r, g, b)) = parse_hex_rgb(raw) {
        rgb_to_hsl(r, g, b)
    } else {
        (215.0, 0.85, 0.56)
    }
}

fn hsl_to_hex(h_deg: f32, s: f32, l: f32) -> String {
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let (r, g, b) = if s <= 1e-5 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        let hue_to_rgb = |t: f32| -> f32 {
            let mut t = t;
            if t < 0.0 {
                t += 1.0;
            }
            if t > 1.0 {
                t -= 1.0;
            }
            if t < 1.0 / 6.0 {
                p + (q - p) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p + (q - p) * (2.0 / 3.0 - t) * 6.0
            } else {
                p
            }
        };
        (
            hue_to_rgb(h + 1.0 / 3.0),
            hue_to_rgb(h),
            hue_to_rgb(h - 1.0 / 3.0),
        )
    };
    format!(
        "#{:02X}{:02X}{:02X}",
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8
    )
}

fn hsla_to_hex(col: gpui::Hsla) -> String {
    hsl_to_hex(col.h * 360.0, col.s, col.l)
}

fn read_process_rss_mb() -> f64 {
    let mut sys = System::new();
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid)
        .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_picker_hex_hsl_roundtrip_is_accurate() {
        let samples = ["#3B82F6", "#34D399", "#F59E0B", "#EF4444", "#000000", "#FFFFFF"];
        for expected in samples {
            let (h, s, l) = hex_to_hsl_tuple(expected);
            let roundtrip = hsl_to_hex(h, s, l);
            assert_eq!(roundtrip, expected);
        }
    }

    #[test]
    fn infer_single_source_table_handles_plain_qualified_and_joins() {
        assert_eq!(
            infer_single_source_table("SELECT * FROM shifts;"),
            Some(TableRef::new(None, "shifts"))
        );
        assert_eq!(
            infer_single_source_table(
                "-- active users\nSELECT id, name FROM \"public\".\"users\" u WHERE u.active = 1 ORDER BY id DESC;",
            ),
            Some(TableRef::new(Some("public".to_string()), "users"))
        );
        assert_eq!(
            infer_single_source_table("SELECT * FROM users u JOIN orders o ON u.id = o.user_id"),
            None
        );
        assert_eq!(
            infer_single_source_table("SELECT * FROM users, orders"),
            None
        );
        assert_eq!(
            infer_single_source_table("SELECT COUNT(*) FROM orders GROUP BY status"),
            None
        );
    }

    #[test]
    fn history_roundtrip_respects_max_limit() {
        let dir = std::env::temp_dir().join(format!("kosh_hist_test_{}", Uuid::new_v4()));
        let entries: Vec<HistoryEntry> = (0..5)
            .map(|i| HistoryEntry {
                timestamp: format!("10:00:0{i}"),
                engine: "SQLite".to_string(),
                sql_preview: format!("SELECT {i}"),
                sql: format!("SELECT {i};"),
                duration_ms: 1.5,
                rows: 1,
                ok: true,
                error: None,
            })
            .collect();
        save_history(&dir, &entries, 3);
        let loaded = load_history(&dir, 3);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].sql, "SELECT 0;");
        assert_eq!(loaded[2].sql, "SELECT 2;");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostic_sql_covers_postgresql_mysql_and_sqlite() {
        let pg_ext = diagnostic_sql_for(&EngineKind::PostgreSql, "extensions", None, None);
        assert!(pg_ext.as_deref().is_some_and(|s| s.contains("pg_available_extensions")));
        let pg_seq = diagnostic_sql_for(&EngineKind::PostgreSql, "sequence", Some("public"), Some("orders_id_seq"));
        assert_eq!(pg_seq.as_deref(), Some("SELECT * FROM \"public\".\"orders_id_seq\";"));
        let my_sess = diagnostic_sql_for(&EngineKind::MySql, "sessions", None, None);
        assert_eq!(my_sess.as_deref(), Some("SHOW FULL PROCESSLIST;"));
        let sq_info = diagnostic_sql_for(&EngineKind::Sqlite, "system_info", None, None);
        assert_eq!(sq_info.as_deref(), Some("SELECT sqlite_version() AS sqlite_version;"));
    }

    #[test]
    fn build_fk_where_clause_handles_empty_single_and_multi_values() {
        assert_eq!(build_fk_where_clause("\"customer_id\"", &[]), None);
        assert_eq!(
            build_fk_where_clause("\"customer_id\"", &[Value::Null]),
            None
        );
        assert_eq!(
            build_fk_where_clause("\"customer_id\"", &[Value::I64(42)]),
            Some("\"customer_id\" = 42".to_string())
        );
        assert_eq!(
            build_fk_where_clause(
                "\"customer_id\"",
                &[Value::I64(42), Value::Null, Value::I64(42), Value::I64(7)]
            ),
            Some("\"customer_id\" IN (42, 7)".to_string())
        );
    }

    #[test]
    fn mongo_and_redis_diagnostics_and_key_inspect_queries_are_native() {
        assert_eq!(
            diagnostic_sql_for(&EngineKind::MongoDb, "db_stats", Some("app"), None).as_deref(),
            Some(r#"{"dbStats": 1}"#)
        );
        assert_eq!(
            diagnostic_sql_for(&EngineKind::MongoDb, "roles", None, None).as_deref(),
            Some(r#"{"usersInfo": 1}"#)
        );
        assert_eq!(
            diagnostic_sql_for(&EngineKind::Valkey, "memory_stats", None, None).as_deref(),
            Some("MEMORY STATS")
        );
        assert_eq!(redis_inspect_query("user:42", "HASH"), "HGETALL user:42");
        assert_eq!(redis_inspect_query("queue:jobs", "LIST"), "LRANGE queue:jobs 0 100");
        assert_eq!(redis_inspect_query("my key", "STRING"), "GET \"my key\"");
    }
}
