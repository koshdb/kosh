#![cfg(feature = "driver-libsql")]

use anyhow::Result;
use database_domain::{ConnectionProfile, EngineKind, TlsMode};
use database_drivers::{DatabaseSession, libsql_driver::LibSqlSession};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Duration, timeout};

async fn fixture() -> Result<(TcpListener, LibSqlSession)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut profile = ConnectionProfile::new("loopback", EngineKind::LibSql);
    profile.uri = Some(format!("http://{}", listener.local_addr()?));
    profile.tls_mode = TlsMode::Disable;
    profile.query_timeout_secs = 5;
    Ok((listener, LibSqlSession::connect(&profile).await?))
}

async fn request(io: &mut BufReader<TcpStream>, path: &str) -> Result<Value> {
    let mut line = String::new();
    io.read_line(&mut line).await?;
    assert_eq!(line, format!("POST /v3/{path} HTTP/1.1\r\n"));
    let mut len = None;
    loop {
        line.clear();
        anyhow::ensure!(io.read_line(&mut line).await? > 0, "connection closed");
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
            len = Some(value.trim().parse::<usize>()?);
        }
    }
    let mut bytes = vec![0; len.unwrap()];
    io.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn reply(io: &mut BufReader<TcpStream>, status: &str, body: &str) -> Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
        body.len()
    );
    io.write_all(response.as_bytes()).await?;
    // Delay the HTTP terminator until after the last SQL row was delivered.
    tokio::time::sleep(Duration::from_millis(5)).await;
    io.write_all(b"0\r\n\r\n").await?;
    Ok(())
}

#[tokio::test]
async fn sequential_queries_rotate_the_baton_and_close_on_one_socket() -> Result<()> {
    let (listener, session) = fixture().await?;
    let server = async {
        let mut io = BufReader::new(listener.accept().await?.0);
        let mut baton = Value::Null;
        for step in 0..3 {
            let body = request(&mut io, "cursor").await?;
            assert_eq!(body["baton"], baton);
            if step == 1 {
                reply(
                    &mut io,
                    "400 Bad Request",
                    r#"{"message":"Expired","code":"STREAM_EXPIRED"}"#,
                )
                .await?;
                baton = Value::Null;
                continue;
            }
            baton = json!(format!("stream-{step}"));
            let response = [
                json!({"baton":baton}),
                json!({"type":"step_begin","step":0,"cols":[{"name":"n"}]}),
                json!({"type":"row","row":[{"type":"integer","value":"1"}]}),
                json!({"type":"step_end","affected_row_count":0}),
                json!({"type":"replication_index","replication_index":5}),
            ]
            .map(|entry| entry.to_string() + "\n")
            .concat();
            reply(&mut io, "200 OK", &response).await?;
        }
        let close = request(&mut io, "pipeline").await?;
        assert_eq!(close["baton"], baton);
        assert_eq!(close["requests"], json!([{"type":"close"}]));
        reply(
            &mut io,
            "200 OK",
            r#"{"baton":null,"results":[{"type":"ok","response":{"type":"close"}}]}"#,
        )
        .await?;
        assert_eq!(io.read(&mut [0; 1]).await?, 0);
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        session.ping().await?;
        session.ping().await?;
        session.close().await?;
        session.close().await?;
        assert!(session.ping().await.is_err());
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn incomplete_write_is_never_replayed() -> Result<()> {
    let (listener, session) = fixture().await?;
    let server = async {
        let mut io = BufReader::new(listener.accept().await?.0);
        let body = request(&mut io, "pipeline").await?;
        assert_eq!(body["requests"][0]["type"], "batch");
        drop(io);
        assert!(
            timeout(Duration::from_millis(250), listener.accept())
                .await
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        let sql = ["UPDATE counter SET n=n+1".into()];
        assert!(session.execute_batch_statements(&sql).await.is_err());
        assert!(session.ping().await.is_err());
        session.close().await
    };
    tokio::try_join!(server, client)?;
    Ok(())
}

#[tokio::test]
async fn expiry_inside_a_transaction_requires_reconnect() -> Result<()> {
    let (listener, session) = fixture().await?;
    let server = async {
        let mut io = BufReader::new(listener.accept().await?.0);
        let start = request(&mut io, "pipeline").await?;
        assert_eq!(start["requests"][1]["type"], "get_autocommit");
        let opened = json!({"baton":"transaction","results":[
            {"type":"ok","response":{"type":"batch","result":{"step_errors":[null],"step_results":[{
                "cols":[],"rows":[],"affected_row_count":0,"last_insert_rowid":null
            }]}}},
            {"type":"ok","response":{"type":"get_autocommit","is_autocommit":false}}
        ]});
        reply(&mut io, "200 OK", &opened.to_string()).await?;
        assert_eq!(request(&mut io, "cursor").await?["baton"], "transaction");
        reply(
            &mut io,
            "400 Bad Request",
            r#"{"message":"Expired","code":"STREAM_EXPIRED"}"#,
        )
        .await?;
        assert_eq!(io.read(&mut [0; 1]).await?, 0);
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        session.execute_batch_statements(&["BEGIN".into()]).await?;
        let error = session.ping().await.unwrap_err();
        assert!(error.to_string().contains("transaction expired"));
        assert!(
            session
                .execute("UPDATE orders SET status='paid'", 1)
                .await
                .is_err()
        );
        session.close().await
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn oversized_rows_preserve_preview_and_finish_the_stream() -> Result<()> {
    let (listener, session) = fixture().await?;
    let server = async {
        let mut io = BufReader::new(listener.accept().await?.0);
        request(&mut io, "cursor").await?;
        let response = [
            json!({"baton":"next"}),
            json!({"type":"step_begin","step":0,"cols":[{"name":"n"}]}),
            json!({"type":"row","row":[{"type":"integer","value":"1"}]}),
            json!({"type":"row","row":[{"type":"text","value":"x".repeat(2 * database_domain::PREVIEW_BYTES)}]}),
            json!({"type":"row","row":[{"type":"integer","value":"3"}]}),
            json!({"type":"step_end","affected_row_count":0}),
        ].map(|entry| entry.to_string() + "\n").concat();
        reply(&mut io, "200 OK", &response).await?;
        assert_eq!(request(&mut io, "pipeline").await?["baton"], "next");
        reply(
            &mut io,
            "200 OK",
            r#"{"baton":null,"results":[{"type":"ok","response":{"type":"close"}}]}"#,
        )
        .await
    };
    let client = async {
        let preview = session.execute("SELECT * FROM big", 10).await?;
        assert_eq!(preview.grid.row_count, 1);
        assert_eq!(preview.warnings, vec![database_domain::PREVIEW_NOTICE]);
        session.close().await
    };
    tokio::try_join!(server, client)?;
    Ok(())
}

#[tokio::test]
async fn truncated_cursor_never_reuses_the_header_baton() -> Result<()> {
    let (listener, session) = fixture().await?;
    let server = async {
        let mut io = BufReader::new(listener.accept().await?.0);
        request(&mut io, "cursor").await?;
        reply(&mut io, "200 OK", "{\"baton\":\"early\"}\n").await?;
        assert_eq!(io.read(&mut [0; 1]).await?, 0);
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        for _ in 0..2 {
            assert!(
                session
                    .ping()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("reconnect")
            );
        }
        session.close().await
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}
