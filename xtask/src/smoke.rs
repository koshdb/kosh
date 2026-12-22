use crate::{FAMILIES, asset_name};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

// Exercise the wire format independently of the client-side SDK.
fn requests(engine: Option<&str>) -> Vec<u8> {
    let mut calls = Vec::new();
    if let Some(engine) = engine {
        calls.push(json!({"method":"Connect","params":{"profile":{
            "id":"00000000-0000-4000-8000-000000000001","name":"sample","engine":{"kind":engine},
            "host":"","port":null,"database":":memory:","username":"","file_path":null,
            "uri":null,"tls_mode":"Disable","read_only":false,"environment":"Local",
            "max_rows_per_page":25,"query_timeout_secs":10,"folder":null,"options":{}
        }}}));
        calls.push(json!({"method":"ExecuteQuery","params":{"query":"SELECT 42","max_rows":1}}));
    }
    calls.push(json!({"method":"Ping"}));
    calls.push(json!({"method":"Disconnect"}));
    let mut data = Vec::new();
    for (id, mut call) in calls.into_iter().enumerate() {
        call["id"] = id.into();
        data.extend_from_slice(call.to_string().as_bytes());
        data.push(b'\n');
    }
    data
}

fn validate(output: &[u8], local: bool) -> Result<()> {
    ensure!(output.ends_with(b"\n"), "Truncated response");
    let mut lines = std::str::from_utf8(output)?.lines();
    for id in 0..if local { 4 } else { 2 } {
        let msg: Value = serde_json::from_str(lines.next().context("Missing response")?)?;
        ensure!(msg["id"] == id, "Wrong response ID");
        if local {
            ensure!(msg["ok"] == true, "Local request {id} failed");
            if id == 1 {
                let grid = &msg["result"]["payload"]["grid"];
                ensure!(
                    grid["row_count"] == 1 && grid["cells"] == json!([{"I64":42}]),
                    "Unexpected SELECT result"
                );
            } else {
                ensure!(msg["result"]["kind"] == "Ack", "Expected acknowledgement");
            }
        } else {
            ensure!(
                msg["ok"] == false
                    && msg["error"]
                        .as_str()
                        .is_some_and(|s| s.contains("Connect first")),
                "Driver must reject operations before login"
            );
        }
    }
    ensure!(lines.next().is_none(), "Unexpected extra response");
    Ok(())
}

async fn check(exe: &Path, engine: Option<&str>) -> Result<()> {
    let mut child = Command::new(exe)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .context("Missing stdin")?
        .write_all(&requests(engine))
        .await?;
    let mut data = Vec::new();
    const LIMIT: u64 = 16 * 1024;
    child
        .stdout
        .take()
        .context("Missing stdout")?
        .take(LIMIT + 1)
        .read_to_end(&mut data)
        .await?;
    ensure!(data.len() as u64 <= LIMIT, "Response too large");
    ensure!(
        child.wait().await?.success(),
        "Driver exited unsuccessfully"
    );
    validate(&data, engine.is_some())
}

#[tokio::main(flavor = "current_thread")]
pub(super) async fn run(dir: &Path, target: &str) -> Result<()> {
    for &(family, _) in FAMILIES {
        let engine = match family {
            "sqlite" => Some("Sqlite"),
            "libsql" => Some("LibSql"),
            "duckdb" => Some("DuckDb"),
            _ => None,
        };
        let exe = dir.join(asset_name(family, target));
        timeout(Duration::from_secs(30), check(&exe, engine))
            .await
            .with_context(|| format!("{family} timed out"))?
            .with_context(|| format!("{family} smoke check"))?;
        println!("{family} passed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_drivers_never_receive_login_data() {
        let text = String::from_utf8(requests(None)).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(!text.contains("Connect"));
        let good = "{\"id\":0,\"ok\":false,\"error\":\"Connect first\"}\n{\"id\":1,\"ok\":false,\"error\":\"Connect first\"}\n";
        validate(good.as_bytes(), false).unwrap();
        for bad in [
            good.replace('1', "2"),
            good.replace("false", "true"),
            good.trim_end().to_string(),
            format!("{good}{good}"),
        ] {
            assert!(validate(bad.as_bytes(), false).is_err());
        }
    }
}
