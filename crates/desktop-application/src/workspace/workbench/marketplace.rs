//! The registry is a source directory. Only the desktop build can authorize
//! executable drivers and the exact data packs offered for offline import.
mod catalog;
pub(in crate::workspace) use catalog::CatalogState;
pub(super) use catalog::engine_family;

use super::*;
use anyhow::{Result, ensure};
use std::{fs, io::Read, path::Path};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::workspace) enum MarketFilter {
    #[default]
    All,
    Installed,
    Available,
}

impl MarketFilter {
    fn includes(self, installed: bool) -> bool {
        self == Self::All || (self == Self::Installed) == installed
    }
}

impl Page {
    pub(super) fn is_market(self) -> bool {
        matches!(self, Page::Drivers | Page::Extensions | Page::Themes)
    }

    pub(super) fn install_from_file(self) -> bool {
        self.is_market() || matches!(self, Page::Repair(_))
    }
}

pub(super) struct Pack {
    pub(super) id: &'static str,
    name: &'static str,
    manifest: &'static [u8],
    theme: Option<&'static [u8]>,
    detail: &'static str,
}

const PACKS: &[Pack] = &[
    Pack {
        id: "sql-essentials",
        name: "SQL Essentials",
        manifest: include_bytes!(
            "../../../../../packaging/extensions/sql-essentials/extension.toml"
        ),
        theme: None,
        detail: "3 snippets",
    },
    Pack {
        id: "query-recipes",
        name: "Query Recipes",
        manifest: include_bytes!(
            "../../../../../packaging/extensions/query-recipes/extension.toml"
        ),
        theme: None,
        detail: "4 snippets",
    },
    Pack {
        id: "estuary",
        name: "Estuary",
        manifest: include_bytes!("../../../../../packaging/extensions/estuary/extension.toml"),
        theme: Some(include_bytes!(
            "../../../../../packaging/extensions/estuary/theme.json"
        )),
        detail: "Dark · Teal",
    },
    Pack {
        id: "glacier",
        name: "Glacier",
        manifest: include_bytes!("../../../../../packaging/extensions/glacier/extension.toml"),
        theme: Some(include_bytes!(
            "../../../../../packaging/extensions/glacier/theme.json"
        )),
        detail: "Light · Indigo",
    },
];

impl Pack {
    fn page(&self) -> Page {
        if self.theme.is_some() {
            Page::Themes
        } else {
            Page::Extensions
        }
    }

    pub(super) fn install(&self, host: &ExtensionHost) -> Result<()> {
        if self.theme.is_some() {
            ensure!(
                !host.themes().iter().any(|t| t.id == self.id),
                "Another theme already uses this identifier"
            );
        }
        // Install only our immutable copy, never neighbouring files from the
        // download folder. The data-only path also rejects scripts and drivers.
        let stage = tempfile::tempdir()?;
        fs::write(stage.path().join("extension.toml"), self.manifest)?;
        if let Some(bytes) = self.theme {
            fs::write(stage.path().join("theme.json"), bytes)?;
        }
        host.install_remote_data(stage.path())?;
        Ok(())
    }
}

fn match_pack(page: Page, path: &Path) -> Result<&'static Pack> {
    const MAX: u64 = 1024 * 1024;
    let metadata = path.symlink_metadata()?;
    ensure!(
        metadata.is_file() && (1..=MAX).contains(&metadata.len()),
        "Choose a regular marketplace file no larger than 1 MiB"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    PACKS.iter().find(|p| p.page() == page && bytes == p.theme.unwrap_or(p.manifest))
        .ok_or_else(|| anyhow::anyhow!("File does not match a verified pack on this page. Download the original file for this version of Kosh."))
}

