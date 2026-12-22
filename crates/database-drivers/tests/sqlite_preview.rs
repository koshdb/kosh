#![cfg(feature = "driver-sqlite")]

use database_domain::{ConnectionProfile, EngineKind, PREVIEW_NOTICE, Value};
use database_drivers::{DatabaseSession, sqlite_driver::SqliteSession};

#[tokio::test]
async fn oversized_first_row_stops_the_preview_without_skipping_ahead() -> anyhow::Result<()> {
    let session =
        SqliteSession::connect(&ConnectionProfile::new("test", EngineKind::Sqlite)).await?;
    for sql in [
        "SELECT zeroblob(24 * 1024 * 1024) UNION ALL SELECT 1",
        "SELECT zeroblob(2097152), zeroblob(2097152)",
        "SELECT CAST(replace(hex(zeroblob(750000)), '0', x'ff') AS TEXT)",
    ] {
        let result = session.execute(sql, 10).await?;
        assert_eq!(result.grid.row_count, 0, "{sql}");
        assert_eq!(result.warnings, vec![PREVIEW_NOTICE]);
        assert!(!result.has_more);
    }
    Ok(())
}

#[tokio::test]
async fn paging_only_checks_rows_that_belong_to_this_page() -> anyhow::Result<()> {
    let session =
        SqliteSession::connect(&ConnectionProfile::new("test", EngineKind::Sqlite)).await?;
    session
        .execute(
            "CREATE VIEW sample AS SELECT 1 AS id, 'small' AS payload
         UNION ALL SELECT 2, zeroblob(4194304) UNION ALL SELECT 3, 'last'",
            1,
        )
        .await?;
    let first = session.fetch_table_page(None, "sample", 0, 1).await?;
    assert_eq!(first.grid.get(0, 0), Some(&Value::I64(1)));
    assert!(first.has_more);
    assert!(first.warnings.is_empty());

    for offset in [0, 1] {
        let page = session.fetch_table_page(None, "sample", offset, 3).await?;
        assert_eq!(page.grid.row_count, 1 - offset);
        assert_eq!(page.page_offset, offset);
        assert!(!page.has_more);
        assert_eq!(page.total_estimated_rows, None);
        assert_eq!(page.warnings, vec![PREVIEW_NOTICE]);
    }
    let last = session.fetch_table_page(None, "sample", 2, 3).await?;
    assert_eq!(last.grid.get(0, 0), Some(&Value::I64(3)));
    assert_eq!(last.total_estimated_rows, Some(3));
    assert!(last.warnings.is_empty());
    Ok(())
}

#[tokio::test]
async fn dense_json_does_not_need_a_value_tree() -> anyhow::Result<()> {
    let session =
        SqliteSession::connect(&ConnectionProfile::new("test", EngineKind::Sqlite)).await?;
    let result = session
        .execute(
            "SELECT '[' || replace(hex(zeroblob(125000)), '0', '0,') || '1]'",
            1,
        )
        .await?;
    assert!(matches!(result.grid.get(0, 0), Some(Value::Json(text)) if text.len() == 500003));
    assert!(result.warnings.is_empty());
    Ok(())
}

#[tokio::test]
async fn foreign_keys_use_the_canonical_table_name() -> anyhow::Result<()> {
    let session =
        SqliteSession::connect(&ConnectionProfile::new("test", EngineKind::Sqlite)).await?;
    session
        .execute("CREATE TABLE Users(id INTEGER PRIMARY KEY)", 1)
        .await?;
    session
        .execute("CREATE TABLE orders(owner INTEGER REFERENCES users(id))", 1)
        .await?;
    let snapshot = session.introspect_catalog().await?;
    let (_, table) = snapshot
        .all_tables()
        .into_iter()
        .find(|(_, t)| t.name == "orders")
        .unwrap();
    assert_eq!(table.foreign_keys[0].ref_table, "Users");
    session.close().await
}

#[tokio::test]
async fn interrupted_sessions_cannot_start_short_writes() -> anyhow::Result<()> {
    let session =
        SqliteSession::connect(&ConnectionProfile::new("test", EngineKind::Sqlite)).await?;
    session.execute("CREATE TABLE items(n)", 1).await?;
    session.interrupt();
    let insert = "INSERT INTO items VALUES(1)";
    for error in [
        session.execute(insert, 1).await.err(),
        session
            .execute_batch_statements(&[insert.into()])
            .await
            .err(),
    ] {
        assert!(error.unwrap().to_string().contains("disconnected"));
    }
    Ok(())
}
