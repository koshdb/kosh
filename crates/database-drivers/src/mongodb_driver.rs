use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use database_domain::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind, GridData,
    IndexInfo, QueryResult, SchemaInfo, TableInfo, TableKind, TableRef, Value,
};
use futures::{StreamExt as _, TryStreamExt};
use mongodb::{
    Client,
    bson::{Bson, Document, doc},
    options::{ClientOptions, Credential, ServerAddress, ServerMonitoringMode, Tls, TlsOptions},
    results::CollectionType,
};
use parking_lot::RwLock;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::session_manager::{
    DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider, query_timeout_for,
};

pub struct MongoSession {
    client: Client,
    active_db: RwLock<String>,
    engine: EngineKind,
    read_only: bool,
    query_timeout: Duration,
}

async fn mongo_options(profile: &ConnectionProfile, timeout: Duration) -> Result<ClientOptions> {
    let mut opts = if let Some(uri) = profile.uri.as_deref().filter(|uri| !uri.is_empty()) {
        tokio::time::timeout(timeout, ClientOptions::parse(uri))
            .await
            .context("MongoDB URI/SRV resolution timed out")?
            .context("Failed parsing MongoDB URI")?
    } else {
        let mut opts = ClientOptions::default();
        opts.hosts = vec![ServerAddress::Tcp {
            host: profile.host.clone(),
            port: Some(profile.effective_port()),
        }];
        if !profile.database.is_empty() {
            opts.default_database = Some(profile.database.clone());
        }
        if !profile.username.is_empty() {
            let mut auth = Credential::default();
            auth.username = Some(profile.username.clone());
            auth.password = Some(profile.password.clone());
            auth.source = opts.default_database.clone();
            opts.credential = Some(auth);
        }
        opts
    };
    if profile.tls_mode.requires_tls() {
        match &opts.tls {
            None => opts.tls = Some(Tls::Enabled(TlsOptions::default())),
            Some(Tls::Disabled) => anyhow::bail!("This MongoDB profile requires TLS"),
            Some(Tls::Enabled(tls)) => anyhow::ensure!(
                tls.allow_invalid_certificates != Some(true),
                "This MongoDB profile requires certificate verification"
            ),
        }
    }
    // The pool limit covers operations only. Streaming topology monitoring
    // would open a second monitor socket for round-trip measurements.
    opts.server_monitoring_mode = Some(ServerMonitoringMode::Poll);
    opts.max_pool_size = Some(1);
    opts.max_connecting = Some(1);
    opts.min_pool_size = Some(0);
    opts.max_idle_time = Some(Duration::from_secs(30));
    Ok(opts)
}

fn mongo_pipeline(raw: Option<&serde_json::Value>, read_only: bool) -> Result<Vec<Document>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let stages = raw
        .as_array()
        .context("MongoDB pipeline must be an array")?;
    stages
        .iter()
        .map(|stage| {
            let stage = mongodb::bson::to_document(stage)?;
            if read_only && (stage.contains_key("$out") || stage.contains_key("$merge")) {
                anyhow::bail!(
                    "Read-Only mode blocks $out and $merge because they write to a collection."
                );
            }
            Ok(stage)
        })
        .collect()
}

impl MongoSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let query_timeout = query_timeout_for(profile);
        let mut opts = mongo_options(profile, conn_timeout).await?;
        opts.app_name = Some("Kosh".to_string());
        opts.connect_timeout = Some(conn_timeout);
        opts.server_selection_timeout = Some(conn_timeout);
        let uri_default_db = opts.default_database.clone().filter(|s| !s.is_empty());
        let client = Client::with_options(opts)?;
        tokio::time::timeout(
            conn_timeout,
            client.database("admin").run_command(doc! { "ping": 1 }),
        )
        .await
        .context("MongoDB initial ping timed out")?
        .context("MongoDB ping failed")?;

        let initial_db = if !profile.database.trim().is_empty() {
            profile.database.trim().to_string()
        } else {
            uri_default_db.unwrap_or_else(|| "test".to_string())
        };

        Ok(Self {
            client,
            active_db: RwLock::new(initial_db),
            engine: EngineKind::MongoDb,
            read_only: profile.read_only,
            query_timeout,
        })
    }
}