fn data_rows(host: &ExtensionHost, page: Page, filter: MarketFilter, current: &str) -> Vec<Row> {
    let mut rows = vec![];
    let extensions = host.loaded_extensions();
    let themes = if page == Page::Themes {
        host.themes()
    } else {
        vec![]
    };
    for pack in PACKS.iter().filter(|p| p.page() == page) {
        if let Some(ext) = extensions.iter().find(|e| e.manifest.id == pack.id) {
            if !ext.manifest.enabled
                && filter.includes(true)
                && ext.manifest.entry_script.is_none()
                && ext.manifest.driver.is_none()
                && page == Page::Themes
            {
                rows.push(Row {
                    title: ext.manifest.name.clone(),
                    detail: "Disabled · Enable".into(),
                    icon: IconName::Sun,
                    action: Choice::TogglePack(ext.manifest.id.clone(), true),
                });
            }
        } else if filter.includes(false) && !themes.iter().any(|t| t.id == pack.id) {
            rows.push(Row {
                title: pack.name.into(),
                detail: format!("{} · Install", pack.detail),
                icon: if pack.theme.is_some() {
                    IconName::Sun
                } else {
                    IconName::Braces
                },
                action: Choice::InstallPack(pack),
            });
        }
    }
    if filter.includes(true) {
        if page == Page::Extensions {
            for ext in extensions.iter().filter(|e| e.is_builtin) {
                let manifest = &ext.manifest;
                if matches!(manifest.id.as_str(), "koshdb.db-client" | "koshdb.mcp") {
                    rows.push(Row {
                        title: manifest.name.clone(),
                        detail: if manifest.enabled {
                            "Included · Enabled"
                        } else {
                            "Included · Disabled"
                        }
                        .into(),
                        icon: if manifest.id == "koshdb.db-client" {
                            IconName::Database
                        } else {
                            IconName::Puzzle
                        },
                        action: Choice::TogglePack(manifest.id.clone(), !manifest.enabled),
                    });
                }
            }
            // Native drivers and scripts have separate permissions in Tools.
            rows.extend(
                extensions
                    .into_iter()
                    .map(|ext| ext.manifest)
                    .filter(|m| {
                        (!m.snippets.is_empty() || !m.contributes.is_empty())
                            && !matches!(m.id.as_str(), "koshdb.db-client" | "koshdb.mcp")
                            && m.entry_script.is_none()
                            && m.driver.is_none()
                            && m.theme_file.is_none()
                    })
                    .map(|m| Row {
                        title: m.name,
                        detail: format!(
                            "{} · {}",
                            if m.contributes.activities.is_empty() {
                                format!("{} snippets", m.snippets.len())
                            } else {
                                format!("{} views", m.contributes.activities.len())
                            },
                            if m.enabled { "Disable" } else { "Enable" }
                        ),
                        icon: IconName::Braces,
                        action: Choice::TogglePack(m.id, !m.enabled),
                    }),
            );
        } else {
            rows.extend(themes.into_iter().map(|theme| {
                Row {
                    title: theme.name,
                    detail: if theme.id == current {
                        "Current"
                    } else if theme.is_dark {
                        "Dark · Apply"
                    } else {
                        "Light · Apply"
                    }
                    .into(),
                    icon: if theme.is_dark {
                        IconName::Moon
                    } else {
                        IconName::Sun
                    },
                    action: Choice::Theme(theme.id),
                }
            }));
        }
    }
    rows
}

impl KoshWorkspace {
    pub(super) fn market_rows(&self, page: Page, filter: MarketFilter) -> Vec<Row> {
        if page != Page::Drivers {
            return data_rows(&self.extensions, page, filter, &self.prefs.active_theme_id);
        }
        let root = self.extensions.config_dir();
        EngineKind::all_builtin()
            .iter()
            .filter_map(|engine| {
                let (installed, detail) = if is_builtin(engine) {
                    (true, "Included · New connection".into())
                } else if let Some(pkg) = package(engine) {
                    if pkg.path(root).exists() {
                        (true, "Installed · Verify and connect".into())
                    } else {
                        (false, format!("Install · {}", pkg.size_label()))
                    }
                } else if filter == MarketFilter::All {
                    (false, "Unavailable in this build".into())
                } else {
                    return None;
                };
                filter.includes(installed).then(|| Row {
                    title: engine.display_name().into(),
                    detail,
                    icon: engine_icon(engine),
                    action: Choice::Driver(engine.clone()),
                })
            })
            .collect()
    }

    pub(in crate::workspace) fn choose_installed_theme(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_installed_pack(Page::Themes, id, window, cx);
    }

