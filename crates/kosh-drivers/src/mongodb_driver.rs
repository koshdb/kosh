use anyhow::{Context, Result};
use async_trait::async_trait;
use compact_str::ToCompactString;
use futures::{StreamExt as _, TryStreamExt};
use mongodb::{
    Client,
    bson::{Bson, Document, doc},
    options::ClientOptions,
    results::CollectionType,
};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use kosh_core::{
    CatalogSnapshot, ColumnInfo, ColumnMeta, ConnectionProfile, DatabaseInfo, EngineKind,
    GridData, IndexInfo, QueryResult, SchemaInfo, TableInfo, TableKind, TableRef, Value,
};

use crate::driver::{DatabaseSession, ObjectKind, connect_timeout_for, ensure_tls_crypto_provider};

pub struct MongoSession {
    client: Client,
    default_db: String,
    engine: EngineKind,
    read_only: bool,
}

impl MongoSession {
    pub async fn connect(profile: &ConnectionProfile) -> Result<Self> {
        ensure_tls_crypto_provider();
        let conn_timeout = connect_timeout_for(profile);
        let uri = if let Some(u) = &profile.uri
            && !u.is_empty()
        {
            u.clone()
        } else if !profile.username.is_empty() {
            format!(
                "mongodb://{}:{}@{}:{}/{}",
                profile.username,
                profile.password,
                profile.host,
                profile.effective_port(),
                profile.database
            )
        } else {
            format!(
                "mongodb://{}:{}/{}",
                profile.host,
                profile.effective_port(),
                profile.database
            )
        };

        let mut opts = tokio::time::timeout(conn_timeout, ClientOptions::parse(&uri))
            .await
            .context("MongoDB URI/SRV resolution timed out")?
            .context("Failed parsing MongoDB URI")?;
        opts.app_name = Some("Kosh".to_string());
        opts.max_pool_size = Some(2);
        opts.min_pool_size = Some(0);
        opts.connect_timeout = Some(conn_timeout);
        opts.server_selection_timeout = Some(conn_timeout);
        let client = Client::with_options(opts)?;
        tokio::time::timeout(
            conn_timeout,
            client.database("admin").run_command(doc! { "ping": 1 }),
        )
        .await
        .context("MongoDB initial ping timed out")?
        .context("MongoDB ping failed")?;

        Ok(Self {
            client,
            default_db: if profile.database.is_empty() {
                "test".to_string()
            } else {
                profile.database.clone()
            },
            engine: EngineKind::MongoDb,
            read_only: profile.read_only,
        })
    }
}

