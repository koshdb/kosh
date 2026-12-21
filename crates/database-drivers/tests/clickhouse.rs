#![cfg(feature = "driver-clickhouse")]

use database_domain::{ConnectionProfile, EngineKind, TlsMode, Value};
use database_drivers::{DatabaseSession, clickhouse_driver::ClickHouseSession};

#[tokio::test]
#[ignore = "requires a loopback ClickHouse HTTP fixture on port 8431"]
async fn clickhouse_reads_complete_chunks_and_limits_preview_bytes() -> anyhow::Result<()> {
    let mut profile = ConnectionProfile::new("fixture", EngineKind::ClickHouse);
    profile.host = "127.0.0.1".into();
    profile.port = Some(8431);
    profile.username = "default".into();
    profile.database = "default".into();
    profile.tls_mode = TlsMode::Disable;
    profile.read_only = true;
    let session = ClickHouseSession::connect(&profile).await?;
    for _ in 0..8 {
        let page = session
            .fetch_table_page(Some("system"), "one", 0, 10)
            .await?;
        assert_eq!(page.grid.row_count, 1);
    }
    let result = session
        .execute(
            "SELECT number FROM numbers(30000) SETTINGS max_block_size = 256",
            30000,
        )
        .await?;
    assert_eq!(result.grid.row_count, 30000);
    assert_eq!(result.grid.get(29999, 0), Some(&Value::I64(29999)));
    let page = session
        .execute(
            "SELECT number FROM numbers(1000000) LIMIT 999900 OFFSET 100",
            10,
        )
        .await?;
    assert_eq!(page.grid.row_count, 10);
    assert_eq!(page.grid.get(0, 0), Some(&Value::I64(100)));
    assert!(page.has_more);
    let small = session
        .execute("SELECT number FROM numbers(100) LIMIT 3", 10)
        .await?;
    assert_eq!(small.grid.row_count, 3);
    assert!(!small.has_more);
    let preview = session
        .execute("SELECT repeat('x', 16384) FROM numbers(257)", 257)
        .await?;
    assert!((1..257).contains(&preview.grid.row_count));
    assert!(!preview.has_more);
    assert_eq!(preview.warnings, [database_domain::PREVIEW_NOTICE]);
    assert!(preview.grid.approx_mem_bytes() <= database_domain::PREVIEW_BYTES);
    session.ping().await?;
    session.close().await
}
