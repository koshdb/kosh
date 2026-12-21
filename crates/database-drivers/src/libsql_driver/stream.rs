//! One Hrana stream per profile. The server rotates its session token on every
//! request, so requests must run serially, including schema reads and close.
use crate::session_manager::{connect_timeout_for, query_timeout_for};
use anyhow::{Context, Result, bail, ensure};
use database_domain::{ConnectionProfile, PREVIEW_BYTES};
use driver_http::{Client, Response, Url, header::HeaderValue};
use futures::{StreamExt, TryStreamExt};
use libsql_hrana::proto::{self, *};
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    io::StreamReader,
};

pub(super) struct Stream {
    http: Client,
    token: HeaderValue,
    origin: Url,
    base: Url,
    baton: Option<String>,
    ready: bool,
    autocommit: bool,
}

fn endpoint(uri: &str) -> Result<Url> {
    let base = if let Some(host) = uri.strip_prefix("libsql://") {
        Url::parse(&format!("https://{host}"))
    } else {
        Url::parse(uri)
    }
    .context("Invalid remote libSQL URL")?;
    ensure!(
        matches!(base.scheme(), "https" | "http")
            && base.host_str().is_some()
            && base.username().is_empty()
            && base.password().is_none()
            && base.fragment().is_none(),
        "Use a libSQL server URL and enter the token separately."
    );
    Ok(base)
}

fn route(base: &Url, target: &str) -> Result<Url> {
    let next = endpoint(target)?;
    let hosted = |url: &Url| {
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.domain().is_some_and(|d| d.ends_with(".turso.io"))
    };
    ensure!(
        next.origin() == base.origin() || (hosted(base) && hosted(&next)),
        "Refused a libSQL session change to an untrusted server."
    );
    Ok(next)
}

const INTERRUPTED: &str =
    "libSQL stopped responding. Check the result of any write before retrying and reconnect.";

