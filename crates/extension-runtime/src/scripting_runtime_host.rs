use anyhow::{Context, Result};
use directories::ProjectDirs;
use driver_plugin_sdk::DriverManifest;
use parking_lot::Mutex;
use rhai::{Dynamic, Engine, EvalAltResult, Map, Module, Scope};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::extension_manifest::{
    CustomCommand, ExtensionManifest, ExtensionSnippet, LoadedExtension, UiPreferences,
};
use crate::theme_catalog::KoshThemeSpec;

#[derive(Default, Clone)]
struct SharedExtensionState {
    themes: Vec<KoshThemeSpec>,
    snippets: Vec<ExtensionSnippet>,
    commands: Vec<CustomCommand>,
    drivers: Vec<DriverManifest>,
    logs: std::collections::VecDeque<String>,
    logs_written: usize,
    load_issue: Option<String>,
    registration_bytes: usize,
    ui_overrides: Option<UiPreferences>,
}

impl SharedExtensionState {
    fn report_issue(&mut self, message: &str) {
        self.log(message);
        if self.load_issue.is_none() {
            self.load_issue = self.logs.back().cloned();
        }
    }

    fn log(&mut self, message: &str) {
        if self.logs.len() == 256 {
            self.logs.pop_front();
        }
        let end = message.floor_char_boundary(1024);
        self.logs.push_back(message[..end].to_owned());
        self.logs_written = self.logs_written.saturating_add(1);
    }

    fn reserve_registration(
        &mut self,
        fields: &[&str],
    ) -> std::result::Result<(), Box<EvalAltResult>> {
        // Account for the registration itself as well as the strings. A short
        // script can otherwise retain an unbounded number of copies in a loop.
        let cost = 256 + fields.iter().map(|s| s.len()).sum::<usize>();
        if self.registration_bytes + cost > 1024 * 1024 {
            return Err("Script registrations exceed 1 MiB".into());
        }
        self.registration_bytes += cost;
        Ok(())
    }
}

/// Hosts declarative packages, bounded Rhai scripts and trusted native driver manifests.
pub struct ExtensionHost {
    engine: Mutex<Option<Engine>>,
    changes: Mutex<()>,
    extensions_dir: PathBuf,
    config_dir: PathBuf,
    loaded: Mutex<Vec<LoadedExtension>>,
    state: Arc<Mutex<SharedExtensionState>>,
}

impl ExtensionHost {
    pub fn new() -> Result<Self> {
        let dirs = ProjectDirs::from("cd", "kosh", "Kosh")
            .context("Could not determine OS application config directory")?;
        let config_dir = dirs.config_dir().to_path_buf();
        migrate_legacy_config_if_needed(&config_dir);
        let extensions_dir = config_dir.join("extensions");
        Self::with_dirs(config_dir, extensions_dir)
    }