#[async_trait]
impl DatabaseSession for MongoSession {
    fn engine(&self) -> &EngineKind {
        &self.engine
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

        let mut db_names: Vec<String> = db_names_res
            .unwrap_or_else(|_| vec![self.default_db.clone()])
            .into_iter()
            .filter(|n| !matches!(n.as_str(), "local" | "config"))
            .collect();
        if let Some(pos) = db_names.iter().position(|n| n == &self.default_db) {
            db_names.swap(0, pos);
        }
        db_names.truncate(12);

        // Phase 1: list collections sequentially across capped databases to avoid connection bursts
        let mut coll_lists: Vec<(String, Vec<(String, TableKind)>)> = Vec::with_capacity(db_names.len());
        for db_name in db_names {
            let db = self.client.database(&db_name);
            let specs: Vec<(String, TableKind)> = match tokio::time::timeout(
                Duration::from_secs(5),
                db.list_collections(),
            )
            .await
            {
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
                jobs.push((db_ix, db_name.clone(), coll_name.clone(), *kind, sample_schema));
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
                            match tokio::time::timeout(Duration::from_secs(2), coll.list_indexes()).await {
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
                                        let index_type = if opts
                                            .and_then(|o| o.expire_after)
                                            .is_some()
                                        {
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
            3,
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
            .zip(per_db_colls.into_iter().zip(per_db_views.into_iter()))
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
        let val: serde_json::Value =
            serde_json::from_str(query.trim()).context("MongoDB command must be valid JSON")?;
        let obj = val
            .as_object()
            .context("MongoDB command must be a JSON object, e.g. {\"find\":\"users\",\"filter\":{}}")?;

        let db_name = obj
            .get("database")
            .and_then(|v| v.as_str())
            .unwrap_or(&self.default_db);
        let db = self.client.database(db_name);

        if let Some(coll_name) = obj.get("find").and_then(|v| v.as_str()) {
            let filter_json = obj.get("filter").cloned().unwrap_or_else(|| serde_json::json!({}));
            let filter: Document = mongodb::bson::to_document(&filter_json)?;
            let limit = obj
                .get("limit")
                .and_then(|v| v.as_i64())
                .unwrap_or(max_rows as i64)
                .min(max_rows as i64);

            let coll = db.collection::<Document>(coll_name);
            let mut cursor = coll.find(filter).limit(limit).await?;
            let mut docs = Vec::new();
            while let Some(doc) = cursor.try_next().await? {
                docs.push(doc);
                if docs.len() >= max_rows {
                    break;
                }
            }
            return Ok(documents_to_result(
                docs,
                started.elapsed().as_secs_f64() * 1000.0,
                Some(TableRef::new(Some(db_name.to_string()), coll_name)),
            ));
        }

        if let Some(coll_name) = obj.get("aggregate").and_then(|v| v.as_str()) {
            let pipeline_json = obj
                .get("pipeline")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let pipeline: Vec<Document> = pipeline_json
                .into_iter()
                .map(|step| mongodb::bson::to_document(&step).map_err(anyhow::Error::from))
                .collect::<Result<Vec<_>>>()?;

            let coll = db.collection::<Document>(coll_name);
            let mut cursor = coll.aggregate(pipeline).await?;
            let mut docs = Vec::new();
            while let Some(doc) = cursor.try_next().await? {
                docs.push(doc);
                if docs.len() >= max_rows {
                    break;
                }
            }
            return Ok(documents_to_result(
                docs,
                started.elapsed().as_secs_f64() * 1000.0,
                Some(TableRef::new(Some(db_name.to_string()), coll_name)),
            ));
        }

        if self.read_only {
            anyhow::bail!("Read-Only mode only permits find and aggregate commands.");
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
        let started = Instant::now();
        let db_name = schema.unwrap_or(&self.default_db);
        let coll = self.client.database(db_name).collection::<Document>(table);
        let total = coll.estimated_document_count().await.ok();
        let mut cursor = coll
            .find(doc! {})
            .skip(offset as u64)
            .limit(limit as i64)
            .await?;
        let mut docs = Vec::new();
        while let Some(doc) = cursor.try_next().await? {
            docs.push(doc);
        }
        let mut res = documents_to_result(
            docs,
            started.elapsed().as_secs_f64() * 1000.0,
            Some(TableRef::new(Some(db_name.to_string()), table)),
        );
        res.page_offset = offset;
        res.total_estimated_rows = total;
        res.has_more = total
            .map(|t| (offset + res.grid.row_count) < t as usize)
            .unwrap_or(res.grid.row_count == limit);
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
        let db = schema.unwrap_or(&self.default_db);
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

    let mut columns: Vec<ColumnMeta> = ordered_keys
        .iter()
        .map(|k| ColumnMeta {
            name: k.clone(),
            data_type: "BSON".to_string(),
            nullable: true,
            is_primary_key: k == "_id",
            is_foreign_key: false,
            auto_increment: false,
            default_expr: None,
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
        Bson::String(s) => Value::Text(s.to_compact_string()),
        Bson::ObjectId(oid) => Value::Text(oid.to_hex().to_compact_string()),
        Bson::DateTime(dt) => Value::DateTime(dt.to_string().to_compact_string()),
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
        Bson::String(_) => "String",
        Bson::Array(_) => "Array",
        Bson::Document(_) => "Document",
        Bson::Boolean(_) => "Boolean",
        Bson::Int32(_) => "Int32",
        Bson::Int64(_) => "Int64",
        Bson::ObjectId(_) => "ObjectId",
        Bson::DateTime(_) => "DateTime",
        Bson::Null => "Null",
        _ => "BSON",
    }
}
