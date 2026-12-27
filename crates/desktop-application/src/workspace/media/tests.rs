use super::*;

#[tokio::test]
async fn player_reports_completion_when_the_reader_stops() -> Result<()> {
    let (tx, rx) = mpsc::channel(1);
    let mut player = listen("audio/ogg", 12, tx).await?;
    let finished = player.completion().unwrap();
    drop(rx);
    timeout(Duration::from_secs(2), finished).await??;
    assert!(!player.is_active());
    Ok(())
}

#[test]
fn playable_media_is_an_allowlist() {
    assert_eq!(mime("photos/clip.MP4"), Some("video/mp4"));
    assert_eq!(mime("music/archive.mix.FLAC"), Some("audio/flac"));
    for name in [
        "clip.mp4.html",
        "video",
        "feed.m3u8",
        "picture.svg",
        "audio.wav\r\n",
    ] {
        assert_eq!(mime(name), None);
    }
}

#[test]
fn seeks_are_single_bounded_byte_ranges() {
    for (range, expected) in [
        ("bytes=0-1", 0..2),
        ("bytes=15-", 15..20),
        ("bytes=-2", 18..20),
        ("bytes=-22", 0..20),
        ("bytes=19-21", 19..20),
        ("bytes=19-18446744073709551615", 19..20),
    ] {
        assert_eq!(byte_range(range, 20), Some(expected));
    }
    for range in [
        "bytes=-",
        "bytes=0-1,3-4",
        "bytes=-0",
        "bytes=3-1",
        "bytes=20-",
        "bytes=+1-2",
        "bytes=18446744073709551616-",
        "seconds=0-1",
    ] {
        assert!(byte_range(range, 20).is_none());
    }
}

async fn request(host: &str, message: &str) -> Result<String> {
    let mut stream = TcpStream::connect(host).await?;
    stream.write_all(message.as_bytes()).await?;
    let mut reply = String::new();
    timeout(Duration::from_secs(3), stream.read_to_string(&mut reply)).await??;
    Ok(reply)
}

#[tokio::test]
async fn only_the_selected_browser_page_gets_a_stream() -> Result<()> {
    let (tx, mut rx) = mpsc::channel(1);
    let player = listen("audio/mpeg", 21, tx).await?;
    assert!(player.is_active());
    let (host, path) = player
        .url()
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let page = request(
        host,
        &format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nSec-Fetch-Site: none\r\n\r\n"),
    )
    .await?;
    assert!(page.starts_with("HTTP/1.1 200 OK"));
    assert!(page.contains("<audio controls"));
    assert!(page.contains("preload=\"none\""));
    assert!(page.contains("Content-Security-Policy: default-src 'none'"));
    assert!(!page.contains("autoplay"));
    for (method, target, headers) in [
        ("GET", "/unknown", String::new()),
        ("GET", "/content", "Host: forbidden\r\n".into()),
        ("POST", "/content", String::new()),
        ("GET", "/content", "Origin: https://example.com\r\n".into()),
        ("GET", "/content", "Sec-Fetch-Site: cross-site\r\n".into()),
        ("GET", "/content", "Sec-Fetch-Dest: document\r\n".into()),
        (
            "GET",
            "/content",
            "Range: bytes=0-1\r\nRange: bytes=3-4\r\n".into(),
        ),
    ] {
        let msg = format!("{method} /{path}{target} HTTP/1.1\r\nHost: {host}\r\n{headers}\r\n");
        assert!(request(host, &msg).await?.starts_with("HTTP/1.1 404 "));
    }
    let msg = format!("GET /{path}/content HTTP/1.1\r\nHost: {host}\r\nRange: bytes=21-\r\n\r\n");
    assert!(
        request(host, &msg)
            .await?
            .contains("Content-Range: bytes */21")
    );
    let msg = format!("HEAD /{path}/content HTTP/1.1\r\nHost: {host}\r\n\r\n");
    let reply = request(host, &msg).await?;
    assert!(reply.contains("Content-Length: 21"));
    assert!(reply.ends_with("\r\n\r\n"));
    assert!(rx.try_recv().is_err());

    let msg = format!(
        "GET /{path}/content HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-Dest: audio\r\nRange: bytes=9-11\r\n\r\n"
    );
    let read = async {
        let read = rx.recv().await.unwrap();
        assert_eq!((read.offset, read.length), (9, 3));
        read.reply.send(b"abc".to_vec()).unwrap();
    };
    let (reply, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(request(host, &msg), read)
    })
    .await?;
    let reply = reply?;
    assert!(reply.starts_with("HTTP/1.1 206 Partial Content"));
    assert!(reply.contains("Content-Range: bytes 9-11/21"));
    assert!(reply.contains("Content-Length: 3"));
    assert!(reply.ends_with("\r\n\r\nabc"));
    drop(player);
    assert!(timeout(Duration::from_secs(1), rx.recv()).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn full_playback_reads_bounded_chunks_and_stops_on_drop() -> Result<()> {
    let (tx, mut rx) = mpsc::channel(1);
    let player = listen("video/webm", CHUNK + 3, tx).await?;
    let (host, path) = player
        .url()
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut client = TcpStream::connect(host).await?;
    client
        .write_all(format!("GET /{path}/content HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await?;
    let first = timeout(Duration::from_secs(3), rx.recv()).await?.unwrap();
    assert_eq!((first.offset, first.length), (0, CHUNK as usize));
    first.reply.send(vec![b'x'; CHUNK as usize]).unwrap();
    let mut buf = Vec::new();
    let second = timeout(Duration::from_secs(3), async {
        tokio::select! {
            read = rx.recv() => read.unwrap(),
            _ = client.read_to_end(&mut buf) => panic!("Premature EOF"),
        }
    })
    .await?;
    assert_eq!((second.offset, second.length), (CHUNK, 3));
    drop(player);
    timeout(Duration::from_secs(3), client.read_to_end(&mut buf)).await??;
    assert!(buf.starts_with(b"HTTP/1.1 200 OK"));
    assert!(buf.ends_with(&[b'x'; 16]));
    assert!(second.reply.is_closed());
    Ok(())
}