    pub fn with_dirs(config_dir: PathBuf, extensions_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&config_dir)?;
        fs::create_dir_all(&extensions_dir)?;
        let state = Arc::new(Mutex::new(SharedExtensionState::default()));
        let host = Self {
            engine: Mutex::new(None),
            changes: Mutex::new(()),
            extensions_dir,
            config_dir,
            loaded: Mutex::new(Vec::new()),
            state,
        };
        host.reload_all()?;
        Ok(host)
    }

    /// Build a strictly bounded pure-Rust Rhai VM with operation, depth, string, array, and map caps.
    fn create_sandboxed_engine(state: Arc<Mutex<SharedExtensionState>>) -> Engine {
        let mut engine = Engine::new();
        engine.set_max_operations(100_000);
        engine.set_max_expr_depths(32, 32);
        engine.set_max_string_size(1024 * 1024);
        engine.set_max_array_size(4096);
        engine.set_max_map_size(1024);

        let mut module = Module::new();
        module.set_native_fn("version", || {
            Ok(option_env!("KOSH_VERSION")
                .filter(|v| !v.is_empty())
                .unwrap_or(env!("CARGO_PKG_VERSION"))
                .to_string())
        });

        let state_log = state.clone();
        module.set_native_fn("log", move |msg: &str| {
            state_log.lock().log(msg);
            Ok(())
        });

        let state_theme = state.clone();
        module.set_native_fn("register_theme", move |tbl: Map| {
            let mut spec = KoshThemeSpec::darcula();
            if let Some(b) = tbl.get("is_dark").and_then(|v| v.as_bool().ok()) {
                spec.is_dark = b;
            }
            apply_str_field(&tbl, "id", &mut spec.id);
            apply_str_field(&tbl, "name", &mut spec.name);
            apply_str_field(&tbl, "author", &mut spec.author);
            apply_str_field(&tbl, "bg_base", &mut spec.bg_base);
            apply_str_field(&tbl, "bg_sidebar", &mut spec.bg_sidebar);
            apply_str_field(&tbl, "bg_surface", &mut spec.bg_surface);
            apply_str_field(&tbl, "bg_elevated", &mut spec.bg_elevated);
            apply_str_field(&tbl, "bg_header", &mut spec.bg_header);
            apply_str_field(&tbl, "bg_row_alt", &mut spec.bg_row_alt);
            apply_str_field(&tbl, "border", &mut spec.border);
            apply_str_field(&tbl, "accent", &mut spec.accent);
            apply_str_field(&tbl, "accent_muted", &mut spec.accent_muted);
            apply_str_field(&tbl, "text_primary", &mut spec.text_primary);
            apply_str_field(&tbl, "text_secondary", &mut spec.text_secondary);
            apply_str_field(&tbl, "text_muted", &mut spec.text_muted);
            apply_str_field(&tbl, "selection_bg", &mut spec.selection_bg);
            apply_str_field(&tbl, "selection_border", &mut spec.selection_border);
            apply_str_field(&tbl, "modified_cell_bg", &mut spec.modified_cell_bg);
            apply_str_field(&tbl, "deleted_row_bg", &mut spec.deleted_row_bg);
            apply_str_field(&tbl, "inserted_row_bg", &mut spec.inserted_row_bg);
            apply_str_field(&tbl, "null_badge_bg", &mut spec.null_badge_bg);
            apply_str_field(&tbl, "success", &mut spec.success);
            apply_str_field(&tbl, "warning", &mut spec.warning);
            apply_str_field(&tbl, "danger", &mut spec.danger);

            let mut guard = state_theme.lock();
            let encoded = serde_json::to_string(&spec).map_err(|e| e.to_string())?;
            guard.reserve_registration(&[&encoded])?;
            if let Some(existing) = guard.themes.iter_mut().find(|t| t.id == spec.id) {
                *existing = spec;
            } else {
                guard.themes.push(spec);
            }
            Ok(())
        });

        let state_snip = state.clone();
        module.set_native_fn("register_snippet", move |dialect: &str, tbl: Map| {
            let trigger = required_str(&tbl, "trigger")?;
            let label = required_str(&tbl, "label")?;
            let body = required_str(&tbl, "body")?;
            let mut state = state_snip.lock();
            state.reserve_registration(&[dialect, &trigger, &label, &body])?;
            state.snippets.push(ExtensionSnippet {
                dialect: dialect.to_string(),
                trigger,
                label,
                body,
            });
            Ok(())
        });

        let state_cmd = state.clone();
        module.set_native_fn("register_command", move |tbl: Map| {
            let id = required_str(&tbl, "id")?;
            let title = required_str(&tbl, "title")?;
            let category =
                optional_str(&tbl, "category").unwrap_or_else(|| "Extension".to_string());
            let sql_template = optional_str(&tbl, "sql_template");
            let mut state = state_cmd.lock();
            state.reserve_registration(&[
                &id,
                &title,
                &category,
                sql_template.as_deref().unwrap_or(""),
            ])?;
            state.commands.push(CustomCommand {
                id,
                title,
                category,
                sql_template,
                has_script_handler: false,
            });
            Ok(())
        });

        let state_ui = state;
        module.set_native_fn("ui_set_defaults", move |tbl: Map| {
            let mut prefs = UiPreferences::default();
            if let Some(t) = optional_str(&tbl, "theme") {
                prefs.active_theme_id = t;
            }
            if let Some(fs) = numeric_f32(&tbl, "font_size") {
                prefs.editor_font_size = fs.clamp(10.0, 24.0);
            }
            if let Some(rh) = numeric_f32(&tbl, "row_height") {
                prefs.grid_row_height = rh.clamp(22.0, 48.0);
            }
            if let Some(ps) = tbl.get("page_size").and_then(|v| v.as_int().ok()) {
                prefs.page_size = (ps.max(1) as usize).clamp(50, 5000);
            }
            state_ui.lock().ui_overrides = Some(prefs);
            Ok(())
        });

        let module_shared: rhai::Shared<Module> = module.into();
        engine.register_static_module("kosh", module_shared.clone());
        engine.register_static_module("dbsutra", module_shared);
        engine
    }

    pub fn extensions_dir(&self) -> &Path {
        &self.extensions_dir
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn reload_all(&self) -> Result<()> {
        let _change = self.changes.lock();
        self.reload()
    }

    fn reload(&self) -> Result<()> {
        self.reload_using(None)
    }

    fn reload_using(&self, override_disabled: Option<std::collections::BTreeSet<String>>) -> Result<()> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.extensions_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && !entry.file_name().to_string_lossy().starts_with('.')
            {
                paths.push(entry.path());
            }
        }
        paths.sort();
        let mut engine = self.engine.lock();
        *engine = None;
        {
            let mut st = self.state.lock();
            st.themes = KoshThemeSpec::builtins();
            st.snippets.clear();
            st.commands.clear();
            st.drivers.clear();
            st.logs.clear();
            st.logs_written = 0;
            st.load_issue = None;
            st.registration_bytes = 0;
            st.ui_overrides = None;
        }

        let disabled = override_disabled.unwrap_or_else(|| {
            crate::shell::disabled(&self.config_dir).unwrap_or_else(|err| {
                self.state.lock().report_issue(&format!("Cannot read feature settings: {err}"));
                crate::shell::BUILTINS.into_iter().map(String::from).collect()
            })
        });
        let mut loaded_list = crate::shell::defaults(&disabled);
        let mut pending = Vec::new();

        for dir in paths {
            if !dir.join("extension.toml").exists() {
                continue;
            }
            let manifest = match read_manifest(&dir) {
                Ok(m) => m,
                Err(err) => {
                    self.state
                        .lock()
                        .report_issue(&format!("Cannot load {}: {err}", dir.display()));
                    continue;
                }
            };
            pending.push((dir, manifest));
        }
        // Resolve consumers before drivers, regardless of directory names.
        pending.sort_by_key(|(_, m)| m.kind == crate::ExtensionKind::Driver || m.driver.is_some());
        for (dir, manifest) in pending {
            if loaded_list.iter().any(|ext| ext.manifest.id == manifest.id) {
                self.state
                    .lock()
                    .report_issue(&format!("Duplicate extension ID {}", manifest.id));
                continue;
            }
            let status = if !manifest.enabled {
                "Disabled".into()
            } else if manifest.driver.as_ref().is_some_and(|d|
                self.state.lock().drivers.iter().any(|other| d.id == other.id)) {
                let message = format!("{} failed: duplicate driver ID", manifest.id);
                self.state.lock().report_issue(&message);
                message
            } else if let Err(err) = crate::shell::check_driver(&manifest, &loaded_list)
                .and_then(|_| self.activate(&dir, &manifest, &mut engine)) {
                let message = format!("{} failed: {err}", manifest.id);
                self.state.lock().report_issue(&message);
                message
            } else {
                "Active".into()
            };
            loaded_list.push(LoadedExtension {
                manifest,
                root_dir: Some(dir),
                status,
                is_builtin: false,
            });
        }
        *self.loaded.lock() = loaded_list;
        Ok(())
    }

    fn activate(
        &self,
        dir: &Path,
        manifest: &ExtensionManifest,
        engine: &mut Option<Engine>,
    ) -> Result<()> {
        let theme = manifest
            .theme_file
            .as_deref()
            .map(|name| -> Result<KoshThemeSpec> {
                Ok(serde_json::from_str(&read_asset(dir, name)?)?)
            })
            .transpose()?;
        if let Some(name) = &manifest.entry_script {
            let code = read_asset(dir, name)?;
            let runtime =
                engine.get_or_insert_with(|| Self::create_sandboxed_engine(self.state.clone()));
            // A failing script must not leave partial registrations in the workspace.
            let before = self.state.lock().clone();
            if let Err(err) = runtime.run_with_scope(&mut Scope::new(), &code) {
                *self.state.lock() = before;
                anyhow::bail!("Script error: {err}");
            }
        }
        if let Some(spec) = theme {
            self.register_or_replace_theme(spec);
        }
        let mut state = self.state.lock();
        state.snippets.extend_from_slice(&manifest.snippets);
        state.drivers.extend(manifest.driver.iter().cloned());
        Ok(())
    }

    pub fn eval_script(&self, script: &str) -> Result<String> {
        let mut guard = self.engine.lock();
        let engine = guard.get_or_insert_with(|| Self::create_sandboxed_engine(self.state.clone()));
        let before_logs = self.state.lock().logs_written;
        let mut scope = Scope::new();
        let val: Dynamic = engine
            .eval_with_scope::<Dynamic>(&mut scope, script)
            .map_err(|e| anyhow::anyhow!("Rhai execution error: {e}"))?;
        let after_logs = {
            let state = self.state.lock();
            let new = state.logs_written.saturating_sub(before_logs);
            state
                .logs
                .iter()
                .skip(state.logs.len().saturating_sub(new))
                .cloned()
                .collect::<Vec<_>>()
        };

        let mut out = Vec::new();
        out.extend(after_logs);
        if !val.is_unit() {
            out.push(val.to_string());
        }
        if out.is_empty() {
            out.push("Rhai script evaluated cleanly ()".to_string());
        }
        Ok(out.join("\n"))
    }

    pub fn themes(&self) -> Vec<KoshThemeSpec> {
        self.state.lock().themes.clone()
    }

    pub fn theme_by_id(&self, id: &str) -> KoshThemeSpec {
        let canonical = KoshThemeSpec::canonical_id(id);
        let guard = self.state.lock();
        guard
            .themes
            .iter()
            .find(|t| t.id == id)
            .or_else(|| guard.themes.iter().find(|t| t.id == canonical))
            .cloned()
            .unwrap_or_else(KoshThemeSpec::modern_dark)
    }

    pub fn snippets_for_autocomplete(&self) -> Vec<(String, String, String)> {
        self.state
            .lock()
            .snippets
            .iter()
            .map(|s| (s.trigger.clone(), s.label.clone(), s.body.clone()))
            .collect()
    }

    pub fn commands(&self) -> Vec<CustomCommand> {
        self.state.lock().commands.clone()
    }

    pub fn external_drivers(&self) -> Vec<DriverManifest> {
        self.state.lock().drivers.clone()
    }

    /// Resolve the runtime driver ID, which may differ from the package ID.
    /// Activation already checked both sides of the host declaration.
    pub fn driver_packages(&self, driver_id: &str) -> Option<(String, String)> {
        let loaded = self.loaded.lock();
        let ext = loaded.iter().find(|e| e.status == "Active"
            && e.manifest.driver.as_ref().is_some_and(|d| d.id == driver_id))?;
        let host = ext.manifest.contributes.requires_extension.as_deref().unwrap_or(crate::shell::DB_CLIENT);
        Some((ext.manifest.id.clone(), host.into()))
    }

    pub fn active(&self, id: &str) -> bool {
        self.loaded.lock().iter().any(|e| e.manifest.id == id && e.status == "Active")
    }

    pub fn loaded_extensions(&self) -> Vec<LoadedExtension> {
        self.loaded.lock().clone()
    }

    pub fn load_issue(&self) -> Option<String> {
        self.state.lock().load_issue.clone()
    }

    pub fn logs(&self) -> Vec<String> {
        self.state.lock().logs.iter().cloned().collect()
    }

    pub fn install_sql_essentials(&self) -> Result<()> {
        let source = include_str!("../../../packaging/extensions/sql-essentials/extension.toml");
        let manifest: ExtensionManifest = toml::from_str(source)?;
        anyhow::ensure!(
            manifest.id == "sql-essentials"
                && manifest.driver.is_none()
                && manifest.entry_script.is_none()
                && manifest.theme_file.is_none(),
            "Expected a snippets-only pack"
        );
        let _guard = self.changes.lock();
        let stage = tempfile::tempdir_in(&self.extensions_dir)?;
        fs::write(stage.path().join("extension.toml"), source)?;
        self.commit_install(stage, &manifest, "sql-essentials")
    }

    fn extension_dir(&self, id: &str) -> Result<PathBuf> {
        let dir = self
            .loaded
            .lock()
            .iter()
            .find(|e| e.manifest.id == id)
            .and_then(|e| e.root_dir.clone())
            .context("Extension is not installed")?;
        anyhow::ensure!(
            dir.parent() == Some(self.extensions_dir.as_path())
                && dir.symlink_metadata()?.is_dir()
                && read_manifest(&dir)?.id == id,
            "Extension changed on disk. Reload before continuing."
        );
        Ok(dir)
    }

    fn feature_lock(&self, name: &str) -> Result<fs::File> {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.config_dir.join(name))
            .context("Could not open the extension settings lock")
    }

    /// Hold the returned handle through driver setup, use and disconnect.
    /// Recheck policy under the lock since another desktop may have changed it.
    pub fn acquire_database_client(&self) -> Result<fs::File> {
        let file = self.feature_lock("database-client.lock")?;
        file.try_lock_shared().context("Database Client settings are changing. Try again.")?;
        anyhow::ensure!(
            self.active(crate::shell::DB_CLIENT)
                && !crate::shell::disabled(&self.config_dir)?.contains(crate::shell::DB_CLIENT),
            "Database Client is disabled. Reload extensions and enable Database Client first."
        );
        Ok(file)
    }

    fn package_lock(&self, id: &str) -> Result<fs::File> {
        let slug = extension_slug(id)?;
        self.feature_lock(&format!("package-{slug}.lock"))
    }

    fn exclusive_package_lock(&self, id: &str) -> Result<fs::File> {
        let file = self.package_lock(id)?;
        file.try_lock().context("Disconnect sessions using this package in all windows first.")?;
        Ok(file)
    }

    /// A driver and its host may be managed from another desktop. Check each
    /// manifest after locking to reject a stale enabled state or changed host.
    pub fn acquire_driver_packages(&self, driver: &str) -> Result<Vec<fs::File>> {
        let (package, host) = self.driver_packages(driver).context("Driver is not enabled")?;
        let mut files = Vec::with_capacity(2);
        for id in [&package, &host] {
            if id == crate::shell::DB_CLIENT {
                files.push(self.acquire_database_client()?);
                continue;
            }
            let file = self.package_lock(id)?;
            file.try_lock_shared().context("Driver settings are changing. Try again.")?;
            let current = read_manifest(&self.extension_dir(id)?)?;
            let loaded = self.loaded.lock();
            let expected = loaded.iter().find(|e| e.manifest.id == *id && e.status == "Active")
                .context("Reload extensions before connecting")?;
            anyhow::ensure!(
                current.enabled && serde_json::to_value(&current)? == serde_json::to_value(&expected.manifest)?,
                "Driver settings changed. Reload extensions before connecting."
            );
            files.push(file);
        }
        Ok(files)
    }

    pub fn set_extension_enabled(&self, ext_id: &str, enabled: bool) -> Result<()> {
        let _guard = self.changes.lock();
        if crate::shell::BUILTINS.contains(&ext_id) {
            // The state file is atomically replaced. Lock a stable sibling
            // across read, validation and publish so two desktops cannot
            // overwrite each other's changes to the MCP launch policy.
            let policy_lock = self.feature_lock("disabled-features.lock")?;
            policy_lock.try_lock().context(
                "Could not lock extension settings. Retry after the other window finishes saving.",
            )?;
            let _exclusive = if ext_id == crate::shell::DB_CLIENT && !enabled {
                let lock = self.feature_lock("database-client.lock")?;
                lock.try_lock().context(
                    "Disconnect sessions and finish driver installs in all windows before disabling Database Client.",
                )?;
                Some(lock)
            } else {
                None
            };
            let path = self.config_dir.join(crate::shell::STATE_FILE);
            let mut disabled = crate::shell::disabled(&self.config_dir)?;
            if enabled { disabled.remove(ext_id); } else { disabled.insert(ext_id.into()); }
            let bytes = serde_json::to_vec(&disabled)?;
            // A separate stdio process reads this file as its authorization
            // gate. Publish the new policy only after validating activation.
            self.reload_using(Some(disabled))?;
            if let Err(err) = self.check_loaded(ext_id, enabled).and_then(|_| write_file(&path, &bytes)) {
                self.reload().context("Could not restore the previous extension state")?;
                return Err(err);
            }
            return Ok(());
        }
        let _exclusive = self.exclusive_package_lock(ext_id)?;
        let dir = self.extension_dir(ext_id)?;
        let path = dir.join("extension.toml");
        let original = read_asset(&dir, "extension.toml")?;
        let mut doc: toml::Table = toml::from_str(&original)?;
        doc.insert("enabled".into(), toml::Value::Boolean(enabled));
        write_file(&path, toml::to_string_pretty(&doc)?.as_bytes())?;
        if let Err(error) = self
            .reload()
            .and_then(|_| self.check_loaded(ext_id, enabled))
        {
            write_file(&path, original.as_bytes())?;
            self.reload()?;
            return Err(error);
        }
        Ok(())
    }

    pub fn load_preferences(&self) -> UiPreferences {
        let path = self.config_dir.join("preferences.json");
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(mut prefs) = serde_json::from_str::<UiPreferences>(&raw)
        {
            if !prefs.fonts_customized {
                prefs.ui_font_family = "IBM Plex Sans".to_string();
                prefs.mono_font_family = "Lilex".to_string();
                if prefs.ui_font_size < 13.6 {
                    prefs.ui_font_size = 14.0;
                }
                if prefs.editor_font_size < 13.8 {
                    prefs.editor_font_size = 14.0;
                }
            }
            if prefs.ui_font_family.trim().is_empty() {
                prefs.ui_font_family = "IBM Plex Sans".to_string();
            }
            if prefs.mono_font_family.trim().is_empty()
                || (!prefs.fonts_customized
                    && matches!(
                        prefs.mono_font_family.as_str(),
                        "Menlo" | "Consolas" | "DejaVu Sans Mono" | "SF Mono" | "Cascadia Code"
                    ))
            {
                prefs.mono_font_family = "Lilex".to_string();
            }
            if prefs.ui_scale <= 0.1 {
                prefs.ui_scale = 1.0;
            }
            return prefs;
        }
        self.state.lock().ui_overrides.clone().unwrap_or_default()
    }

    pub fn save_preferences(&self, prefs: &UiPreferences) -> Result<()> {
        let path = self.config_dir.join("preferences.json");
        write_file(&path, &serde_json::to_vec_pretty(prefs)?)?;
        Ok(())
    }

    pub fn load_keymap(&self) -> crate::KeymapConfig {
        let path = self.config_dir.join("keymap.json");
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(mut km) = serde_json::from_str::<crate::KeymapConfig>(&raw)
        {
            km.ensure_defaults();
            if km.sanitize()
                && let Ok(pretty) = serde_json::to_string_pretty(&km)
            {
                let _ = fs::write(&path, pretty);
            }
            return km;
        }
        crate::KeymapConfig::default()
    }

    pub fn save_keymap(&self, keymap: &crate::KeymapConfig) -> Result<()> {
        let path = self.config_dir.join("keymap.json");
        write_file(&path, &serde_json::to_vec_pretty(keymap)?)?;
        Ok(())
    }

    pub fn save_custom_theme(&self, spec: &KoshThemeSpec) -> Result<PathBuf> {
        let _guard = self.changes.lock();
        extension_slug(&spec.id)?;
        let slug = spec.id.replace('.', "-");
        let folder = format!("theme-{slug}");
        let dir = self.extensions_dir.join(&folder);

        let manifest = ExtensionManifest {
            id: format!("kosh.theme.{slug}"),
            name: spec.name.clone(),
            version: "1.0.0".to_string(),
            author: spec.author.clone(),
            description: "Custom theme created in Kosh Theme Studio.".to_string(),
            kind: crate::extension_manifest::ExtensionKind::Theme,
            enabled: true,
            entry_script: None,
            theme_file: Some("theme.json".to_string()),
            driver: None,
            contributes: Default::default(),
            snippets: Vec::new(),
        };
        extension_slug(&manifest.id)?;
        let theme = serde_json::to_vec_pretty(spec)?;
        let config = toml::to_string_pretty(&manifest)?;
        anyhow::ensure!(
            theme.len() <= 1024 * 1024 && config.len() <= 1024 * 1024,
            "Theme is too large"
        );
        if dir.try_exists()? {
            anyhow::ensure!(
                self.extension_dir(&manifest.id)? == dir,
                "Theme folder belongs to another extension"
            );
            let previous = read_asset(&dir, "theme.json")?;
            let old_spec: KoshThemeSpec = serde_json::from_str(&previous)?;
            anyhow::ensure!(
                old_spec.id == spec.id,
                "Another theme already uses this folder"
            );
            let previous_config = read_asset(&dir, "extension.toml")?;
            write_file(&dir.join("theme.json"), &theme)?;
            if let Err(error) = write_file(&dir.join("extension.toml"), config.as_bytes())
                .and_then(|_| self.reload())
                .and_then(|_| self.check_loaded(&manifest.id, true))
            {
                write_file(&dir.join("theme.json"), previous.as_bytes())?;
                write_file(&dir.join("extension.toml"), previous_config.as_bytes())?;
                self.reload()?;
                return Err(error);
            }
        } else {
            let stage = tempfile::tempdir_in(&self.extensions_dir)?;
            fs::write(stage.path().join("extension.toml"), config)?;
            fs::write(stage.path().join("theme.json"), theme)?;
            self.commit_install(stage, &manifest, &folder)?;
        }
        Ok(dir)
    }

    /// Creates a ready-to-edit Kosh extension directory (`extension.toml` + `init.rhai` + `README.md`)
    /// so contributors and users can build new themes, snippets, commands, or driver wrappers with zero setup.
    pub fn create_extension_scaffold(
        &self,
        id: &str,
        name: &str,
        author: &str,
        kind: crate::extension_manifest::ExtensionKind,
    ) -> Result<PathBuf> {
        let _guard = self.changes.lock();
        let id = id.trim();
        let name = name.trim();
        anyhow::ensure!(
            !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control),
            "Use a short single-line extension name"
        );
        let slug = extension_slug(id)?;
        let dir = self.extensions_dir.join(&slug);
        let stage = tempfile::tempdir_in(&self.extensions_dir)?;
        let manifest = ExtensionManifest {
            id: id.trim().to_string(),
            name: name.trim().to_string(),
            version: "0.1.0".to_string(),
            author: author.trim().to_string(),
            description: format!("Custom {} extension built for Kosh.", kind.label()),
            kind,
            enabled: true,
            entry_script: Some("init.rhai".to_string()),
            theme_file: None,
            driver: None,
            contributes: Default::default(),
            snippets: Vec::new(),
        };
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        let rhai = format!(
            "// {name} — Kosh extension\n\
             kosh::log(\"Loaded extension: {id}\");\n\n\
             kosh::register_snippet(\"sql\", #{{\n\
             \x20   trigger: \"active_queries\",\n\
             \x20   label: \"active_queries (Custom Snippet from {escaped})\",\n\
             \x20   body: \"SELECT 1;\"\n\
             }});\n\n\
             kosh::register_command(#{{\n\
             \x20   id: \"ext.{slug}.sample\",\n\
             \x20   title: \"{escaped}: Insert Sample Query\",\n\
             \x20   category: \"Extensions\",\n\
             \x20   sql_template: \"-- Generated by {escaped}\\nSELECT current_timestamp;\"\n\
             }});\n"
        );
        let readme = format!(
            "# {name}\n\n\
             Kosh extension (`extension.toml` + sandboxed pure-Rust `init.rhai`).\n\n\
             - **ID**: `{id}`\n\
             - **Docs**: https://kosh.cc.cd/\n\
             - Edit `init.rhai` and click **Reload** inside Kosh to apply immediately with zero restart.\n"
        );
        fs::write(
            stage.path().join("extension.toml"),
            toml::to_string_pretty(&manifest)?,
        )?;
        fs::write(stage.path().join("init.rhai"), rhai)?;
        fs::write(stage.path().join("README.md"), readme)?;
        self.commit_install(stage, &manifest, &slug)?;
        Ok(dir)
    }

    /// Validates and installs an extension directory containing `extension.toml` into Kosh's extensions directory.
    pub fn install_extension_from_folder(&self, src_dir: &Path) -> Result<ExtensionManifest> {
        let _guard = self.changes.lock();
        self.install_folder(src_dir, false)
    }

    /// A GitHub reference is mutable. It can supply data, never permission to execute code.
    pub fn install_remote_data(&self, src_dir: &Path) -> Result<ExtensionManifest> {
        let _guard = self.changes.lock();
        self.install_folder(src_dir, true)
    }

    fn install_folder(&self, src_dir: &Path, remote: bool) -> Result<ExtensionManifest> {
        let src = src_dir.canonicalize()?;
        let root = self.extensions_dir.canonicalize()?;
        anyhow::ensure!(
            !root.starts_with(&src) && !src.starts_with(&root),
            "Select an extension outside the installed extensions folder"
        );
        let manifest = read_manifest(&src)?;
        let slug = extension_slug(&manifest.id)?;
        let stage = tempfile::tempdir_in(&self.extensions_dir)?;
        copy_dir_recursive(&src, stage.path(), 0, &mut CopyBudget::default())?;
        let staged = read_manifest(stage.path())?;
        anyhow::ensure!(
            staged.id == manifest.id,
            "Extension changed during installation"
        );
        if remote {
            anyhow::ensure!(
                staged.entry_script.is_none()
                    && staged.driver.is_none()
                    && staged.contributes.is_empty()
                    && matches!(
                        staged.kind,
                        crate::ExtensionKind::Theme | crate::ExtensionKind::DialectPack
                    )
                    && (staged.theme_file.is_some() || !staged.snippets.is_empty()),
                "GitHub installs support themes and snippets only. Review scripts or drivers before installing from a trusted local folder."
            );
        }
        crate::shell::check_driver(&staged, &self.loaded.lock())?;
        self.commit_install(stage, &staged, &slug)?;
        Ok(staged)
    }

    fn check_loaded(&self, id: &str, enabled: bool) -> Result<()> {
        let loaded = self.loaded.lock();
        let ext = loaded
            .iter()
            .find(|e| e.manifest.id == id)
            .context("Extension did not load")?;
        let expected = if enabled { "Active" } else { "Disabled" };
        anyhow::ensure!(ext.status == expected, "{}", ext.status);
        Ok(())
    }

    fn commit_install(
        &self,
        stage: tempfile::TempDir,
        manifest: &ExtensionManifest,
        slug: &str,
    ) -> Result<()> {
        let dest = self.extensions_dir.join(slug);
        anyhow::ensure!(
            !dest.try_exists()?
                && !self
                    .loaded
                    .lock()
                    .iter()
                    .any(|e| e.manifest.id == manifest.id),
            "Extension is already installed. Remove it before reinstalling."
        );
        fs::rename(stage.path(), &dest)?;
        if let Err(error) = self
            .reload()
            .and_then(|_| self.check_loaded(&manifest.id, manifest.enabled))
        {
            fs::rename(&dest, stage.path())?;
            self.reload()?;
            return Err(error);
        }
        Ok(())
    }

    pub fn remove_extension(&self, ext_id: &str) -> Result<()> {
        let _guard = self.changes.lock();
        let _exclusive = self.exclusive_package_lock(ext_id)?;
        let dir = self.extension_dir(ext_id)?;
        let stage = tempfile::tempdir_in(&self.extensions_dir)?;
        let backup = stage.path().join("removed");
        fs::rename(&dir, &backup)?;
        if let Err(error) = self.reload() {
            fs::rename(backup, dir)?;
            self.reload()?;
            return Err(error);
        }
        stage.close()?;
        Ok(())
    }

    fn register_or_replace_theme(&self, spec: KoshThemeSpec) {
        let mut guard = self.state.lock();
        if let Some(existing) = guard.themes.iter_mut().find(|t| t.id == spec.id) {
            *existing = spec;
        } else {
            guard.themes.push(spec);
        }
    }
}

