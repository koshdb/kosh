//! Requests and projections are explicit. Keep unselected fields such as
//! pod specs, job parameters and broker arguments out of result history.
use super::*;
use database_domain::{ColumnMeta, GridData, Value};
use serde::{Deserialize, de::DeserializeOwned};

#[cfg(feature = "driver-jenkins")]
mod jenkins;
#[cfg(feature = "driver-kubernetes")]
mod kubernetes;
#[cfg(feature = "driver-rabbitmq")]
mod rabbitmq;

const JSON: &str = "application/json";
#[cfg(feature = "driver-kubernetes")]
const TABLE: &str = "application/json;as=Table;g=meta.k8s.io;v=v1";

fn decode<T: DeserializeOwned>(data: &[u8]) -> Result<T> {
    serde_json::from_slice(data)
        .map_err(|_| anyhow!("Unexpected API response. Check the service and version."))
}

fn grid(
    fields: &[(&str, &str)],
    rows: impl Iterator<Item = Vec<Value>>,
    more: bool,
) -> QueryResult {
    let mut grid = GridData::with_capacity(fields.len(), rows.size_hint().0);
    for row in rows {
        grid.push_row(row);
    }
    QueryResult {
        columns: fields
            .iter()
            .map(|&(name, kind)| ColumnMeta::simple(name, kind))
            .collect(),
        grid,
        has_more: more,
        ..QueryResult::empty()
    }
}

#[cfg(any(feature = "driver-jenkins", feature = "driver-rabbitmq"))]
fn text(value: Option<String>) -> Value {
    value.map_or(Value::Null, |s| Value::Text(s.into()))
}

impl ServiceSession {
    fn url(&self, path: &[&str]) -> Url {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .expect("HTTP endpoint")
            .pop_if_empty()
            .extend(path);
        url
    }

    // Check service identity without enumerating queues, jobs or cluster workloads.
    pub(super) async fn probe(&self) -> Result<()> {
        let (url, field) = match self.engine {
            #[cfg(feature = "driver-rabbitmq")]
            EngineKind::RabbitMq => (self.url(&["api", "whoami"]), "name"),
            #[cfg(feature = "driver-jenkins")]
            EngineKind::Jenkins => {
                let mut url = self.url(&["api", "json"]);
                url.query_pairs_mut().append_pair("tree", "mode");
                (url, "mode")
            }
            #[cfg(feature = "driver-kubernetes")]
            EngineKind::Kubernetes => (self.url(&["version"]), "gitVersion"),
            _ => bail!("Unknown service."),
        };
        let mut state = self.state.lock().await;
        let bytes = self.get(&mut state, url, JSON).await?;
        let response = decode::<serde_json::Value>(&bytes)?;
        ensure!(
            response[field].is_string(),
            "The endpoint did not return a {} response.",
            self.engine
        );
        Ok(())
    }

    pub(super) async fn page(
        &self,
        state: &mut State,
        resource: &'static str,
        offset: usize,
        limit: usize,
        _browse: bool,
    ) -> Result<QueryResult> {
        ensure!(
            offset.checked_add(limit + 1).is_some(),
            "Invalid page offset."
        );
        match self.engine {
            #[cfg(feature = "driver-rabbitmq")]
            EngineKind::RabbitMq => self.rabbit_page(state, resource, offset, limit).await,
            #[cfg(feature = "driver-jenkins")]
            EngineKind::Jenkins => self.jenkins_page(state, resource, offset, limit).await,
            #[cfg(feature = "driver-kubernetes")]
            EngineKind::Kubernetes => {
                self.kubernetes_page(state, resource, offset, limit, _browse)
                    .await
            }
            _ => bail!("Unknown service."),
        }
    }
}