#[async_trait]
impl DatabaseSession for MongoSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
    }

    fn active_database(&self) -> Option<String> {
        Some(self.active_db.read().clone())
    }

    async fn set_active_database(&self, database: &str) -> Result<()> {
        let trimmed = database.trim();
        if !trimmed.is_empty() {
            *self.active_db.write() = trimmed.to_string();
        }
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        self.client
            .database("admin")
            .run_command(doc! { "ping": 1 })
            .await?;
        Ok(())
    }

    async fn introspect_catalog(&self) -> Result<CatalogSnapshot> {
        let admin = self.client.database("admin");
        let (build_info_res, db_names_res) = tokio::join!(
            admin.run_command(doc! { "buildInfo": 1 }),
            self.client.list_database_names(),
        );

        let build_info = build_info_res.ok();
        let version = build_info
            .as_ref()
            .and_then(|d| d.get_str("version").ok())
            .unwrap_or("MongoDB")
            .to_string();

        let current_default_db = self.active_db.read().clone();
        let mut db_names: Vec<String> = db_names_res
            .unwrap_or_else(|_| vec![current_default_db.clone()])
            .into_iter()
            .filter(|n| !matches!(n.as_str(), "local" | "config"))
            .collect();
        if let Some(pos) = db_names.iter().position(|n| n == &current_default_db) {
            db_names.swap(0, pos);
        }
        db_names.truncate(12);

        // Phase 1: list collections sequentially across capped databases to avoid connection bursts
        let mut coll_lists: Vec<(String, Vec<(String, TableKind)>)> =
            Vec::with_capacity(db_names.len());
        for db_name in db_names {
            let db = self.client.database(&db_name);
            let specs: Vec<(String, TableKind)> =
                match tokio::time::timeout(Duration::from_secs(5), db.list_collections()).await {
                    Ok(Ok(cursor)) => {
                        let items: Vec<mongodb::results::CollectionSpecification> =
                            cursor.try_collect().await.unwrap_or_default();
                        items
                            .into_iter()
                            .filter(|s| !s.name.starts_with("system."))
                            .map(|s| {
                                let kind = match s.collection_type {
                                    CollectionType::View => TableKind::View,
                                    _ => TableKind::Collection,
                                };
                                (s.name, kind)
                            })
                            .collect()
                    }
                    _ => db
                        .list_collection_names()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|n| !n.starts_with("system."))
                        .map(|n| (n, TableKind::Collection))
                        .collect(),
                };
            coll_lists.push((db_name, specs));
        }

        // Phase 2: introspect collections & indexes gently (max 3 concurrent, capped sampling)
        let mut jobs: Vec<(usize, String, String, TableKind, bool)> = Vec::new();
        let mut total_colls = 0usize;
        for (db_ix, (db_name, specs)) in coll_lists.iter().enumerate() {
            for (coll_name, kind) in specs {
                let sample_schema = total_colls < 24 && *kind == TableKind::Collection;
                total_colls += 1;
                jobs.push((
                    db_ix,
                    db_name.clone(),
                    coll_name.clone(),
                    *kind,
                    sample_schema,
                ));
            }
        }

        let client = self.client.clone();
        let introspected: Vec<(usize, TableInfo)> = futures::stream::StreamExt::buffer_unordered(
            futures::stream::iter(jobs.into_iter().map(
                move |(db_ix, db_name, coll_name, kind, do_sample)| {
                    let client = client.clone();
                    async move {
                        let coll = client.database(&db_name).collection::<Document>(&coll_name);
                        let est_res = if kind == TableKind::Collection && do_sample {
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                coll.estimated_document_count(),
                            )
                            .await
                            .ok()
                            .and_then(|r| r.ok())
                        } else {
                            None
                        };
                        let sample = if do_sample {
                            coll.find_one(doc! {})
                                .max_time(Duration::from_millis(800))
                                .await
                                .ok()
                                .flatten()
                        } else {
                            None
                        };
                        let indexes = if do_sample {
                            match tokio::time::timeout(Duration::from_secs(2), coll.list_indexes())
                                .await
                            {
                                Ok(Ok(cursor)) => cursor
                                    .try_collect::<Vec<_>>()
                                    .await
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|im| {
                                        let cols: Vec<String> = im
                                            .keys
                                            .iter()
                                            .map(|(k, v)| format!("{k}:{v}"))
                                            .collect();
                                        let opts = im.options.as_ref();
                                        let name = opts
                                            .and_then(|o| o.name.clone())
                                            .unwrap_or_else(|| cols.join(", "));
                                        let unique = opts.and_then(|o| o.unique).unwrap_or(false)
                                            || name == "_id_";
                                        let index_type =
                                            if opts.and_then(|o| o.expire_after).is_some() {
                                                Some("TTL".to_string())
                                            } else if unique {
                                                Some("UNIQUE".to_string())
                                            } else {
                                                Some("BTREE".to_string())
                                            };
                                        IndexInfo {
                                            name,
                                            columns: cols,
                                            unique,
                                            index_type,
                                        }
                                    })
                                    .collect(),
                                _ => Vec::new(),
                            }
                        } else {
                            Vec::new()
                        };
                        let columns = sample
                            .map(|doc| {
                                doc.iter()
                                    .map(|(k, v)| ColumnInfo {
                                        name: k.clone(),
                                        data_type: bson_type_name(v).to_string(),
                                        nullable: true,
                                        default_value: None,
                                        is_primary_key: k == "_id",
                                        is_unique: k == "_id",
                                        auto_increment: false,
                                        comment: None,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        (
                            db_ix,
                            TableInfo {
                                schema: Some(db_name),
                                name: coll_name,
                                kind,
                                row_count_estimate: est_res,
                                columns,
                                indexes,
                                foreign_keys: Vec::new(),
                                triggers: Vec::new(),
                                ddl: None,
                            },
                        )
                    }
                },
            )),
            1,
        )
        .collect::<Vec<_>>()
        .await;

        let mut per_db_colls: Vec<Vec<TableInfo>> = vec![Vec::new(); coll_lists.len()];
        let mut per_db_views: Vec<Vec<TableInfo>> = vec![Vec::new(); coll_lists.len()];
        for (db_ix, tbl) in introspected {
            if tbl.kind == TableKind::View {
                if let Some(bucket) = per_db_views.get_mut(db_ix) {
                    bucket.push(tbl);
                }
            } else if let Some(bucket) = per_db_colls.get_mut(db_ix) {
                bucket.push(tbl);
            }
        }
        let mut databases = Vec::with_capacity(coll_lists.len());
        for ((db_name, _), (mut tables, mut views)) in coll_lists
            .into_iter()
            .zip(per_db_colls.into_iter().zip(per_db_views))
        {
            tables.sort_by(|a, b| a.name.cmp(&b.name));
            views.sort_by(|a, b| a.name.cmp(&b.name));
            databases.push(DatabaseInfo {
                name: db_name.clone(),
                schemas: vec![SchemaInfo {
                    name: db_name,
                    tables,
                    views,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }

        Ok(CatalogSnapshot {
            server_version: version,
            server_product: "MongoDB".to_string(),
            databases,
            ..Default::default()
        })
    }

    async fn execute(&self, query: &str, max_rows: usize) -> Result<QueryResult> {
        let started = Instant::now();
        let trimmed = query.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            return Ok(QueryResult::empty());
        }

        // Handle mongosh session helpers (`use db`, `show collections`, `show dbs`)
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("use ") {
            let db_target = trimmed[trimmed.len() - rest.len()..]
                .trim()
                .trim_matches(['"', '\'', '`']);
            if db_target.is_empty() {
                anyhow::bail!("Specify a MongoDB database name after `use`.");
            }
            *self.active_db.write() = db_target.to_string();
            return Ok(QueryResult::command_ok(
                0,
                started.elapsed().as_secs_f64() * 1000.0,
                format!("Switched MongoDB database to {db_target}"),
            ));
        }
        if lower == "show collections" || lower == "show tables" {
            let db_name = self.active_db.read().clone();
            let names = self
                .client
                .database(&db_name)
                .list_collection_names()
                .await?;
            let docs: Vec<Document> = names
                .into_iter()
                .map(|c| doc! { "collection": c, "database": &db_name })
                .collect();
            return Ok(documents_to_result(
                docs,
                started.elapsed().as_secs_f64() * 1000.0,
                None,
            ));
        }
        if lower == "show dbs" || lower == "show databases" {
            let dbs = self.client.list_database_names().await?;
            let docs: Vec<Document> = dbs.into_iter().map(|d| doc! { "database": d }).collect();
            return Ok(documents_to_result(
                docs,
                started.elapsed().as_secs_f64() * 1000.0,
                None,
            ));
        }

        let normalized_json = translate_mongosh_or_relaxed_json(trimmed)?;
        let val: serde_json::Value = serde_json::from_str(&normalized_json)
            .context("MongoDB command must be valid JSON or `db.<collection>.find({...})`")?;
        let obj = val
            .as_object()
            .context("MongoDB command must be a JSON object or `db.<collection>.find(...)`")?;

        let active_db = self.active_db.read().clone();
        let db_name = obj
            .get("database")
            .and_then(|v| v.as_str())
            .unwrap_or(&active_db)
            .to_string();
        let db = self.client.database(&db_name);

        if let Some(coll_name) = obj.get("find").and_then(|v| v.as_str()) {
            let filter_json = obj
                .get("filter")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let filter: Document = mongodb::bson::to_document(&filter_json)?;
            let limit = obj
                .get("limit")
                .and_then(|v| v.as_i64())
                .unwrap_or(max_rows as i64)
                .clamp(1, max_rows as i64);
            let skip = obj.get("skip").and_then(|v| v.as_u64()).unwrap_or(0);

            let coll = db.collection::<Document>(coll_name);
            let mut action = coll.find(filter).skip(skip).limit(limit);
            if let Some(sort_json) = obj.get("sort") {
                action = action.sort(mongodb::bson::to_document(sort_json)?);
            }
            if let Some(proj_json) = obj.get("projection") {
                action = action.projection(mongodb::bson::to_document(proj_json)?);
            }
            let mut cursor = tokio::time::timeout(self.query_timeout, action)
                .await
                .context("MongoDB find query timed out")??;
            let mut docs = Vec::new();
            while let Some(doc) = tokio::time::timeout(self.query_timeout, cursor.try_next())
                .await
                .context("MongoDB cursor timed out")??
            {
                docs.push(doc);
                if docs.len() >= max_rows {
                    break;
                }
            }
            return Ok(documents_to_result(
                docs,
                started.elapsed().as_secs_f64() * 1000.0,
                Some(TableRef::new(Some(db_name), coll_name)),
            ));
        }

        if let Some(coll_name) = obj.get("aggregate").and_then(|v| v.as_str()) {
            let pipeline = mongo_pipeline(obj.get("pipeline"), self.read_only)?;

            let coll = db.collection::<Document>(coll_name);
            let mut cursor = tokio::time::timeout(self.query_timeout, coll.aggregate(pipeline))
                .await
                .context("MongoDB aggregate timed out")??;
            let mut docs = Vec::new();
            while let Some(doc) = tokio::time::timeout(self.query_timeout, cursor.try_next())
                .await
                .context("MongoDB cursor timed out")??
            {
                docs.push(doc);
                if docs.len() >= max_rows {
                    break;
                }
            }
            return Ok(documents_to_result(
                docs,
                started.elapsed().as_secs_f64() * 1000.0,
                Some(TableRef::new(Some(db_name), coll_name)),
            ));
        }

        if let Some(coll_name) = obj.get("count").and_then(|v| v.as_str()) {
            let filter_json = obj
                .get("query")
                .or_else(|| obj.get("filter"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let filter: Document = mongodb::bson::to_document(&filter_json)?;
            let count = db
                .collection::<Document>(coll_name)
                .count_documents(filter)
                .await?;
            return Ok(documents_to_result(
                vec![doc! { "collection": coll_name, "count": count as i64 }],
                started.elapsed().as_secs_f64() * 1000.0,
                Some(TableRef::new(Some(db_name), coll_name)),
            ));
        }

        if self.read_only {
            anyhow::bail!("Read-Only mode only permits find, count, and aggregate commands.");
        }
        let cmd_doc = mongodb::bson::to_document(&val)?;
        let reply = db.run_command(cmd_doc).await?;
        Ok(documents_to_result(
            vec![reply],
            started.elapsed().as_secs_f64() * 1000.0,
            None,
        ))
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
        where_clause: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        let started = Instant::now();
        let active_db = self.active_db.read().clone();
        let db_name = schema.unwrap_or(&active_db).to_string();
        if let Some(sc) = schema
            && !sc.trim().is_empty()
        {
            *self.active_db.write() = sc.trim().to_string();
        }
        let filter: Document = match where_clause.map(str::trim).filter(|s| !s.is_empty()) {
            None => doc! {},
            Some(raw) => {
                let norm = normalize_extended_json_helpers(raw);
                let val: serde_json::Value = serde_json::from_str(&norm)
                    .context("MongoDB filter must be valid JSON (e.g. {\"status\": \"paid\"})")?;
                mongodb::bson::to_document(&val)?
            }
        };
        let eff_limit = limit.max(1);
        let coll = self.client.database(&db_name).collection::<Document>(table);
        let mut cursor = coll
            .find(filter)
            .skip(offset as u64)
            .limit((eff_limit as i64).saturating_add(1))
            .await?;
        let mut docs = Vec::new();
        let mut fetched_more = false;
        while let Some(doc) = cursor.try_next().await? {
            if docs.len() >= eff_limit {
                fetched_more = true;
                break;
            }
            docs.push(doc);
        }
        let mut res = documents_to_result(
            docs,
            started.elapsed().as_secs_f64() * 1000.0,
            Some(TableRef::new(Some(db_name), table)),
        );
        res.page_offset = offset;
        res.total_estimated_rows = (!fetched_more && (offset == 0 || res.grid.row_count > 0))
            .then_some(offset.saturating_add(res.grid.row_count) as u64);
        res.has_more = fetched_more;
        Ok(res)
    }

    async fn explain(&self, query: &str) -> Result<String> {
        Ok(format!(
            "MongoDB explain target:\n{query}\n(Wrap with {{\"explain\": ...}} to inspect winningPlan)"
        ))
    }

    async fn get_object_ddl(
        &self,
        _kind: ObjectKind,
        schema: Option<&str>,
        name: &str,
    ) -> Result<String> {
        let active_db = self.active_db.read().clone();
        let db = schema.unwrap_or(&active_db);
        Ok(format!(
            "// MongoDB Collection: {db}.{name}\ndb.createCollection(\"{name}\");"
        ))
    }

    async fn execute_batch_statements(&self, statements: &[String]) -> Result<u64> {
        if self.read_only {
            anyhow::bail!("Connection is in Read-Only mode.");
        }
        for s in statements {
            let _ = self.execute(s, 1).await?;
        }
        Ok(statements.len() as u64)
    }

    async fn close(&self) -> Result<()> {
        self.client.clone().shutdown().await;
        Ok(())
    }
}

fn documents_to_result(
    docs: Vec<Document>,
    elapsed_ms: f64,
    source_table: Option<TableRef>,
) -> QueryResult {
    let mut keys = BTreeSet::new();
    for doc in &docs {
        for k in doc.keys() {
            keys.insert(k.clone());
        }
    }
    let mut ordered_keys: Vec<String> = Vec::with_capacity(keys.len());
    if keys.remove("_id") {
        ordered_keys.push("_id".to_string());
    }
    ordered_keys.extend(keys);

    let mut col_types = vec![String::new(); ordered_keys.len()];
    for doc in &docs {
        for (idx, k) in ordered_keys.iter().enumerate() {
            if let Some(val) = doc.get(k) {
                let kind = bson_type_name(val);
                if kind == "Null" {
                    continue;
                }
                if col_types[idx].is_empty() {
                    col_types[idx] = kind.to_string();
                } else if col_types[idx] != kind && col_types[idx] != "Mixed" {
                    col_types[idx] = "Mixed".to_string();
                }
            }
        }
    }

    let mut columns: Vec<ColumnMeta> = ordered_keys
        .iter()
        .enumerate()
        .map(|(idx, k)| {
            let ty = if col_types[idx].is_empty() {
                "BSON".to_string()
            } else {
                col_types[idx].clone()
            };
            ColumnMeta {
                name: k.clone(),
                data_type: ty,
                nullable: true,
                is_primary_key: k == "_id",
                is_foreign_key: false,
                auto_increment: false,
                default_expr: None,
            }
        })
        .collect();
    columns.push(ColumnMeta::simple("_document_json", "JSON"));

    let mut grid = GridData::with_capacity(columns.len(), docs.len());
    for doc in docs {
        let mut row = Vec::with_capacity(columns.len());
        for k in &ordered_keys {
            row.push(doc.get(k).map(bson_to_value).unwrap_or(Value::Null));
        }
        let json_str = serde_json::to_string(&doc).unwrap_or_else(|_| "{}".to_string());
        row.push(Value::Json(Arc::from(json_str)));
        grid.push_row(row);
    }

    QueryResult {
        columns,
        grid,
        affected_rows: None,
        execution_time_ms: elapsed_ms,
        total_estimated_rows: None,
        page_offset: 0,
        has_more: false,
        source_table,
        warnings: Vec::new(),
        messages: Vec::new(),
        explain_plan: None,
    }
}

fn bson_to_value(b: &Bson) -> Value {
    match b {
        Bson::Null => Value::Null,
        Bson::Boolean(v) => Value::Bool(*v),
        Bson::Int32(i) => Value::I64(*i as i64),
        Bson::Int64(i) => Value::I64(*i),
        Bson::Double(f) => Value::F64(*f),
        Bson::Decimal128(d) => Value::Decimal(d.to_string().to_compact_string()),
        Bson::String(s) => Value::Text(s.to_compact_string()),
        Bson::ObjectId(oid) => Value::Text(oid.to_hex().to_compact_string()),
        Bson::DateTime(dt) => Value::DateTime(
            dt.try_to_rfc3339_string()
                .unwrap_or_else(|_| dt.to_string())
                .to_compact_string(),
        ),
        Bson::Timestamp(ts) => {
            Value::DateTime(format!("Timestamp({}, {})", ts.time, ts.increment).to_compact_string())
        }
        Bson::Binary(bin) => {
            if matches!(bin.subtype, mongodb::bson::spec::BinarySubtype::Uuid)
                && let Ok(raw) = <[u8; 16]>::try_from(bin.bytes.as_slice())
            {
                Value::Uuid(raw)
            } else {
                Value::Bytes(Arc::from(bin.bytes.as_slice()))
            }
        }
        Bson::RegularExpression(re) => {
            Value::Text(format!("/{}/{}", re.pattern, re.options).to_compact_string())
        }
        Bson::Document(d) => Value::Json(Arc::from(
            serde_json::to_string(d).unwrap_or_else(|_| "{}".to_string()),
        )),
        Bson::Array(a) => Value::Json(Arc::from(
            serde_json::to_string(a).unwrap_or_else(|_| "[]".to_string()),
        )),
        other => Value::Text(format!("{other}").to_compact_string()),
    }
}

fn bson_type_name(b: &Bson) -> &'static str {
    match b {
        Bson::Double(_) => "Double",
        Bson::Decimal128(_) => "Decimal128",
        Bson::String(_) => "String",
        Bson::Array(_) => "Array",
        Bson::Document(_) => "Document",
        Bson::Boolean(_) => "Boolean",
        Bson::Int32(_) => "Int32",
        Bson::Int64(_) => "Int64",
        Bson::ObjectId(_) => "ObjectId",
        Bson::DateTime(_) => "DateTime",
        Bson::Timestamp(_) => "Timestamp",
        Bson::Binary(_) => "Binary",
        Bson::RegularExpression(_) => "RegExp",
        Bson::Null => "Null",
        _ => "BSON",
    }
}

/// Converts `db.<collection>.find({...}).sort({...}).limit(N)` / `aggregate([...])`
/// and `ObjectId("...")` helpers into valid Extended JSON command objects.
pub fn translate_mongosh_or_relaxed_json(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.starts_with('{') {
        return Ok(normalize_extended_json_helpers(trimmed));
    }

    let Some(after_db) = trimmed.strip_prefix("db.") else {
        return Ok(normalize_extended_json_helpers(trimmed));
    };

    // Support `db.getCollection("users").find(...)` or `db.users.find(...)`
    let (coll_name, rest) = if let Some(inner) = after_db.strip_prefix("getCollection(") {
        let close_paren = inner
            .find(')')
            .context("Expected ')' after db.getCollection(\"...\")")?;
        let raw_coll = inner[..close_paren]
            .trim()
            .trim_matches(['"', '\'', '`'])
            .to_string();
        let rem = inner[close_paren + 1..]
            .trim()
            .strip_prefix('.')
            .unwrap_or("");
        (raw_coll, rem)
    } else if let Some((c, rem)) = after_db.split_once('.') {
        (c.trim().to_string(), rem.trim())
    } else {
        anyhow::bail!("Expected method call after db.<collection>, e.g. db.users.find({{}})");
    };

    let open_paren = rest
        .find('(')
        .context("Expected '(' after MongoDB method")?;
    let method = rest[..open_paren].trim();
    let args_and_chain = &rest[open_paren + 1..];
    let (first_call_args, tail_chain) = split_balanced_call(args_and_chain)?;
    let normalized_args = normalize_extended_json_helpers(first_call_args.trim());

    match method {
        "find" | "findOne" => {
            let filter_json: serde_json::Value = if normalized_args.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&normalized_args)
                    .with_context(|| format!("Invalid filter JSON in `{method}(...)`"))?
            };
            let mut cmd = serde_json::Map::new();
            cmd.insert("find".into(), serde_json::Value::String(coll_name));
            cmd.insert("filter".into(), filter_json);
            if method == "findOne" {
                cmd.insert("limit".into(), serde_json::Value::from(1));
            }
            apply_mongosh_chain_modifiers(&mut cmd, tail_chain)?;
            Ok(serde_json::Value::Object(cmd).to_string())
        }
        "aggregate" => {
            let pipeline_json: serde_json::Value = if normalized_args.is_empty() {
                serde_json::json!([])
            } else {
                serde_json::from_str(&normalized_args)
                    .context("Invalid pipeline JSON array in `aggregate([...])`")?
            };
            Ok(serde_json::json!({
                "aggregate": coll_name,
                "pipeline": pipeline_json,
            })
            .to_string())
        }
        "countDocuments" | "count" => {
            let filter_json: serde_json::Value = if normalized_args.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&normalized_args)
                    .context("Invalid filter JSON in `countDocuments(...)`")?
            };
            Ok(serde_json::json!({
                "count": coll_name,
                "query": filter_json,
            })
            .to_string())
        }
        "insertOne" => {
            let doc_json: serde_json::Value = serde_json::from_str(&normalized_args)
                .context("Invalid document JSON in `insertOne(...)`")?;
            Ok(serde_json::json!({
                "insert": coll_name,
                "documents": [doc_json],
            })
            .to_string())
        }
        "insertMany" => {
            let docs_json: serde_json::Value = serde_json::from_str(&normalized_args)
                .context("Invalid JSON array in `insertMany([...])`")?;
            Ok(serde_json::json!({
                "insert": coll_name,
                "documents": docs_json,
            })
            .to_string())
        }
        other => anyhow::bail!(
            "Unsupported mongosh helper `.{other}(...)`. Try `.find(...)`, `.findOne(...)`, `.aggregate([...])`, `.countDocuments(...)`, or JSON command syntax."
        ),
    }
}

