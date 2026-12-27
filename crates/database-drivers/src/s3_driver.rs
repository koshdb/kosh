//! Read-only object browsing for S3 and compatible path-style endpoints.
use crate::session_manager::{
    DatabaseSession, ObjectKind, browser_idle_timeout_for, connect_timeout_for,
    ensure_tls_crypto_provider, query_timeout_for,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use async_trait::async_trait;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind, GridData,
    PREVIEW_BYTES, QueryResult, SchemaInfo, SessionActivity, TableInfo, TableKind, TableRef,
    TlsMode, Value,
};
use driver_http::{Client, StatusCode, header};
use rusty_s3::{
    Bucket, Credentials, S3Action, UrlStyle,
    actions::{ListObjectsV2, ListObjectsV2Response},
};
use std::{collections::VecDeque, net::IpAddr, sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::Instant};
use tokio_util::sync::CancellationToken;
use url::Url;

mod browser;
use browser::ByteRange;

const OBJECTS: &str = "objects";
const FIELDS: [(&str, &str); 5] = [
    ("key", "TEXT"),
    ("size", "BIGINT"),
    ("last_modified", "TIMESTAMP"),
    ("storage_class", "TEXT"),
    ("etag", "TEXT"),
];
const TEXT_LIMIT: usize = 64 * 1024;
const KEY_LIMIT: usize = 1024;
const MAX_PAGES: usize = 64;
const URL_LIFETIME: Duration = Duration::from_secs(60);

pub struct S3Session {
    bucket: Bucket,
    prefix: String,
    state: Arc<Mutex<State>>,
    connect_timeout: Duration,
    timeout: Duration,
    idle: Duration,
    closed: CancellationToken,
}

struct State {
    credentials: Option<Credentials>,
    client: Option<Client>,
    used: Instant,
    // Offset alone isn't a cursor. Concurrent tabs can browse different prefixes.
    pages: VecDeque<Page>,
}

struct Page {
    prefix: String,
    offset: usize,
    token: String,
}

fn bucket(profile: &ConnectionProfile) -> Result<Bucket> {
    ensure!(
        profile.engine == EngineKind::S3 && profile.uri.as_deref().is_none_or(str::is_empty),
        "Use the S3 endpoint, bucket and region fields."
    );
    let name = profile.database.trim();
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && name != "."
            && name != ".."
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Enter a bucket name without a path. Use Prefix to restrict the object list."
    );
    let region = profile
        .options
        .get("region")
        .map_or("us-east-1", |s| s.trim());
    ensure!(
        !region.is_empty()
            && region.len() <= 64
            && region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Enter an S3 region such as us-east-1."
    );
    let host = profile.host.trim();
    let ip = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
        .parse::<IpAddr>()
        .ok();
    ensure!(
        ip.is_some()
            || (!host.is_empty()
                && host.len() <= 253
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))),
        "Enter the S3 host without a scheme, port or path."
    );
    let scheme = if profile.tls_mode == TlsMode::Disable {
        ensure!(
            host.eq_ignore_ascii_case("localhost") || ip.is_some_and(|addr| addr.is_loopback()),
            "S3 requires HTTPS except for a local loopback endpoint."
        );
        "http"
    } else {
        "https"
    };
    let port = profile.effective_port();
    ensure!(port != 0, "Enter a valid endpoint port.");
    let authority = match ip {
        Some(IpAddr::V6(addr)) => format!("[{addr}]"),
        _ => host.to_owned(),
    };
    let endpoint = Url::parse(&format!("{scheme}://{authority}:{port}"))
        .map_err(|_| anyhow!("Invalid S3 endpoint."))?;
    // A dotted bucket doesn't match the wildcard on AWS's TLS certificate.
    let style = if host.ends_with(".amazonaws.com") && !name.contains('.') {
        UrlStyle::VirtualHost
    } else {
        UrlStyle::Path
    };
    Bucket::new(endpoint, style, name.to_owned(), region.to_owned())
        .map_err(|_| anyhow!("Invalid S3 bucket or endpoint."))
}

