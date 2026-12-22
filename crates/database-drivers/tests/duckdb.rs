#![cfg(feature = "driver-duckdb")]

use database_domain::{ConnectionProfile, EngineKind, Value};
use database_drivers::{DatabaseSession, duckdb_driver::DuckDbSession};

#[tokio::test]
async fn bounds_large_reads_without_changing_paging_or_aggregates() -> anyhow::Result<()> {
    let profile = ConnectionProfile::new("fixture", EngineKind::DuckDb);
    let session = DuckDbSession::connect(&profile).await?;
    let page = session
        .execute(
            "/* preview */ SELECT i, 'a;b' FROM range(1000000) t(i); -- end",
            10,
        )
        .await?;
    assert_eq!(page.grid.row_count, 10);
    assert!(page.has_more);
    let page = session
        .execute(
            "WITH t AS (SELECT * FROM range(1000)) SELECT * FROM t ORDER BY range DESC LIMIT 50 OFFSET 10",
            3,
        )
        .await?;
    assert_eq!(page.grid.get(0, 0), Some(&Value::I64(989)));
    assert!(page.has_more);
    let end = session.execute("FROM range(5) LIMIT 2 OFFSET 3", 2).await?;
    assert_eq!(end.grid.get(1, 0), Some(&Value::I64(4)));
    assert!(!end.has_more);
    let total = session
        .execute("SELECT count(*) FROM range(1000000)", 1)
        .await?;
    assert_eq!(total.grid.get(0, 0), Some(&Value::I64(1_000_000)));
    assert!(!total.has_more);
    session.execute("CREATE TABLE t(i BIGINT)", 1).await?;
    session
        .execute("INSERT INTO t SELECT * FROM range(50)", 1)
        .await?;
    session
        .execute(
            "WITH a AS (SELECT 2 AS n) UPDATE t SET i = i + a.n FROM a",
            1,
        )
        .await?;
    let result = session.execute("SELECT count(*), min(i) FROM t", 1).await?;
    assert_eq!(result.grid.get(0, 0), Some(&Value::I64(50)));
    assert_eq!(result.grid.get(0, 1), Some(&Value::I64(2)));
    session.close().await
}

#[tokio::test]
async fn read_only_queries_reject_mutating_ctes_and_multiple_statements() -> anyhow::Result<()> {
    let mut profile = ConnectionProfile::new("fixture", EngineKind::DuckDb);
    let file = std::env::temp_dir().join(format!("{}.duckdb", uuid::Uuid::new_v4()));
    duckdb::Connection::open(&file)?.execute_batch("CREATE TABLE t AS SELECT 1 AS n")?;
    profile.file_path = Some(file.to_string_lossy().into_owned());
    profile.read_only = true;
    let session = DuckDbSession::connect(&profile).await?;
    assert!(
        session
            .execute("SELECT 1; CREATE TABLE t(i int)", 5)
            .await
            .is_err()
    );
    assert!(
        session
            .execute("WITH a AS (SELECT 1) DELETE FROM t", 5)
            .await
            .is_err()
    );
    let result = session.execute("SELECT count(*) FROM t", 1).await?;
    assert_eq!(result.grid.get(0, 0), Some(&Value::I64(1)));
    drop(session);
    std::fs::remove_file(file)?;
    Ok(())
}

#[tokio::test]
async fn catalog_reports_all_primary_key_columns_but_not_unique_values() -> anyhow::Result<()> {
    let profile = ConnectionProfile::new("keys", EngineKind::DuckDb);
    let session = DuckDbSession::connect(&profile).await?;
    session
        .execute(
            "CREATE TABLE items (tenant INT, id INT, sku VARCHAR UNIQUE, PRIMARY KEY(tenant, id))",
            1,
        )
        .await?;
    let snapshot = session.introspect_catalog().await?;
    let (_, table) = snapshot
        .all_tables()
        .into_iter()
        .find(|(_, t)| t.name == "items")
        .unwrap();
    let keys: Vec<_> = table
        .columns
        .iter()
        .filter(|c| c.is_primary_key)
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(keys, ["tenant", "id"]);
    session.close().await
}

#[tokio::test]
async fn escaped_quotes_keep_semicolons_inside_selected_text() -> anyhow::Result<()> {
    let session =
        DuckDbSession::connect(&ConnectionProfile::new("fixture", EngineKind::DuckDb)).await?;
    for sql in [r"SELECT E'it\'s;ok'", r"SELECT e'it\'s;ok';"] {
        let result = session.execute(sql, 2).await?;
        assert_eq!(result.grid.get(0, 0).unwrap().display_full(), "it's;ok");
    }
    assert!(
        session
            .execute(r"SELECT E'it\'s;ok'; SELECT 2", 2)
            .await
            .is_err()
    );
    Ok(())
}
