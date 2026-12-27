//! Declarative UI contributions. Packages can offer existing commands. The
//! manifest cannot start a process, open a connection, or supply arbitrary URLs.
use crate::{ExtensionKind, ExtensionManifest, LoadedExtension};
use anyhow::{Result, ensure};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, path::Path};

pub const DB_CLIENT: &str = "koshdb.db-client";
pub const MCP: &str = "koshdb.mcp";
pub(crate) const BUILTINS: [&str; 2] = [DB_CLIENT, MCP];
pub(crate) const STATE_FILE: &str = "disabled-features.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Contributions {
    pub activities: Vec<Activity>,
    pub accepts_drivers: Vec<String>,
    pub requires_extension: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub id: String,
    pub name: String,
    pub icon: ActivityIcon,
    pub items: Vec<MenuItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuItem {
    pub label: String,
    pub action: ShellAction,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityIcon {
    Database,
    Table,
    Terminal,
    Folder,
    Layers,
    Puzzle,
    Palette,
    Settings,
    History,
    Search,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellAction {
    Explorer,
    Projects,
    Query,
    Table,
    Worksheet,
    Files,
    Sessions,
    History,
    Diagram,
    Drivers,
    Extensions,
    Themes,
    Settings,
    Keys,
    QuickOpen,
    McpConfig,
}

impl Contributions {
    pub fn is_empty(&self) -> bool {
        self.activities.is_empty()
            && self.accepts_drivers.is_empty()
            && self.requires_extension.is_none()
    }

    pub(crate) fn validate(&self, manifest: &ExtensionManifest) -> Result<()> {
        let identifier = |s: &str| {
            !s.is_empty()
                && s.len() <= 96
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        };
        let label = |s: &str| {
            !s.trim().is_empty()
                && s.chars().count() <= 48
                && !s.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
        };
        ensure!(
            self.activities.len() <= 8 && self.accepts_drivers.len() <= 64,
            "Too many shell contributions"
        );
        let mut names = BTreeSet::new();
        for view in &self.activities {
            ensure!(
                identifier(&view.id) && names.insert(&view.id) && label(&view.name),
                "Invalid or duplicate activity"
            );
            ensure!(
                (1..=24).contains(&view.items.len()) && view.items.iter().all(|i| label(&i.label)),
                "Invalid activity menu"
            );
        }
        let driver = manifest.kind == ExtensionKind::Driver || manifest.driver.is_some();
        ensure!(
            !driver || self.accepts_drivers.is_empty(),
            "Drivers cannot host other drivers"
        );
        for id in &self.accepts_drivers {
            crate::scripting_runtime_host::extension_slug(id)?;
            ensure!(id != &manifest.id, "A host cannot accept itself");
        }
        if let Some(id) = &self.requires_extension {
            crate::scripting_runtime_host::extension_slug(id)?;
            ensure!(id != &manifest.id, "Invalid driver dependency");
            ensure!(driver, "Only drivers can require a host extension");
        }
        Ok(())
    }
}

pub(crate) fn disabled(root: &Path) -> Result<BTreeSet<String>> {
    match fs::read(root.join(STATE_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(err) => Err(err.into()),
    }
}

pub fn builtin_enabled_on_disk(id: &str) -> bool {
    BUILTINS.contains(&id)
        && ProjectDirs::from("cd", "kosh", "Kosh")
            .is_some_and(|dir| disabled(dir.config_dir()).is_ok_and(|set| !set.contains(id)))
}

pub(crate) fn defaults(disabled: &BTreeSet<String>) -> Vec<LoadedExtension> {
    use ShellAction::*;
    let view = |id: &str, name: &str, icon, items: &[(&str, ShellAction)]| Activity {
        id: id.into(),
        name: name.into(),
        icon,
        items: items
            .iter()
            .map(|(s, a)| MenuItem {
                label: (*s).into(),
                action: *a,
            })
            .collect(),
    };
    let database = view(
        "database",
        "Database",
        ActivityIcon::Table,
        &[
            ("Table view", Table),
            ("SQL and grid", Worksheet),
            ("SQL editor", Query),
            ("Query history", History),
            ("Relationships", Diagram),
            ("Manage sessions", Sessions),
            ("Find drivers", Drivers),
        ],
    );
    let tools = view(
        "mcp",
        "MCP",
        ActivityIcon::Terminal,
        &[
            ("Copy server configuration", McpConfig),
            ("Manage extensions", Extensions),
        ],
    );
    [
        (DB_CLIENT, "Database Client", "Browse tables, edit SQL and manage database sessions. Includes SQLite. Additional engines install on demand.", database),
        (MCP, "MCP", "Connect a local tool client over standard input and output. Copy the server configuration, then add it in your client. No background listener.", tools),
    ].into_iter().map(|(id, name, description, activity)| {
        let enabled = !disabled.contains(id);
        LoadedExtension {
            manifest: ExtensionManifest {
                id: id.into(), name: name.into(), description: description.into(), author: "Kosh".into(),
                version: env!("CARGO_PKG_VERSION").into(), kind: ExtensionKind::UiProfile,
                enabled, entry_script: None, theme_file: None, driver: None, snippets: Vec::new(),
                contributes: Contributions { activities: vec![activity], ..Default::default() },
            },
            status: if enabled { "Active" } else { "Disabled" }.into(),
            is_builtin: true, root_dir: None,
        }
    }).collect()
}

pub(crate) fn check_driver(manifest: &ExtensionManifest, loaded: &[LoadedExtension]) -> Result<()> {
    if manifest.driver.is_none() && manifest.kind != ExtensionKind::Driver {
        return Ok(());
    }
    let host = manifest
        .contributes
        .requires_extension
        .as_deref()
        .unwrap_or(DB_CLIENT);
    ensure!(
        loaded.iter().any(|e| e.manifest.id == host
            && e.status == "Active"
            && ((e.is_builtin && host == DB_CLIENT)
                || e.manifest
                    .contributes
                    .accepts_drivers
                    .contains(&manifest.id))),
        "Enable a compatible {host} extension before installing or using {}",
        manifest.id
    );
    Ok(())
}
