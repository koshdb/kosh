use anyhow::{Context, Result};
use directories::ProjectDirs;
use parking_lot::Mutex;
use rhai::{Dynamic, Engine, EvalAltResult, Map, Module, Scope};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use driver_plugin_sdk::DriverManifest;

use crate::extension_manifest::{
    CustomCommand, ExtensionManifest, ExtensionSnippet, LoadedExtension, STARTER_EXTENSION_RHAI,
    STARTER_EXTENSION_TOML, UiPreferences,
};
use crate::theme_catalog::KoshThemeSpec;

#[derive(Default)]
struct SharedExtensionState {
    themes: Vec<KoshThemeSpec>,
    snippets: Vec<ExtensionSnippet>,
    commands: Vec<CustomCommand>,
    drivers: Vec<DriverManifest>,
    logs: Vec<String>,
    ui_overrides: Option<UiPreferences>,
}

/// Pure-Rust sandboxed extension runtime backed by Rhai + declarative TOML/JSON + external driver SDK.
pub struct ExtensionHost {
    engine: Mutex<Engine>,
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
        fs::create_dir_all(&extensions_dir)?;

        let starter_dir = extensions_dir.join("community-starter");
        if !starter_dir.exists() {
            fs::create_dir_all(&starter_dir)?;
            fs::write(starter_dir.join("extension.toml"), STARTER_EXTENSION_TOML)?;
            fs::write(starter_dir.join("init.rhai"), STARTER_EXTENSION_RHAI)?;
        }

