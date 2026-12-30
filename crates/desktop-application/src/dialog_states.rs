use std::collections::BTreeMap;
use gpui::{
    AppContext, Entity, FocusHandle, Focusable as _, InteractiveElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
    rems,
};
use uuid::Uuid;
use ui_components::{
    Icon, h_flex, input::InputState, v_flex,
};
use crate::theme_and_preferences_bridge::{ResolvedKoshTheme, engine_color, engine_icon, r_md};
use database_domain::{
    ColumnInfo, ConnectionProfile, EngineKind, EnvironmentTag, TableDesignerDraft, TlsMode,
};
use driver_plugin_sdk::DriverManifest;
use extension_runtime::KoshThemeSpec;

pub struct ThemeCreatorState {
    pub is_dark: bool,
    pub id_input: Entity<InputState>,
    pub name_input: Entity<InputState>,
    pub bg_base_input: Entity<InputState>,
    pub bg_sidebar_input: Entity<InputState>,
    pub bg_surface_input: Entity<InputState>,
    pub border_input: Entity<InputState>,
    pub accent_input: Entity<InputState>,
    pub text_primary_input: Entity<InputState>,
    pub selection_bg_input: Entity<InputState>,
    pub success_input: Entity<InputState>,
    pub warning_input: Entity<InputState>,
    pub danger_input: Entity<InputState>,
}

impl ThemeCreatorState {
    pub fn from_spec(spec: &KoshThemeSpec, window: &mut Window, cx: &mut gpui::App) -> Self {
        Self {
            is_dark: spec.is_dark,
            id_input: cx.new(|cx| InputState::new(window, cx).default_value("my-custom-theme")),
            name_input: cx.new(|cx| InputState::new(window, cx).default_value(format!("{} (Custom)", spec.name))),
            bg_base_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.bg_base.clone())),
            bg_sidebar_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.bg_sidebar.clone())),
            bg_surface_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.bg_surface.clone())),
            border_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.border.clone())),
            accent_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.accent.clone())),
            text_primary_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.text_primary.clone())),
            selection_bg_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.selection_bg.clone())),
            success_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.success.clone())),
            warning_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.warning.clone())),
            danger_input: cx.new(|cx| InputState::new(window, cx).default_value(spec.danger.clone())),
        }
    }

    pub fn load_from_spec(&mut self, spec: &KoshThemeSpec, window: &mut Window, cx: &mut gpui::App) {
        self.is_dark = spec.is_dark;
        self.bg_base_input.update(cx, |s, cx| s.set_value(spec.bg_base.clone(), window, cx));
        self.bg_sidebar_input.update(cx, |s, cx| s.set_value(spec.bg_sidebar.clone(), window, cx));
        self.bg_surface_input.update(cx, |s, cx| s.set_value(spec.bg_surface.clone(), window, cx));
        self.border_input.update(cx, |s, cx| s.set_value(spec.border.clone(), window, cx));
        self.accent_input.update(cx, |s, cx| s.set_value(spec.accent.clone(), window, cx));
        self.text_primary_input.update(cx, |s, cx| s.set_value(spec.text_primary.clone(), window, cx));
        self.selection_bg_input.update(cx, |s, cx| s.set_value(spec.selection_bg.clone(), window, cx));
        self.success_input.update(cx, |s, cx| s.set_value(spec.success.clone(), window, cx));
        self.warning_input.update(cx, |s, cx| s.set_value(spec.warning.clone(), window, cx));
        self.danger_input.update(cx, |s, cx| s.set_value(spec.danger.clone(), window, cx));
    }

    pub fn to_spec(&self, base: &KoshThemeSpec, cx: &gpui::App) -> KoshThemeSpec {
        let mut s = base.clone();
        s.is_dark = self.is_dark;
        let id_raw = self.id_input.read(cx).value().trim().to_string();
        if !id_raw.is_empty() {
            s.id = id_raw;
        }
        let name_raw = self.name_input.read(cx).value().trim().to_string();
        if !name_raw.is_empty() {
            s.name = name_raw;
        }
        s.author = "Custom Theme Studio".to_string();
        s.bg_base = self.bg_base_input.read(cx).value().trim().to_string();
        s.bg_sidebar = self.bg_sidebar_input.read(cx).value().trim().to_string();
        s.bg_header = s.bg_sidebar.clone();
        s.bg_surface = self.bg_surface_input.read(cx).value().trim().to_string();
        s.bg_elevated = s.bg_surface.clone();
        s.border = self.border_input.read(cx).value().trim().to_string();
        s.accent = self.accent_input.read(cx).value().trim().to_string();
        s.selection_border = s.accent.clone();
        s.text_primary = self.text_primary_input.read(cx).value().trim().to_string();
        s.selection_bg = self.selection_bg_input.read(cx).value().trim().to_string();
        s.accent_muted = s.selection_bg.clone();
        s.success = self.success_input.read(cx).value().trim().to_string();
        s.warning = self.warning_input.read(cx).value().trim().to_string();
        s.danger = self.danger_input.read(cx).value().trim().to_string();
        s
    }
}

