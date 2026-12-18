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
    assert!(host.loaded_extensions().is_empty());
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
