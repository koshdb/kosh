//! Local SQLite sessions can share an executable, never a connection. Only a
//! manager's verified package path can reach this transport.
use super::RpcIo;
use anyhow::{Context, Result, ensure};
use database_domain::{ConnectionProfile, EngineKind, EnvironmentTag};
use driver_plugin_sdk::{
    DriverManifest, DriverRpcRequest, RpcEnvelope, RpcResponse, encode_frame, read_frame,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

const CAPACITY: usize = 4;

pub(crate) fn eligible(profile: &ConnectionProfile) -> bool {
    let path = profile
        .file_path
        .as_deref()
        .filter(|p| !p.is_empty())
        .unwrap_or(&profile.database);
    // A local libSQL file already uses the SQLite backend. Never send a
    // remote URL or a libSQL credential to the shared SQLite executable.
    let sqlite_file = profile.engine == EngineKind::Sqlite
        || (profile.engine == EngineKind::LibSql
            && !path.contains("://")
            && profile.password.is_empty()
            && profile.options.keys().all(|k| matches!(k.as_str(), "seed_sample" | "sqlite_isolated")));
    sqlite_file
        && matches!(
            profile.environment,
            EnvironmentTag::Local | EnvironmentTag::Development
        )
        && profile.uri.is_none()
        && !path.starts_with("file:")
        && profile
            .options
            .get("sqlite_isolated")
            .is_none_or(|s| s == "false")
}

#[derive(Default)]
/// A pool for verified package executables, scoped to a single desktop manager.
/// Community drivers must use `ExternalProcessSession::connect` instead.
pub struct PackagedDriverPool(Mutex<Vec<Weak<Worker>>>);

struct Worker {
    executable: String,
    pid: u32,
    sequence: AtomicU64,
    slots: Arc<Semaphore>,
    queue: mpsc::UnboundedSender<Call>,
}

struct Call {
    id: u64,
    line: Vec<u8>,
    pending: Pending,
}

struct Pending {
    reply: Option<oneshot::Sender<RpcResponse>>,
    // A closed slot cannot be assigned again until the worker confirms cleanup.
    _closing: Option<OwnedSemaphorePermit>,
}

impl PackagedDriverPool {
    pub(super) fn acquire(&self, manifest: &DriverManifest) -> Result<Lease> {
        let mut workers = self.0.lock();
        workers.retain(|w| w.strong_count() != 0);
        for worker in workers.iter().filter_map(Weak::upgrade) {
            if worker.executable == manifest.executable
                && !worker.queue.is_closed()
                && let Some(lease) = worker.lease()
            {
                return Ok(lease);
            }
        }
        let io = RpcIo::spawn(manifest, true)?;
        let pid = io.child.id().context("Missing driver process ID")?;
        // Each lease may enqueue one request and one final disconnect. Dropping a
        // future must be able to enqueue cleanup synchronously, even during I/O.
        let (queue, receiver) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            if transfer(io, receiver).await.is_err() {
                tracing::warn!("Local SQLite worker communication ended");
            }
        });
        let worker = Arc::new(Worker {
            executable: manifest.executable.clone(),
            pid,
            sequence: AtomicU64::new(1),
            slots: Arc::new(Semaphore::new(CAPACITY)),
            queue,
        });
        workers.push(Arc::downgrade(&worker));
        worker.lease().context("Cannot reserve SQLite session")
    }
}

impl Worker {
    fn next(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed)
    }

    fn lease(self: &Arc<Self>) -> Option<Lease> {
        Some(Lease {
            permit: Some(self.slots.clone().try_acquire_owned().ok()?),
            worker: self.clone(),
            channel: self.next(),
            opened: false,
        })
    }
}