pub struct ConnectionModalState {
    pub editing_profile_id: Option<Uuid>,
    pub preserved_uri_raw: Option<String>,
    original_auth: Option<(String, String)>,
    pub preserved_folder: Option<String>,
    pub preserved_hidden: bool,
    pub preserved_options: BTreeMap<String, String>,
    preserved_limits: Option<(usize, u64)>,
    pub engine: EngineKind,
    pub environment: EnvironmentTag,
    pub tls_mode: TlsMode,
    pub read_only: bool,
    pub uri_input: Entity<InputState>,
    pub name_input: Entity<InputState>,
    pub host_input: Entity<InputState>,
    pub port_input: Entity<InputState>,
    pub db_input: Entity<InputState>,
    pub user_input: Entity<InputState>,
    pub pass_input: Entity<InputState>,
    pub region_input: Entity<InputState>,
    pub prefix_input: Entity<InputState>,
    pub file_input: Entity<InputState>,
    pub engine_focus: FocusHandle,
    pub env_focus: FocusHandle,
    pub tls_focus: FocusHandle,
    pub ro_focus: FocusHandle,
    pub offline_focus: FocusHandle,
    pub resource_focus: FocusHandle,
    pub save_focus: FocusHandle,
    /// `(is_error, message)`
    pub status: Option<(bool, String)>,
}

impl ConnectionModalState {
    pub const TLS_MODES: [TlsMode; 4] = [
        TlsMode::Disable, TlsMode::Prefer, TlsMode::Require, TlsMode::VerifyFull,
    ];