fn split_balanced_call(s: &str) -> Result<(&str, &str)> {
    let mut depth = 1i32;
    let mut in_dq = false;
    let mut in_sq = false;
    let mut esc = false;
    for (idx, ch) in s.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if in_dq {
            match ch {
                '\\' => esc = true,
                '"' => in_dq = false,
                _ => {}
            }
            continue;
        }
        if in_sq {
            match ch {
                '\\' => esc = true,
                '\'' => in_sq = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_dq = true,
            '\'' => in_sq = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((&s[..idx], s[idx + 1..].trim()));
                }
            }
            _ => {}
        }
    }
    anyhow::bail!("Unclosed '(' in MongoDB shell expression")
}

fn apply_mongosh_chain_modifiers(
    cmd: &mut serde_json::Map<String, serde_json::Value>,
    mut tail: &str,
) -> Result<()> {
    while let Some(after_dot) = tail.trim().strip_prefix('.') {
        let Some(open) = after_dot.find('(') else {
            break;
        };
        let method = after_dot[..open].trim();
        let (arg_str, next_tail) = split_balanced_call(&after_dot[open + 1..])?;
        let norm = normalize_extended_json_helpers(arg_str.trim());
        match method {
            "sort" => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&norm) {
                    cmd.insert("sort".into(), v);
                }
            }
            "limit" => {
                if let Ok(n) = norm.parse::<i64>() {
                    cmd.insert("limit".into(), serde_json::Value::from(n));
                }
            }
            "skip" => {
                if let Ok(n) = norm.parse::<u64>() {
                    cmd.insert("skip".into(), serde_json::Value::from(n));
                }
            }
            "projection" | "project" => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&norm) {
                    cmd.insert("projection".into(), v);
                }
            }
            _ => {}
        }
        tail = next_tail;
    }
    Ok(())
}

