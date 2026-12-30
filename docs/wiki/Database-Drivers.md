# Supported Database Drivers & Types

Kosh supports 11 database engines, Amazon S3, RabbitMQ, Jenkins and Kubernetes through native Rust drivers.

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
| **Amazon S3** | Object keys, size, modification time, storage class, ETag, text, image and media previews | Bucket → folders and objects |

## Read-only service drivers

Choose the service in **New Connection**. Enter the hostname and port separately and leave TLS on. Only loopback test servers accept plain HTTP. Use a read-only account scoped to the resources you need. Open a collection from Explorer or type one of the commands below in the console.

| Driver | Connection scope and credentials | Commands |
| --- | --- | --- |
| RabbitMQ | Management endpoint, virtual host such as `/`, username and password | `LIST queues`, `LIST exchanges` |
| Jenkins | Optional context path such as `/jenkins`, username and API token | `LIST jobs`, `LIST queue` |
| Kubernetes | API server, namespace and bearer token | `LIST pods`, `LIST services`, `LIST deployments`, `LIST statefulsets`, `LIST jobs` |

These collections use the existing grid and paging controls. The driver serializes requests within a session. It only accepts the listed collections. SQL filters, edits, administrative commands and arbitrary HTTP paths are unavailable.

## Browse S3 objects

Choose **Amazon S3** when adding a connection and approve the optional driver. Enter the bucket and region. Leave the host blank for AWS or enter the hostname of a trusted S3-compatible endpoint without a scheme or path. Use HTTPS. Only local loopback endpoints allow disabling TLS.

Enter an access key ID and secret access key, or leave both blank for a public bucket that permits listing. The driver does not read the AWS CLI profile. Temporary credentials that require a session token are not supported. Use a dedicated identity with [ListBucket](https://docs.aws.amazon.com/AmazonS3/latest/API/API_ListObjectsV2.html) limited to the intended prefix and [GetObject](https://docs.aws.amazon.com/AmazonS3/latest/API/API_GetObject.html) limited to the objects you want to preview. Set permissions on the server. The prefix field is a browsing restriction.

For a connection with prefix `reports/`, open **objects** and page through the results, or run one command at a time.

| Command | Result |
| --- | --- |
| `LIST` | One page of keys under `reports/` |
| `LIST 2026/` | Keys under `reports/2026/` |
| `GET "reports/2026/sales & tax.csv"` | A UTF-8 preview of up to 64 KiB using the full key |

Use a JSON string to preserve leading or trailing spaces. The driver issues read requests only and refuses redirects. Connecting makes a small list request. Listings use continuation tokens and fetch up to 1,000 keys per page. Requests, retrieval, transfer and optional audit logging can incur charges. To audit object reads in AWS, configure [CloudTrail data events](https://docs.aws.amazon.com/AmazonS3/latest/userguide/cloudtrail-logging-s3-info.html) for the relevant bucket. Treat keys and query history as potentially sensitive.

### Files panel

Use the S3 driver matching your Kosh version to browse folders. The objects table is still available. The standalone [driver source](https://github.com/koshdb/driver-s3) describes the folder and range commands. A source listing alone does not install a worker.

Connect to a bucket or press **Mod+5**. Select a folder or file with the arrow keys, then press **Enter** or double-click. Use the breadcrumbs or **Backspace** to go up. **Page Down** and **Page Up** move through up to 200 entries at a time. The panel keeps the last 64 page tokens. **F5** starts again at the first page. **Mod+C** copies a selected key. The grid button opens the flat objects table.

Opening a folder fetches names and metadata. Opening an object requests bytes on the existing session.

| Preview | Behavior |
| --- | --- |
| Text | Select and search the first 256 KiB of UTF-8 text. |
| Image | PNG, JPEG, GIF, WebP, BMP, ICO and TIFF. The preview shows one frame. Images must fit within 12 MiB, 12 megapixels, 8,192 pixels per side and the decoder's allocation limit. |
| PDF | Open a PDF up to 12 MiB. A separate process renders each page with a 12-second timeout and a 256 MiB allocation budget. Complex pages can exceed these limits. Use **Page Up** and **Page Down** to turn pages or **Home** and **End** to jump to the first or last page. |
| Audio and video | Press **Space** to play or pause, **M** to mute, **←** or **→** to seek ten seconds and **Home** to restart. |

Press **+** or **−** to zoom an image or PDF, **0** to fit and **1** for original size. Use arrow keys to pan.

Playback uses AVFoundation on macOS. Linux needs `libmpv.so.2`. Windows needs a compatible `libmpv-2.dll` or `mpv-2.dll` beside the application. Codec support depends on the player. Kosh serves one object over a temporary loopback URL. Playback and seeking can request additional ranges.

For media, keep the URL private. Anyone on this device who obtains the URL can request that object while the player is active. The URL contains no storage credentials. **Esc** or **Back to folder** closes the preview and stops serving media. Disconnecting also stops it. An unused player expires after ten minutes. If the object changes during a read, refresh the folder before reopening it.