impl S3Session {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        let bucket = bucket(profile)?;
        let prefix = profile.options.get("prefix").cloned().unwrap_or_default();
        ensure!(
            prefix.len() <= KEY_LIMIT,
            "S3 prefixes are limited to 1024 bytes."
        );
        let credentials = match (profile.username.trim(), profile.password.as_str()) {
            ("", "") => None,
            ("", _) | (_, "") => {
                bail!("Enter both S3 keys, or leave both blank for public access.")
            }
            (key, secret) => Some(Credentials::new(key, secret)),
        };
        ensure_tls_crypto_provider();
        let session = Self {
            bucket,
            prefix,
            state: Arc::new(Mutex::new(State {
                credentials,
                client: None,
                used: Instant::now(),
                pages: VecDeque::new(),
            })),
            connect_timeout: connect_timeout_for(profile),
            timeout: query_timeout_for(profile),
            idle: browser_idle_timeout_for(profile),
            closed: CancellationToken::new(),
        };
        session.ping().await?;
        Ok(session)
    }

    // One timer per active client. Releasing the pool must not lose the user's
    // position in a listing or trigger another ListObjectsV2 probe on resume.
    fn expire_client(&self) {
        if self.idle.is_zero() {
            return;
        }
        let state = Arc::downgrade(&self.state);
        let idle = self.idle;
        let closed = self.closed.clone();
        tokio::spawn(async move {
            let mut delay = idle;
            while closed
                .run_until_cancelled(tokio::time::sleep(delay))
                .await
                .is_some()
            {
                let Some(slot) = state.upgrade() else { return };
                let mut state = slot.lock().await;
                delay = idle.saturating_sub(state.used.elapsed());
                if delay.is_zero() {
                    state.client = None;
                    return;
                }
            }
        });
    }

    // Keep the lock through body consumption. A pool size limit by itself only
    // caps idle sockets, not simultaneous requests from different tabs.
    async fn request(
        &self,
        state: &mut State,
        url: Url,
        range: Option<ByteRange<'_>>,
    ) -> Result<(Vec<u8>, bool)> {
        ensure!(
            !self.closed.is_cancelled(),
            "S3 session closed. Reconnect to continue."
        );
        if state.client.is_none() {
            let mut builder = Client::builder()
                .http1_only()
                .pool_idle_timeout(None)
                .pool_max_idle_per_host(1)
                .connect_timeout(self.connect_timeout)
                .timeout(self.timeout)
                .no_proxy()
                .redirect(driver_http::redirect::Policy::none())
                .retry(driver_http::retry::never());
            if self.bucket.base_url().host_str() == Some("localhost") {
                builder = builder.resolve("localhost", ([127, 0, 0, 1], 0).into());
            }
            state.client = Some(
                builder
                    .build()
                    .map_err(|_| anyhow!("Unable to start the S3 HTTPS client."))?,
            );
            self.expire_client();
        }
        let client = state.client.as_ref().context("Missing S3 client")?;
        let mut req = client.get(url);
        if let Some(range) = range {
            req = req.header(header::RANGE, range.value());
            if let Some(tag) = range.etag {
                req = req.header(header::IF_MATCH, tag);
            }
        }
        let result = self
            .closed
            .run_until_cancelled(read_response(req, range))
            .await
            .context("S3 session closed.")?;
        state.used = Instant::now();
        result
    }

    async fn listing(
        &self,
        state: &mut State,
        prefix: &str,
        limit: usize,
        token: Option<&str>,
        folders: bool,
    ) -> Result<ListObjectsV2Response> {
        let mut action = self.bucket.list_objects_v2(state.credentials.as_ref());
        action.with_max_keys(limit);
        if !prefix.is_empty() {
            action.with_prefix(prefix);
        }
        if folders {
            action.with_delimiter("/");
        }
        if let Some(token) = token {
            action.with_continuation_token(token);
        }
        let url = action.sign(URL_LIFETIME);
        drop(action);
        let (body, _) = self.request(state, url, None).await?;
        let xml =
            std::str::from_utf8(&body).map_err(|_| anyhow!("Invalid S3 response encoding."))?;
        let response = ListObjectsV2::parse_response(xml)
            .map_err(|_| anyhow!("Invalid S3 object listing. Check the bucket endpoint."))?;
        ensure!(
            response.contents.len() + response.common_prefixes.len() <= limit,
            "S3 returned too many objects."
        );
        if let Some(next) = response.next_continuation_token.as_deref() {
            ensure!(
                !next.is_empty() && next.len() <= 8192 && Some(next) != token,
                "Invalid S3 pagination response. Refresh the first page."
            );
        }
        Ok(response)
    }

    async fn list(
        &self,
        suffix: &str,
        offset: usize,
        limit: usize,
        browse: bool,
    ) -> Result<QueryResult> {
        let started = Instant::now();
        ensure!(
            self.prefix.len().saturating_add(suffix.len()) <= KEY_LIMIT,
            "S3 prefix exceeds 1024 bytes."
        );
        let prefix = format!("{}{suffix}", self.prefix);
        let limit = limit.clamp(1, 1000);
        let mut state = self.state.lock().await;
        let token = if offset == 0 {
            None
        } else {
            let page = state
                .pages
                .iter()
                .find(|p| p.prefix == prefix && p.offset == offset)
                .context("S3 needs a continuation token. Return to the first page and use Next.")?;
            Some(page.token.clone())
        };
        let response = self
            .listing(&mut state, &prefix, limit, token.as_deref(), false)
            .await?;
        let mut grid = GridData::with_capacity(FIELDS.len(), response.contents.len());
        for obj in response.contents {
            ensure!(
                obj.key.starts_with(&prefix) && obj.key.len() <= KEY_LIMIT,
                "Unexpected object key in S3 listing."
            );
            grid.push_row(vec![
                Value::Text(obj.key.into()),
                obj.size
                    .and_then(|v| i64::try_from(v).ok())
                    .map_or(Value::Null, Value::I64),
                obj.last_modified
                    .map_or(Value::Null, |v| Value::DateTime(v.into())),
                obj.storage_class
                    .map_or(Value::Null, |v| Value::Text(v.into())),
                obj.etag.map_or(Value::Null, |v| Value::Text(v.into())),
            ]);
        }
        let has_more = response.next_continuation_token.is_some();
        if browse && let Some(token) = response.next_continuation_token {
            ensure!(
                grid.row_count > 0,
                "Invalid S3 pagination response. Refresh the first page."
            );
            let offset = offset
                .checked_add(grid.row_count)
                .context("Invalid page offset")?;
            state
                .pages
                .retain(|p| p.prefix != prefix || p.offset != offset);
            if state.pages.len() >= MAX_PAGES {
                state.pages.pop_front();
            }
            state.pages.push_back(Page {
                prefix,
                offset,
                token,
            });
        }
        let mut result = QueryResult {
            columns: FIELDS
                .iter()
                .map(|&(name, kind)| ColumnMeta::simple(name, kind))
                .collect(),
            grid,
            page_offset: offset,
            source_table: browse.then(|| TableRef::new(None, OBJECTS)),
            has_more,
            execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            ..QueryResult::empty()
        };
        if !browse && has_more {
            result.warnings.push(
                "More keys available. Open objects in the table browser to page through them."
                    .into(),
            );
        }
        Ok(result)
    }

    async fn object_bytes(&self, key: &str, range: ByteRange<'_>) -> Result<(Vec<u8>, bool)> {
        // URL normalization of a dot segment can otherwise change the bucket or key.
        ensure!(
            !key.is_empty()
                && key.len() <= KEY_LIMIT
                && key.starts_with(&self.prefix)
                && !key.split('/').any(|s| matches!(s, "." | "..")),
            "Use a full S3 object key within the configured prefix, without dot segments."
        );
        let mut state = self.state.lock().await;
        let mut action = self.bucket.get_object(state.credentials.as_ref(), key);
        action.headers_mut().insert("range", range.value());
        if let Some(tag) = range.etag {
            action.headers_mut().insert("if-match", tag);
        }
        let url = action.sign(URL_LIFETIME);
        drop(action);
        self.request(&mut state, url, Some(range)).await
    }

    async fn get(&self, key: &str) -> Result<QueryResult> {
        let started = Instant::now();
        let (body, truncated) = self
            .object_bytes(key, ByteRange::new(0, TEXT_LIMIT, None)?)
            .await?;
        let text = match std::str::from_utf8(&body) {
            Ok(text) => text,
            Err(e) if truncated && e.error_len().is_none() => {
                std::str::from_utf8(&body[..e.valid_up_to()])?
            }
            Err(_) => bail!("S3 preview requires a UTF-8 text object."),
        };
        ensure!(
            !text.contains('\0'),
            "S3 preview requires a UTF-8 text object."
        );
        let mut grid = GridData::new(2);
        grid.push_row(vec![Value::Text(key.into()), Value::Text(text.into())]);
        let mut result = QueryResult {
            columns: vec![
                ColumnMeta::simple("key", "TEXT"),
                ColumnMeta::simple("preview", "TEXT"),
            ],
            grid,
            execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            ..QueryResult::empty()
        };
        if truncated {
            result.warnings.push(format!(
                "Showing the first {} bytes of this object.",
                text.len()
            ));
        }
        Ok(result)
    }
}