fn optional_str(tbl: &Map, key: &str) -> Option<String> {
    tbl.get(key)
        .and_then(|v| v.clone().into_immutable_string().ok())
        .map(|s| s.to_string())
}

fn required_str(tbl: &Map, key: &str) -> std::result::Result<String, Box<EvalAltResult>> {
    optional_str(tbl, key).ok_or_else(|| format!("missing string field '{key}'").into())
}

fn apply_str_field(tbl: &Map, key: &str, dest: &mut String) {
    if let Some(v) = optional_str(tbl, key) {
        *dest = v;
    }
}

fn numeric_f32(tbl: &Map, key: &str) -> Option<f32> {
    let val = tbl.get(key)?;
    val.as_float()
        .ok()
        .map(|f| f as f32)
        .or_else(|| val.as_int().ok().map(|i| i as f32))
}

pub(crate) fn extension_slug(id: &str) -> Result<String> {
    anyhow::ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && id.bytes().any(|b| b.is_ascii_alphanumeric()),
        "Invalid extension ID"
    );
    Ok(id.to_ascii_lowercase().replace('.', "-"))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("Missing directory")?)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

fn read_manifest(dir: &Path) -> Result<ExtensionManifest> {
    let raw = read_asset(dir, "extension.toml")?;
    let manifest: ExtensionManifest = toml::from_str(&raw).context("Invalid extension.toml")?;
    let slug = extension_slug(&manifest.id)?;
    anyhow::ensure!(!crate::shell::BUILTINS.iter().any(|id| id.replace('.', "-") == slug), "Reserved extension ID");
    manifest.contributes.validate(&manifest)?;
    if manifest.id == "sql-essentials" {
        let shipped = include_str!("../../../packaging/extensions/sql-essentials/extension.toml");
        let mut doc: toml::Table = toml::from_str(&raw)?;
        doc.insert("enabled".into(), true.into());
        anyhow::ensure!(
            doc == toml::from_str::<toml::Table>(shipped)?,
            "SQL Essentials differs from the built-in pack"
        );
    }
    Ok(manifest)
}

