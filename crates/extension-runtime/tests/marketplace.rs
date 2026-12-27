use anyhow::Result;
use extension_runtime::{ExtensionHost, KoshThemeSpec, STARTER_EXTENSION_TOML, UiPreferences};
use std::{fs, path::Path};
use tempfile::tempdir;

fn open(root: &Path) -> Result<ExtensionHost> {
    ExtensionHost::with_dirs(root.join("profile"), root.join("extensions"))
}

#[test]
fn all_catalog_themes_survive_restart_and_override_removal() -> Result<()> {
    let dir = tempdir()?;
    let themes = KoshThemeSpec::builtins();
    assert_eq!(themes.len(), 19);
    for original in themes {
        let host = open(dir.path())?;
        let prefs = UiPreferences {
            active_theme_id: original.id.clone(),
            ..UiPreferences::default()
        };
        host.save_preferences(&prefs)?;
        let mut modified = original.clone();
        modified.name.push_str(" custom");
        host.save_custom_theme(&modified)?;
        drop(host);
        let host = open(dir.path())?;
        let id = host.load_preferences().active_theme_id;
        assert_eq!(id, original.id);
        let extension = format!("kosh.theme.{id}");
        assert_eq!(host.theme_by_id(&id).name, modified.name);
        host.set_extension_enabled(&extension, false)?;
        assert_eq!(host.theme_by_id(&id).name, original.name);
        host.set_extension_enabled(&extension, true)?;
        assert_eq!(host.theme_by_id(&id).name, modified.name);
        host.remove_extension(&extension)?;
        assert_eq!(host.theme_by_id(&id).name, original.name);
        assert_eq!(host.themes().len(), 19);
    }
    Ok(())
}

#[test]
fn custom_theme_with_an_old_alias_wins_until_removed() -> Result<()> {
    let root = tempdir()?;
    let host = open(root.path())?;
    let mut custom = KoshThemeSpec::modern_dark();
    custom.id = "one-dark-pro".into();
    host.save_custom_theme(&custom)?;
    assert_eq!(host.theme_by_id(&custom.id).id, custom.id);
    host.remove_extension("kosh.theme.one-dark-pro")?;
    assert_eq!(host.theme_by_id(&custom.id).id, "one-dark");
    Ok(())
}

#[test]
fn shipped_pack_is_reversible_and_restores_exact_completions() -> Result<()> {
    let root = tempdir()?;
    let host = open(root.path())?;
    let id = "sql-essentials";
    assert!(host.remove_extension(id).is_err());
    assert!(host.set_extension_enabled(id, true).is_err());
    host.install_sql_essentials()?;
    let snippets = host.snippets_for_autocomplete();
    assert_eq!(
        snippets.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(),
        ["sample_rows", "duplicate_keys", "group_counts"]
    );
    host.set_extension_enabled(id, false)?;
    drop(host);
    let host = open(root.path())?;
    assert!(host.snippets_for_autocomplete().is_empty());
    host.set_extension_enabled(id, true)?;
    host.reload_all()?;
    assert_eq!(host.snippets_for_autocomplete(), snippets);
    let installed = root.path().join("extensions").join(id);
    assert!(host.install_extension_from_folder(&installed).is_err());
    assert!(host.install_extension_from_folder(root.path()).is_err());
    assert!(installed.join("extension.toml").exists());
    host.remove_extension(id)?;
    assert!(host.snippets_for_autocomplete().is_empty());
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/extensions/sql-essentials");
    host.install_extension_from_folder(&source)?;
    assert_eq!(host.snippets_for_autocomplete(), snippets);
    Ok(())
}

