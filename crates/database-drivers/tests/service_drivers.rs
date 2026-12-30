//! Real HTTP/1.1 requests to disposable loopback fixtures. No external services,
//! credentials, fixed ports, or TLS overrides required.
#![cfg(any(
    feature = "driver-rabbitmq",
    feature = "driver-jenkins",
    feature = "driver-kubernetes"
))]

use database_domain::{ConnectionProfile, EngineKind, SessionActivity, TlsMode, Value};
#[cfg(any(feature = "driver-rabbitmq", feature = "driver-kubernetes"))]
use database_drivers::DatabaseSession;
use database_drivers::{
    external_driver_process::ExternalProcessSession, session_manager::is_builtin,
};
use driver_plugin_sdk::DriverManifest;
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use url::Url;

async fn fixture(engine: EngineKind) -> (ConnectionProfile, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut p = ConnectionProfile::new("fixture", engine);
    p.host = "127.0.0.1".into();
    p.port = Some(listener.local_addr().unwrap().port());
    p.tls_mode = TlsMode::Disable;
    p.query_timeout_secs = 5;
    if p.engine != EngineKind::Kubernetes {
        p.username = "test".into();
    }
    p.password = "fixture".into();
    (p, listener)
}

async fn worker(profile: &ConnectionProfile) -> anyhow::Result<ExternalProcessSession> {
    let manifest = DriverManifest {
        id: profile.engine.id().into(),
        name: profile.engine.display_name().into(),
        version: env!("CARGO_PKG_VERSION").into(),
        executable: env!("CARGO_BIN_EXE_kosh-driver").into(),
        args: vec![],
        author: "Kosh".into(),
        description: String::new(),
        default_port: profile.engine.default_port(),
        supports_sql: false,
    };
    ExternalProcessSession::connect(profile, &manifest).await
}

async fn request(socket: &mut TcpStream) -> (Url, String) {
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).await.unwrap() > 0);
        assert!(headers.len() < 16384);
    }
    let target = headers
        .strip_prefix("GET ")
        .unwrap()
        .split_once(' ')
        .unwrap()
        .0;
    (
        Url::parse(&format!("http://localhost{target}")).unwrap(),
        headers,
    )
}

async fn reply(socket: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}