fn read_asset(dir: &Path, name: &str) -> Result<String> {
    use std::io::Read;
    let mut path = dir.to_path_buf();
    for part in Path::new(name).components() {
        match part {
            std::path::Component::Normal(segment) => path.push(segment),
            std::path::Component::CurDir => continue,
            _ => anyhow::bail!("Expected a relative extension asset path"),
        }
        anyhow::ensure!(
            !path.symlink_metadata()?.is_symlink(),
            "Linked extension assets are unsupported"
        );
    }
    anyhow::ensure!(path.is_file(), "Missing extension asset");
    let mut data = String::new();
    fs::File::open(path)?
        .take(1024 * 1024 + 1)
        .read_to_string(&mut data)?;
    anyhow::ensure!(data.len() <= 1024 * 1024, "Extension asset exceeds 1 MiB");
    Ok(data)
}

#[derive(Default)]
struct CopyBudget {
    bytes: u64,
    files: usize,
}

fn copy_dir_recursive(src: &Path, dst: &Path, depth: usize, budget: &mut CopyBudget) -> Result<()> {
    anyhow::ensure!(depth <= 16, "Too many nested extension directories");
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let name = entry.file_name();
        if name == ".git" || name == "target" {
            continue;
        }
        budget.files += 1;
        anyhow::ensure!(budget.files <= 1024, "Extension exceeds 1024 entries");
        let target = dst.join(name);
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target, depth + 1, budget)?;
        } else {
            anyhow::ensure!(ty.is_file(), "Only regular extension files are supported");
            budget.bytes = budget.bytes.saturating_add(entry.metadata()?.len());
            anyhow::ensure!(budget.bytes <= 64 * 1024 * 1024, "Extension exceeds 64 MiB");
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// One-time non-destructive migration from legacy `dev.dbsutra.DBSutra` config directory
/// when Kosh starts for the first time without existing profiles/preferences.
fn migrate_legacy_config_if_needed(new_config_dir: &Path) {
    if new_config_dir.join("profiles.json").exists()
        || new_config_dir.join("preferences.json").exists()
    {
        return;
    }
    let Some(legacy_dirs) = ProjectDirs::from("dev", "dbsutra", "DBSutra") else {
        return;
    };
    let legacy_dir = legacy_dirs.config_dir();
    if !legacy_dir.exists() || legacy_dir == new_config_dir {
        return;
    }
    let _ = fs::create_dir_all(new_config_dir);
    for file in [
        "profiles.json",
        "preferences.json",
        "keymap.json",
        "history.json",
    ] {
        let src = legacy_dir.join(file);
        let dst = new_config_dir.join(file);
        if src.is_file() && !dst.exists() {
            let _ = fs::copy(&src, &dst);
        }
    }
    for folder in ["extensions", "crashes"] {
        let src = legacy_dir.join(folder);
        let dst = new_config_dir.join(folder);
        if src.is_dir() && !dst.exists() {
            let _ = copy_dir_recursive(&src, &dst, 0, &mut CopyBudget::default());
        }
    }
}