#[test]
fn failed_extension_leaves_no_script_state_or_partial_install() -> Result<()> {
    let dir = tempdir()?;
    let host = open(dir.path())?;
    let source = tempdir()?;
    fs::write(source.path().join("extension.toml"), STARTER_EXTENSION_TOML)?;
    let script = source.path().join("init.rhai");
    fs::write(&script, r#"kosh::log("pending"); throw "stopped";"#)?;
    assert!(host.install_extension_from_folder(source.path()).is_err());
    assert!(host.loaded_extensions().iter().all(|ext| ext.is_builtin));
    assert!(host.logs().is_empty());
    assert_eq!(fs::read_dir(dir.path().join("extensions"))?.count(), 0);
    fs::write(&script, r#"kosh::log("original");"#)?;
    host.install_extension_from_folder(source.path())?;
    fs::write(&script, r#"kosh::log("replacement");"#)?;
    assert!(host.install_extension_from_folder(source.path()).is_err());
    assert_eq!(open(dir.path())?.logs(), ["original"]);
    Ok(())
}

#[test]
fn malformed_package_does_not_block_other_extensions() -> Result<()> {
    let dir = tempdir()?;
    let host = open(dir.path())?;
    host.install_sql_essentials()?;
    let broken = dir.path().join("extensions/broken");
    fs::create_dir(&broken)?;
    fs::write(broken.join("extension.toml"), [0xff])?;
    host.reload_all()?;
    assert_eq!(host.snippets_for_autocomplete().len(), 3);
    assert_eq!(host.logs().len(), 1);
    Ok(())
}

#[test]
fn theme_edits_do_not_overwrite_an_unrelated_package() -> Result<()> {
    let root = tempdir()?;
    let host = open(root.path())?;
    let mut spec = KoshThemeSpec::modern_dark();
    spec.id = "studio.dark".into();
    host.save_custom_theme(&spec)?;
    spec.name = "Studio".into();
    host.save_custom_theme(&spec)?;
    spec.id = "studio-dark".into();
    assert!(host.save_custom_theme(&spec).is_err());
    assert_eq!(open(root.path())?.theme_by_id("studio.dark").name, "Studio");
    Ok(())
}

#[test]
fn script_logging_is_bounded_and_scaffold_names_are_literal() -> Result<()> {
    let root = tempdir()?;
    let host = open(root.path())?;
    host.create_extension_scaffold(
        "example.tools",
        r#"Tools "v1" \ test"#,
        "User",
        extension_runtime::ExtensionKind::RustScript,
    )?;
    assert_eq!(
        host.commands()[0].title,
        r#"Tools "v1" \ test: Insert Sample Query"#
    );
    let tail = host.eval_script("for i in 0..300 { kosh::log(i.to_string()); }")?;
    assert_eq!(tail.lines().count(), 256);
    assert_eq!(tail.lines().next(), Some("44"));
    assert_eq!(host.eval_script(r#"kosh::log("last");"#)?, "last");
    assert_eq!(host.logs().len(), 256);
    Ok(())
}

#[test]
fn reload_reports_invalid_manifests_and_preserves_state_if_folder_disappears() -> Result<()> {
    let root = tempdir()?;
    let host = open(root.path())?;
    host.install_sql_essentials()?;
    let folder = root.path().join("extensions");
    let moved = root.path().join("moved");
    fs::rename(&folder, &moved)?;
    assert!(host.reload_all().is_err());
    assert_eq!(host.snippets_for_autocomplete().len(), 3);
    fs::rename(moved, &folder)?;
    let bad = folder.join("incomplete");
    fs::create_dir(&bad)?;
    fs::write(bad.join("extension.toml"), "id = ")?;
    host.reload_all()?;
    assert!(host.load_issue().unwrap().contains("incomplete"));
    fs::remove_dir_all(bad)?;
    host.reload_all()?;
    assert!(host.load_issue().is_none());
    Ok(())
}

#[test]
fn builtin_state_survives_restart_and_rejects_impersonation() -> Result<()> {
    use extension_runtime::{DB_CLIENT, MCP};
    let root = tempdir()?;
    let host = open(root.path())?;
    assert_eq!(host.loaded_extensions().len(), 2);
    assert!(host.active(DB_CLIENT) && host.active(MCP));
    host.set_extension_enabled(DB_CLIENT, false)?;
    host.set_extension_enabled(MCP, false)?;
    let host = open(root.path())?;
    assert!(!host.active(DB_CLIENT) && !host.active(MCP));
    assert!(host.remove_extension(MCP).is_err());
    let source = tempdir()?;
    let manifest = source.path().join("extension.toml");
    let meta = "name='Demo'\nversion='1'\nauthor='Test'\ndescription='Demo'";
    for id in [DB_CLIENT, "KOSHDB-MCP"] {
        fs::write(&manifest, format!("id='{id}'\n{meta}\nkind='ui_profile'"))?;
        assert!(host.install_extension_from_folder(source.path()).is_err());
    }
    fs::write(
        &manifest,
        format!("id='test.engine'\n{meta}\nkind='driver'"),
    )?;
    let error = host
        .install_extension_from_folder(source.path())
        .unwrap_err();
    assert!(error.to_string().contains(DB_CLIENT));
    host.set_extension_enabled(DB_CLIENT, true)?;
    host.install_extension_from_folder(source.path())?;
    assert!(host.active("test.engine"));
    host.set_extension_enabled(DB_CLIENT, false)?;
    assert!(!host.active("test.engine"));
    host.set_extension_enabled(DB_CLIENT, true)?;
    assert!(host.active("test.engine") && !host.active(MCP));
    fs::write(host.config_dir().join("disabled-features.json"), "{")?;
    host.reload_all()?;
    assert!(!host.active(MCP) && !host.active(DB_CLIENT) && host.load_issue().is_some());
    Ok(())
}

#[test]
fn only_compatible_enabled_consumers_activate_driver_menus() -> Result<()> {
    let source = tempdir()?;
    let root = tempdir()?;
    let host = open(root.path())?;
    let file = source.path().join("extension.toml");
    let meta = "name='Demo'\nversion='1'\nauthor='Test'\ndescription='Demo'";
    let provider = format!(
        "id='a.engine'\n{meta}\nkind='driver'\n[contributes]\nrequires_extension='z.client'"
    );
    let client = format!(
        r#"id='z.client'
{meta}
kind='ui_profile'
[contributes]
accepts_drivers=['a.engine']
[[contributes.activities]]
id='browse'
name='Browse'
icon='table'
items=[{{label='Open table', action='table'}}, {{label='Query', action='worksheet'}}]
"#
    );
    for invalid in [
        client.replace("worksheet", "run_shell"),
        client.replace("Browse", " "),
        client.replace("icon='table'", "icon='https://example.com'"),
        client.replace("a.engine", "../a"),
        client.replace("id='browse'", "id='bad name'"),
    ] {
        fs::write(&file, invalid)?;
        assert!(host.install_extension_from_folder(source.path()).is_err());
    }
    fs::write(&file, client.replace("a.engine", "b.engine"))?;
    host.install_extension_from_folder(source.path())?;
    fs::write(&file, &provider)?;
    assert!(host.install_extension_from_folder(source.path()).is_err());
    host.remove_extension("z.client")?;
    fs::write(&file, &client)?;
    host.install_extension_from_folder(source.path())?;
    fs::write(&file, provider)?;
    host.install_extension_from_folder(source.path())?;
    let host = open(root.path())?;
    assert!(host.active("a.engine"));
    host.set_extension_enabled("z.client", false)?;
    assert!(!host.active("a.engine"));
    host.set_extension_enabled("z.client", true)?;
    assert!(host.active("a.engine"));
    host.remove_extension("z.client")?;
    assert!(!host.active("a.engine"));
    Ok(())
}

#[test]
fn concurrent_builtin_writers_preserve_mcp_disable() -> Result<()> {
    use extension_runtime::{DB_CLIENT, MCP};
    let dir = tempdir()?;
    let first = open(dir.path())?;
    let second = open(dir.path())?;
    let lock = fs::File::create(first.config_dir().join("disabled-features.lock"))?;
    lock.try_lock()?;
    let error = second.set_extension_enabled(DB_CLIENT, false).unwrap_err();
    assert!(error.to_string().contains("lock extension settings"));
    assert!(second.active(DB_CLIENT));
    drop(lock);
    first.set_extension_enabled(MCP, false)?;
    // Deliberately leave the second host's snapshot stale. Saving another
    // setting must merge with the current disk policy, even without a reload.
    second.set_extension_enabled(DB_CLIENT, false)?;
    let reopened = open(dir.path())?;
    assert!(!second.active(MCP));
    assert!(!reopened.active(MCP) && !reopened.active(DB_CLIENT));
    Ok(())
}

#[test]
fn disabling_database_client_waits_for_every_user_and_blocks_stale_hosts() -> Result<()> {
    use extension_runtime::{DB_CLIENT, MCP};
    let root = tempdir()?;
    let editor = open(root.path())?;
    let settings = open(root.path())?;
    let session = editor.acquire_database_client()?;
    let install = editor.acquire_database_client()?;
    assert!(settings.set_extension_enabled(DB_CLIENT, false).is_err());
    settings.set_extension_enabled(MCP, false)?;
    drop(install);
    assert!(settings.set_extension_enabled(DB_CLIENT, false).is_err());
    assert!(settings.active(DB_CLIENT));
    drop(session);
    settings.set_extension_enabled(DB_CLIENT, false)?;
    assert!(editor.acquire_database_client().is_err());
    editor.reload_all()?;
    assert!(!editor.active(DB_CLIENT) && !editor.active(MCP));
    settings.set_extension_enabled(DB_CLIENT, true)?;
    editor.reload_all()?;
    drop(editor.acquire_database_client()?);
    Ok(())
}

#[test]
fn failed_builtin_toggle_preserves_persisted_and_active_state() -> Result<()> {
    use extension_runtime::{DB_CLIENT, MCP};
    let dir = tempdir()?;
    let host = open(dir.path())?;
    host.set_extension_enabled(MCP, false)?;
    let extensions = dir.path().join("extensions");
    let backup = dir.path().join("unavailable");
    fs::rename(&extensions, &backup)?;
    assert!(host.set_extension_enabled(DB_CLIENT, false).is_err());
    assert!(host.set_extension_enabled(MCP, true).is_err());
    assert!(host.active(DB_CLIENT) && !host.active(MCP));
    fs::rename(backup, extensions)?;
    let reopened = open(dir.path())?;
    assert!(reopened.active(DB_CLIENT) && !reopened.active(MCP));
    Ok(())
}

#[test]
fn external_engine_uses_its_own_active_host() -> Result<()> {
    let root = tempdir()?;
    let source = tempdir()?;
    let host = open(root.path())?;
    let file = source.path().join("extension.toml");
    let client = format!("Mixed.{}", "x".repeat(110));
    let common = "name='Example'\nversion='1'\nauthor='Local'\ndescription='Custom engine'";
    let manifest = format!(
        "id='{client}'\n{common}\nkind='ui_profile'\n[contributes]\naccepts_drivers=['Mixed.Engine']"
    );
    for invalid in [
        manifest.replace("ui_profile", "driver"),
        manifest.replace("Mixed.Engine", "..."),
        manifest.replace("Mixed.Engine", &client),
    ] {
        fs::write(&file, invalid)?;
        assert!(host.install_extension_from_folder(source.path()).is_err());
    }
    fs::write(&file, manifest)?;
    host.install_extension_from_folder(source.path())?;
    host.set_extension_enabled(extension_runtime::DB_CLIENT, false)?;
    fs::write(
        &file,
        format!(
            "id='Mixed.Engine'\n{common}\nkind='driver'\n[driver]\nid='runtime'\n{common}\nexecutable='test-only'\n[contributes]\nrequires_extension='{client}'"
        ),
    )?;
    host.install_extension_from_folder(source.path())?;
    let reopened = open(root.path())?;
    assert!(!reopened.active(extension_runtime::DB_CLIENT));
    assert_eq!(
        reopened.driver_packages("runtime"),
        Some(("Mixed.Engine".into(), client.clone()))
    );
    let locks = host.acquire_driver_packages("runtime")?;
    for id in ["Mixed.Engine", &client] {
        assert!(reopened.set_extension_enabled(id, false).is_err());
        assert!(reopened.remove_extension(id).is_err());
    }
    drop(locks);
    reopened.set_extension_enabled(&client, false)?;
    assert!(host.acquire_driver_packages("runtime").is_err());
    assert!(reopened.driver_packages("runtime").is_none());
    assert!(reopened.external_drivers().is_empty());
    reopened.set_extension_enabled(&client, true)?;
    assert_eq!(
        reopened.driver_packages("runtime"),
        Some(("Mixed.Engine".into(), client))
    );
    Ok(())
}
