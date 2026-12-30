//! Finite, read-only HTTP collections. A tab can request a known resource,
//! never an arbitrary URL, HTTP method or query parameter.
use crate::session_manager::{
    DatabaseSession, ObjectKind, browser_idle_timeout_for, connect_timeout_for, query_timeout_for,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use async_trait::async_trait;
use database_domain::{
    CatalogSnapshot, ConnectionProfile, DatabaseInfo, EngineKind, QueryResult, SchemaInfo,
    SessionActivity, TableInfo, TableKind, TableRef, TlsMode,
};
use driver_http::{Client, RequestBuilder, StatusCode, header};
#[cfg(feature = "driver-kubernetes")]
use std::collections::VecDeque;
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::Instant};
use tokio_util::sync::CancellationToken;
use url::Url;

mod resources;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ROWS: usize = 500;

pub struct ServiceSession {
    engine: EngineKind,
    endpoint: Url,
    scope: String,
    state: Arc<Mutex<State>>,
    connect_timeout: Duration,
    timeout: Duration,
    idle: Duration,
    closed: CancellationToken,
}

struct State {
    credentials: Option<(String, String)>,
    client: Option<Client>,
    used: Instant,
    #[cfg(feature = "driver-kubernetes")]
    cursors: VecDeque<Cursor>,
}

#[cfg(feature = "driver-kubernetes")]
struct Cursor {
    resource: &'static str,
    offset: usize,
    token: String,
}

fn endpoint(profile: &ConnectionProfile) -> Result<Url> {
    ensure!(
        profile.uri.as_deref().is_none_or(str::is_empty),
        "Use the host and port fields."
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
        "Enter a host without a scheme, port or path."
    );
    let scheme = if profile.tls_mode == TlsMode::Disable {
        ensure!(
            host.eq_ignore_ascii_case("localhost") || ip.is_some_and(|a| a.is_loopback()),
            "HTTPS is required outside loopback."
        );
        "http"
    } else {
        "https"
    };
    let port = profile.effective_port();
    ensure!(port != 0, "Enter a valid port.");
    let authority = match ip {
        Some(IpAddr::V6(addr)) => format!("[{addr}]"),
        _ => host.to_owned(),
    };
    let mut url = Url::parse(&format!("{scheme}://{authority}:{port}"))
        .map_err(|_| anyhow!("Invalid service endpoint."))?;
    let scope = profile.database.as_str();
    match profile.engine {
        EngineKind::RabbitMq => {
            ensure!(
                !matches!(scope, "" | "." | "..")
                    && scope.len() <= 255
                    && !scope.chars().any(char::is_control),
                "Enter a RabbitMQ virtual host, for example /."
            );
        }
        EngineKind::Jenkins => {
            let context = scope.trim_matches('/');
            if !context.is_empty() {
                ensure!(
                    context.len() <= 512
                        && context.split('/').all(|s| {
                            !matches!(s, "" | "." | "..")
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                        }),
                    "Enter a Jenkins context path such as /jenkins or leave it blank."
                );
                url.set_path(context);
            }
        }
        EngineKind::Kubernetes => {
            ensure!(
                !scope.is_empty()
                    && scope.len() <= 63
                    && !scope.starts_with('-')
                    && !scope.ends_with('-')
                    && scope
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "Enter a Kubernetes namespace such as default."
            );
        }
        _ => bail!("Unknown service."),
    }
    Ok(url)
}