fn normalize_extended_json_helpers(src: &str) -> String {
    // Strip comments/trailing commas, convert single-quoted strings & bare JS keys to strict JSON,
    // and expand ObjectId("...") / ISODate("...") / UUID("...") / NumberInt/Long helpers.
    let mut out = src.to_string();
    for (helper, ext_key) in [
        ("ObjectId(", "$oid"),
        ("ISODate(", "$date"),
        ("UUID(", "$uuid"),
        ("new Date(", "$date"),
    ] {
        while let Some(pos) = out.find(helper) {
            let after = &out[pos + helper.len()..];
            if let Some(close) = after.find(')') {
                let inner = after[..close].trim().trim_matches(['"', '\'']);
                let replacement = format!("{{\"{ext_key}\":\"{inner}\"}}");
                out.replace_range(pos..pos + helper.len() + close + 1, &replacement);
            } else {
                break;
            }
        }
    }
    for helper in ["NumberInt(", "NumberLong("] {
        while let Some(pos) = out.find(helper) {
            let after = &out[pos + helper.len()..];
            if let Some(close) = after.find(')') {
                let inner = after[..close].trim().trim_matches(['"', '\'']).to_string();
                out.replace_range(pos..pos + helper.len() + close + 1, &inner);
            } else {
                break;
            }
        }
    }
    relaxed_js_to_strict_json(&out)
}

