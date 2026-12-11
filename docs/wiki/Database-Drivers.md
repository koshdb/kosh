# Supported Database Drivers & Types

Kosh includes native async Rust support for **11 engines**:

| Engine | Spatial / Complex Types Decoded | Schema Explorer Mode |
| --- | --- | --- |
| **PostgreSQL** | PostGIS `geometry`/`geography` EWKB -> WKT, `point`/`line`/`lseg`/`box`/`path`/`polygon`/`circle`, `numeric`, `inet`/`cidr`, `macaddr`/`macaddr8`, `time`/`timetz`/`interval`, `bit`/`varbit`, `ltree`, `hstore`, `tsvector`, `pg_vector`, multi-dim `Array`s, `Range`s, `Multirange`s, `Composite`s, `Enum`s, `Domain`s | Schemas -> Tables, Views, Mat Views, Functions, Triggers, Sequences, Types, Extensions |
| **MySQL / MariaDB** | `GEOMETRY`/`POINT`/`POLYGON` (`[4-byte LE SRID][WKB]` -> WKT), `JSON`, `BIT`, `DECIMAL`, `DATE`/`DATETIME`/`TIME` | Databases -> Tables, Views, Routines, Triggers, Events |
| **SQL Server (MSSQL)** | `UNIQUEIDENTIFIER`, `XML`, `NUMERIC`, `DATETIME`, `SMALLDATETIME`, `DATE`, `TIME`, `DATETIME2`, `DATETIMEOFFSET`, `[MS-SSCLRT]` spatial `UDT` (`geometry`/`geography`) | Databases -> Schemas -> Tables, Views, Routines |
| **DuckDB** | `GEOMETRY` WKB -> WKT, `TIMESTAMP`, `DATE32`, `TIME64`, `INTERVAL`, `ENUM`, `LIST`, `ARRAY`, `STRUCT`, `MAP`, `UNION`, JSON strings | Schemas -> Tables, Views, Sequences |
| **SQLite / libSQL (Turso)** | Strict SQLite affinities, auto-detected JSON objects/arrays, spatial WKB blobs | Schemas -> Tables, Views, Indexes |
| **MongoDB** | Per-column BSON type inference (`ObjectId`, `Decimal128`, `DateTime` RFC3339, `Timestamp`, Binary UUID, `RegExp`, nested `Document`/`Array`), full mongosh `.find()` / `.aggregate()` syntax | Databases -> Collections, Views, Indexes |
| **Redis / Valkey** | Inline commands & keyspace inspection, JSON array/scalar formatting | Keyspaces (`db0..`) |
| **ClickHouse** | Typed `Int64`/`UInt64`/`Int128`, `UUID`, `Date`/`DateTime`, `Point`, `Array`, `Map`, `Tuple` | Databases -> Tables & Views |
