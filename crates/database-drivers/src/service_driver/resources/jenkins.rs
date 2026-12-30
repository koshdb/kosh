use super::*;

impl ServiceSession {
    pub(super) async fn jenkins_page(
        &self,
        state: &mut State,
        resource: &str,
        offset: usize,
        limit: usize,
    ) -> Result<QueryResult> {
        #[derive(Deserialize)]
        struct Jobs {
            jobs: Vec<Job>,
        }
        #[derive(Deserialize)]
        struct Job {
            name: String,
            color: Option<String>,
            #[serde(rename = "lastBuild")]
            last_build: Option<Build>,
        }
        #[derive(Deserialize)]
        struct Build {
            number: i64,
            result: Option<String>,
        }
        #[derive(Deserialize)]
        struct Queue {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            id: i64,
            task: Task,
            blocked: bool,
            stuck: bool,
        }
        #[derive(Deserialize)]
        struct Task {
            name: String,
        }
        let jobs = resource == "jobs";
        let (mut url, projection) = if jobs {
            (
                self.url(&["api", "json"]),
                "jobs[name,color,lastBuild[number,result]]",
            )
        } else {
            (
                self.url(&["queue", "api", "json"]),
                "items[id,task[name],blocked,stuck]",
            )
        };
        // The tree range ends before the last index. Request one extra item
        // so there is no additional count request, including on exact pages.
        let end = offset + limit + 1;
        url.query_pairs_mut()
            .append_pair("tree", &format!("{projection}{{{offset},{end}}}"));
        let response = self.get(state, url, JSON).await?;
        if jobs {
            let Jobs { jobs } = decode(&response)?;
            ensure!(
                jobs.len() <= limit + 1,
                "Jenkins did not honor the requested range."
            );
            let more = jobs.len() > limit;
            Ok(grid(
                &[
                    ("name", "TEXT"),
                    ("color", "TEXT"),
                    ("build", "INT"),
                    ("result", "TEXT"),
                ],
                jobs.into_iter().take(limit).map(|job| {
                    let number = job
                        .last_build
                        .as_ref()
                        .map_or(Value::Null, |b| Value::I64(b.number));
                    vec![
                        Value::Text(job.name.into()),
                        text(job.color),
                        number,
                        text(job.last_build.and_then(|b| b.result)),
                    ]
                }),
                more,
            ))
        } else {
            let Queue { items } = decode(&response)?;
            ensure!(
                items.len() <= limit + 1,
                "Jenkins did not honor the requested range."
            );
            let more = items.len() > limit;
            Ok(grid(
                &[
                    ("id", "INT"),
                    ("task", "TEXT"),
                    ("blocked", "BOOL"),
                    ("stuck", "BOOL"),
                ],
                items.into_iter().take(limit).map(|item| {
                    vec![
                        Value::I64(item.id),
                        Value::Text(item.task.name.into()),
                        Value::Bool(item.blocked),
                        Value::Bool(item.stuck),
                    ]
                }),
                more,
            ))
        }
    }
}