// Signed URLs carry credentials and object keys. Never propagate an HTTP
// library's URL, a redirect location, or a server-supplied error document.
async fn read_response(
    req: driver_http::RequestBuilder,
    range: Option<ByteRange<'_>>,
) -> Result<(Vec<u8>, bool)> {
    let mut response = req.send().await.map_err(|e| {
        if e.is_timeout() {
            anyhow!("S3 request timed out.")
        } else {
            anyhow!("S3 request failed. Check the endpoint, port and TLS certificate.")
        }
    })?;
    let status = response.status();
    let content_range = response
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok());
    let expected = match (status, range) {
        (StatusCode::OK, requested) => {
            ensure!(
                requested.is_none_or(|r| r.start == 0) && content_range.is_none(),
                "S3 did not honor the requested byte range."
            );
            None
        }
        (StatusCode::PARTIAL_CONTENT, Some(requested)) => {
            Some(requested.validate(content_range.context("Missing S3 byte range.")?)?)
        }
        (StatusCode::RANGE_NOT_SATISFIABLE, Some(requested))
            if requested.start == 0 && content_range == Some("bytes */0") =>
        {
            return Ok((vec![], false));
        }
        (StatusCode::PRECONDITION_FAILED, _) => {
            bail!("S3 object changed. Refresh the folder and reopen it.")
        }
        (StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED, _) => {
            bail!("S3 access denied. Check the region, keys and permissions.")
        }
        (StatusCode::NOT_FOUND, _) => bail!("S3 bucket or object not found."),
        (s, _) if s.is_redirection() => {
            bail!("S3 redirected the request. Check the bucket endpoint and region.")
        }
        _ => bail!("S3 returned HTTP {}.", status.as_u16()),
    };
    if let Some(tag) = range.and_then(|r| r.etag) {
        ensure!(
            response
                .headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok())
                == Some(tag),
            "S3 object changed. Refresh the folder and reopen it."
        );
    }
    let cap = range.map_or(PREVIEW_BYTES, |r| r.len());
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= cap as u64),
        "S3 response exceeds the preview limit."
    );
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("Incomplete S3 response."))?
    {
        ensure!(
            chunk.len() <= cap - body.len(),
            "S3 response exceeds the preview limit."
        );
        body.extend_from_slice(&chunk);
    }
    let mut truncated = false;
    if let Some((length, more)) = expected {
        ensure!(length == body.len(), "Incomplete S3 byte range.");
        truncated = more;
    }
    Ok((body, truncated))
}