// Keep both halves of the pipe moving independently. A reply can be larger than
// a pipe buffer. A partial read must never be discarded when a new call arrives.
async fn transfer(mut io: RpcIo, mut calls: mpsc::UnboundedReceiver<Call>) -> Result<()> {
    let pending = Mutex::new(HashMap::new());
    let write = async {
        while let Some(call) = calls.recv().await {
            pending.lock().insert(call.id, call.pending);
            io.stdin.write_all(&call.line).await?;
            io.stdin.flush().await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let read = async {
        while let Some(line) = read_frame(&mut io.stdout).await? {
            let response: RpcResponse = serde_json::from_str(&line)?;
            let call = pending
                .lock()
                .remove(&response.id)
                .context("Unknown SQLite reply")?;
            if let Some(sender) = call.reply {
                let _ = sender.send(response);
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    // Child has kill_on_drop. Do not hold a sender here or keep an unused worker alive.
    tokio::select! {
        result = write => result,
        result = read => result,
    }
}

pub(super) struct Lease {
    worker: Arc<Worker>,
    channel: u64,
    opened: bool,
    permit: Option<OwnedSemaphorePermit>,
}

impl Lease {
    pub(super) fn closed(&self) -> bool {
        self.worker.queue.is_closed()
    }

    pub(super) fn pid(&self) -> u32 {
        self.worker.pid
    }

    fn send(
        &mut self,
        request: DriverRpcRequest,
        reply: Option<oneshot::Sender<RpcResponse>>,
    ) -> Result<()> {
        let opening = matches!(request, DriverRpcRequest::Connect { .. });
        let closing = matches!(request, DriverRpcRequest::Disconnect);
        let id = self.worker.next();
        let line = encode_frame(&(self.channel, RpcEnvelope { id, request }))?;
        let pending = Pending {
            reply,
            _closing: if closing { self.permit.take() } else { None },
        };
        ensure!(
            self.worker.queue.send(Call { id, line, pending }).is_ok(),
            "SQLite worker exited. Reconnect and verify any writes."
        );
        // Even a cancelled login needs a disconnect once queued. If encoding
        // failed, the worker has never seen this channel.
        self.opened |= opening;
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.opened && self.permit.is_some() {
            let _ = self.send(DriverRpcRequest::Disconnect, None);
        }
    }
}

pub(super) async fn exchange(
    slot: &mut Option<Lease>,
    request: DriverRpcRequest,
    timeout: Duration,
) -> Result<RpcResponse> {
    // Moving the lease out makes cancellation terminal for this channel only.
    let mut lease = slot
        .take()
        .context("SQLite session closed. Reconnect and verify any writes.")?;
    let (sender, receiver) = oneshot::channel();
    if let Err(err) = lease.send(request, Some(sender)) {
        if lease.permit.is_some() && !lease.worker.queue.is_closed() {
            *slot = Some(lease);
        }
        return Err(err);
    }
    let response = tokio::time::timeout(timeout, receiver)
        .await
        .context("SQLite timed out. Reconnect and verify any writes.")?
        .context("SQLite worker exited. Reconnect and verify any writes.")?;
    if lease.permit.is_some() {
        *slot = Some(lease);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_is_restricted_to_local_packaged_sqlite() {
        let mut p = ConnectionProfile::new("test", EngineKind::Sqlite);
        assert!(eligible(&p));
        p.environment = EnvironmentTag::Production;
        assert!(!eligible(&p));
        p.environment = EnvironmentTag::Staging;
        assert!(!eligible(&p));
        p.environment = EnvironmentTag::Development;
        assert!(eligible(&p));
        p.options.insert("sqlite_isolated".into(), "true".into());
        assert!(!eligible(&p));
        p.options.clear();
        p.database = "file:memdb?mode=memory&cache=shared".into();
        assert!(!eligible(&p));
        p.database.clear();
        p.engine = EngineKind::External("sqlite".into());
        assert!(!eligible(&p));
    }

    #[test]
    fn local_libsql_files_share_a_libsql_worker_and_never_use_a_sqlite_package() {
        let mut p = ConnectionProfile::new("test", EngineKind::LibSql);
        p.file_path = Some("retail.db".into());
        assert!(eligible(&p));
        assert_eq!(crate::external_driver_process::package_engine(&p), &EngineKind::LibSql);
        for uri in ["https://host", "http://host", "libsql://host", "file:retail.db"] {
            p.uri = Some(uri.into());
            assert!(!eligible(&p));
            p.uri = None;
            p.file_path = Some(uri.into());
            assert!(!eligible(&p));
        }
        p.file_path = Some("retail.db".into());
        p.password = "secret".into();
        assert!(!eligible(&p));
        p.password.clear();
        p.options.insert("auth_token".into(), "token".into());
        assert!(!eligible(&p));
    }
}