    pub fn new(window: &mut Window, cx: &mut gpui::App) -> Self {
        Self {
            editing_profile_id: None,
            preserved_uri_raw: None,
            original_auth: None,
            preserved_folder: None,
            preserved_hidden: false,
            preserved_options: BTreeMap::new(),
            preserved_limits: None,
            engine: EngineKind::Sqlite,
            environment: EnvironmentTag::Development,
            tls_mode: TlsMode::Prefer,
            read_only: false,
            uri_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Paste a connection URI")
            }),
            name_input: cx.new(|cx| {
                InputState::new(window, cx).default_value("SQLite Local")
            }),
            host_input: cx.new(|cx| InputState::new(window, cx).default_value("127.0.0.1")),
            port_input: cx.new(|cx| InputState::new(window, cx)),
            db_input: cx.new(|cx| InputState::new(window, cx)),
            user_input: cx.new(|cx| InputState::new(window, cx)),
            pass_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Password / auth token")
            }),
            region_input: cx.new(|cx| InputState::new(window, cx).placeholder("us-east-1")),
            prefix_input: cx.new(|cx| InputState::new(window, cx).placeholder("Optional folder/")),
            file_input: cx.new(|cx| {
                InputState::new(window, cx).placeholder("/path/to/database.sqlite or :memory:")
            }),
            engine_focus: cx.focus_handle(),
            env_focus: cx.focus_handle(),
            tls_focus: cx.focus_handle(),
            ro_focus: cx.focus_handle(),
            offline_focus: cx.focus_handle(),
            resource_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            status: None,
        }
    }

    pub fn from_profile(
        profile: &ConnectionProfile,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Self {
        let uri_raw = profile.uri.clone();
        let uri_str = uri_raw.clone().unwrap_or_default();
        let name_str = profile.name.clone();
        let s3 = profile.engine == EngineKind::S3;
        let region = profile.options.get("region").cloned().unwrap_or_else(|| "us-east-1".into());
        let prefix = profile.options.get("prefix").cloned().unwrap_or_default();
        let host_str = if s3 && profile.host == format!("s3.{region}.amazonaws.com") {
            String::new()
        } else {
            profile.host.clone()
        };
        let port_str = profile.port.map(|p| p.to_string()).unwrap_or_default();
        let db_str = profile.database.clone();
        let user_str = profile.username.clone();
        let pass_str = profile.password.clone();
        let file_str = profile.file_path.clone().unwrap_or_default();

        Self {
            editing_profile_id: Some(profile.id),
            preserved_uri_raw: uri_raw,
            original_auth: Some((profile.username.clone(), profile.password.clone())),
            preserved_folder: profile.folder.clone(),
            preserved_hidden: profile.hidden,
            preserved_options: profile.options.clone(),
            preserved_limits: Some((profile.max_rows_per_page, profile.query_timeout_secs)),
            engine: profile.engine.clone(),
            environment: profile.environment,
            tls_mode: if s3 && profile.tls_mode != TlsMode::Disable { TlsMode::VerifyFull } else { profile.tls_mode },
            read_only: s3 || profile.read_only,
            uri_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Paste a connection URI")
                    .default_value(uri_str)
            }),
            name_input: cx.new(|cx| InputState::new(window, cx).default_value(name_str)),
            host_input: cx.new(|cx| InputState::new(window, cx).default_value(host_str)),
            port_input: cx.new(|cx| InputState::new(window, cx).default_value(port_str)),
            db_input: cx.new(|cx| InputState::new(window, cx).default_value(db_str)),
            user_input: cx.new(|cx| InputState::new(window, cx).default_value(user_str)),
            pass_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(if s3 { "Secret access key" } else { "Password / auth token" })
                    .default_value(pass_str)
            }),
            region_input: cx.new(|cx| InputState::new(window, cx).placeholder("us-east-1").default_value(region)),
            prefix_input: cx.new(|cx| InputState::new(window, cx).placeholder("Optional folder/").default_value(prefix)),
            file_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("/path/to/database.sqlite or :memory:")
                    .masked(profile.engine == EngineKind::LibSql)
                    .default_value(file_str)
            }),
            engine_focus: cx.focus_handle(),
            env_focus: cx.focus_handle(),
            tls_focus: cx.focus_handle(),
            ro_focus: cx.focus_handle(),
            offline_focus: cx.focus_handle(),
            resource_focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            status: None,
        }
    }

    pub fn visible_focus_handles(&self, cx: &gpui::App) -> Vec<FocusHandle> {
        let s3 = self.engine == EngineKind::S3;
        let mut list = vec![self.engine_focus.clone()];
        if !s3 && !self.engine.is_service() {
            list.push(self.uri_input.read(cx).focus_handle(cx));
        }
        list.push(self.name_input.read(cx).focus_handle(cx));
        list.push(self.db_input.read(cx).focus_handle(cx));
        if s3 {
            list.push(self.region_input.read(cx).focus_handle(cx));
            list.push(self.prefix_input.read(cx).focus_handle(cx));
        }
        if !self.engine.is_embedded() {
            list.push(self.host_input.read(cx).focus_handle(cx));
            list.push(self.port_input.read(cx).focus_handle(cx));
            if self.engine != EngineKind::Kubernetes {
                list.push(self.user_input.read(cx).focus_handle(cx));
            }
            list.push(self.pass_input.read(cx).focus_handle(cx));
        }
        if self.engine.is_embedded() || self.engine == EngineKind::LibSql {
            list.push(self.file_input.read(cx).focus_handle(cx));
        }
        list.push(self.env_focus.clone());
        list.push(self.tls_focus.clone());
        if !s3 && !self.engine.is_service() {
            list.push(self.ro_focus.clone());
        }
        if self.has_idle_control(cx) || self.has_process_control(cx) {
            list.push(self.resource_focus.clone());
        }
        list.push(self.offline_focus.clone());
        list.push(self.save_focus.clone());
        list
    }

    pub fn select_engine(&mut self, engine: EngineKind, window: &mut Window, cx: &mut gpui::App) {
        if self.engine == engine {
            return;
        }
        // Switching providers must never forward a saved URI or credentials
        // to a different driver, including a third-party one.
        self.preserved_uri_raw = None;
        self.original_auth = None;
        self.preserved_options.clear();
        for input in [&self.uri_input, &self.pass_input, &self.file_input] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.file_input.update(cx, |s, cx| s.set_masked(engine == EngineKind::LibSql, window, cx));
        let def = ConnectionProfile::new(format!("{} Connection", engine.display_name()), engine.clone());
        if engine == EngineKind::S3 || self.engine == EngineKind::S3
            || engine.is_service() || self.engine.is_service()
        {
            let s3 = engine == EngineKind::S3;
            self.tls_mode = def.tls_mode;
            self.read_only = def.read_only;
            self.host_input.update(cx, |s, cx| s.set_value(if s3 { String::new() } else { def.host }, window, cx));
            self.prefix_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.region_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.pass_input.update(cx, |s, cx| s.set_placeholder(
                if s3 { "Secret access key" } else { "Password / auth token" }, window, cx
            ));
        }
        self.engine = engine;
        let port_str = def.port.map(|p| p.to_string()).unwrap_or_default();
        self.name_input.update(cx, |s, cx| s.set_value(def.name, window, cx));
        self.port_input.update(cx, |s, cx| s.set_value(port_str, window, cx));
        self.db_input.update(cx, |s, cx| s.set_value(def.database, window, cx));
        self.user_input.update(cx, |s, cx| s.set_value(def.username, window, cx));
        self.status = None;
    }

    pub fn cycle_engine(
        &mut self,
        delta: isize,
        external_drivers: &[DriverManifest],
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let mut engines: Vec<EngineKind> = EngineKind::all_builtin().to_vec();
        for ext in external_drivers {
            engines.push(EngineKind::External(ext.id.clone()));
        }
        if engines.is_empty() {
            return;
        }
        let cur = engines.iter().position(|e| e == &self.engine).unwrap_or(0) as isize;
        let len = engines.len() as isize;
        let next = ((cur + delta).rem_euclid(len)) as usize;
        self.select_engine(engines[next].clone(), window, cx);
    }

    pub fn cycle_environment(&mut self, delta: isize) {
        let envs = [
            EnvironmentTag::Local,
            EnvironmentTag::Development,
            EnvironmentTag::Staging,
            EnvironmentTag::Production,
        ];
        let cur = envs.iter().position(|e| *e == self.environment).unwrap_or(0) as isize;
        let next = ((cur + delta).rem_euclid(envs.len() as isize)) as usize;
        self.environment = envs[next];
    }

    pub const IDLE_PRESETS: [(u64, &'static str); 4] = [
        (30, "30 sec"), (120, "2 min"), (300, "5 min"), (0, "Never"),
    ];

    pub fn has_idle_control(&self, cx: &gpui::App) -> bool {
        match self.engine {
            EngineKind::Sqlite | EngineKind::DuckDb | EngineKind::External(_) => false,
            EngineKind::LibSql => {
                let uri = self.uri_input.read(cx).value();
                let file = self.file_input.read(cx).value();
                let address = if uri.trim().is_empty() { file.as_ref() } else { uri.trim() };
                address.starts_with("libsql://") || address.starts_with("https://") || address.starts_with("http://")
            }
            _ => true,
        }
    }

    pub fn has_process_control(&self, cx: &gpui::App) -> bool {
        if self.engine == EngineKind::LibSql
            && (!self.pass_input.read(cx).value().is_empty()
                || self.preserved_options.keys().any(|k| !matches!(k.as_str(), "seed_sample" | "sqlite_isolated")))
        {
            return false;
        }
        if !matches!(self.engine, EngineKind::Sqlite | EngineKind::LibSql)
            || !matches!(self.environment, EnvironmentTag::Local | EnvironmentTag::Development)
            || !self.uri_input.read(cx).value().trim().is_empty()
        {
            return false;
        }
        let file = self.file_input.read(cx).value();
        let path = if file.trim().is_empty() { self.db_input.read(cx).value() } else { file };
        !path.starts_with("file:") && !path.contains("://")
    }

    pub fn sqlite_isolated(&self) -> bool {
        self.preserved_options.get("sqlite_isolated").is_some_and(|value| value != "false")
    }

    pub fn set_sqlite_isolated(&mut self, isolated: bool) {
        if isolated {
            self.preserved_options.insert("sqlite_isolated".into(), "true".into());
        } else {
            self.preserved_options.remove("sqlite_isolated");
        }
    }

    pub fn idle_seconds(&self) -> u64 {
        database_drivers::session_manager::browser_idle_timeout(&self.preserved_options).as_secs()
    }

    pub fn set_idle_seconds(&mut self, seconds: u64) {
        if seconds == 120 {
            self.preserved_options.remove("browser_idle_secs");
        } else {
            self.preserved_options.insert("browser_idle_secs".into(), seconds.to_string());
        }
    }

    pub fn cycle_idle(&mut self, delta: isize) {
        let presets = Self::IDLE_PRESETS;
        let selected = self.idle_seconds();
        let i = presets.iter().position(|(s, _)| *s == selected).unwrap_or(1);
        self.set_idle_seconds(presets[(i as isize + delta).rem_euclid(presets.len() as isize) as usize].0);
    }

    pub fn tls_modes(&self) -> &'static [TlsMode] {
        if self.engine == EngineKind::S3 || self.engine.is_service() {
            &[TlsMode::VerifyFull, TlsMode::Disable]
        } else {
            &Self::TLS_MODES
        }
    }

    pub fn cycle_tls(&mut self, delta: isize) {
        let modes = self.tls_modes();
        let cur = modes.iter().position(|m| *m == self.tls_mode).unwrap_or(0) as isize;
        let next = ((cur + delta).rem_euclid(modes.len() as isize)) as usize;
        self.tls_mode = modes[next];
    }

    pub fn apply_uri(&mut self, window: &mut Window, cx: &mut gpui::App) {
        let uri = self.uri_input.read(cx).value().to_string();
        match EngineKind::parse_connection_uri(&uri) {
            Ok(profile) => {
                if self.preserved_uri_raw.as_deref() != Some(uri.as_str()) {
                    self.preserved_options.clear();
                }
                self.preserved_uri_raw = Some(uri);
                self.original_auth = Some((profile.username.clone(), profile.password.clone()));
                self.file_input.update(cx, |s, cx| {
                    s.set_masked(profile.engine == EngineKind::LibSql, window, cx);
                });
                self.engine = profile.engine;
                self.tls_mode = profile.tls_mode;
                self.name_input.update(cx, |s, cx| s.set_value(profile.name, window, cx));
                self.host_input.update(cx, |s, cx| s.set_value(profile.host, window, cx));
                self.port_input.update(cx, |s, cx| {
                    s.set_value(profile.port.map(|p| p.to_string()).unwrap_or_default(), window, cx)
                });
                self.db_input.update(cx, |s, cx| s.set_value(profile.database, window, cx));
                self.user_input.update(cx, |s, cx| s.set_value(profile.username, window, cx));
                self.pass_input.update(cx, |s, cx| s.set_value(profile.password, window, cx));
                self.file_input.update(cx, |s, cx| {
                    s.set_value(profile.file_path.unwrap_or_default(), window, cx)
                });
                self.status = Some((false, "Connection fields filled from URI.".to_string()));
            }
            Err(err) => {
                self.status = Some((true, format!("URI error: {err}")));
            }
        }
    }

    pub fn build_profile(&self, cx: &gpui::App) -> ConnectionProfile {
        let mut p = ConnectionProfile::new(
            self.name_input.read(cx).value().to_string(),
            self.engine.clone(),
        );
        if let Some(id) = self.editing_profile_id {
            p.id = id;
        }
        p.folder = self.preserved_folder.clone();
        p.hidden = self.preserved_hidden;
        p.options = self.preserved_options.clone();
        if !matches!(p.engine, EngineKind::External(_)) {
            p.options.remove("server_connection_limit");
        }
        if let Some((page, timeout)) = self.preserved_limits {
            p.max_rows_per_page = page;
            p.query_timeout_secs = timeout;
        }
        p.host = self.host_input.read(cx).value().to_string();
        p.port = self.port_input.read(cx).value().trim().parse::<u16>().ok();
        p.database = self.db_input.read(cx).value().to_string();
        p.username = self.user_input.read(cx).value().to_string();
        p.password = self.pass_input.read(cx).value().to_string();
        let fp = self.file_input.read(cx).value().to_string();
        if !fp.trim().is_empty() {
            p.file_path = Some(fp);
        }
        let uri_raw = self.uri_input.read(cx).value().to_string();
        let uri_trimmed = uri_raw.trim();
        if !uri_trimmed.is_empty() {
            let same_uri = self.preserved_uri_raw.as_deref().map(str::trim) == Some(uri_trimmed);
            let auth_changed = self.original_auth.as_ref()
                .is_some_and(|(user, pass)| user != &p.username || pass != &p.password);
            p.uri = Some(if same_uri && auth_changed {
                sync_password_into_uri(uri_trimmed, &p.username, &p.password)
            } else {
                uri_trimmed.to_owned()
            });
        }
        p.tls_mode = self.tls_mode;
        p.environment = self.environment;
        p.read_only = self.read_only;
        if p.engine.is_service() {
            p.host = p.host.trim().to_owned();
            p.username = if p.engine == EngineKind::Kubernetes { String::new() } else { p.username.trim().to_owned() };
            p.database = p.database.trim().to_owned();
            p.read_only = true;
            p.uri = None;
            p.file_path = None;
            p.max_rows_per_page = p.max_rows_per_page.clamp(1, 500);
        }
        if p.engine == EngineKind::S3 {
            let region = self.region_input.read(cx).value();
            let region = match region.trim() {
                "" => "us-east-1",
                region => region,
            };
            p.host = match p.host.trim() {
                "" => format!("s3.{region}.amazonaws.com"),
                host => host.to_owned(),
            };
            p.database = p.database.trim().to_owned();
            p.username = p.username.trim().to_owned();
            p.uri = None;
            p.file_path = None;
            p.read_only = true;
            p.options.insert("region".into(), region.into());
            let prefix = self.prefix_input.read(cx).value();
            if prefix.is_empty() {
                p.options.remove("prefix");
            } else {
                p.options.insert("prefix".into(), prefix.to_string());
            }
        }
        p
    }

    pub fn validation_error(&self, profile: &ConnectionProfile, cx: &gpui::App) -> Option<&'static str> {
        if profile.engine != EngineKind::S3 && !profile.engine.is_service() {
            return None;
        }
        if profile.host.contains(['/', '@', '?', '#']) || profile.host.contains(char::is_whitespace) {
            return Some("Enter the endpoint host without a URL scheme or path.");
        }
        if profile.port == Some(0) || (profile.port.is_none() && !self.port_input.read(cx).value().trim().is_empty()) {
            return Some("Enter a port between 1 and 65535.");
        }
        if profile.tls_mode == TlsMode::Disable && !profile.host.eq_ignore_ascii_case("localhost")
            && !profile.host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        {
            return Some("Use HTTPS for remote endpoints. HTTP is available only on this computer.");
        }
        if profile.engine.is_service() {
            if profile.host.is_empty() {
                return Some("Enter the service host.");
            }
            if profile.database.is_empty() && profile.engine != EngineKind::Jenkins {
                return Some(if profile.engine == EngineKind::Kubernetes {
                    "Enter a namespace such as default."
                } else {
                    "Enter a virtual host such as /."
                });
            }
            if profile.engine != EngineKind::Kubernetes && profile.username.is_empty() != profile.password.is_empty() {
                return Some("Enter both credentials or leave both blank for anonymous access.");
            }
            return None;
        }
        if profile.database.is_empty() {
            return Some("Enter the bucket name.");
        }
        if profile.options.get("prefix").is_some_and(|prefix| prefix.len() > 1024) {
            return Some("Object prefixes must be 1024 bytes or shorter.");
        }
        if profile.options.get("region").is_none_or(|region| region.len() > 64
            || !region.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
            return Some("Enter a region such as us-east-1.");
        }
        if profile.username.is_empty() != profile.password.is_empty() {
            return Some("Enter both access keys or leave both blank for public access.");
        }
        None
    }
}