async fn expect_close(socket: &mut TcpStream) {
    let eof = timeout(Duration::from_secs(4), socket.read_u8())
        .await
        .unwrap();
    assert_eq!(eof.unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
}

fn param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

#[cfg(feature = "driver-rabbitmq")]
#[tokio::test]
async fn rabbitmq_worker_reuses_socket_and_paginates_within_the_vhost() -> anyhow::Result<()> {
    let (mut p, listener) = fixture(EngineKind::RabbitMq).await;
    p.read_only = false; // A persisted setting cannot enable write access.
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (url, headers) = request(&mut socket).await;
        assert_eq!(url.path(), "/api/whoami");
        assert!(headers.contains("authorization: Basic dGVzdDpmaXh0dXJl\r\n"));
        reply(&mut socket, r#"{"name":"test"}"#).await;
        for page in [1, 2] {
            let (url, _) = request(&mut socket).await;
            assert_eq!(url.path(), "/api/queues/%2F");
            assert_eq!(param(&url, "page"), Some(page.to_string()));
            assert_eq!(param(&url, "page_size").as_deref(), Some("1"));
            assert_eq!(param(&url, "disable_stats").as_deref(), Some("true"));
            reply(&mut socket, &format!(r#"{{"page":{page},"page_count":2,"items":[{{"name":"inbox","durable":true,"auto_delete":false,"messages":{page}}}]}}"#)).await;
        }
        let (url, _) = request(&mut socket).await;
        assert_eq!(url.path(), "/api/exchanges/%2F");
        reply(&mut socket, r#"{"page":1,"page_count":1,"items":[{"name":"updates","type":"fanout","durable":true,"auto_delete":false,"internal":false}]}"#).await;
        expect_close(&mut socket).await;
    });
    let session = worker(&p).await?;
    assert_eq!(session.activity().await, SessionActivity::Browsing);
    let catalog = session.introspect_catalog().await?;
    assert!(catalog.find_table(None, "exchanges").is_some());
    let first = session.fetch_table_page(None, "queues", 0, 1).await?;
    assert!(first.has_more);
    assert_eq!(first.grid.get(0, 4), Some(&Value::I64(1)));
    let next = session.fetch_table_page(None, "queues", 1, 1).await?;
    assert!(!next.has_more);
    assert_eq!(next.grid.get(0, 4), Some(&Value::I64(2)));
    assert_eq!(next.page_offset, 1);
    assert!(session.execute("DELETE queues", 1).await.is_err());
    assert!(
        session
            .execute_batch_statements(&["DROP".into()])
            .await
            .is_err()
    );
    assert!(
        session
            .fetch_table_page_where(None, "queues", Some("x = 2"), 0, 1)
            .await
            .is_err()
    );
    let exchange = session.execute("list exchanges", 1).await?;
    assert_eq!(exchange.grid.get(0, 1), Some(&Value::Text("fanout".into())));
    session.close().await?;
    server.await?;
    Ok(())
}

#[cfg(feature = "driver-jenkins")]
#[tokio::test]
async fn jenkins_tabs_share_one_session_and_use_bounded_tree_ranges() -> anyhow::Result<()> {
    let (mut p, listener) = fixture(EngineKind::Jenkins).await;
    p.database = "/builds/jenkins/".into();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (url, _) = request(&mut socket).await;
        assert_eq!(url.path(), "/builds/jenkins/api/json");
        assert_eq!(param(&url, "tree").as_deref(), Some("mode"));
        reply(&mut socket, r#"{"mode":"NORMAL"}"#).await;
        for _ in 0..2 {
            let (url, headers) = request(&mut socket).await;
            assert!(headers.contains("authorization: Basic dGVzdDpmaXh0dXJl\r\n"));
            assert_eq!(
                param(&url, "tree").as_deref(),
                Some("jobs[name,color,lastBuild[number,result]]{0,2}")
            );
            reply(&mut socket, r#"{"jobs":[{"name":"build","color":"blue","lastBuild":{"number":12,"result":"SUCCESS"}},{"name":"other"}]}"#).await;
        }
        let (url, _) = request(&mut socket).await;
        assert_eq!(url.path(), "/builds/jenkins/queue/api/json");
        assert_eq!(
            param(&url, "tree").as_deref(),
            Some("items[id,task[name],blocked,stuck]{1,3}")
        );
        reply(
            &mut socket,
            r#"{"items":[{"id":32,"task":{"name":"publish"},"blocked":false,"stuck":false}]}"#,
        )
        .await;
        expect_close(&mut socket).await;
    });
    let manager = database_drivers::ConnectionManager::new()?;
    let (tab1, tab2) = tokio::try_join!(manager.connect(&p), manager.connect(&p))?;
    assert!(std::sync::Arc::ptr_eq(&tab1, &tab2));
    assert_eq!(manager.server_usage(&p), Some((1, 1)));
    let (a, b) = tokio::try_join!(
        tab1.fetch_table_page(None, "jobs", 0, 1),
        tab2.execute("LIST jobs", 1)
    )?;
    assert_eq!(a.grid.row_count, 1);
    assert_eq!(a.grid.get(0, 2), Some(&Value::I64(12)));
    assert!(a.has_more && b.has_more);
    let queue = tab1.fetch_table_page(None, "queue", 1, 1).await?;
    assert_eq!(queue.grid.get(0, 1), Some(&Value::Text("publish".into())));
    manager.disconnect(p.id).await?;
    assert!(tab2.execute("LIST jobs", 1).await.is_err());
    assert_eq!(manager.server_usage(&p), Some((0, 1)));
    server.await?;
    Ok(())
}

#[cfg(feature = "driver-kubernetes")]
#[tokio::test]
async fn kubernetes_worker_keeps_cursor_after_idle_without_an_extra_probe() -> anyhow::Result<()> {
    let (mut p, listener) = fixture(EngineKind::Kubernetes).await;
    p.database = "demo".into();
    p.options.insert("browser_idle_secs".into(), "1".into());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (url, _) = request(&mut socket).await;
        assert_eq!(url.path(), "/version");
        reply(&mut socket, r#"{"gitVersion":"v1.34.0"}"#).await;
        let (url, headers) = request(&mut socket).await;
        assert_eq!(url.path(), "/api/v1/namespaces/demo/pods");
        assert_eq!(param(&url, "includeObject").as_deref(), Some("None"));
        assert!(headers.contains("authorization: Bearer fixture\r\n"));
        assert!(headers.contains("accept: application/json;as=Table;g=meta.k8s.io;v=v1\r\n"));
        reply(&mut socket, r#"{"kind":"Table","metadata":{"continue":"next+/="},"columnDefinitions":[{"name":"Name","type":"string"}],"rows":[{"cells":["one"],"object":{"private":"sensitive"}}]}"#).await;
        expect_close(&mut socket).await;
        let (mut socket, _) = listener.accept().await.unwrap();
        let (url, _) = request(&mut socket).await;
        assert_eq!(url.path(), "/api/v1/namespaces/demo/pods");
        assert_eq!(param(&url, "continue").as_deref(), Some("next+/="));
        reply(&mut socket, r#"{"kind":"Table","metadata":{},"columnDefinitions":[{"name":"Name","type":"string"}],"rows":[{"cells":["two"]}]}"#).await;
        for (resource, group) in [
            ("services", "/api/v1"),
            ("deployments", "/apis/apps/v1"),
            ("statefulsets", "/apis/apps/v1"),
            ("jobs", "/apis/batch/v1"),
        ] {
            let (url, _) = request(&mut socket).await;
            assert_eq!(url.path(), format!("{group}/namespaces/demo/{resource}"));
            assert_eq!(param(&url, "continue"), None);
            reply(&mut socket, r#"{"kind":"Table","metadata":{},"columnDefinitions":[{"name":"Name","type":"string"}],"rows":null}"#).await;
        }
        expect_close(&mut socket).await;
    });
    let session = worker(&p).await?;
    assert!(
        session
            .fetch_table_page(None, "secrets", 0, 1)
            .await
            .is_err()
    );
    let first = session.fetch_table_page(None, "pods", 0, 1).await?;
    assert!(first.has_more);
    assert!(!serde_json::to_string(&first)?.contains("sensitive"));
    assert!(session.fetch_table_page(None, "jobs", 1, 1).await.is_err());
    timeout(Duration::from_secs(4), async {
        while session.activity().await != SessionActivity::Released {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await?;
    let second = session.fetch_table_page(None, "pods", 1, 1).await?;
    assert!(!second.has_more);
    assert_eq!(second.grid.get(0, 0), Some(&Value::Text("two".into())));
    for resource in ["services", "deployments", "statefulsets", "jobs"] {
        assert_eq!(
            session
                .fetch_table_page(None, resource, 0, 1)
                .await?
                .grid
                .row_count,
            0
        );
    }
    session.close().await?;
    server.await?;
    Ok(())
}

#[tokio::test]
async fn rejects_redirects_oversized_payloads_and_errors_without_disclosing_data()
-> anyhow::Result<()> {
    let engine = EngineKind::all_builtin()
        .iter()
        .find(|e| e.is_service() && is_builtin(e))
        .unwrap();
    for (status, extra, message) in [
        (
            "302 Found",
            "Location: http://localhost/?token=private\r\n",
            "Redirect refused",
        ),
        ("403 Forbidden", "", "Access denied"),
        ("429 Too Many Requests", "", "rate limit"),
        ("200 OK", "Content-Length: 3000000\r\n", "exceeds 2 MiB"),
        ("200 OK", "", "Unexpected API response"),
    ] {
        let (p, listener) = fixture(engine.clone()).await;
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            request(&mut socket).await;
            socket
                .write_all(
                    format!("HTTP/1.1 {status}\r\n{extra}Connection: close\r\n\r\nprivate")
                        .as_bytes(),
                )
                .await
                .unwrap();
        });
        let error = worker(&p)
            .await
            .err()
            .expect("Rejected response")
            .to_string();
        assert!(!error.contains("private") && !error.contains("fixture"));
        assert!(error.contains(message), "{error}");
        server.await?;
    }
    Ok(())
}

#[tokio::test]
async fn interrupt_closes_an_in_flight_request_and_prevents_a_second_login() -> anyhow::Result<()> {
    let engine = EngineKind::all_builtin()
        .iter()
        .find(|e| e.is_service() && is_builtin(e))
        .unwrap();
    let (p, listener) = fixture(engine.clone()).await;
    let (started, receive) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        request(&mut socket).await;
        reply(
            &mut socket,
            r#"{"name":"test","mode":"NORMAL","gitVersion":"v1.34.0"}"#,
        )
        .await;
        request(&mut socket).await;
        started.send(()).unwrap();
        expect_close(&mut socket).await;
    });
    let session = database_drivers::session_manager::open_native_session(&p).await?;
    let tab = session.clone();
    let in_flight = tokio::spawn(async move { tab.execute(engine.sample_query(), 1).await });
    timeout(Duration::from_secs(3), receive).await??;
    assert_eq!(session.activity().await, SessionActivity::Busy);
    session.interrupt();
    assert!(timeout(Duration::from_secs(2), in_flight).await??.is_err());
    session.close().await?;
    assert_eq!(session.activity().await, SessionActivity::Unavailable);
    assert!(session.ping().await.is_err());
    server.await?;
    Ok(())
}
