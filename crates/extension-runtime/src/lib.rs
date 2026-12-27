mod shell;
pub use shell::*;
pub mod keymap_registry;
pub mod extension_manifest;
pub mod scripting_runtime_host;
pub mod theme_catalog;

pub use keymap_registry::*;
pub use extension_manifest::*;
pub use scripting_runtime_host::*;
pub use theme_catalog::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rhai_extension_host_registers_themes_snippets_and_commands() {
        let tmp = std::env::temp_dir().join(format!("kosh-ext-test-{}", std::process::id()));
        let cfg = tmp.join("cfg");
        let ext = tmp.join("ext");
        let starter = ext.join("starter");
        std::fs::create_dir_all(&starter).unwrap();
        std::fs::write(starter.join("extension.toml"), STARTER_EXTENSION_TOML).unwrap();
        std::fs::write(starter.join("init.rhai"), STARTER_EXTENSION_RHAI).unwrap();

        let host = ExtensionHost::with_dirs(cfg, ext).expect("extension host");
        assert!(host.themes().iter().any(|t| t.id == "emerald-aurora"));
        assert!(
            host.snippets_for_autocomplete()
                .iter()
                .any(|(trig, _, _)| trig == "pg_locks")
        );
        assert!(
            host.commands()
                .iter()
                .any(|c| c.id == "script.explain_slow_query")
        );

        let eval_out = host
            .eval_script("kosh::log(\"hello from kosh native rhai\"); dbsutra::log(\"compat\"); 21 * 2")
            .expect("eval rhai");
        assert!(eval_out.contains("hello from kosh native rhai"));
        assert!(eval_out.contains("42"));

        let scaffold_dir = host
            .create_extension_scaffold(
                "user.my-pack",
                "My SQL Pack",
                "Contributor",
                ExtensionKind::RustScript,
            )
            .expect("create scaffold");
        assert!(scaffold_dir.join("extension.toml").exists());
        assert!(scaffold_dir.join("init.rhai").exists());
        assert!(host.commands().iter().any(|c| c.id == "ext.user-my-pack.sample"));

        let mut km = host.load_keymap();
        assert!(km.matches_action("search_everywhere", "k", true, false, false));
        km.set_binding("search_everywhere", "Mod+Shift+P".to_string());
        host.save_keymap(&km).expect("save keymap");
        let reloaded = host.load_keymap();
        assert!(reloaded.matches_action("search_everywhere", "p", true, true, false));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sql_essentials_is_declarative_and_can_be_disabled() {
        let tmp = std::env::temp_dir().join(format!("kosh-snippets-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let host = ExtensionHost::with_dirs(tmp.clone(), tmp.join("extensions")).unwrap();
        host.install_sql_essentials().unwrap();
        assert_eq!(host.snippets_for_autocomplete().len(),3);
        assert!(host.external_drivers().is_empty());
        assert!(host.install_sql_essentials().is_err());
        host.set_extension_enabled("sql-essentials",false).unwrap();
        assert!(host.snippets_for_autocomplete().is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn ui_preferences_table_presets_and_clean_defaults_work() {
        let mut prefs = UiPreferences::default();
        assert_eq!(prefs.tab_shelf_position, "auto");
        assert!(!prefs.shelf_include_console_tabs);
        assert_eq!(prefs.single_tab_header_mode, "slim");
        assert!(prefs.link_active_panels_only);
        assert!(!prefs.auto_reveal_inspector_on_click);

        prefs.apply_table_preset("dbeaver");
        assert_eq!(prefs.grid_table_preset, "dbeaver");
        assert_eq!(prefs.grid_bool_style, "checkbox");
        assert_eq!(prefs.grid_null_display, "[NULL]");

        prefs.apply_table_preset("datagrip");
        assert_eq!(prefs.grid_table_preset, "datagrip");
        assert_eq!(prefs.grid_lines_mode, "horizontal");
        assert_eq!(prefs.grid_null_display, "null");
        assert!(!prefs.show_null_badges);
    }
}
