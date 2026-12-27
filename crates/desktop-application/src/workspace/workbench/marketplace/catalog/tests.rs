use super::*;

fn driver(engine: EngineKind) -> Entry {
    Entry {
        page: Page::Drivers,
        row: Row {
            title: engine.display_name().into(),
            icon: engine_icon(&engine),
            detail: "Installed".into(),
            action: Choice::Driver(engine),
        },
    }
}

#[test]
fn selection_tracks_identity_across_search_and_install() {
    let items = [
        driver(EngineKind::MySql),
        driver(EngineKind::S3),
        driver(EngineKind::PostgreSql),
    ];
    let mut state = CatalogState::default();
    state.move_cursor("down", &items);
    assert_eq!(state.index(&items), 1);
    assert_eq!(state.index(&items[1..]), 0);
    assert!(items[1].matches("s3"));
    assert!(items[1].matches("installed"));
    assert!(!items[1].matches("mysql"));
    for (key, index) in [
        ("home", 0),
        ("up", 0),
        ("pagedown", 2),
        ("down", 2),
        ("pageup", 0),
        ("end", 2),
    ] {
        state.move_cursor(key, &items);
        assert_eq!(state.index(&items), index);
    }
    state.move_cursor("end", &[]);
    assert!(state.selected.is_none());
    assert_eq!(state.index(&items), 0);
}

#[test]
fn aliases_share_the_download_but_keep_distinct_display_entries() {
    for (engine, alias) in [
        (EngineKind::MySql, EngineKind::MariaDb),
        (EngineKind::Redis, EngineKind::Valkey),
    ] {
        assert_eq!(engine_family(&engine), engine_family(&alias));
        let entry = driver(engine);
        let other = driver(alias);
        assert_ne!(entry.id(), other.id());
        assert_eq!(
            entry.source().unwrap().source(),
            other.source().unwrap().source()
        );
    }
    for engine in EngineKind::all_builtin() {
        let listing = driver(engine.clone()).source().unwrap();
        assert_eq!(listing.kind, "driver");
        assert_eq!(listing.id, format!("koshdb/{}", engine_family(engine)));
    }
}

#[test]
fn search_preserves_the_selected_theme_after_install() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let host = ExtensionHost::with_dirs(tmp.path().to_owned(), tmp.path().join("extensions"))?;
    let themes = |filter| {
        data_rows(&host, Page::Themes, filter, "")
            .into_iter()
            .map(|row| Entry {
                page: Page::Themes,
                row,
            })
            .collect::<Vec<_>>()
    };
    let available = themes(MarketFilter::Available);
    let mut state = CatalogState::default();
    state.select(
        &available,
        available.iter().position(|e| e.matches("glacier")).unwrap(),
    );
    let selected = &available[state.index(&available)];
    assert_eq!(selected.source().unwrap().id, "koshdb/themes");
    let Choice::InstallPack(pack) = &selected.row.action else {
        panic!("expected install option")
    };
    pack.install(&host)?;
    let installed = themes(MarketFilter::Installed);
    let active = &installed[state.index(&installed)];
    assert_eq!(active.id(), "glacier");
    assert!(matches!(active.row.action, Choice::Theme(_)));
    assert!(
        !themes(MarketFilter::Available)
            .iter()
            .any(|entry| entry.id() == "glacier")
    );
    Ok(())
}