        let state = Arc::new(Mutex::new(SharedExtensionState::default()));
        let engine = Self::create_sandboxed_engine(state.clone());
        let host = Self {
            engine: Mutex::new(engine),
            extensions_dir,
            config_dir,
            loaded: Mutex::new(Vec::new()),
            state,
        };
        host.reload_all()?;
        Ok(host)
    }

    pub fn with_dirs(config_dir: PathBuf, extensions_dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&config_dir)?;
        fs::create_dir_all(&extensions_dir)?;
        let state = Arc::new(Mutex::new(SharedExtensionState::default()));
        let engine = Self::create_sandboxed_engine(state.clone());
        let host = Self {
            engine: Mutex::new(engine),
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
            state_log.lock().logs.push(msg.to_string());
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
            state_snip.lock().snippets.push(ExtensionSnippet {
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
            let category = optional_str(&tbl, "category").unwrap_or_else(|| "Extension".to_string());
            let sql_template = optional_str(&tbl, "sql_template");
            state_cmd.lock().commands.push(CustomCommand {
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
        {
            let mut st = self.state.lock();
            st.themes = KoshThemeSpec::builtins();
            st.snippets.clear();
            st.commands.clear();
            st.drivers.clear();
            st.logs.clear();
            st.ui_overrides = None;
        }

        let engine = Self::create_sandboxed_engine(self.state.clone());
        let mut loaded_list = Vec::new();

        if let Ok(entries) = fs::read_dir(&self.extensions_dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|v| v.path()))
                .filter(|p| p.is_dir())
                .collect();
            paths.sort();

            for dir in paths {
                let manifest_path = dir.join("extension.toml");
                if !manifest_path.exists() {
                    continue;
                }
                let raw = fs::read_to_string(&manifest_path)?;
                let manifest: ExtensionManifest = match toml::from_str(&raw) {
                    Ok(m) => m,
                    Err(err) => {
                        self.state.lock().logs.push(format!(
                            "Manifest parse error in {}: {err}",
                            manifest_path.display()
                        ));
                        continue;
                    }
                };

                let mut status = if manifest.enabled {
                    "Active".to_string()
                } else {
                    "Disabled".to_string()
                };

                if manifest.enabled {
                    for snip in &manifest.snippets {
                        self.state.lock().snippets.push(snip.clone());
                    }
                    if let Some(driver) = &manifest.driver {
                        self.state.lock().drivers.push(driver.clone());
                    }
                    if let Some(theme_file) = &manifest.theme_file {
                        let tpath = dir.join(theme_file);
                        if let Ok(json_raw) = fs::read_to_string(&tpath)
                            && let Ok(spec) = serde_json::from_str::<KoshThemeSpec>(&json_raw)
                        {
                            self.register_or_replace_theme(spec);
                        }
                    }
                    if let Some(entry_script) = &manifest.entry_script {
                        let spath = dir.join(entry_script);
                        if let Ok(code) = fs::read_to_string(&spath) {
                            let mut scope = Scope::new();
                            if let Err(err) = engine.run_with_scope(&mut scope, &code) {
                                status = format!("Rhai Error: {err}");
                                self.state.lock().logs.push(status.clone());
                            }
                        }
                    }
                }

                loaded_list.push(LoadedExtension {
                    manifest,
                    root_dir: Some(dir),
                    status,
                    is_builtin: false,
                });
            }
        }

        *self.engine.lock() = engine;
        *self.loaded.lock() = loaded_list;
        Ok(())
    }

    pub fn eval_script(&self, script: &str) -> Result<String> {
        let engine = self.engine.lock();
        let before_logs = self.state.lock().logs.len();
        let mut scope = Scope::new();
        let val: Dynamic = engine
            .eval_with_scope::<Dynamic>(&mut scope, script)
            .map_err(|e| anyhow::anyhow!("Rhai execution error: {e}"))?;
        let after_logs: Vec<String> = self.state.lock().logs[before_logs..].to_vec();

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
            .find(|t| t.id == id || t.id == canonical)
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

    pub fn loaded_extensions(&self) -> Vec<LoadedExtension> {
        self.loaded.lock().clone()
    }

    pub fn logs(&self) -> Vec<String> {
        self.state.lock().logs.clone()
    }

    pub fn install_sql_essentials(&self) -> Result<()> {
        let source = include_str!("../../../packaging/extensions/sql-essentials/extension.toml");
        let manifest: ExtensionManifest = toml::from_str(source)?;
        anyhow::ensure!(manifest.id == "sql-essentials" && manifest.driver.is_none()
            && manifest.entry_script.is_none() && manifest.theme_file.is_none(), "Expected a snippets-only pack");
        let dest = self.extensions_dir.join("sql-essentials");
        fs::create_dir(&dest).context("SQL Essentials folder already exists or is not writable")?;
        fs::write(dest.join("extension.toml"), source)?;
        self.reload_all()
    }

    pub fn set_extension_enabled(&self, ext_id: &str, enabled: bool) -> Result<()> {
        let target_dir = {
            let loaded = self.loaded.lock();
            loaded
                .iter()
                .find(|e| e.manifest.id == ext_id)
                .and_then(|e| e.root_dir.clone())
        };
        if let Some(dir) = target_dir {
            let manifest_path = dir.join("extension.toml");
            let raw = fs::read_to_string(&manifest_path)?;
            let mut manifest: ExtensionManifest = toml::from_str(&raw)?;
            manifest.enabled = enabled;
            fs::write(&manifest_path, toml::to_string_pretty(&manifest)?)?;
            self.reload_all()?;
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
            if matches!(
                prefs.mono_font_family.as_str(),
                "Menlo" | "Consolas" | "DejaVu Sans Mono" | "SF Mono" | "Cascadia Code" | ""
            ) {
                prefs.mono_font_family = "Lilex".to_string();
            }
            if prefs.ui_scale <= 0.1 {
                prefs.ui_scale = 1.0;
            }
            return prefs;
        }
        self.state
            .lock()
            .ui_overrides
            .clone()
            .unwrap_or_default()
    }

    pub fn save_preferences(&self, prefs: &UiPreferences) -> Result<()> {
        let path = self.config_dir.join("preferences.json");
        fs::write(path, serde_json::to_string_pretty(prefs)?)?;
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
        fs::write(path, serde_json::to_string_pretty(keymap)?)?;
        Ok(())
    }

    pub fn save_custom_theme(&self, spec: &KoshThemeSpec) -> Result<PathBuf> {
        let slug: String = spec
            .id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let dir = self.extensions_dir.join(format!("theme-{slug}"));
        fs::create_dir_all(&dir)?;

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
            snippets: Vec::new(),
        };
        fs::write(dir.join("extension.toml"), toml::to_string_pretty(&manifest)?)?;
        fs::write(dir.join("theme.json"), serde_json::to_string_pretty(spec)?)?;
        self.reload_all()?;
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
        let slug: String = id
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = if slug.is_empty() {
            "custom-extension".to_string()
        } else {
            slug
        };
        let dir = self.extensions_dir.join(&slug);
        fs::create_dir_all(&dir)?;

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
            snippets: Vec::new(),
        };
        let rhai = format!(
            "// {name} — Kosh Pure-Rust Extension (zero-overhead native Rhai)\n\
             kosh::log(\"Loaded extension: {id}\");\n\n\
             kosh::register_snippet(\"sql\", #{{\n\
             \x20   trigger: \"active_queries\",\n\
             \x20   label: \"active_queries (Custom Snippet from {name})\",\n\
             \x20   body: \"SELECT 1;\"\n\
             }});\n\n\
             kosh::register_command(#{{\n\
             \x20   id: \"ext.{slug}.sample\",\n\
             \x20   title: \"{name}: Insert Sample Query\",\n\
             \x20   category: \"Extensions\",\n\
             \x20   sql_template: \"-- Generated by {name}\\nSELECT current_timestamp;\"\n\
             }});\n"
        );
        let readme = format!(
            "# {name}\n\n\
             Kosh extension (`extension.toml` + sandboxed pure-Rust `init.rhai`).\n\n\
             - **ID**: `{id}`\n\
             - **Docs**: https://kosh.cc.cd/\n\
             - Edit `init.rhai` and click **Reload** inside Kosh to apply immediately with zero restart.\n"
        );
        fs::write(dir.join("extension.toml"), toml::to_string_pretty(&manifest)?)?;
        fs::write(dir.join("init.rhai"), rhai)?;
        fs::write(dir.join("README.md"), readme)?;
        self.reload_all()?;
        Ok(dir)
    }

    /// Validates and installs an extension directory containing `extension.toml` into Kosh's extensions directory.
    pub fn install_extension_from_folder(&self, src_dir: &Path) -> Result<ExtensionManifest> {
        let manifest_path = src_dir.join("extension.toml");
        if !manifest_path.exists() {
            anyhow::bail!(
                "Selected folder '{}' does not contain extension.toml",
                src_dir.display()
            );
        }
        let raw = fs::read_to_string(&manifest_path)?;
        let manifest: ExtensionManifest =
            toml::from_str(&raw).context("Invalid extension.toml manifest")?;
        let slug: String = manifest
            .id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let dest = self.extensions_dir.join(if slug.is_empty() {
            "installed-ext".to_string()
        } else {
            slug
        });
        if dest.exists() {
            fs::remove_dir_all(&dest)?;
        }
        copy_dir_recursive(src_dir, &dest)?;
        self.reload_all()?;
        Ok(manifest)
    }

    pub fn remove_extension(&self, ext_id: &str) -> Result<()> {
        let target = {
            let loaded = self.loaded.lock();
            loaded
                .iter()
                .find(|e| e.manifest.id == ext_id)
                .and_then(|e| e.root_dir.clone())
        };
        if let Some(dir) = target
            && dir.starts_with(&self.extensions_dir)
        {
            let _ = fs::remove_dir_all(dir);
            self.reload_all()?;
        }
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

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let name = entry.file_name();
        if name == ".git" || name == "target" {
            continue;
        }
        let target = dst.join(name);
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_file() {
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
            let _ = copy_dir_recursive(&src, &dst);
        }
    }
}
