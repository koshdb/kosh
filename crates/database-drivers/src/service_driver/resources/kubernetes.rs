use super::*;

impl ServiceSession {
    pub(super) async fn kubernetes_page(
        &self,
        state: &mut State,
        resource: &'static str,
        offset: usize,
        limit: usize,
        browse: bool,
    ) -> Result<QueryResult> {
        #[derive(Deserialize)]
        struct Table {
            kind: String,
            metadata: Metadata,
            #[serde(rename = "columnDefinitions")]
            columns: Vec<Column>,
            rows: Option<Vec<Row>>,
        }
        #[derive(Deserialize)]
        struct Metadata {
            #[serde(rename = "continue", default)]
            next: String,
        }
        #[derive(Deserialize)]
        struct Column {
            name: String,
            #[serde(rename = "type")]
            data_type: String,
        }
        #[derive(Deserialize)]
        struct Row {
            cells: Vec<serde_json::Value>,
        }

        let mut path = match resource {
            "pods" | "services" => vec!["api", "v1"],
            "deployments" | "statefulsets" => vec!["apis", "apps", "v1"],
            "jobs" => vec!["apis", "batch", "v1"],
            _ => bail!("Unsupported Kubernetes resource."),
        };
        path.extend(["namespaces", self.scope.as_str(), resource]);
        let mut url = self.url(&path);
        url.query_pairs_mut()
            .append_pair("includeObject", "None")
            .append_pair("limit", &limit.to_string());
        let token = if offset > 0 {
            let cursor = state
                .cursors
                .iter()
                .find(|c| c.resource == resource && c.offset == offset)
                .context(
                    "Kubernetes requires a continuation token. Go to the first page and use Next.",
                )?;
            url.query_pairs_mut().append_pair("continue", &cursor.token);
            Some(cursor.token.clone())
        } else {
            None
        };
        let table: Table = decode(&self.get(state, url, TABLE).await?)?;
        let rows = table.rows.unwrap_or_default();
        let columns = table.columns;
        ensure!(
            table.kind == "Table"
                && (1..=64).contains(&columns.len())
                && rows.len() <= limit
                && rows.iter().all(|r| r.cells.len() == columns.len()),
            "Invalid Kubernetes table. Refresh the first page."
        );
        let next = table.metadata.next;
        let more = !next.is_empty();
        ensure!(
            !more || (next.len() <= 8192 && !rows.is_empty() && token.as_ref() != Some(&next)),
            "Invalid Kubernetes continuation. Refresh the first page."
        );
        if browse {
            state
                .cursors
                .retain(|c| c.resource != resource || c.offset <= offset);
            if more {
                if state.cursors.len() >= 64 {
                    state.cursors.pop_front();
                }
                state.cursors.push_back(Cursor {
                    resource,
                    offset: offset + rows.len(),
                    token: next,
                });
            }
        }
        let fields: Vec<_> = columns
            .iter()
            .map(|c| (c.name.as_str(), c.data_type.as_str()))
            .collect();
        Ok(grid(
            &fields,
            rows.into_iter().map(|r| {
                r.cells
                    .into_iter()
                    .map(|value| match value {
                        serde_json::Value::String(s) => Value::Text(s.into()),
                        serde_json::Value::Number(n) => n
                            .as_i64()
                            .map_or_else(|| Value::Decimal(n.to_string().into()), Value::I64),
                        serde_json::Value::Bool(b) => Value::Bool(b),
                        _ => Value::Null,
                    })
                    .collect()
            }),
            more,
        ))
    }
}
