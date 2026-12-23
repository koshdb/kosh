//! Source discovery only. A registry entry can never select a driver executable.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Index<'a> {
    schema_version: u8,
    #[serde(borrow)]
    entries: Vec<Listing<'a>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Listing<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub version: &'a str,
    pub repository: &'a str,
    pub revision: &'a str,
    pub owner_id: u64,
    pub permissions: Vec<&'a str>,
}

impl Listing<'_> {
    pub fn source(&self) -> String {
        format!("{}/tree/{}", self.repository, self.revision)
    }
}

fn parse(bytes: &[u8]) -> Result<Vec<Listing<'_>>> {
    ensure!(bytes.len() <= 4 * 1024 * 1024, "Registry exceeds 4 MiB");
    let index: Index<'_> = serde_json::from_slice(bytes)?;
    ensure!(
        index.schema_version == 1 && index.entries.len() <= 4096,
        "Unsupported registry format"
    );
    let mut previous = "";
    for e in &index.entries {
        ensure!(previous < e.id, "Registry IDs must be unique and sorted");
        previous = e.id;
        let (owner, name) =
            e.id.split_once('/')
                .ok_or_else(|| anyhow::anyhow!("Missing namespace"))?;
        let slug = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        };
        let prefix = format!("https://github.com/{owner}/");
        ensure!(
            slug(owner)
                && slug(name)
                && e.repository.strip_prefix(&prefix).is_some_and(slug)
                && e.revision.len() == 40
                && e.revision.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid listing source"
        );
        ensure!(
            matches!(e.kind, "driver" | "plugin" | "package"),
            "Invalid listing kind"
        );
        ensure!(
            (owner == "koshdb") == (e.owner_id == 366121442),
            "Reserved publisher"
        );
        if owner == "koshdb" {
            ensure!(
                e.repository == format!("{prefix}{}-{name}", e.kind),
                "Official source must match its kind and package ID"
            );
        }
    }
    Ok(index.entries)
}

pub fn listings() -> Result<Vec<Listing<'static>>> {
    parse(include_bytes!("../../../packaging/registry/index.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_matches_component_revisions_and_database_families() {
        let pins = include_str!("../../../components.lock");
        let list = listings().unwrap();
        for entry in list.iter().filter(|e| e.id.starts_with("koshdb/")) {
            let repo = format!(
                "{}-{}",
                entry.kind,
                entry.id.strip_prefix("koshdb/").unwrap()
            );
            assert_eq!(
                entry.repository,
                format!("https://github.com/koshdb/{repo}")
            );
            assert!(
                pins.lines()
                    .any(|line| line == format!("{repo} {}", entry.revision))
            );
        }
        for engine in database_domain::EngineKind::all_builtin() {
            let family = match engine.id() {
                "mariadb" => "mysql",
                "valkey" => "redis",
                id => id,
            };
            assert!(
                list.iter()
                    .any(|e| e.kind == "driver" && e.id == format!("koshdb/{family}")),
                "{family}"
            );
        }
        assert!(list.iter().any(|e| e.id == "koshdb/sql-essentials"));
        assert!(list.iter().any(|e| e.id == "koshdb/themes"));
        assert!(list.iter().any(|e| e.id == "koshdb/query-recipes"));
        assert!(list.iter().any(|e| e.id == "koshdb/kosh-tools"));
    }

    #[test]
    fn sources_reject_mismatched_owners_and_executable_urls() {
        let original = include_str!("../../../packaging/registry/index.json");
        let listing = listings()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "koshdb/mysql")
            .unwrap();
        for url in [
            "https://github.com/koshdb/driver-redis",
            "https://github.com/koshdb/plugin-mysql",
            "https://github.com/other/repo",
            "file:///tmp/repo",
            "https://github.com/koshdb/repo?redirect=x",
        ] {
            assert!(parse(original.replace(listing.repository, url).as_bytes()).is_err());
        }
    }
}
