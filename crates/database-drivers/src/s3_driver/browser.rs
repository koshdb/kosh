//! Folder listings and bounded reads for the object browser. Each request uses
//! the same serialized HTTP client as the console and the flat objects table.
use super::*;
use serde_json::Value as Json;

const CHUNK_LIMIT: usize = 256 * 1024;
const FOLDER_FIELDS: [(&str, &str); 5] = [
    ("kind", "TEXT"),
    ("key", "TEXT"),
    ("size", "BIGINT"),
    ("last_modified", "TIMESTAMP"),
    ("etag", "TEXT"),
];

#[derive(Clone, Copy)]
pub(super) struct ByteRange<'a> {
    pub(super) start: u64,
    end: u64,
    pub(super) etag: Option<&'a str>,
}

impl<'a> ByteRange<'a> {
    pub(super) fn new(start: u64, length: usize, etag: Option<&'a str>) -> Result<Self> {
        ensure!(
            (1..=CHUNK_LIMIT).contains(&length),
            "Read 1 to 262144 bytes at a time."
        );
        let end = start
            .checked_add(length as u64 - 1)
            .context("Invalid S3 read offset.")?;
        if let Some(tag) = etag {
            let opaque = tag.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
            // Require one strong validator. A wildcard or list could mix object versions.
            ensure!(
                tag.len() <= 1024
                    && opaque.is_some_and(|s| s.bytes().all(|b| b.is_ascii_graphic() && b != b'"')),
                "Use the object's ETag from the S3 listing."
            );
        }
        Ok(Self { start, end, etag })
    }

    pub(super) fn value(self) -> String {
        format!("bytes={}-{}", self.start, self.end)
    }

    pub(super) fn len(self) -> usize {
        (self.end - self.start + 1) as usize
    }

    pub(super) fn validate(self, content_range: &str) -> Result<(usize, bool)> {
        let (span, total) = content_range
            .strip_prefix("bytes ")
            .and_then(|s| s.split_once('/'))
            .context("Invalid S3 byte range.")?;
        let (start, end) = span.split_once('-').context("Invalid S3 byte range.")?;
        let start: u64 = start.parse().context("Invalid S3 byte range.")?;
        let end: u64 = end.parse().context("Invalid S3 byte range.")?;
        let total: u64 = total.parse().context("Invalid S3 object size.")?;
        ensure!(
            start == self.start && start <= end && end < total && end == self.end.min(total - 1),
            "Inconsistent S3 byte range."
        );
        Ok(((end - start + 1) as usize, end + 1 < total))
    }
}

fn optional_string<'a>(input: &'a Json, name: &str) -> Result<Option<&'a str>> {
    match &input[name] {
        Json::Null => Ok(None),
        Json::String(s) => Ok(Some(s)),
        _ => bail!("Invalid S3 {name}."),
    }
}

impl S3Session {
    pub(super) async fn browser_command(
        &self,
        command: &str,
        arg: &str,
        limit: usize,
    ) -> Result<QueryResult> {
        ensure!(arg.len() <= 64 * 1024, "S3 request is too large.");
        let input: Json = serde_json::from_str(arg)
            .map_err(|_| anyhow!("Expected S3 request parameters as JSON."))?;
        if command.eq_ignore_ascii_case("BROWSE") {
            let suffix = input["prefix"]
                .as_str()
                .context("Choose a folder prefix.")?;
            let cursor = optional_string(&input, "cursor")?;
            return self.folder(suffix, cursor, limit).await;
        }
        let key = input["key"].as_str().context("Choose an object key.")?;
        let offset = input["offset"]
            .as_u64()
            .context("Invalid S3 read offset.")?;
        let length = input["length"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .context("Invalid S3 read length.")?;
        let range = ByteRange::new(offset, length, optional_string(&input, "etag")?)?;
        let started = Instant::now();
        let (data, has_more) = self.object_bytes(key, range).await?;
        let mut grid = GridData::with_capacity(1, 1);
        grid.push_row(vec![Value::Bytes(data.into())]);
        Ok(QueryResult {
            columns: vec![ColumnMeta::simple("data", "BLOB")],
            grid,
            has_more,
            execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            ..QueryResult::empty()
        })
    }

    async fn folder(
        &self,
        suffix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<QueryResult> {
        let started = Instant::now();
        let prefix = format!("{}{suffix}", self.prefix);
        ensure!(
            prefix.len() <= KEY_LIMIT
                && (suffix.is_empty() || suffix.ends_with('/'))
                && !prefix.split('/').any(|s| matches!(s, "." | "..")),
            "Choose a folder below the configured S3 prefix."
        );
        ensure!(
            cursor.is_none_or(|s| !s.is_empty() && s.len() <= 8192),
            "Invalid S3 continuation token. Refresh the folder."
        );
        let response = {
            let mut state = self.state.lock().await;
            self.listing(&mut state, &prefix, limit.clamp(1, 1000), cursor, true)
                .await?
        };
        let mut grid = GridData::with_capacity(
            FOLDER_FIELDS.len(),
            response.common_prefixes.len() + response.contents.len(),
        );
        for folder in response.common_prefixes {
            let key = folder.prefix;
            let child = key.strip_prefix(&prefix).and_then(|s| s.strip_suffix('/'));
            ensure!(
                key.len() <= KEY_LIMIT && child.is_some_and(|s| !s.contains('/')),
                "Unexpected folder in S3 listing."
            );
            grid.push_row(vec![
                Value::Text("folder".into()),
                Value::Text(key.into()),
                Value::Null,
                Value::Null,
                Value::Null,
            ]);
        }
        for file in response.contents {
            // Directory marker objects are not files inside their own folder.
            if file.key == prefix && prefix.ends_with('/') {
                continue;
            }
            ensure!(
                !file.key.is_empty()
                    && file.key.len() <= KEY_LIMIT
                    && file
                        .key
                        .strip_prefix(&prefix)
                        .is_some_and(|name| !name.contains('/')),
                "Unexpected object in S3 folder."
            );
            grid.push_row(vec![
                Value::Text("file".into()),
                Value::Text(file.key.into()),
                file.size
                    .and_then(|n| i64::try_from(n).ok())
                    .map_or(Value::Null, Value::I64),
                file.last_modified
                    .map_or(Value::Null, |s| Value::Text(s.into())),
                file.etag.map_or(Value::Null, |s| Value::Text(s.into())),
            ]);
        }
        // Keep cursors with the browsing tab, independently of flat table offsets.
        Ok(QueryResult {
            columns: FOLDER_FIELDS
                .iter()
                .map(|&(name, kind)| ColumnMeta::simple(name, kind))
                .collect(),
            grid,
            has_more: response.next_continuation_token.is_some(),
            messages: response.next_continuation_token.into_iter().collect(),
            execution_time_ms: started.elapsed().as_secs_f64() * 1000.0,
            ..QueryResult::empty()
        })
    }
}
