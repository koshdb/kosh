//! Compare staged Git trees with immutable, reviewed Kosh component snapshots.
//! The checker only inspects objects. It never builds or checks out a remote tree.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Mapping = (&'static str, &'static [(&'static str, &'static str)]);
const COMPONENTS: &[Mapping] = &[
    (
        "drivers",
        &[
            ("crates/database-domain", "crates/database-domain"),
            ("crates/database-drivers", "crates/database-drivers"),
            ("crates/driver-plugin-sdk", "crates/driver-plugin-sdk"),
            ("xtask", "xtask"),
            (".cargo/config.toml", ".cargo/config.toml"),
        ],
    ),
    (
        "plugins",
        &[(
            "plugins/sql-essentials/extension.toml",
            "packaging/extensions/sql-essentials/extension.toml",
        )],
    ),
    (
        "packages",
        &[
            (
                "packages/themes/src/lib.rs",
                "crates/extension-runtime/src/theme_catalog.rs",
            ),
            (
                "src/lib.rs",
                "crates/desktop-application/src/package_integrity.rs",
            ),
        ],
    ),
    (
        "registry",
        &[("index.json", "packaging/registry/index.json")],
    ),
    (
        "driver-clickhouse",
        &[(
            "src/clickhouse_driver.rs",
            "crates/database-drivers/src/clickhouse_driver.rs",
        )],
    ),
    (
        "driver-duckdb",
        &[(
            "src/duckdb_driver.rs",
            "crates/database-drivers/src/duckdb_driver.rs",
        )],
    ),
    (
        "plugin-kosh-tools",
        &[("plugins/kosh-tools", "packaging/plugins/kosh-tools")],
    ),
    (
        "driver-jenkins",
        &[(
            "src/service_driver/resources/jenkins.rs",
            "crates/database-drivers/src/service_driver/resources/jenkins.rs",
        )],
    ),
    (
        "driver-kubernetes",
        &[(
            "src/service_driver/resources/kubernetes.rs",
            "crates/database-drivers/src/service_driver/resources/kubernetes.rs",
        )],
    ),
    (
        "driver-libsql",
        &[
            (
                "src/libsql_driver",
                "crates/database-drivers/src/libsql_driver",
            ),
            (
                "src/libsql_driver.rs",
                "crates/database-drivers/src/libsql_driver.rs",
            ),
        ],
    ),
    (
        "driver-mongodb",
        &[(
            "src/mongodb_driver.rs",
            "crates/database-drivers/src/mongodb_driver.rs",
        )],
    ),
    (
        "driver-mysql",
        &[
            (
                "src/mysql_mariadb_driver",
                "crates/database-drivers/src/mysql_mariadb_driver",
            ),
            (
                "src/mysql_mariadb_driver.rs",
                "crates/database-drivers/src/mysql_mariadb_driver.rs",
            ),
        ],
    ),
    (
        "driver-postgresql",
        &[(
            "src/postgresql_driver.rs",
            "crates/database-drivers/src/postgresql_driver.rs",
        )],
    ),
    (
        "plugin-query-recipes",
        &[(
            "extension.toml",
            "packaging/extensions/query-recipes/extension.toml",
        )],
    ),
    (
        "driver-rabbitmq",
        &[(
            "src/service_driver/resources/rabbitmq.rs",
            "crates/database-drivers/src/service_driver/resources/rabbitmq.rs",
        )],
    ),
    (
        "driver-redis",
        &[(
            "src/redis_valkey_driver.rs",
            "crates/database-drivers/src/redis_valkey_driver.rs",
        )],
    ),
    (
        "plugin-sql-essentials",
        &[(
            "extension.toml",
            "packaging/extensions/sql-essentials/extension.toml",
        )],
    ),
    (
        "driver-s3",
        &[
            ("src/s3_driver", "crates/database-drivers/src/s3_driver"),
            ("src/s3_driver.rs", "crates/database-drivers/src/s3_driver.rs"),
        ],
    ),
    (
        "driver-sqlite",
        &[
            (
                "src/sqlite_driver",
                "crates/database-drivers/src/sqlite_driver",
            ),
            (
                "src/sqlite_driver.rs",
                "crates/database-drivers/src/sqlite_driver.rs",
            ),
        ],
    ),
    (
        "driver-sqlserver",
        &[(
            "src/sql_server_driver.rs",
            "crates/database-drivers/src/sql_server_driver.rs",
        )],
    ),
    (
        "package-themes",
        &[
            (
                "src/lib.rs",
                "crates/extension-runtime/src/theme_catalog.rs",
            ),
            ("extras/estuary", "packaging/extensions/estuary"),
            ("extras/glacier", "packaging/extensions/glacier"),
        ],
    ),
];

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn main() -> Result<()> {
    let local = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--local" => true,
        _ => return Err("Usage: check-components [--local]".into()),
    };
    let app = env::current_dir()?;
    let tree = git(&app, &["write-tree"])?;
    let lock = git(&app, &["show", &format!("{tree}:components.lock")])?;
    if lock.lines().count() != COMPONENTS.len() {
        return Err("Expected one pin per component".into());
    }
    let mut scratch = None;
    if !local {
        let path = env::temp_dir().join(format!("kosh-components-{}", std::process::id()));
        fs::create_dir(&path)?;
        scratch = Some(Scratch(path.clone()));
        git(&path, &["init", "--bare", "--quiet"])?;
    }
    for ((name, mappings), line) in COMPONENTS.iter().zip(lock.lines()) {
        let (key, rev) = line
            .split_once(' ')
            .ok_or("Expected component and commit")?;
        if key != *name || rev.len() != 40 || !rev.bytes().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(format!("Expected full {name} revision").into());
        }
        let root = if let Some(dir) = &scratch {
            let url = format!("https://github.com/koshdb/{name}.git");
            git(
                &dir.0,
                &["fetch", "--no-tags", "--quiet", "--depth=1", &url, rev],
            )?;
            dir.0.clone()
        } else {
            if name.contains('-') {
                app.join("../kosh-sources").join(name)
            } else {
                app.join(format!("../kosh-{name}"))
            }
        };
        for &(source, target) in *mappings {
            let upstream = git(
                &root,
                &["rev-parse", "--verify", &format!("{rev}:{source}")],
            )?;
            let desktop = git(
                &app,
                &["rev-parse", "--verify", &format!("{tree}:{target}")],
            )?;
            if desktop != upstream {
                return Err(
                    format!("{target} differs from koshdb/{name} at {rev} ({source})").into(),
                );
            }
        }
        println!("Verified koshdb/{name} at {rev}");
    }
    Ok(())
}
