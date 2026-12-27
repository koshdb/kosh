//! Local schema tools. Paths are selected by the operator at process launch.
//! Requests cannot open files, load extensions or create database sessions.
use anyhow::{Context, Result, ensure};
use database_domain::{CatalogSnapshot, EngineKind, validate_query_syntax};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

const MAX_LINE: usize = 128 * 1024;
const VERSION: &str = "2025-11-25";

fn tools() -> Value {
    json!([
        {"name":"list_drivers","description":"List database engines and whether they are built into this executable.",
         "inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}},
        {"name":"list_packages","description":"List source registrations and declared permissions in the local registry snapshot. No download or execution.",
         "inputSchema":{"type":"object","properties":{"offset":{"type":"integer","minimum":0}},"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}},
        {"name":"check_sql","description":"Check SQL syntax offline. No query is run. A syntax match cannot guarantee correct database semantics.",
         "inputSchema":{"type":"object","properties":{"engine":{"type":"string"},"sql":{"type":"string","maxLength":32768}},"required":["engine","sql"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}},
        {"name":"describe_schema","description":"List table, column and foreign key metadata from the supplied snapshot. No values, credentials, comments or DDL.",
         "inputSchema":{"type":"object","properties":{"offset":{"type":"integer","minimum":0}},"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}}
    ])
}

fn call(params: &Value, catalog: Option<&CatalogSnapshot>) -> Result<Value> {
    let args = &params["arguments"];
    ensure!(
        args.is_null() || args.is_object(),
        "Expected object arguments"
    );
    match params["name"].as_str() {
        Some("list_drivers") => Ok(json!(EngineKind::all_builtin().iter().map(|e| json!({
            "id":e.id(),"name":e.display_name(),"included":database_drivers::session_manager::is_builtin(e),
            "package":crate::driver_store::package(e).is_some()
        })).collect::<Vec<_>>())),
        Some("list_packages") => {
            let list = crate::registry::listings()?;
            let offset = args.get("offset").map(|n| n.as_u64().context("Expected a nonnegative integer")).transpose()?.unwrap_or_default();
            ensure!(offset <= list.len() as u64, "Offset out of range");
            let start = offset as usize;
            let end = (start + 25).min(list.len());
            Ok(json!({"entries": &list[start..end], "nextOffset": (end < list.len()).then_some(end)}))
        }
        Some("check_sql") => {
            let engine = EngineKind::all_builtin().iter().find(|e| Some(e.id()) == args["engine"].as_str()).context("Unknown engine")?;
            let sql = args["sql"].as_str().context("Expected SQL")?;
            ensure!(sql.len() <= 32768, "Statement exceeds 32 KiB");
            let report = validate_query_syntax(engine, sql);
            Ok(json!({"valid":report.valid,"summary":report.summary}))
        }
        Some("describe_schema") => {
            let cat = catalog.context("No schema was supplied at startup")?;
            let offset = match args.get("offset") {
                None => 0,
                Some(n) => usize::try_from(n.as_u64().context("Expected a nonnegative offset")?)?,
            };
            let mut iter = cat.databases.iter().flat_map(|db| db.schemas.iter().flat_map(move |s| {
                s.tables.iter().chain(&s.views).map(move |t| (&db.name, &s.name, t))
            })).skip(offset);
            let mut tables = Vec::new();
            for (database, schema, t) in iter.by_ref().take(10) {
                let cols: Vec<_> = t.columns.iter().take(100).map(|c| json!({"name":c.name,"type":c.data_type,"primaryKey":c.is_primary_key})).collect();
                let links: Vec<_> = t.foreign_keys.iter().take(100).map(|k| json!({"column":k.column,"schema":k.ref_schema,"table":k.ref_table,"references":k.ref_column})).collect();
                tables.push(json!({"database":database,"schema":schema,"table":t.name,"columns":cols,"foreignKeys":links,"truncated": t.columns.len()>100 || t.foreign_keys.len()>100}));
            }
            let next = iter.next().map(|_|offset+tables.len());
            Ok(json!({"tables":tables,"nextOffset":next}))
        }
        _ => anyhow::bail!("Unknown tool"),
    }
}

#[derive(Default)]
enum State {
    #[default]
    New,
    Negotiated,
    Ready,
}

fn reply(msg: Value, state: &mut State, cat: Option<&CatalogSnapshot>) -> Option<Value> {
    let id = &msg["id"];
    let error = |code: i32, message: &str| {
        Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
    };
    if msg["jsonrpc"] != "2.0" || !msg["method"].is_string() {
        return error(-32600, "Invalid Request");
    }
    let method = msg["method"].as_str()?;
    if msg.get("id").is_none() {
        if method == "notifications/initialized" && matches!(state, State::Negotiated) {
            *state = State::Ready;
        }
        return None;
    }
    let result = match method {
        "initialize" if matches!(state, State::New) => {
            *state = State::Negotiated;
            let protocol = match msg["params"]["protocolVersion"].as_str() {
                Some(v @ ("2025-03-26" | "2025-06-18")) => v,
                _ => VERSION,
            };
            json!({"protocolVersion":protocol,"capabilities":{"tools":{"listChanged":false}},
                "serverInfo":{"name":"kosh","version":crate::app_version()}})
        }
        "ping" => json!({}),
        _ if !matches!(state, State::Ready) => return error(-32600, "Initialize first"),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => {
            let (failure, text) = match call(&msg["params"], cat) {
                Ok(value) => (false, value.to_string()),
                Err(e) => (true, e.to_string()),
            };
            json!({"isError":failure,"content":[{"type":"text","text":text}]})
        }
        _ => return error(-32601, "Method not found"),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub fn serve(snapshot: Option<PathBuf>) -> Result<()> {
    use std::io::Read;
    let cat = if let Some(path) = snapshot {
        let file = std::fs::File::open(path)?;
        let info = file.metadata()?;
        ensure!(
            info.is_file() && info.len() <= 4 * 1024 * 1024,
            "Expected a schema file under 4 MiB"
        );
        Some(serde_json::from_reader(file.take(4 * 1024 * 1024))?)
    } else {
        None
    };
    let mut state = State::New;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    loop {
        let mut line = Vec::new();
        if (&mut stdin)
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        ensure!(
            line.last() == Some(&b'\n'),
            "Incomplete or oversized request"
        );
        let out = match serde_json::from_slice(&line) {
            Ok(v) => reply(v, &mut state, cat.as_ref()),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(v) = out {
            writeln!(stdout, "{v}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn access_requires_initialization_and_snapshot_is_opt_in() {
        let mut state = State::New;
        let request = |id, method: &str| json!({"jsonrpc":"2.0","id":id,"method":method});
        assert!(reply(request(1, "tools/list"), &mut state, None).unwrap()["error"].is_object());
        let init = reply(request(2, "initialize"), &mut state, None).unwrap();
        assert_eq!(init["result"]["serverInfo"]["version"], crate::app_version());
        assert!(
            reply(
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &mut state,
                None
            )
            .is_none()
        );
        assert_eq!(
            reply(request(3, "tools/list"), &mut state, None).unwrap()["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        let packages = call(&json!({"name":"list_packages"}), None).unwrap();
        assert!(packages["entries"].as_array().unwrap().len() <= 25);
        assert!(
            call(
                &json!({"name":"list_packages","arguments":{"offset":-1}}),
                None
            )
            .is_err()
        );
        assert!(call(&json!({"name":"install_package"}), None).is_err());
        assert!(
            call(
                &json!({"name":"describe_schema","arguments":{"path":"ignored"}}),
                None
            )
            .is_err()
        );
        assert!(call(&json!({"name":"execute_sql"}), None).is_err());
        assert_eq!(
            call(
                &json!({"name":"check_sql","arguments":{"engine":"mysql","sql":"select 1"}}),
                None
            )
            .unwrap()["valid"],
            true
        );
    }
}