fn relaxed_js_to_strict_json(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 32);
    let mut i = 0;

    while i < len {
        let ch = bytes[i] as char;
        // Double-quoted JSON string: copy verbatim respecting escapes
        if ch == '"' {
            out.push('"');
            i += 1;
            let mut esc = false;
            while i < len {
                let c = bytes[i] as char;
                if c == '\\' && !esc {
                    out.push('\\');
                    esc = true;
                    i += 1;
                    continue;
                }
                if c == '"' && !esc {
                    out.push('"');
                    i += 1;
                    break;
                }
                esc = false;
                let rest = &src[i..];
                if let Some(ch_u) = rest.chars().next() {
                    out.push(ch_u);
                    i += ch_u.len_utf8();
                } else {
                    break;
                }
            }
            continue;
        }
        // Single-quoted JS string: convert to double-quoted JSON string
        if ch == '\'' {
            out.push('"');
            i += 1;
            let mut esc = false;
            while i < len {
                let c = bytes[i] as char;
                if c == '\\' && !esc {
                    esc = true;
                    i += 1;
                    continue;
                }
                if esc {
                    match c {
                        '\'' => out.push('\''),
                        '"' => out.push_str("\\\""),
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                    esc = false;
                    i += 1;
                    continue;
                }
                if c == '\'' {
                    out.push('"');
                    i += 1;
                    break;
                }
                if c == '"' {
                    out.push_str("\\\"");
                    i += 1;
                    continue;
                }
                let rest = &src[i..];
                if let Some(ch_u) = rest.chars().next() {
                    out.push(ch_u);
                    i += ch_u.len_utf8();
                } else {
                    break;
                }
            }
            continue;
        }
        // Strip JS // line comments
        if ch == '/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Strip JS /* block */ comments
        if ch == '/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // Strip trailing commas directly preceding '}' or ']'
        if ch == ',' {
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && matches!(bytes[j], b'}' | b']') {
                i += 1;
                continue;
            }
            out.push(',');
            i += 1;
            continue;
        }
        // Quote bare object keys directly after '{' or ',' (with optional whitespace) before ':'
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let prev_non_ws = out.trim_end().as_bytes().last().copied();
            if matches!(prev_non_ws, Some(b'{') | Some(b',')) {
                let mut end = i + 1;
                while end < len
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'_' | b'$' | b'.'))
                {
                    end += 1;
                }
                let mut k = end;
                while k < len && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < len && bytes[k] == b':' {
                    out.push('"');
                    out.push_str(&src[i..end]);
                    out.push('"');
                    i = end;
                    continue;
                }
            }
        }
        let rest = &src[i..];
        if let Some(ch_u) = rest.chars().next() {
            out.push(ch_u);
            i += ch_u.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mongodb_limits_pool_and_monitor_per_server_without_changing_topology() {
        let mut profile = ConnectionProfile::new("fixture", EngineKind::MongoDb);
        let timeout = Duration::from_secs(2);
        let direct = concat!(
            "mongodb://localhost/?directConnection=true&serverMonitoringMode=stream",
            "&maxPoolSize=24&minPoolSize=4&maxConnecting=8",
        );
        let replica = "mongodb://localhost:27017,localhost:27018/?replicaSet=fixture&serverMonitoringMode=auto";
        for uri in [None, Some(direct), Some(replica)] {
            profile.uri = uri.map(str::to_owned);
            let options = mongo_options(&profile, timeout).await.unwrap();
            assert_eq!(
                options.server_monitoring_mode,
                Some(ServerMonitoringMode::Poll)
            );
            assert_eq!(options.max_pool_size, Some(1));
            assert_eq!(options.max_connecting, Some(1));
            assert_eq!(options.min_pool_size, Some(0));
            assert_eq!(options.max_idle_time, Some(Duration::from_secs(30)));
            if uri == Some(replica) {
                assert_eq!(options.hosts.len(), 2);
                assert_eq!(options.repl_set_name.as_deref(), Some("fixture"));
                assert_ne!(options.direct_connection, Some(true));
            } else if uri.is_some() {
                assert_eq!(options.direct_connection, Some(true));
            }
        }
    }

    #[tokio::test]
    async fn strict_mongodb_transport_validates_uri_options_and_keeps_credentials_separate() {
        let mut p = ConnectionProfile::new("fixture", EngineKind::MongoDb);
        p.tls_mode = database_domain::TlsMode::VerifyFull;
        p.username = "user@host".into();
        p.password = "a:/?#@%".into();
        let timeout = Duration::from_secs(2);
        let opts = mongo_options(&p, timeout).await.unwrap();
        assert!(matches!(opts.tls, Some(Tls::Enabled(_))));
        let auth = opts.credential.unwrap();
        assert_eq!(auth.username.as_deref(), Some("user@host"));
        assert_eq!(auth.password.as_deref(), Some("a:/?#@%"));
        for query in ["tls=false", "tls=true&tlsAllowInvalidCertificates=true"] {
            p.uri = Some(format!("mongodb://localhost:27017/?{query}"));
            assert!(mongo_options(&p, timeout).await.is_err());
        }
        p.uri = Some("mongodb://localhost:27017/?tls=true".into());
        assert!(mongo_options(&p, timeout).await.is_ok());
    }

    #[test]
    fn read_only_aggregations_reject_collection_writes() -> Result<()> {
        for query in [
            r#"db.orders.aggregate([{$match: {}}, {$out: "report"}])"#,
            r#"{"aggregate":"orders","pipeline":[{"$merge":{"into":"report"}}]}"#,
        ] {
            let json = translate_mongosh_or_relaxed_json(query)?;
            let command: serde_json::Value = serde_json::from_str(&json)?;
            let pipeline = command.get("pipeline");
            assert!(mongo_pipeline(pipeline, true).is_err());
            assert!(!mongo_pipeline(pipeline, false)?.is_empty());
        }
        let reads = serde_json::json!([{"$match":{"name":"$out"}},{"$limit":1}]);
        assert_eq!(mongo_pipeline(Some(&reads), true)?.len(), 2);
        assert!(mongo_pipeline(Some(&serde_json::json!({})), false).is_err());
        Ok(())
    }

    #[test]
    fn translates_mongosh_find_and_objectid() {
        let out = translate_mongosh_or_relaxed_json(
            r#"db.users.find({"_id": ObjectId("65b000000000000000000001")}).sort({"created_at": -1}).limit(25)"#,
        )
        .expect("translate");
        let v: serde_json::Value = serde_json::from_str(&out).expect("valid json");
        assert_eq!(v["find"], "users");
        assert_eq!(v["limit"], 25);
        assert_eq!(v["filter"]["_id"]["$oid"], "65b000000000000000000001");
        assert_eq!(v["sort"]["created_at"], -1);
    }

    #[test]
    fn translates_mongosh_get_collection_aggregate() {
        let out = translate_mongosh_or_relaxed_json(
            r#"db.getCollection("orders").aggregate([{"$match": {"status": "paid"}}])"#,
        )
        .expect("aggregate");
        let v: serde_json::Value = serde_json::from_str(&out).expect("valid json");
        assert_eq!(v["aggregate"], "orders");
        assert!(v["pipeline"].is_array());
    }

    #[test]
    fn relaxed_js_normalizer_handles_unquoted_keys_single_quotes_comments_and_trailing_commas() {
        let input = r#"{
            // find active users
            find: 'users',
            filter: {
                _id: ObjectId("65b000000000000000000001"),
                count: NumberLong(42),
                note: "keep 'inner: colons' and // untouched",
            },
            limit: 50,
        }"#;
        let out = translate_mongosh_or_relaxed_json(input).expect("relaxed json");
        let v: serde_json::Value = serde_json::from_str(&out).expect("strict valid json");
        assert_eq!(v["find"], "users");
        assert_eq!(v["limit"], 50);
        assert_eq!(v["filter"]["_id"]["$oid"], "65b000000000000000000001");
        assert_eq!(v["filter"]["count"], 42);
        assert_eq!(v["filter"]["note"], "keep 'inner: colons' and // untouched");
    }
}