impl ServiceSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        let endpoint = endpoint(profile)?;
        let user = profile.username.trim();
        let secret = &profile.password;
        if profile.engine == EngineKind::Kubernetes {
            ensure!(
                user.is_empty() && secret.bytes().all(|b| b.is_ascii_graphic()),
                "Use the token field for Kubernetes authentication."
            );
        } else {
            ensure!(
                !user.contains(':')
                    && !user.chars().any(char::is_control)
                    && user.is_empty() == secret.is_empty(),
                "Provide both username and password or API token, or leave both blank for anonymous access."
            );
        }
        let session = Self {
            engine: profile.engine.clone(),
            endpoint,
            scope: profile.database.clone(),
            state: Arc::new(Mutex::new(State {
                credentials: (!secret.is_empty()).then(|| (user.into(), secret.clone())),
                client: None,
                used: Instant::now(),
                #[cfg(feature = "driver-kubernetes")]
                cursors: VecDeque::new(),
            })),
            connect_timeout: connect_timeout_for(profile),
            timeout: query_timeout_for(profile),
            idle: browser_idle_timeout_for(profile),
            closed: CancellationToken::new(),
        };
        session.ping().await?;
        Ok(session)
    }

    // Drop the transport on idle, preserving pagination without a background
    // ping. The next operation creates a fresh client under the same lock.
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

    async fn get(&self, state: &mut State, url: Url, accept: &'static str) -> Result<Vec<u8>> {
        ensure!(
            !self.closed.is_cancelled(),
            "Session closed. Reconnect to continue."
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
            if self.endpoint.host_str() == Some("localhost") {
                builder = builder.resolve("localhost", ([127, 0, 0, 1], 0).into());
            }
            state.client = Some(
                builder
                    .build()
                    .map_err(|_| anyhow!("Unable to start HTTPS client."))?,
            );
            self.expire_client();
        }
        let client = state.client.as_ref().context("Missing HTTP client.")?;
        let mut request = client.get(url).header(header::ACCEPT, accept);
        if let Some((user, secret)) = &state.credentials {
            request = if self.engine == EngineKind::Kubernetes {
                request.bearer_auth(secret)
            } else {
                request.basic_auth(user, Some(secret))
            };
        }
        let result = self.closed.run_until_cancelled(read_body(request)).await;
        state.used = Instant::now();
        result.context("Session closed.")?
    }

    async fn list(
        &self,
        name: &str,
        offset: usize,
        limit: usize,
        browse: bool,
    ) -> Result<QueryResult> {
        let start = Instant::now();
        let resource = self
            .engine
            .service_collections()
            .iter()
            .copied()
            .find(|s| *s == name)
            .context("Select a resource from the explorer.")?;
        let limit = limit.clamp(1, MAX_ROWS);
        // Hold the gate until the body has been drained and the cursor is saved.
        let mut state = self.state.lock().await;
        let mut page = self
            .page(&mut state, resource, offset, limit, browse)
            .await?;
        page.page_offset = offset;
        page.source_table = browse.then(|| TableRef::new(None, resource));
        page.execution_time_ms = start.elapsed().as_secs_f64() * 1000.0;
        if !browse && page.has_more {
            page.warnings
                .push(format!("Open {resource} in the explorer for more rows."));
        }
        Ok(page)
    }
}

// Never surface URLs, continuation tokens, response text or sign-in redirects in errors.
async fn read_body(request: RequestBuilder) -> Result<Vec<u8>> {
    let mut response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            anyhow!("Service timed out. Check the host and port.")
        } else {
            anyhow!("Could not reach the service. Check the endpoint and TLS certificate.")
        }
    })?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            bail!("Access denied. Check credentials and resource permissions.")
        }
        StatusCode::GONE => bail!("Page expired. Refresh the first page."),
        StatusCode::NOT_FOUND => bail!("Resource not found. Check the service endpoint and scope."),
        StatusCode::TOO_MANY_REQUESTS => bail!("Service rate limit reached. Wait before retrying."),
        status if status.is_redirection() => {
            bail!("Redirect refused. Enter the final service endpoint.")
        }
        status => bail!("Service returned HTTP {}.", status.as_u16()),
    }
    let too_large = "Response exceeds 2 MiB. Try a smaller page.";
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n <= MAX_BYTES as u64),
        too_large
    );
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("Incomplete service response."))?
    {
        ensure!(chunk.len() <= MAX_BYTES - body.len(), too_large);
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

impl Drop for ServiceSession {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[async_trait]
impl DatabaseSession for ServiceSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        Some(self.scope.clone())
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        ensure!(
            database == self.scope,
            "Change the scope in the connection settings."
        );
        Ok(())
    }

    fn interrupt(&self) {
        self.closed.cancel();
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
        self.probe().await
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        ensure!(!self.closed.is_cancelled(), "Session closed.");
        // No fanout. Only opening a collection fetches its rows and columns.
        let tables = self
            .engine
            .service_collections()
            .iter()
            .map(|&name| TableInfo {
                name: name.into(),
                schema: None,
                kind: TableKind::ExternalTable,
                row_count_estimate: None,
                columns: vec![],
                indexes: vec![],
                foreign_keys: vec![],
                triggers: vec![],
                ddl: None,
            })
            .collect();
        Ok(CatalogSnapshot {
            server_product: self.engine.display_name().into(),
            databases: vec![DatabaseInfo {
                name: self.scope.clone(),
                schemas: vec![SchemaInfo {
                    tables,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let resource = self
            .engine
            .service_collection(query)
            .with_context(|| format!("Read-only. Try {}.", self.engine.sample_query()))?;
        self.list(resource, 0, max_rows, false).await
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
        schema: Option<&str>,
        table: &str,
        filter: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        ensure!(
            schema.is_none_or(str::is_empty) && filter.is_none_or(|s| s.trim().is_empty()),
            "Service resources do not support SQL filters."
        );
        self.list(table, offset, limit, true).await
    }

    async fn explain(&self, _: &str) -> Result<String> {
        bail!("Service resources do not support EXPLAIN.")
    }
    async fn get_object_ddl(&self, _: ObjectKind, _: Option<&str>, _: &str) -> Result<String> {
        bail!("Service resources have no SQL definition.")
    }
    async fn execute_batch_statements(&self, _: &[String]) -> Result<u64> {
        bail!("Service resources are read-only.")
    }

    async fn close(&self) -> Result<()> {
        self.interrupt();
        let mut state = self.state.lock().await;
        state.client = None;
        state.credentials = None;
        #[cfg(feature = "driver-kubernetes")]
        state.cursors.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
