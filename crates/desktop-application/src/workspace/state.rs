use super::tab_text::TabText;
use gpui::{
    Entity, EntityId, IntoElement, Pixels, Point, Styled as _, Subscription, img, px,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;
use database_domain::{
    CellCoord, EngineKind,
    ForeignKeyInfo, QueryResult, TableInfo, Value,
};
use ui_components::{
    command_palette::PaletteEntry,
    input::InputState,
};

use crate::data_grid::DataGridView;
use crate::dock_panel_host::WorkspaceSection;
use crate::theme_and_preferences_bridge::DataTypeCategory;


/// Render the embedded metallic Kosh application icon badge inside native modals.
pub(crate) fn desktop_application_icon_badge(size_px: f32) -> impl IntoElement {
    img(gpui::ImageSource::Resource(gpui::Resource::Embedded(
        "application-icon.png".into(),
    )))
        .size(px(size_px))
        .rounded(px(size_px * 0.22))
        .flex_shrink_0()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct HistoryEntry {
    pub(crate) timestamp: String,
    pub(crate) engine: String,
    #[serde(default)]
    pub(crate) connection_id: Option<Uuid>,
    #[serde(default)]
    pub(crate) connection_name: Option<String>,
    #[serde(default)]
    pub(crate) database_name: Option<String>,
    pub(crate) sql_preview: String,
    #[serde(default)]
    pub(crate) sql: String,
    pub(crate) duration_ms: f64,
    pub(crate) rows: usize,
    pub(crate) ok: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct GridCommit {
    pub(crate) tab: Uuid,
    pub(crate) generation: u64,
    pub(crate) statements: std::sync::Arc<[String]>,
}

impl GridCommit {
    pub(super) fn new(tab: &QueryTab, statements: Vec<String>) -> Self {
        Self { tab: tab.id, generation: tab.result_generation, statements: statements.into() }
    }

    pub(super) fn matches(&self, tab: &QueryTab) -> bool {
        tab.id == self.tab && tab.result_generation == self.generation && !self.statements.is_empty()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResultOrigin {
    pub(crate) profile: Uuid,
    pub(crate) session: std::sync::Weak<dyn database_drivers::DatabaseSession>,
    pub(crate) database: Option<String>,
    pub(crate) unfiltered_page: bool,
}

impl ResultOrigin {
    pub(super) fn new(
        profile: Uuid,
        session: &std::sync::Arc<dyn database_drivers::DatabaseSession>,
        unfiltered_page: bool,
    ) -> Self {
        Self {
            profile,
            session: std::sync::Arc::downgrade(session),
            database: session.active_database(),
            unfiltered_page,
        }
    }

    pub(super) fn matches(&self, session: &std::sync::Arc<dyn database_drivers::DatabaseSession>) -> bool {
        self.session.ptr_eq(&std::sync::Arc::downgrade(session)) && self.database == session.active_database()
    }
}

pub(crate) struct QueryTab {
    pub(crate) id: Uuid,
    pub(crate) title: String,
    pub(crate) connection_id: Option<Uuid>,
    pub(crate) database_name: Option<String>,
    pub(crate) table_context: Option<(Uuid, Option<String>, String)>,
    pub(crate) active_table_where: Option<String>,
    pub(crate) view: crate::data_grid::TableView,
    pub(crate) result_generation: u64,
    pub(crate) origin: Option<ResultOrigin>,
    pub(crate) minimized: bool,
    pub(crate) file_path: Option<PathBuf>,
    pub(crate) saved_query_id: Option<Uuid>,
    pub(super) saved_snapshot: TabText,
    pub(super) lazy_sql: Option<TabText>,
    pub(crate) last_used_seq: u64,
    pub(crate) dirty: bool,
    pub(crate) engine: EngineKind,
    pub(crate) editor: Option<Entity<InputState>>,
    pub(crate) grid: Option<Entity<DataGridView>>,
    pub(crate) explain_text: String,
    pub(crate) diagnostic: String,
    pub(crate) diagnostic_ok: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) _subs: Vec<Subscription>,
}

impl QueryTab {
    pub(super) fn unloaded(
        id: Uuid, title: String, connection_id: Option<Uuid>, engine: EngineKind,
        saved_snapshot: String,
    ) -> Self {
        Self {
            id,
            title,
            connection_id,
            database_name: None,
            table_context: None,
            active_table_where: None,
            view: Default::default(),
            result_generation: 0,
            origin: None,
            minimized: false,
            file_path: None,
            saved_query_id: None,
            saved_snapshot: saved_snapshot.into(),
            lazy_sql: None,
            last_used_seq: 0,
            dirty: false,
            engine,
            editor: None,
            grid: None,
            explain_text: String::new(),
            diagnostic: "Open the tab to load its editor".into(),
            diagnostic_ok: true,
            last_error: None,
            _subs: Vec::new(),
        }
    }

    pub(super) fn restore(saved: super::persistence_helpers::PersistedConsoleTab) -> Self {
        let mut tab = Self::unloaded(
            saved.id, saved.title, saved.connection_id, saved.engine, saved.saved_snapshot,
        );
        tab.database_name = saved.database_name;
        tab.table_context = saved.table_context;
        tab.active_table_where = saved.active_table_where;
        tab.view = saved.view;
        if tab.engine == EngineKind::S3 || tab.engine.is_service() {
            tab.view.reset_paging();
            tab.view.sort = None;
        }
        tab.file_path = saved.file_path;
        tab.saved_query_id = saved.saved_query_id;
        tab.minimized = saved.minimized;
        // A clean background tab needs just its saved text. An unsaved draft
        // can be empty and still has to override a nonempty saved snapshot.
        tab.dirty = saved.sql != tab.saved_snapshot.text();
        tab.saved_snapshot.compact();
        if tab.dirty {
            let mut draft = TabText::from(saved.sql);
            draft.compact();
            tab.lazy_sql = Some(draft);
        }
        tab
    }

    pub(super) fn draft_sql(&self, cx: &gpui::App) -> Option<String> {
        self.lazy_sql.as_ref().map(|text| text.text().into_owned())
            .or_else(|| self.editor.as_ref().map(|ed| ed.read(cx).value().to_string()))
    }

    pub(crate) fn current_sql(&self, cx: &gpui::App) -> String {
        self.draft_sql(cx).unwrap_or_else(|| self.saved_snapshot.text().into_owned())
    }
}

pub(crate) struct SaveQueryModalState {
    pub(crate) existing_id: Option<Uuid>,
    pub(crate) tab_id: Uuid,
    pub(crate) name_input: Entity<InputState>,
    pub(crate) folder_input: Entity<InputState>,
}

#[derive(Clone)]
pub(crate) struct DestructiveSqlModalState {
    pub(crate) connection_id: Uuid,
    pub(crate) tab_idx: usize,
    pub(crate) sql: String,
    pub(crate) run_entire_script: bool,
    pub(crate) reason: String,
}

#[derive(Clone, Debug)]
pub(crate) struct CellInspectorState {
    pub(crate) coord: CellCoord,
    pub(crate) column_name: String,
    pub(crate) data_type: String,
    pub(crate) raw_value: Value,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedTablePage {
    pub(crate) page_size: usize,
    pub(crate) origin: ResultOrigin,
    pub(crate) result: QueryResult,
    pub(crate) fks: Vec<ForeignKeyInfo>,
    pub(crate) bytes: usize,
    pub(crate) cached_at: std::time::Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SearchMode {
    Everything,
    QuickOpen,
    ConsoleTabs,
    PanelTabs,
}

#[derive(Clone)]
pub(crate) enum SearchAction {
    Sidebar(super::Sidebar),
    Project(Option<String>),
    AssignProject(Uuid, Option<String>),
    OpenBucket(Uuid),
    TableView(bool),
    Files,
    Worksheet,
    ActivateConsoleTab(Uuid),
    ActivatePanelTab(EntityId, usize, String),
    OpenFile(PathBuf),
    OpenTable(Uuid, String, String),
    OpenRoutine(Uuid, String, String, database_domain::RoutineKind),
    ConnectProfile(Uuid),
    SwitchTheme(String),
    ApplyLayout(String),
    InsertSql(String),
    DockBack(WorkspaceSection),
    RevealSection(WorkspaceSection),
    OpenSavedQuery(Uuid),
    SaveQuery,
    SaveQueryAs,
    FormatSql,
    Workbench(super::Page),
    RunQuery,
    NewConsole,
    NewConnection,
    OpenDesigner,
    GenerateUuid,
    ToggleShortcuts,
    CheckUpdates,
    OpenReleaseNotesModal,
    OpenDiagnosticsPanel,
}

#[derive(Clone)]
pub(crate) struct SearchCandidate {
    pub(crate) entry: PaletteEntry,
    pub(crate) action: SearchAction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomizeTab {
    Appearance,
    DataGrid,
    Fonts,
    Shortcuts,
    ThemeStudio,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ColorPickerTarget {
    ThemeField(&'static str),
    GridTypeColor(DataTypeCategory),
}

pub(crate) struct ActiveColorPicker {
    pub(crate) target: ColorPickerTarget,
    pub(crate) title: &'static str,
    pub(crate) hue: f32,
    pub(crate) sat: f32,
    pub(crate) light: f32,
    pub(crate) position: Point<Pixels>,
    pub(crate) hex_input: Entity<InputState>,
    pub(crate) _sub: Subscription,
}

#[derive(Clone)]
pub(crate) enum WorkspaceMenuTarget {
    QueryTab(usize),
    ExplorerConnection(Uuid),
    ExplorerTable(Uuid, TableInfo),
    ExplorerView(Uuid, TableInfo),
    ConnectionSwitcher,
    DatabaseSwitcher(Uuid),
}

#[derive(Clone)]
pub(crate) struct WorkspaceContextMenu {
    pub(crate) position: Point<Pixels>,
    pub(crate) target: WorkspaceMenuTarget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolsSubTab {
    MicroTools,
    RhaiExtensions,
    Diagnostics,
}

