//! Private single-object playback. The decoder receives only a per-preview
//! loopback URL, never credentials, an S3 endpoint or a user-controlled URL.
mod viewer;
pub(super) use viewer::Viewer;

use super::object_browser::read_chunk;
use anyhow::{Context, Result, ensure};
use database_domain::EngineKind;
use database_drivers::DatabaseSession;
use std::{net::Ipv4Addr, ops::Range, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep_until, timeout},
};
use uuid::Uuid;

const CHUNK: u64 = 256 * 1024;
const IDLE: Duration = Duration::from_secs(10 * 60);

pub(super) fn mime(key: &str) -> Option<&'static str> {
    let (_, ext) = key.rsplit_once('.')?;
    Some(match ext.to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "3gp" => "video/3gpp",
        "mkv" => "video/x-matroska",
        "mpeg" | "mpg" => "video/mpeg",
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" | "wave" => "audio/wav",
        "flac" => "audio/flac",
        "weba" => "audio/webm",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "aiff" | "aif" => "audio/aiff",
        _ => return None,
    })
}

pub(super) struct Player {
    kind: &'static str,
    url: String,
    server: tokio::task::AbortHandle,
    finished: Option<JoinHandle<()>>,
}

impl Player {
    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn completion(&mut self) -> Option<JoinHandle<()>> {
        self.finished.take()
    }

    pub(super) fn is_active(&self) -> bool {
        !self.server.is_finished()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // Dropping the server's JoinSet also closes every browser stream.
        self.server.abort();
    }
}

struct Read {
    offset: u64,
    length: usize,
    reply: oneshot::Sender<Vec<u8>>,
}

pub(super) async fn start(
    session: Arc<dyn DatabaseSession>,
    key: String,
    etag: Option<String>,
    size: u64,
) -> Result<Player> {
    ensure!(
        session.engine() == &EngineKind::S3,
        "Select an S3 connection."
    );
    let etag = etag
        .filter(|tag| !tag.trim().is_empty() && tag.trim() != "*")
        .context("Playback requires an object ETag. Refresh the folder and try again.")?;
    let kind = mime(&key).context("Unsupported media type.")?;
    let (sender, mut reads) = mpsc::channel::<Read>(1);
    let player = listen(kind, size, sender).await?;
    // Keep at most one driver RPC in flight. A seek or close may discard its
    // reply, but cancelling mid-frame would desynchronize the shared driver.
    tokio::spawn(async move {
        while let Some(read) = reads.recv().await {
            if read.reply.is_closed() {
                continue;
            }
            let Ok(bytes) = read_chunk(
                session.as_ref(),
                &key,
                Some(&etag),
                read.offset,
                read.length,
            )
            .await
            else {
                break;
            };
            if bytes.len() != read.length {
                break;
            }
            let _ = read.reply.send(bytes);
        }
    });
    Ok(player)
}

struct Endpoint {
    host: String,
    path: String,
    kind: &'static str,
    size: u64,
    reads: mpsc::Sender<Read>,
    expires: parking_lot::Mutex<Instant>,
}

async fn listen(kind: &'static str, size: u64, reads: mpsc::Sender<Read>) -> Result<Player> {
    ensure!(size > 0, "The media file is empty.");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let host = listener.local_addr()?.to_string();
    let path = format!("/{}", Uuid::new_v4().simple());
    let url = format!("http://{host}{path}");
    let endpoint = Arc::new(Endpoint {
        host,
        path,
        kind,
        size,
        reads,
        expires: parking_lot::Mutex::new(Instant::now() + IDLE),
    });
    let server = tokio::spawn(async move {
        // Browsers may issue a seek before closing the previous request.
        let mut clients = JoinSet::new();
        loop {
            let expiry = *endpoint.expires.lock();
            tokio::select! {
                _ = sleep_until(expiry) => {
                    if Instant::now() >= *endpoint.expires.lock() {
                        break;
                    }
                }
                _ = endpoint.reads.closed() => break,
                _ = clients.join_next(), if !clients.is_empty() => {}
                accepted = listener.accept(), if clients.len() < 3 => {
                    let Ok((socket, peer)) = accepted else { break };
                    if peer.ip().is_loopback() {
                        let endpoint = endpoint.clone();
                        clients.spawn(async move { let _ = endpoint.serve(socket).await; });
                    }
                }
            }
        }
    });
    Ok(Player {
        kind,
        url,
        server: server.abort_handle(),
        finished: Some(server),
    })
}

struct Request<'a> {
    head: bool,
    media: bool,
    range: Option<&'a str>,
}