async fn read_limited(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| e.without_url())
        .context(INTERRUPTED)?
    {
        ensure!(
            bytes.len() + chunk.len() <= limit,
            "Oversized libSQL control response"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl Stream {
    pub(super) fn new(profile: &ConnectionProfile, target: &str) -> Result<Self> {
        let auth = profile
            .options
            .get("auth_token")
            .unwrap_or(&profile.password);
        let mut token = HeaderValue::from_str(&format!("Bearer {auth}"))
            .context("Invalid libSQL token format")?;
        token.set_sensitive(true);
        let http = Client::builder()
            .connect_timeout(connect_timeout_for(profile))
            .timeout(query_timeout_for(profile))
            .pool_max_idle_per_host(1)
            .retry(driver_http::retry::never())
            .redirect(driver_http::redirect::Policy::none())
            .build()?;
        let base = endpoint(target)?;
        Ok(Self {
            http,
            token,
            origin: base.clone(),
            base,
            baton: None,
            ready: true,
            autocommit: true,
        })
    }

    // None means the server explicitly rejected the old stream before
    // executing the request. Callers may resubmit a read once in that case.
    async fn post(&mut self, path: &str, body: &impl serde::Serialize) -> Result<Option<Response>> {
        ensure!(self.ready, "{INTERRUPTED}");
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid libSQL URL"))?
            .pop_if_empty()
            .extend(["v3", path]);
        let request = self
            .http
            .post(url)
            .header("authorization", self.token.clone())
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&body)?);
        // Do not fall back to a fresh autocommit stream after an ambiguous write.
        self.ready = false;
        let response = request.send().await.map_err(|e| {
            if e.is_connect() {
                anyhow::anyhow!(
                    "Cannot connect to libSQL. Check the server address and TLS certificate."
                )
            } else {
                anyhow::anyhow!(INTERRUPTED)
            }
        })?;
        match response.status().as_u16() {
            200 => Ok(Some(response)),
            400 if self.baton.is_some() => {
                let bytes = read_limited(response, 8192).await?;
                let error: proto::Error =
                    serde_json::from_slice(&bytes).context("Invalid libSQL stream")?;
                ensure!(
                    error.code == "STREAM_EXPIRED",
                    "Server rejected the libSQL session. Reconnect before continuing."
                );
                ensure!(
                    self.autocommit,
                    "The libSQL transaction expired. Reconnect and check your changes."
                );
                self.baton = None;
                self.base = self.origin.clone();
                self.ready = true;
                Ok(None)
            }
            401 => bail!("libSQL authentication failed. Check the database URL and token."),
            403 => {
                // A denial can consume the current baton without returning
                // another. Never silently leave an open transaction.
                ensure!(
                    self.autocommit,
                    "Permission denied during a transaction. Reconnect and check its outcome."
                );
                self.baton = None;
                self.ready = true;
                bail!("libSQL denied this operation. Check the token permissions.")
            }
            status => bail!("libSQL returned HTTP {status}. Check your connection and token."),
        }
    }

    fn advance(&mut self, base: Option<String>, baton: Option<String>) -> Result<()> {
        if let Some(url) = base {
            self.base = route(&self.base, &url)?;
        }
        self.baton = baton;
        self.ready = true;
        Ok(())
    }

    pub(super) async fn request(&mut self, request: StreamRequest) -> Result<StreamResponse> {
        let closing = matches!(request, StreamRequest::Close(_));
        let mut requests = vec![request];
        if !closing {
            requests.push(StreamRequest::GetAutocommit(GetAutocommitStreamReq {}));
        }
        let mut body = PipelineReqBody {
            baton: self.baton.clone(),
            requests,
        };
        let response = match self.post("pipeline", &body).await? {
            Some(response) => response,
            None if closing => return Ok(StreamResponse::Close(CloseStreamResp {})),
            None if matches!(body.requests.first(), Some(StreamRequest::Describe(_))) => {
                body.baton = None;
                self.post("pipeline", &body).await?.context(INTERRUPTED)?
            }
            None => bail!("The libSQL session expired before execution. Run the command again."),
        };
        let bytes = read_limited(response, PREVIEW_BYTES).await?;
        let mut result: PipelineRespBody = serde_json::from_slice(&bytes)?;
        if !closing {
            let Some(StreamResult::Ok {
                response: StreamResponse::GetAutocommit(state),
            }) = result.results.pop()
            else {
                bail!(
                    "The server did not confirm the libSQL transaction state. Reconnect before continuing."
                );
            };
            self.autocommit = state.is_autocommit;
            ensure!(
                self.autocommit || result.baton.is_some(),
                "Lost the libSQL transaction. Reconnect before continuing."
            );
        }
        ensure!(result.results.len() == 1, "Invalid libSQL response count");
        self.advance(result.base_url, result.baton)?;
        match result.results.pop() {
            Some(StreamResult::Ok { response }) => Ok(response),
            Some(StreamResult::Error { error }) => bail!("{} ({})", error.message, error.code),
            _ => bail!("Missing libSQL response"),
        }
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        if self.baton.is_some() && self.ready {
            let response = self
                .request(StreamRequest::Close(CloseStreamReq {}))
                .await?;
            ensure!(
                matches!(response, StreamResponse::Close(_)) && self.baton.is_none(),
                "The server did not confirm closing the libSQL stream."
            );
        }
        Ok(())
    }

    pub(super) async fn cursor(
        &mut self,
        stmt: Stmt,
        mut accept: impl FnMut(CursorEntry) -> Result<bool>,
    ) -> Result<()> {
        let select = stmt
            .sql
            .as_deref()
            .and_then(|s| s.split_whitespace().next())
            .is_some_and(|word| word.eq_ignore_ascii_case("select"));
        let mut body = CursorReqBody {
            baton: self.baton.clone(),
            batch: Batch::single(stmt),
        };
        let response = match self.post("cursor", &body).await? {
            Some(response) => response,
            None if select => {
                body.baton = None;
                self.post("cursor", &body).await?.context(INTERRUPTED)?
            }
            None => bail!("The libSQL session expired before execution. Run the command again."),
        };
        let reader = StreamReader::new(
            response
                .bytes_stream()
                .map_err(|e| std::io::Error::other(e.without_url())),
        );
        let mut lines = FramedRead::new(reader, LinesCodec::new_with_max_length(2 * PREVIEW_BYTES));
        let header = lines
            .next()
            .await
            .context(INTERRUPTED)?
            .context(INTERRUPTED)?;
        let header: CursorRespBody = serde_json::from_str(&header)?;
        self.advance(header.base_url, header.baton)?;
        // Consume the final metadata and HTTP terminator so the next command
        // reuses the socket. Abandon oversized results instead of draining them.
        let mut complete = false;
        while let Some(line) = lines.next().await {
            let line = line.context(INTERRUPTED)?;
            let entry: CursorEntry = serde_json::from_str(&line)?;
            match entry {
                CursorEntry::StepError(e) => bail!("{} ({})", e.error.message, e.error.code),
                CursorEntry::Error { error } => bail!("{} ({})", error.message, error.code),
                CursorEntry::ReplicationIndex { .. } => continue,
                CursorEntry::StepEnd(_) => complete = true,
                _ => {}
            }
            if !accept(entry)? {
                return Ok(());
            }
        }
        ensure!(complete, "{INTERRUPTED}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_routes_preserve_token_boundaries() {
        let base = endpoint("libsql://test-account.turso.io").unwrap();
        assert_eq!(base.scheme(), "https");
        assert!(route(&base, "https://test-account.region.turso.io").is_ok());
        assert!(route(&base, "http://test-account.turso.io").is_err());
        assert!(route(&base, "https://turso.io.example.org").is_err());
        assert!(route(&base, "https://other.example.org").is_err());
        assert!(route(&base, "https://somebody@test-account.turso.io").is_err());
        let private = endpoint("https://private.example.org").unwrap();
        assert!(route(&private, "https://private.example.org/routed").is_ok());
        assert!(route(&private, "https://public.turso.io").is_err());
    }
}
