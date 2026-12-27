use super::*;
use std::collections::BTreeMap;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const EMPTY: &str = r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
    <IsTruncated>false</IsTruncated></ListBucketResult>"#;
const FIRST: &str = r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
    <IsTruncated>true</IsTruncated><NextContinuationToken>next+/=</NextContinuationToken>
    <EncodingType>url</EncodingType>
    <Contents><Key>reports%2Fnotes+%E2%9C%93.txt</Key><Size>5</Size></Contents>
    </ListBucketResult>"#;

async fn fixture() -> (ConnectionProfile, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut p = ConnectionProfile::new("fixture", EngineKind::S3);
    p.host = "127.0.0.1".into();
    p.port = Some(listener.local_addr().unwrap().port());
    p.tls_mode = TlsMode::Disable;
    p.database = "test-bucket".into();
    p.username = "test-access".into();
    p.password = "test-secret".into();
    p.query_timeout_secs = 5;
    p.options.insert("prefix".into(), "reports/".into());
    (p, listener)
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
    let url = Url::parse(&format!("http://localhost{target}")).unwrap();
    (url, headers)
}

async fn reply(socket: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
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

#[test]
fn endpoint_enforces_tls_and_separates_bucket_from_host() {
    let mut p = ConnectionProfile::new("s3", EngineKind::S3);
    p.database = "test-bucket".into();
    let aws = bucket(&p).unwrap();
    assert_eq!(
        aws.base_url().as_str(),
        "https://test-bucket.s3.us-east-1.amazonaws.com/"
    );
    p.database = "test.bucket".into();
    assert_eq!(
        bucket(&p).unwrap().base_url().host_str(),
        Some("s3.us-east-1.amazonaws.com")
    );
    p.tls_mode = TlsMode::Disable;
    for host in [
        "s3.example.org",
        "localhost.evil",
        "localhost:80",
        "a@localhost",
        "https://localhost",
        "localhost/path",
    ] {
        p.host = host.into();
        assert!(bucket(&p).is_err());
    }
    for host in ["localhost", "127.0.0.1", "[::1]"] {
        p.host = host.into();
        assert_eq!(bucket(&p).unwrap().base_url().scheme(), "http");
    }
    for name in ["", "..", "../other", "test?private"] {
        p.database = name.into();
        assert!(bucket(&p).is_err());
    }
}

#[tokio::test]
async fn signed_list_and_preview_share_one_socket_and_close_it() {
    let (profile, listener) = fixture().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        for (max, prefix, token, body) in [
            ("1", "reports/", None, EMPTY),
            ("1000", "reports/notes", None, FIRST),
            ("1000", "reports/notes", Some("next+/="), EMPTY),
            ("10", "reports/ notes ", None, EMPTY),
        ] {
            let (url, headers) = request(&mut socket).await;
            let pairs: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(pairs["list-type"], "2");
            assert_eq!(pairs["max-keys"], max);
            assert_eq!(pairs["prefix"], prefix);
            assert_eq!(pairs.get("continuation-token").map(String::as_str), token);
            assert_eq!(pairs["X-Amz-Signature"].len(), 64);
            assert!(!headers.contains("test-secret"));
            reply(&mut socket, "200 OK", body).await;
        }
        let (url, headers) = request(&mut socket).await;
        assert_eq!(url.path(), "/test-bucket/reports/notes%20%E2%9C%93.txt");
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("range: bytes=0-65535\r\n")
        );
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "X-Amz-SignedHeaders" && v == "host;range")
        );
        reply(
            &mut socket,
            "206 Partial Content\r\nContent-Range: bytes 0-4/5",
            "hello",
        )
        .await;
        expect_close(&mut socket).await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    let catalog = session.introspect_catalog().await.unwrap();
    assert_eq!(catalog.databases[0].schemas[0].tables[0].name, OBJECTS);
    assert_eq!(session.activity().await, SessionActivity::Browsing);
    let page = |filter, offset| session.fetch_table_page_where(None, OBJECTS, filter, offset, 1200);
    let first = page(Some("notes"), 0).await.unwrap();
    assert_eq!(first.source_table.unwrap().name, OBJECTS);
    assert_eq!(
        first.grid.get(0, 0),
        Some(&Value::Text("reports/notes ✓.txt".into()))
    );
    assert_eq!(first.grid.get(0, 1), Some(&Value::I64(5)));
    assert!(first.has_more);
    assert!(page(None, 1).await.is_err());
    assert!(page(Some("notes"), 1000).await.is_err());
    let next = page(Some("notes"), 1).await.unwrap();
    assert!(!next.has_more);
    assert_eq!(next.page_offset, 1);
    for invalid in [
        "GET other/key",
        "GET reports/../other",
        "GET",
        "DELETE reports/test",
    ] {
        assert!(session.execute(invalid, 1).await.is_err());
    }
    let list = session.execute(r#"list " notes ""#, 10).await.unwrap();
    assert!(list.source_table.is_none());
    let preview = session
        .execute(r#"GET "reports/notes ✓.txt""#, 1)
        .await
        .unwrap();
    assert!(preview.source_table.is_none());
    assert_eq!(preview.grid.get(0, 1), Some(&Value::Text("hello".into())));
    session.close().await.unwrap();
    assert_eq!(session.activity().await, SessionActivity::Unavailable);
    assert!(session.ping().await.is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn anonymous_idle_release_resumes_at_cursor_without_an_extra_probe() {
    let (mut profile, listener) = fixture().await;
    profile.username.clear();
    assert!(S3Session::connect(&profile).await.is_err());
    profile.password.clear();
    profile
        .options
        .insert("browser_idle_secs".into(), "1".into());
    let (released, resume) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        for body in [EMPTY, FIRST] {
            let (url, _) = request(&mut socket).await;
            assert!(!url.as_str().contains("X-Amz-"));
            reply(&mut socket, "200 OK", body).await;
        }
        expect_close(&mut socket).await;
        released.send(()).unwrap();
        let (mut socket, _) = listener.accept().await.unwrap();
        let (url, _) = request(&mut socket).await;
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "continuation-token" && v == "next+/=")
        );
        reply(&mut socket, "200 OK", EMPTY).await;
        expect_close(&mut socket).await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    let first = session.fetch_table_page(None, OBJECTS, 0, 1).await.unwrap();
    assert!(first.has_more);
    resume.await.unwrap();
    assert_eq!(session.activity().await, SessionActivity::Released);
    let next = session.fetch_table_page(None, OBJECTS, 1, 1).await.unwrap();
    assert!(!next.has_more);
    session.close().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn redirects_are_refused_and_service_errors_are_redacted() {
    let (profile, listener) = fixture().await;
    let server = tokio::spawn(async move {
        for status in [
            "307 Temporary Redirect\r\nLocation: http://127.0.0.1:1/private",
            "403 Forbidden",
            "200 OK",
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = request(&mut socket).await;
            reply(&mut socket, status, "private").await;
        }
    });
    for expected in ["redirected", "denied", "Invalid S3 object listing"] {
        let result = S3Session::connect(&profile).await;
        let error = format!("{:#}", result.err().unwrap());
        assert!(error.contains(expected), "{error}");
        for secret in [
            "private",
            "test-access",
            "test-secret",
            "X-Amz-",
            "reports/",
        ] {
            assert!(!error.contains(secret));
        }
    }
    server.await.unwrap();
}

#[tokio::test]
async fn previews_bound_response_size_and_handle_split_utf8() {
    let (profile, listener) = fixture().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = request(&mut socket).await;
        reply(&mut socket, "200 OK", EMPTY).await;
        let _ = request(&mut socket).await;
        let mut response = b"HTTP/1.1 206 Partial Content\r\nContent-Length: 65536\r\nContent-Range: bytes 0-65535/65538\r\n\r\n".to_vec();
        response.resize(response.len() + TEXT_LIMIT - 1, b'x');
        response.push(0xe2); // First byte of a multibyte character at the boundary.
        socket.write_all(&response).await.unwrap();
        let _ = request(&mut socket).await;
        reply(&mut socket, "200 OK", "binary\0data").await;
        let _ = request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n")
            .await
            .unwrap();
        expect_close(&mut socket).await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    let preview = session.execute("GET reports/test", 1).await.unwrap();
    assert_eq!(preview.warnings.len(), 1);
    assert!(matches!(preview.grid.get(0, 1), Some(Value::Text(s)) if s.len() == TEXT_LIMIT-1));
    for expected in ["UTF-8", "exceeds"] {
        let error = session.execute("GET reports/test", 1).await.unwrap_err();
        assert!(error.to_string().contains(expected));
    }
    session.close().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn disconnect_interrupts_a_stalled_read_and_rejects_queued_work() {
    let (profile, listener) = fixture().await;
    let (busy, started) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = request(&mut socket).await;
        reply(&mut socket, "200 OK", EMPTY).await;
        let _ = request(&mut socket).await;
        busy.send(()).unwrap();
        expect_close(&mut socket).await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    let close = async {
        started.await.unwrap();
        assert_eq!(session.activity().await, SessionActivity::Busy);
        timeout(Duration::from_secs(2), session.close())
            .await
            .unwrap()
            .unwrap();
    };
    let (read, queued, ()) =
        tokio::join!(biased; session.execute("GET reports/test", 1), session.ping(), close);
    assert!(read.is_err());
    assert!(queued.is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn folder_paging_and_binary_seeks_share_one_signed_session() {
    let (mut profile, listener) = fixture().await;
    // A profile can be scoped to a partial name, not necessarily a directory.
    profile.options.insert("prefix".into(), "reports/20".into());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = request(&mut socket).await;
        reply(&mut socket, "200 OK", EMPTY).await;
        for (suffix, cursor, body) in [
            (
                "",
                None,
                r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
                <IsTruncated>true</IsTruncated><NextContinuationToken>more+/=</NextContinuationToken>
                <EncodingType>url</EncodingType>
                <CommonPrefixes><Prefix>reports%2F2026+%23%2F</Prefix></CommonPrefixes>
                </ListBucketResult>"#,
            ),
            ("", Some("more+/="), EMPTY),
            (
                "26 #/",
                None,
                r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
                <IsTruncated>false</IsTruncated>
                <Contents><Key>reports/2026 #/</Key><Size>0</Size></Contents>
                <Contents><Key>reports/2026 #/cover.bin</Key><Size>8</Size><ETag>"v1"</ETag>
                <LastModified>2026-01-01T00:00:00Z</LastModified></Contents>
                </ListBucketResult>"#,
            ),
        ] {
            let (url, _) = request(&mut socket).await;
            let args: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(args["delimiter"], "/");
            assert_eq!(args["prefix"], format!("reports/20{suffix}"));
            assert_eq!(args["max-keys"], "2");
            assert_eq!(args.get("continuation-token").map(String::as_str), cursor);
            assert_eq!(args["X-Amz-Signature"].len(), 64);
            reply(&mut socket, "200 OK", body).await;
        }
        for (start, end, bytes) in [(2, 4, "abc"), (6, 7, "\0d")] {
            let (url, headers) = request(&mut socket).await;
            assert_eq!(url.path(), "/test-bucket/reports/2026%20%23/cover.bin");
            let headers = headers.to_ascii_lowercase();
            assert!(headers.contains(&format!("range: bytes={start}-{}\r\n", start + 2)));
            assert!(headers.contains("if-match: \"v1\"\r\n"));
            assert!(
                url.query_pairs()
                    .any(|(k, v)| k == "X-Amz-SignedHeaders" && v == "host;if-match;range")
            );
            reply(
                &mut socket,
                &format!(
                    "206 Partial Content\r\nContent-Range: bytes {start}-{end}/8\r\nETag: \"v1\""
                ),
                bytes,
            )
            .await;
        }
        expect_close(&mut socket).await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    let root = session
        .execute(r#"BROWSE {"prefix":"","cursor":null}"#, 2)
        .await
        .unwrap();
    assert_eq!(root.grid.get(0, 0), Some(&Value::Text("folder".into())));
    assert_eq!(
        root.grid.get(0, 1),
        Some(&Value::Text("reports/2026 #/".into()))
    );
    assert!(root.has_more);
    assert_eq!(root.messages, ["more+/="]);
    let page = session
        .execute(r#"BROWSE {"prefix":"","cursor":"more+/="}"#, 2)
        .await
        .unwrap();
    assert!(!page.has_more && page.messages.is_empty());
    let files = session
        .execute(r#"BROWSE {"prefix":"26 #/"}"#, 2)
        .await
        .unwrap();
    assert_eq!(files.grid.row_count, 1);
    assert_eq!(
        files.grid.cells.as_slice(),
        &[
            Value::Text("file".into()),
            Value::Text("reports/2026 #/cover.bin".into()),
            Value::I64(8),
            Value::Text("2026-01-01T00:00:00Z".into()),
            Value::Text("\"v1\"".into()),
        ]
    );
    for (offset, expected, more) in [(2, b"abc".as_slice(), true), (6, b"\0d".as_slice(), false)] {
        let args = serde_json::json!({
            "key": "reports/2026 #/cover.bin", "offset": offset, "length": 3, "etag": "\"v1\""
        });
        let part = session.execute(&format!("READ {args}"), 1).await.unwrap();
        assert_eq!(part.grid.get(0, 0), Some(&Value::Bytes(expected.into())));
        assert_eq!(part.has_more, more);
    }
    session.close().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn malformed_reads_and_folder_paths_make_no_requests() {
    let (profile, listener) = fixture().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = request(&mut socket).await;
        reply(&mut socket, "200 OK", EMPTY).await;
        expect_close(&mut socket).await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    for command in [
        r#"BROWSE {"prefix":"wrong"}"#,
        r#"BROWSE {"prefix":"../"}"#,
        r#"BROWSE {"prefix":"","cursor":0}"#,
        r#"READ {"key":"reports/../foo","offset":0,"length":1}"#,
        r#"READ {"key":"other/file","offset":0,"length":1}"#,
        r#"READ {"key":"reports/a","offset":0,"length":0}"#,
        r#"READ {"key":"reports/a","offset":0,"length":262145}"#,
        r#"READ {"key":"reports/a","offset":18446744073709551615,"length":2}"#,
        r#"READ {"key":"reports/a","offset":0,"length":1,"etag":"*"}"#,
        r#"READ {"key":"reports/a","offset":0,"length":1,"etag":"\"v1\r\nx-header: bad\""}"#,
    ] {
        assert!(session.execute(command, 1).await.is_err(), "{command}");
    }
    session.close().await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn changed_objects_wrong_ranges_and_out_of_folder_responses_are_rejected() {
    let (profile, listener) = fixture().await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = request(&mut socket).await;
        reply(&mut socket, "200 OK", EMPTY).await;
        let _ = request(&mut socket).await;
        reply(
            &mut socket,
            "200 OK",
            r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
             <IsTruncated>false</IsTruncated>
             <CommonPrefixes><Prefix>private/</Prefix></CommonPrefixes>
             </ListBucketResult>"#,
        )
        .await;
        // Invalid response headers can cause the pooled socket to be discarded.
        for status in [
            "200 OK\r\nETag: \"v1\"",
            "206 Partial Content\r\nContent-Range: bytes 0-2/10\r\nETag: \"v1\"",
            "206 Partial Content\r\nContent-Range: bytes 3-5/10\r\nETag: \"v2\"",
            "206 Partial Content\r\nContent-Range: bytes 3-4/10\r\nETag: \"v1\"",
            "412 Precondition Failed",
        ] {
            let _ = request(&mut socket).await;
            reply(
                &mut socket,
                &format!("{status}\r\nConnection: close"),
                "abc",
            )
            .await;
            drop(socket);
            (socket, _) = listener.accept().await.unwrap();
        }
        let _ = request(&mut socket).await;
        reply(
            &mut socket,
            "206 Partial Content\r\nContent-Range: bytes 3-5/10\r\nETag: \"v1\"",
            "ab",
        )
        .await;
    });
    let session = S3Session::connect(&profile).await.unwrap();
    assert!(session.execute(r#"BROWSE {"prefix":""}"#, 1).await.is_err());
    for expected in [
        "honor",
        "Inconsistent",
        "changed",
        "Inconsistent",
        "changed",
        "Incomplete",
    ] {
        let err = session
            .execute(
                r#"READ {"key":"reports/secret","offset":3,"length":3,"etag":"\"v1\""}"#,
                1,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains(expected), "{err}");
        assert!(!err.to_string().contains("secret"));
    }
    session.close().await.unwrap();
    server.await.unwrap();
}
