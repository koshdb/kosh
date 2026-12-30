use super::*;

impl ServiceSession {
    pub(super) async fn rabbit_page(
        &self,
        state: &mut State,
        resource: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        #[derive(Deserialize)]
        struct Page {
            items: Vec<Entry>,
            page: usize,
            page_count: usize,
        }
        #[derive(Deserialize)]
        struct Entry {
            name: String,
            #[serde(rename = "type")]
            kind: Option<String>,
            durable: bool,
            messages: Option<i64>,
            messages_ready: Option<i64>,
            messages_unacknowledged: Option<i64>,
            auto_delete: bool,
            internal: Option<bool>,
        }
        ensure!(
            offset.is_multiple_of(limit),
            "Return to the first page after changing page size."
        );
        let number = offset / limit + 1;
        let queues = resource == "queues";
        let fields = if queues {
            "name,type,durable,auto_delete,messages,messages_ready,messages_unacknowledged"
        } else {
            "name,type,durable,auto_delete,internal"
        };
        let mut url = self.url(&["api", resource, &self.scope]);
        url.query_pairs_mut()
            .append_pair("pagination", "true")
            .append_pair("page", &number.to_string())
            .append_pair("page_size", &limit.to_string())
            .append_pair("columns", fields)
            .append_pair("disable_stats", "true");
        if queues {
            url.query_pairs_mut()
                .append_pair("enable_queue_totals", "true");
        }
        let page: Page = decode(&self.get(state, url, JSON).await?)?;
        let more = page.page < page.page_count;
        ensure!(
            page.page == number
                && page.items.len() <= limit
                && (!more || page.items.len() == limit),
            "Invalid RabbitMQ page. Refresh the first page."
        );
        let mut fields = vec![
            ("name", "TEXT"),
            ("type", "TEXT"),
            ("durable", "BOOL"),
            ("auto delete", "BOOL"),
        ];
        if queues {
            fields.extend([
                ("messages", "INT"),
                ("ready", "INT"),
                ("unacknowledged", "INT"),
            ]);
        } else {
            fields.push(("internal", "BOOL"));
        }
        Ok(grid(
            &fields,
            page.items.into_iter().map(|entry| {
                let mut row = vec![
                    Value::Text(entry.name.into()),
                    text(entry.kind),
                    Value::Bool(entry.durable),
                    Value::Bool(entry.auto_delete),
                ];
                if queues {
                    row.extend(
                        [
                            entry.messages,
                            entry.messages_ready,
                            entry.messages_unacknowledged,
                        ]
                        .map(|n| n.map_or(Value::Null, Value::I64)),
                    );
                } else {
                    row.push(entry.internal.map_or(Value::Null, Value::Bool));
                }
                row
            }),
            more,
        ))
    }
}