fn sync_password_into_uri(uri: &str, username: &str, password: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(uri.trim()) {
        let _ = parsed.set_username(username);
        if !password.is_empty() {
            let _ = parsed.set_password(Some(password));
        } else {
            let _ = parsed.set_password(None);
        }
        return parsed.to_string();
    }
    uri.to_string()
}

pub struct TableDesignerModalState {
    pub engine: EngineKind,
    pub draft: TableDesignerDraft,
    pub table_name_input: Entity<InputState>,
    pub new_col_name_input: Entity<InputState>,
    pub new_col_type_input: Entity<InputState>,
    pub new_col_nullable: bool,
    pub new_col_pk: bool,
}

impl TableDesignerModalState {
    pub fn new(engine: EngineKind, window: &mut Window, cx: &mut gpui::App) -> Self {
        let draft = TableDesignerDraft::sample(&engine);
        let name = draft.name.clone();
        Self {
            engine,
            draft,
            table_name_input: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            new_col_name_input: cx
                .new(|cx| InputState::new(window, cx).placeholder("column_name")),
            new_col_type_input: cx.new(|cx| InputState::new(window, cx).default_value("TEXT")),
            new_col_nullable: true,
            new_col_pk: false,
        }
    }

    pub fn add_column(&mut self, window: &mut Window, cx: &mut gpui::App) {
        let name = self.new_col_name_input.read(cx).value().trim().to_string();
        let dtype = self.new_col_type_input.read(cx).value().trim().to_string();
        if name.is_empty() || dtype.is_empty() {
            return;
        }
        self.draft.columns.push(ColumnInfo {
            name,
            data_type: dtype,
            nullable: self.new_col_nullable && !self.new_col_pk,
            default_value: None,
            is_primary_key: self.new_col_pk,
            is_unique: self.new_col_pk,
            auto_increment: false,
            comment: None,
        });
        self.new_col_name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    pub fn preview_ddl(&mut self, cx: &gpui::App) -> String {
        let tname = self.table_name_input.read(cx).value().trim().to_string();
        if !tname.is_empty() {
            self.draft.name = tname;
        }
        self.draft.build_create_table_sql(&self.engine)
    }
}

pub type EnginePickHandler = std::rc::Rc<dyn Fn(EngineKind, &mut Window, &mut gpui::App)>;

pub fn render_engine_pills(
    selected: &EngineKind,
    external_drivers: &[DriverManifest],
    theme: &ResolvedKoshTheme,
    cx: &gpui::App,
    on_pick: EnginePickHandler,
) -> impl gpui::IntoElement {
    let mut engines: Vec<EngineKind> = EngineKind::all_builtin().to_vec();
    for ext in external_drivers {
        engines.push(EngineKind::External(ext.id.clone()));
    }
    let pill_r = r_md(cx);
    h_flex().flex_wrap().gap_1p5().children(engines.into_iter().map(|eng| {
        let is_active = &eng == selected;
        let label = eng.display_name().to_string();
        let brand = engine_color(&eng);
        let icon = engine_icon(&eng);
        let id_str = format!("pick-eng-{}", eng.id());
        let cb = on_pick.clone();
        let eng_clone = eng.clone();
        h_flex()
            .id(gpui::SharedString::from(id_str))
            .h(px(26.0))
            .px_2p5()
            .gap_1p5()
            .items_center()
            .rounded(pill_r)
            .border_1()
            .cursor_pointer()
            .bg(if is_active {
                brand.opacity(0.18)
            } else {
                theme.bg_surface
            })
            .border_color(if is_active { brand } else { theme.border })
            .text_size(rems(0.84))
            .font_weight(if is_active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .text_color(if is_active {
                theme.text_primary
            } else {
                theme.text_secondary
            })
            .when(!is_active, |d| {
                d.hover(|s| {
                    s.bg(theme.bg_header)
                        .border_color(brand.opacity(0.55))
                        .text_color(theme.text_primary)
                })
            })
            .on_click(move |_, window, cx| cb(eng_clone.clone(), window, cx))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .text_color(brand)
                    .child(Icon::new(icon).size(px(14.0))),
            )
            .child(div().line_height(rems(1.0)).child(label))
    }))
}

pub fn modal_backdrop(
    on_dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
    child: impl gpui::IntoElement,
) -> impl gpui::IntoElement {
    div()
        .id("kosh-modal-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .p_3()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::Hsla {
            h: 0.0,
            s: 0.0,
            l: 0.0,
            a: 0.44,
        })
        .on_mouse_down(gpui::MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            on_dismiss(ev, window, cx);
        })
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(child)
}