    pub(super) fn install_from_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (id, page) = if let Some(sheet) = self.sheet.as_ref() {
            (Some(sheet.id), sheet.page)
        } else if let Some(page) = self.selected_catalog_page(cx) {
            (None, page)
        } else {
            return;
        };
        let origin = self.catalog_origin(cx);
        let active = move |this: &Self, cx: &App| match id {
            Some(id) => this.sheet.as_ref().is_some_and(|s| s.id == id),
            None => {
                this.catalog_visible()
                    && !this.has_modal_open()
                    && this.catalog_origin(cx) == origin
            }
        };
        if !page.install_from_file() {
            return;
        }
        if matches!(page, Page::Drivers | Page::Repair(_)) && !self.require_db_extension(window, cx)
        {
            return;
        }
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Install verified file".into()),
        });
        let manager = self.manager.clone();
        let host = self.extensions.clone();
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let result = async {
                let Some(paths) = picker.await?? else {
                    return Ok(None);
                };
                let [path] = &paths[..] else { return Ok(None) };
                let path = path.clone();
                let valid = this.update_in(cx, |this, _, cx| {
                    if !active(this, cx) {
                        return false;
                    }
                    this.status_notice = "Verifying package…".into();
                    cx.notify();
                    true
                })?;
                if !valid {
                    return Ok(None);
                }
                run_on_tokio(manager.runtime(), async move {
                    if matches!(page, Page::Drivers | Page::Repair(_)) {
                        let _client = host.acquire_database_client()?;
                        let repair = if let Page::Repair(engine) = page {
                            Some(engine)
                        } else {
                            None
                        };
                        let name =
                            crate::driver_store::import_driver(host.config_dir(), &path, repair)
                                .await?;
                        Ok(Some((name, None)))
                    } else {
                        let pack = match_pack(page, &path)?;
                        pack.install(&host)?;
                        Ok(Some((pack.name, Some(pack.id))))
                    }
                })
                .await
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let active = active(this, cx);
                let (level, message) = match result {
                    Ok(None) => return,
                    Ok(Some((name, pack_id))) => {
                        this.sync_completion_context();
                        this.refresh_extension_views(cx);
                        if active {
                            if let Some(pack_id) = pack_id {
                                this.reveal_installed_pack(page, pack_id, window, cx);
                            } else {
                                let page = if matches!(page, Page::Repair(_)) {
                                    Page::Drivers
                                } else {
                                    page
                                };
                                let engine = EngineKind::all_builtin()
                                    .iter()
                                    .find(|e| e.display_name() == name);
                                if let Some(engine) = engine {
                                    this.reveal_installed_pack(page, engine.id(), window, cx);
                                } else {
                                    this.open_catalog(
                                        page,
                                        MarketFilter::Installed,
                                        None,
                                        window,
                                        cx,
                                    );
                                }
                            }
                        }
                        (ToastLevel::Success, format!("{name} installed"))
                    }
                    Err(error) => (
                        ToastLevel::Error,
                        format!("Could not install file. {error:#}"),
                    ),
                };
                this.status_notice = message.clone();
                push_simple_toast("local-package", level, "Marketplace", message, window, cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_pack_install_is_data_only_and_updates_filters() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = ExtensionHost::with_dirs(dir.path().to_owned(), dir.path().join("extensions"))?;
        let file = dir.path().join("download");
        fs::write(dir.path().join("init.rhai"), "throw 1;")?;
        for pack in PACKS {
            let page = pack.page();
            let other = if page == Page::Themes {
                Page::Extensions
            } else {
                Page::Themes
            };
            let available = || {
                data_rows(&host, page, MarketFilter::Available, "")
                    .iter()
                    .any(|r| r.title == pack.name)
            };
            assert!(available());
            fs::write(&file, b"not a trusted pack")?;
            assert!(match_pack(page, &file).is_err());
            fs::write(&file, pack.theme.unwrap_or(pack.manifest))?;
            assert!(match_pack(other, &file).is_err());
            let found = match_pack(page, &file)?;
            assert_eq!(pack.id, found.id);
            fs::write(&file, b"changed after verification")?;
            found.install(&host)?;
            assert!(!available());
            assert!(
                data_rows(&host, page, MarketFilter::Installed, "")
                    .iter()
                    .any(|r| r.title == pack.name)
            );
            assert!(found.install(&host).is_err());
            let loaded = host
                .loaded_extensions()
                .into_iter()
                .find(|e| e.manifest.id == pack.id)
                .unwrap();
            assert!(loaded.manifest.entry_script.is_none() && loaded.manifest.driver.is_none());
            assert!(!loaded.root_dir.unwrap().join("init.rhai").exists());
            if pack.theme.is_some() {
                assert_eq!(host.theme_by_id(pack.id).id, pack.id);
            }
        }
        Ok(())
    }
}