impl Endpoint {
    fn parse<'a>(&self, header: &'a str) -> Option<Request<'a>> {
        let mut lines = header.split("\r\n");
        let mut parts = lines.next()?.split(' ');
        let head = match parts.next()? {
            "GET" => false,
            "HEAD" => true,
            _ => return None,
        };
        let media = match parts.next()?.strip_prefix(&self.path)? {
            "" => false,
            "/content" => true,
            _ => return None,
        };
        if parts.next()? != "HTTP/1.1" || parts.next().is_some() {
            return None;
        }
        let mut host = None;
        let mut range = None;
        for line in lines {
            let (name, value) = line.split_once(':')?;
            let value = value.trim();
            if name.trim() != name || name.is_empty() {
                return None;
            }
            match name.to_ascii_lowercase().as_str() {
                "host" if host.is_none() => host = Some(value),
                "range" if range.is_none() => range = Some(value),
                "host" | "range" => return None,
                "origin" if value.strip_prefix("http://")? != self.host => return None,
                "sec-fetch-site" if value != "same-origin" && (media || value != "none") => {
                    return None;
                }
                "sec-fetch-dest" if media && !matches!(value, "audio" | "video") => return None,
                "sec-fetch-dest" if !media && value != "document" => return None,
                "transfer-encoding" | "content-length" | "expect" | "upgrade" => return None,
                _ => {}
            }
        }
        (host? == self.host).then_some(Request { head, media, range })
    }

    async fn serve(&self, mut socket: TcpStream) -> Result<()> {
        let header = timeout(Duration::from_secs(4), read_header(&mut socket)).await??;
        let Some(request) = self.parse(&header) else {
            return write(
                &mut socket,
                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
        };
        *self.expires.lock() = Instant::now() + IDLE;
        if !request.media {
            let nonce = Uuid::new_v4().simple().to_string();
            let tag = if self.kind.starts_with("audio/") {
                "audio"
            } else {
                "video"
            };
            let html = format!(
                include_str!("media/player.html"),
                nonce = nonce,
                tag = tag,
                path = self.path
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\n{COMMON}Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                 Content-Security-Policy: default-src 'none'; media-src 'self'; style-src 'nonce-{nonce}'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",
                html.len()
            );
            write(&mut socket, response.as_bytes()).await?;
            if !request.head {
                write(&mut socket, html.as_bytes()).await?;
            }
            return Ok(());
        }

        let size = self.size;
        let (status, content_range, span) = match request.range.filter(|_| !request.head) {
            None => ("200 OK", String::new(), 0..size),
            Some(value) => {
                let Some(span) = byte_range(value, size) else {
                    let response = format!(
                        "HTTP/1.1 416 Range Not Satisfiable\r\n{COMMON}Content-Range: bytes */{size}\r\nContent-Length: 0\r\n\r\n"
                    );
                    return write(&mut socket, response.as_bytes()).await;
                };
                let header = format!(
                    "Content-Range: bytes {}-{}/{size}\r\n",
                    span.start,
                    span.end - 1
                );
                ("206 Partial Content", header, span)
            }
        };
        let response = format!(
            "HTTP/1.1 {status}\r\n{COMMON}Accept-Ranges: bytes\r\n{content_range}Content-Type: {}\r\n\
             Content-Length: {}\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'; sandbox\r\n\r\n",
            self.kind,
            span.end - span.start
        );
        write(&mut socket, response.as_bytes()).await?;
        if !request.head {
            let mut offset = span.start;
            while offset < span.end {
                let length = CHUNK.min(span.end - offset) as usize;
                let (reply, bytes) = oneshot::channel();
                self.reads
                    .send(Read {
                        offset,
                        length,
                        reply,
                    })
                    .await?;
                write(&mut socket, &bytes.await?).await?;
                *self.expires.lock() = Instant::now() + IDLE;
                offset += length as u64;
            }
        }
        Ok(())
    }
}

const COMMON: &str = "Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\n";

async fn read_header(socket: &mut TcpStream) -> Result<String> {
    let mut buf = [0; 8192];
    let mut used = 0;
    while !buf[..used].ends_with(b"\r\n\r\n") {
        let n = socket.read(&mut buf[used..]).await?;
        ensure!(n != 0, "Missing or oversized header");
        used += n;
    }
    Ok(std::str::from_utf8(&buf[..used - 4])?.into())
}

async fn write(socket: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    timeout(Duration::from_secs(30), socket.write_all(bytes)).await??;
    Ok(())
}

fn byte_range(header: &str, size: u64) -> Option<Range<u64>> {
    fn number(s: &str) -> Option<u64> {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse().ok())?
    }
    let (first, last) = header.strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = if first.is_empty() {
        (size.saturating_sub(number(last)?), size)
    } else {
        let end = if last.is_empty() {
            size
        } else {
            number(last)?.saturating_add(1).min(size)
        };
        (number(first)?, end)
    };
    (start < end).then_some(start..end)
}

#[cfg(test)]
mod tests;
