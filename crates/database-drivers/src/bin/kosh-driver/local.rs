//! Private mode of the packaged SQLite driver. Each channel owns a separate
//! connection. Independent queries run on SQLite's blocking threads.
use super::Driver;
use anyhow::{Context, Result, ensure};
use database_domain::EngineKind;
use driver_plugin_sdk::{DriverRpcRequest, RpcEnvelope, encode_reply, read_frame};
use std::{collections::HashMap, sync::Arc};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

struct Channel {
    driver: Driver,
    busy: Arc<Mutex<()>>,
}

pub(super) async fn serve() -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let output = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut sessions = HashMap::<u64, Arc<Channel>>::new();
    while let Some(line) = read_frame(&mut input).await? {
        let (key, envelope): (u64, RpcEnvelope) = serde_json::from_str(&line)?;
        drop(line);
        let session = match &envelope.request {
            DriverRpcRequest::Connect { profile } => {
                ensure!(
                    database_drivers::external_driver_process::package_engine(profile) == &EngineKind::Sqlite,
                    "Expected a local SQLite file"
                );
                ensure!(
                    sessions.len() < 4 && !sessions.contains_key(&key),
                    "Invalid SQLite channel"
                );
                let current = Arc::new(Channel {
                    driver: Driver {
                        local_sqlite: true,
                        ..Default::default()
                    },
                    busy: Arc::default(),
                });
                sessions.insert(key, current.clone());
                current
            }
            DriverRpcRequest::Disconnect => {
                let current = sessions.remove(&key).context("Unknown SQLite channel")?;
                if let Ok(db) = current.driver.session() {
                    db.interrupt();
                }
                current
            }
            _ => sessions
                .get(&key)
                .context("Unknown SQLite channel")?
                .clone(),
        };
        let closing = matches!(envelope.request, DriverRpcRequest::Disconnect);
        let gate = session.busy.clone();
        let guard = if closing {
            None
        } else {
            Some(gate.clone().try_lock_owned()?)
        };
        let output = output.clone();
        tokio::spawn(async move {
            let guard = match guard {
                Some(guard) => guard,
                None => gate.lock_owned().await,
            };
            let reply = encode_reply(&session.driver, envelope).await;
            drop(session);
            drop(guard);
            let mut pipe = output.lock().await;
            if let Ok(bytes) = reply
                && pipe.write_all(&bytes).await.is_ok()
                && pipe.flush().await.is_ok()
            {
                return;
            }
            // No client can safely match replies after a partial frame.
            std::process::exit(1);
        });
    }
    Ok(())
}