#[derive(gpui::IntoElement)]
struct ModalCard {
    bg: gpui::Hsla,
    border: gpui::Hsla,
    width: f32,
    content: gpui::AnyElement,
}

impl gpui::RenderOnce for ModalCard {
    fn render(self, window: &mut Window, cx: &mut gpui::App) -> impl gpui::IntoElement {
        use ui_components::ActiveTheme as _;
        let radius = crate::theme_and_preferences_bridge::r_lg(cx);
        let vp = window.viewport_size();
        let card_w = px(self.width).min((vp.width - px(24.0)).max(px(280.0)));
        let card_max_h = px(680.0).min((vp.height - px(28.0)).max(px(240.0)));
        v_flex()
            .id("kosh-modal-card")
            .tab_group()
            .relative()
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .text_color(cx.theme().foreground)
            .w(card_w)
            .max_h(card_max_h)
            .overflow_hidden()
            .p_4()
            .gap_3()
            .rounded(radius)
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                gpui::canvas(
                    |bounds, _, cx| {
                        let mut region = cx
                            .try_global::<ui_components::dock::FocusedPanelRegion>()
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
            .child(self.content)
    }
}

pub fn modal_card(
    bg: gpui::Hsla,
    border: gpui::Hsla,
    width: f32,
    content: impl gpui::IntoElement,
) -> impl gpui::IntoElement {
    ModalCard {
        bg,
        border,
        width,
        content: content.into_any_element(),
    }
}
