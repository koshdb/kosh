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
            remember(&mut state.cursors, resource, offset, rows.len(), next);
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

// Keep the grid's 64 Back steps plus the current and next page. The
// allowlist limits the number of independent resource histories to five.
fn remember(
    cursors: &mut VecDeque<Cursor>,
    resource: &'static str,
    offset: usize,
    rows: usize,
    next: String,
) {
    cursors.retain(|c| c.resource != resource || c.offset <= offset);
    if next.is_empty() {
        return;
    }
    let mut matching = cursors
        .iter()
        .enumerate()
        .filter(|(_, c)| c.resource == resource);
    if let Some((first, _)) = matching.next()
        && matching.count() >= 65
    {
        cursors.remove(first);
    }
    cursors.push_back(Cursor {
        resource,
        offset: offset + rows,
        token: next,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_and_restarting_one_collection_preserves_another() {
        let mut cursors = VecDeque::new();
        remember(&mut cursors, "pods", 0, 25, "a".into());
        for i in 0..100 {
            remember(&mut cursors, "jobs", i * 25, 25, i.to_string());
        }
        assert_eq!(cursors.len(), 67);
        assert_eq!(cursors[1].offset, 35 * 25);
        remember(&mut cursors, "jobs", 0, 0, String::new());
        assert_eq!(cursors.len(), 1);
        assert_eq!(cursors[0].token, "a");
    }
}