impl Drop for S3Session {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[async_trait]
impl DatabaseSession for S3Session {
    fn engine(&self) -> &EngineKind {
        &EngineKind::S3
    }

    fn active_database(&self) -> Option<String> {
        Some(self.bucket.name().to_owned())
    }

    fn interrupt(&self) {
        self.closed.cancel();
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        ensure!(
            database == self.bucket.name(),
            "Open another profile to change S3 buckets."
        );
        Ok(())
    }

    async fn activity(&self) -> SessionActivity {
        let Ok(state) = self.state.try_lock() else {
            return SessionActivity::Busy;
        };
        if self.closed.is_cancelled() {
            SessionActivity::Unavailable
        } else if state.client.is_some() {
            SessionActivity::Browsing
        } else {
            SessionActivity::Released
        }
    }

    async fn ping(&self) -> Result<()> {
        self.list("", 0, 1, false).await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        ensure!(!self.closed.is_cancelled(), "S3 session closed.");
        let table = TableInfo {
            name: OBJECTS.into(),
            schema: None,
            kind: TableKind::ExternalTable,
            row_count_estimate: None,
            columns: FIELDS
                .iter()
                .map(|&(name, kind)| ColumnInfo {
                    name: name.into(),
                    data_type: kind.into(),
                    nullable: name != "key",
                    default_value: None,
                    is_primary_key: false,
                    is_unique: name == "key",
                    auto_increment: false,
                    comment: None,
                })
                .collect(),
            indexes: vec![],
            foreign_keys: vec![],
            triggers: vec![],
            ddl: None,
        };
        Ok(CatalogSnapshot {
            server_product: "S3".into(),
            databases: vec![DatabaseInfo {
                name: self.bucket.name().into(),
                schemas: vec![SchemaInfo {
                    tables: vec![table],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let (command, arg) = query
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((query.trim(), ""));
        let arg = arg.trim();
        if command.eq_ignore_ascii_case("BROWSE") || command.eq_ignore_ascii_case("READ") {
            return self.browser_command(command, arg, max_rows).await;
        }
        let quoted;
        let arg = if arg.starts_with('"') {
            // A JSON escape for one ASCII byte can be six characters.
            ensure!(
                arg.len() <= KEY_LIMIT * 6 + 2,
                "S3 argument exceeds the key length limit."
            );
            quoted = serde_json::from_str::<String>(arg)
                .context("Use a JSON string for a quoted S3 key.")?;
            &quoted
        } else {
            arg
        };
        if command.eq_ignore_ascii_case("LIST") {
            self.list(arg, 0, max_rows, false).await
        } else if command.eq_ignore_ascii_case("GET") {
            self.get(arg).await
        } else {
            bail!("S3 is read-only. Use LIST [prefix] or GET <full object key>.")
        }
    }

    async fn fetch_table_page(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        self.fetch_table_page_where(schema, table, None, offset, limit)
            .await
    }

    async fn fetch_table_page_where(
        &self,
        _schema: Option<&str>,
        table: &str,
        filter: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        ensure!(table == OBJECTS, "Select objects to list S3 keys.");
        self.list(filter.unwrap_or_default(), offset, limit, true)
            .await
    }

    async fn explain(&self, _: &str) -> Result<String> {
        bail!("S3 does not support EXPLAIN.")
    }
    async fn get_object_ddl(&self, _: ObjectKind, _: Option<&str>, _: &str) -> Result<String> {
        bail!("S3 objects have no SQL definition.")
    }
    async fn execute_batch_statements(&self, _: &[String]) -> Result<u64> {
        bail!("S3 is read-only.")
    }

    async fn close(&self) -> Result<()> {
        self.interrupt();
        let mut state = self.state.lock().await;
        state.client = None;
        state.credentials = None;
        state.pages.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
