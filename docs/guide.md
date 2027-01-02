# Kuery user and development guide

[← Back to the README](../README.md)

Start with [your first SQL query](quickstart.md) or browse the
[documentation by topic](https://binaretech.github.io/kuery/docs/).
This guide follows the current source tree. Some features may be newer than
the latest release.

## Layout

| Crate | What it does |
|---|---|
| `crates/core` | Read-only policy and write-mode statement analysis (`sqlparser`), columnar results (Arrow), the catalog model, and escaped SQL for browsing and editing tables. No UI. |
| `crates/pg` | PostgreSQL driver on its own tokio runtime: batched streaming, `BEGIN TRANSACTION READ ONLY`, timeout, cancellation, TLS with rustls, catalog queries, transactional row changes, and write transactions with a savepoint per run. |
| `crates/mysql` | MySQL and MariaDB adapter: catalog, streaming results, cancellation, TLS and the shared session/write policy. |
| `crates/mssql` | SQL Server adapter (tiberius): catalog from the system views, `GO` batches, plans, server activity, cancellation and the detect-and-undo read-only guard. |
| `crates/sqlite` | SQLite adapter: local database files, catalog, query-only reads, cancellation and transactional edits. |
| `crates/redis` | Redis driver (`redis-rs`) on its own tokio runtime: a reconnecting connection per database, the keyspace, `SCAN` pages, key details, value pages per type, and console commands. TLS with the same rustls as Postgres. |
| `crates/files` | Local CSV/TSV, JSON, JSONL/NDJSON and Parquet previews with Polars, native schema metadata, and conversion to the same results as SQL. No UI. |
| `crates/app` | The gpui app (`gpui-kit`, pinned version). Custom fonts and icons in `crates/app/assets`. |

## Command line

`kuery [PATH...]` opens each folder as a project and each data file in a tab;
`kuery --help` and `kuery --version` print and exit. Relative paths are taken
from the terminal's folder. A missing path, an unsupported file or an unknown
option prints an error and exits with status 1 before anything opens.

- **Where data files open:** in the project the same command opened, else the
  active window (a project window, or the data files window), else the newest
  project window. With no project window open they open in a **Data files**
  window: file tabs and Query files, without connections, saved queries or
  history.
- **One Kuery:** the first Kuery listens on a per-user socket
  (`kuery.sock` in the config folder; a named pipe on Windows). A later
  `kuery` command sends it the paths and returns at once; the running app
  opens them, comes to the front, and shows any path that failed to open in
  a prompt. A socket left by a crashed Kuery is replaced. Development builds
  use `kuery-dev.sock`, apart from installed ones.
- **From a terminal:** a release build starts the app in its own process and
  returns the prompt. On Windows the release build prints `--help` and errors
  into the terminal that started it.
- **On PATH (macOS):** **Install kuery Command** links `/usr/local/bin/kuery`
  to the app's binary, asking for an administrator password when needed. It
  replaces only an older link, and refuses while Kuery runs from a disk image
  or from Downloads before it was moved.

## Local data files

In a project window, use **File › Open Data File…** (`secondary-shift-o`), the
command palette, or the empty workspace's Open Data File button. No database
connection is needed. CSV/TSV, JSON, JSONL/NDJSON and Parquet open in read-only
file tabs. Opening the same canonical path with the same read options focuses
its existing tab.

**Data** uses the same virtualized results grid as SQL queries, including copy
menus. **Visualize** opens the file's column summaries, comparisons and charts
in a tab of their own, as for a query's results. Both display whether
the preview covers the complete file or only its first rows. **Columns** shows
original types, inference provenance and reader notes.

Use **Read options** to change the CSV separator, header/NULL handling, custom
NULL literal, and the preview row limit. Press **Apply & reload** to apply the
draft options, or use Reload (`secondary-r` while the file tab has focus).
Reload clears the old preview and its column summaries while preserving the
column choices of Visualize by name. Errors remain in the file tab so options can be fixed
and the read retried. A file changed on disk is accepted by reloading it.

Reads run in background workers, with at most two active across all windows.
Repeated reload requests replace the pending request and discard obsolete
results. Closing a tab prevents later publication; an already-running Polars
read may continue until completion, retaining its worker slot. File contents
and options are not written to project settings or SQL history.

### SQL over open files

Choose **Query files** in a file tab, **File › Query Open Data Files**, or that
command in the palette. A File SQL tab reuses the SQL editor, completions,
formatting, results grid and Visualize. The source list maps quoted SQL table
names to file paths; duplicate basenames receive numeric suffixes. Use those
names in SELECT, WITH, filters, aggregates, unions and joins, for example:

```sql
SELECT "group", SUM(amount) AS total
FROM "orders"
GROUP BY "group"
ORDER BY total DESC;
```

`secondary-enter` runs the selection or the statement under the cursor;
`secondary-shift-enter` inserts a newline and `secondary-shift-f` formats SQL.
One statement runs at a time. SQL uses Polars syntax and is read only; database
connections, transactions and write modes do not participate. SQL cannot open
paths through table functions. Query tabs are temporary scratch editors.

Queries use **complete source files**, not the file tabs' limited previews.
The grid displays at most 10,000 output rows within its 64 MiB text-buffer
budget; Visualize analyzes that displayed output. Aggregates still cover the
complete inputs. These output limits do not bound Polars' working memory.
CSV and Parquet use lazy scans; JSON and JSONL are fully loaded and validated
before SQL to detect incompatible values rather than silently losing them.
The existing 32 MiB JSON document/per-JSONL-record limits still apply, and
SQL refuses a JSONL file over 256 MiB before reading it.

Each SQL tab captures the successfully opened files, their applied read
options and fingerprints when created. Closing a source tab does not remove
that SQL tab's bindings. To include new files or changed options, open a new
File SQL tab. If an input changes on disk, reload its file tab and open a new
SQL tab. Cancel discards the result; an active worker can finish in the
background, retaining its slot in the shared two-worker limit.

### Reader library

`kuery-files` reads local CSV/TSV, JSON arrays of objects, JSONL/NDJSON and
Parquet with Polars 0.55.2. It returns the
existing `ResultSet` consumed by the results grid and Visualize, with
native schema metadata and an explicit complete/prefix-limited scope.

```rust,ignore
use kuery_files::{FileDataset, FileSource, PreviewRequest};

let dataset = FileDataset::open(FileSource::new("orders.parquet")?)?;
let preview = dataset.preview(PreviewRequest::default())?;
// preview.results: Kuery ResultSet; preview.schema: original/inferred types.
// preview.scope: Complete or PrefixLimited, never an estimated total count.
```

Run synchronous reads on a background worker. Defaults: first 10,000 rows
(maximum 100,000), with a 64 MiB budget for the resulting Arrow text arrays.
Readers request one extra row to distinguish a complete file from a prefix.
The byte budget counts actual Arrow allocations, including buffer capacity;
it does not bound Polars/parser memory, temporary conversions or process RSS.
CSV and Parquet/NDJSON use limited lazy reads; Polars may parse beyond the
requested prefix internally. No full-file count is requested.

CSV options include comma/semicolon/tab delimiters, headers, empty-field NULL
handling and a custom NULL literal. Unquoted empty fields are NULL by default;
quoted empty strings remain empty. CSV types are inferred from up to 1,000
prefix records. A second text-only pass preserves numeric source text, even
when inference promotes a large integer to floating point. Late conflicts
inside the parsed data are errors rather than skipped rows.

JSON must contain an array of objects; JSONL has one object per nonblank line.
Conventional JSON is parsed eagerly with a 32 MiB input limit, then only its
prefix is materialized in Polars. JSONL is scanned lazily; validation passes
visit one prefix record at a time, with a 32 MiB per-record limit. Missing fields
are NULL. Validation rejects silent coercions, dropped fields and integer
precision loss, including nested values. Floating-point values use f64.
Integer literals outside the signed/unsigned 64-bit range are rejected before
JSON parsing; encode those as strings to keep
their exact value. Records outside the preview are not validated
(conventional JSON syntax/container shape and integer ranges are checked in full).

Parquet preserves native schema; nested cells display compact JSON and binary
cells display `0x` hexadecimal. Zoned timestamps use RFC 3339 offsets understood
by Visualize, with the original timezone retained in schema metadata; decimal and
integer text is not routed through f64. Invalid calendar values return errors.
Visualize's existing f64 calculations and timestamp-hour interpretation still
apply. A file whose size or modification time changes must be reopened; this
check detects changes but does not provide an atomic filesystem snapshot.
Sources are read-only and are never added to SQL history or project settings.

To inspect a reader result without showing cell values:

```bash
CARGO_TARGET_DIR=/private/tmp/kuery-polars-target cargo run -p kuery-files --example preview_bench -- /path/to/orders.parquet 10000
CARGO_TARGET_DIR=/private/tmp/kuery-polars-target cargo test -p kuery-files --locked
```

`preview_bench` reports elapsed time, result bytes, scope and schema. For peak
RSS on macOS, run the built example with `/usr/bin/time -l`; result bytes alone
are not a measure of total memory use. The target directory above keeps build
artifacts on the internal disk when the checkout is on an external disk.

## Interface

The window has a title bar (project switcher, the search that opens the
command palette, sidebar and panel toggles), an activity rail on the left
(Explorer, Saved Queries, History; Audit Log and Keyboard Shortcuts at the
bottom; clicking the active view hides the sidebar), the sidebar, tabs, and a
status bar with the active connection and environment, the tab's mode or
transaction, the last run and the cursor position. Its right corner shows the
running Kuery version (`Version: 0.3.2`) or, while updating, `Checking for
updates`, `New update available`, `Downloading updates` and finally `Restart
to update`, which restarts into the new version when clicked.

Toolbars put actions behind icon buttons whose tooltips name the shortcut.
There are no colored banners: a query tab's mode is the Read / Write / Full
control, an open transaction or staged row changes are a pill with their
actions, and before a script that writes runs, a review dialog lists its
statements, flags the risky ones, and fills in the rows each one would
change when you click Preview Impact.

### Inspect cell values

Result grids (query, File SQL and data file tabs) select cells and columns.
Selecting one shows a bar under the grid with the column's kind, its values
and NULLs and, for numbers, their sum, average, minimum and maximum over every
row the result holds; they are added up off the UI thread once the query
ends. Double-click a cell, or click **Inspector** in the bar, to open the
inspector beside the grid: the selected cell's whole value, JSON indented,
with its length and a **Copy Value** button; it follows the selection. The
grid itself shows the first 200 characters of a value, on one line.

## Development

For builds on a different disk, set `CARGO_TARGET_DIR` before invoking Cargo. On macOS, for example, `export CARGO_TARGET_DIR=/private/tmp/kuery-target` keeps artifacts on the internal disk.

Building needs a C compiler (for `ring` and `aws-lc-sys`, the two rustls crypto providers; the app uses `ring`). On the release targets `aws-lc-sys` needs no cmake or NASM: it ships pregenerated bindings and prebuilt NASM objects. A target outside that list would need cmake.


```bash
docker compose -p kuery-dev -f dev/compose.yaml up -d   # Postgres with 1,000,000 orders and an analytics database, MySQL with a shop, SQL Server 2022 (`mssql` and `mssql-seed`; amd64, emulated on Apple silicon, port 14339, user `sa`, development-only password in `.env.example`), a seeded Redis, a MongoDB replica set and an SSH bastion
cargo run -p kuery-sqlite --example seed                # dev/shop.sqlite, for the local-sqlite connection
cargo run -p kuery -- .                                 # the app, on this repo's project
cargo test --workspace --locked                         # tests without a database
cargo test -p kuery-pg -- --ignored                     # tests against the dev Postgres
cargo test -p kuery-redis -- --ignored                  # tests against the dev Redis
cargo test -p kuery-mysql -- --ignored                  # tests against the dev MySQL
cargo test -p kuery-mssql -- --ignored                  # tests against the dev SQL Server
cargo test -p kuery-mongo -- --ignored --test-threads=1 # tests against the dev MongoDB
cargo test -p kuery -- --ignored                        # SSH tunnels through the dev bastion
cargo run --release -p kuery-pg --example stream_bench  # streaming without a UI
```

## Projects

A project is a folder. Kuery keeps everything for it in `.kuery/` inside
that folder, so it can live in a code repository:

```text
<folder>/.kuery/
├─ project.toml      project name and connections (no passwords)
├─ queries/          saved queries as .sql files, in any folder layout
├─ dashboards/       dashboards, with the queries each one runs
└─ diagrams/         where diagram cards were moved, per connection and schema
```

Open a folder from the welcome window, with "Open Project…" (`secondary-o`),
or from the command line with `kuery <folder>` (`cargo run -p kuery --
<folder>` from source); a folder without `.kuery/` becomes a new project. Opening a project from a project
window asks whether it takes over that window (after confirming if tabs have
unsaved changes) or gets a new one; a project that is already open is just
brought to the front.

See the [project settings reference](configuration.md#project-settings) for
connection fields, driver IDs, ports, SSH and MongoDB options.

### Recent projects

Recent projects are listed in the welcome window (where each can be removed
from the list or revealed in the file manager, and missing folders are marked),
under File › Open Recent, in the project switcher on the title bar (click the
project name) and in the command palette once you type. "Clear Recent
Projects" empties the list; it lives in `recent.toml` in the user config
directory.

Connections are added and edited from the sidebar (`+` and the pencil next to
each one) in a dialog, with "Test Connection" before saving. Passwords go to the system
keychain (Keychain on macOS, Credential Manager on Windows, Secret Service on
Linux) under the connection's ID and destination, never into `project.toml`. A connection's
`environment` (development, staging or production) is detected from the host
if not set; production connections open read-only (the session also sets
`default_transaction_read_only`) and the explorer offers no row editing.

### SSH tunnels

Any connection can go through an SSH host ("Connect through an SSH host" in
the dialog): Host and Port are then the server as the SSH host sees it, and
the SSH host, port, user and identity file go under `[connections.ssh]`:

```toml
[connections.ssh]
host = "bastion.example.com"   # or a ~/.ssh/config alias
port = 22                      # optional
user = "deploy"                # optional
identity_file = "~/.ssh/id_ed25519"  # optional
```

The tunnel is the system's `ssh` (OpenSSH) forwarding a local port, so it
follows `~/.ssh/config` (aliases, `ProxyJump`, keys), the SSH agent and
`known_hosts`; empty fields are left to them. It never asks anything: it
signs in by key or agent, never with an SSH password; a host seen for the
first time is added to `known_hosts`, and one whose key changed is refused.
It opens with the connection and closes with it. Through SSH the
environment is detected from the SSH host (the server's `localhost` is the
SSH host's), and Postgres still checks TLS certificates against the
server's name. Redis over TLS through a tunnel checks them against
`127.0.0.1`, so it needs certificates that allow it.

The dev compose file has an SSH bastion (`localhost:22229`, user `kuery`,
no password) and the repo's project a `local-dev-ssh` connection that reaches
the dev Postgres through it.

## Drivers

The connection dialog picks the driver from a searchable list, grouped by
family (type to find it by name, alias such as `pg`, or family). A
connection stores the driver's id (`driver = "redis"` in `project.toml`;
connections without one are Postgres), and the rest of the form follows the
driver: its default port, what its database and user fields mean and whether
they are required, and how it asks about TLS.

### Driver architecture

A SQL driver is an adapter: everything that differs between databases,
and nothing else. Everything that must work the same lives once, in core:

```
            app (query tabs, table tabs, explorer, write mode…)
                                  │  one type: Session
┌─────────────────────────────────▼──────────────────────────────────┐
│ kuery_core::session::Session                                        │
│  read-only in two layers · write mode (transaction, a savepoint per │
│  script) · full writes (a whole script or nothing) · previews that   │
│  undo · row edits with their checks · batches · timeouts · cancel · │
│  catalog views (completion, diagrams) · a thread per connection     │
└─────────────────────────────────┬──────────────────────────────────┘
                     kuery_core::adapter::Adapter
        ┌──────────────┬──────────┴──────┬──────────────┐
     kuery-pg   kuery-mysql  kuery-mssql  kuery-sqlite  kuery-<new>
```

- **The adapter** (`kuery_core::adapter::Adapter`) is one blocking
  connection: it runs one statement exactly as given (rows to a sink, or the
  rows it changed), sets the statement and lock timeouts, says how to stop
  what runs, and reads the catalog in bulk (overview, a table's definition,
  columns, foreign keys, the search path; optionally a routine's source and
  the server's activity). A driver over an async client waits on its own
  runtime; the session gives each connection a thread of its own.
- **The dialect** (`kuery_core::sql::Dialect`) is data, not code: how it
  quotes, casts to text, matches without case, sorts NULLs, compares with
  NULL, opens read-only transactions and savepoints, whether schema changes
  commit by themselves (MySQL: refused wherever an undo is promised), and
  how to EXPLAIN for the Plan tab. `POSTGRES`, `MYSQL`, `MSSQL` and `SQLITE` are
  there; a new driver can bring its own.
- **The registration** is one `DRIVER` (`kuery_core::driver::SqlDriver`)
  per crate: the descriptor the form follows (id, name and aliases, default
  port, the database and user fields, TLS choices, whether it is a file),
  the dialect, and how to open an adapter from the same `ConnectOptions`
  every driver gets. The app lists them in `drivers::SQL`, and connects,
  tests, tunnels through SSH and reopens (write mode, Server Activity) the
  same way for all.

Adding a SQL database means a crate with an adapter, its dialect and its
`DRIVER`, one line in `drivers::SQL`, and passing the conformance tests
(`kuery_core::conformance`, behind the `conformance` feature): the same
checks every driver runs against its real database, so behaving like the
others is tested, not promised. The session's own rules are tested once,
against a fake adapter. Redis is the key-value family, with its own session,
sidebar and tabs. [MongoDB](#mongodb) is the document family: a
`DocumentAdapter` (`kuery_core::document`) driven by a `DocumentSession`
that owns its rules the same way, so a second document database is a crate
and one line in `drivers.rs`, checked by `kuery_core::document::conformance`.

### PostgreSQL

Choose **PostgreSQL** in **New Connection…**. You can also find the driver by
searching for `pg` or `psql`. Enter the host, port (5432 by default), database
and user. Choose the [TLS mode](#tls) required by your server and use
**Test Connection** before saving.

Open a query tab on the connection and check where the session landed.

```sql
SELECT current_database(), current_user;
```

To inspect a slow query, start with the estimated [query plan](#query-plans).
For active sessions and locks, open [Server Activity](#server-activity).

### MySQL and MariaDB

A MySQL connection asks for a host, a user and optionally the database to
start in; the sidebar lists every database the user can see as a schema
(MySQL's own are left out), with tables, views, functions, procedures and
triggers. Read-only queries run inside `START TRANSACTION READ ONLY`, and
production connections also set `SESSION TRANSACTION READ ONLY`. Values show
as the server writes them, so row edits compare against exactly that. Bytes
(`BINARY`, `VARBINARY`, the `BLOB`s, `BIT` and spatial columns) show as `0x`
and uppercase hex, `0x` when empty; edit them in hex too (`0x0A1B`), and rows
whose key is binary are found by it.

MySQL commits `CREATE`, `ALTER`, `DROP`, `TRUNCATE` and a few others by
itself, so nothing can undo them: write mode refuses them inside its
transaction and in previews, and runs them in Full write. Cancelling a query
kills it on the server (`KILL QUERY`) from a side connection.

### SQL Server

A SQL Server connection asks for a host, a user and optionally the database
to start in (empty is the login's default). SQL Server 2012 or later, with
SQL Server logins only: no Windows (NTLM or Kerberos) authentication. The
sidebar lists the schemas of the connection's database (one database per
connection), with tables, views and routines; the Plan tab shows the
estimated plan (Explain) or the measured one (Explain Analyze), and Server
Activity lists sessions.

**Host and instances.** A named instance is written `HOST\INSTANCE`; Kuery
finds its port through the SQL Browser service (UDP 1434). Through an SSH
tunnel the lookup cannot happen, so use the instance's fixed port instead.

**TLS.** Without a choice, Kuery encrypts if the server offers it. A
self-signed certificate, which is what a local install has, needs "trust
server certificate"; "require" checks the certificate; "disable" sends
nothing encrypted.

**Read-only.** SQL Server cannot refuse writes for a session by itself, so
the guarantee has layers. Kuery's analyser refuses writes, and reads run in
a transaction that is always rolled back. With `VIEW SERVER PERFORMANCE
STATE` (`VIEW SERVER STATE` before SQL Server 2022) a write that slips
through is detected and refused with an error; without it the write is
undone silently, and the connection shows a warning in the status bar,
unless Kuery can tell the login only reads: its user's roles (nested ones
included) are only `public` and `db_datareader`, it owns no schema or object,
it has no write, DDL, `EXECUTE` or `IMPERSONATE` permission in the
database, and at server scope it is in no server role but `public`, holds no
`IMPERSONATE` or `CONTROL` on a login, and has none of `CONTROL SERVER`,
`ALTER ANY DATABASE`, `IMPERSONATE ANY LOGIN`, `ALTER ANY LOGIN` or `ALTER ANY
SERVER ROLE` (other server permissions are not checked). Any doubt shows the
warning. A login with only `db_datareader` is the strongest guarantee. If the
permission check fails for a reason other than missing permission, the
connection does not open.

**Locks.** On a default-configured server, reading rows another session is
changing waits for its lock (as in SSMS) and fails with "Waited too long for
a lock" after the lock timeout. That includes Kuery's own write-mode
connection. Turning on `READ_COMMITTED_SNAPSHOT`, or allowing snapshot
isolation (which Kuery then uses for reads), avoids it.

**Cancelling.** Cancelling a query, or a statement timeout, ends the server
session: an open write transaction and temp tables are lost, and Kuery says
so. Inside write mode the statement timeout is off, so it never drops
uncommitted work.

**Scripts.** A script runs per `GO` batch; a trailing `GO` is not sent. A
batch with several statements reports the row count of its last statement
(0 when the batch returned rows).

**Row edits.** Editing a row whose binary column has to be compared fails
safely ("the row changed") instead of writing.

**Server Activity.** Cancel and Terminate both end the session. Without
`VIEW SERVER STATE` you see only your own sessions, without their query
text.

### SQLite

A SQLite connection is a file: the dialog asks for its path (relative paths
start at the project folder, `~/` works too), and opening a path where there
is no database is an error rather than an empty new file. Its attached
databases (`main`) are the schemas. Read-only queries also run with `PRAGMA
query_only`; production opens the file read-only; read-write connections turn
foreign keys on, so their cascades and checks apply. Write mode uses
savepoints like the other drivers, and a running statement can be cancelled
or stopped by its timeout.

## Redis

For Redis the database is the index the console starts on, the user an
optional ACL user, and TLS is on or off (with the server's certificate
checked against the system's roots). Standalone servers only, for now.

In the sidebar a Redis connection lists its databases with their key
counts (empty ones are left out, except the default). Expanding one reads its
keys with `SCAN`, a thousand at a time ("Load more keys" reads on; `KEYS`,
which blocks the server, is never used), grouped into folders by `:`. The
sidebar's filter becomes the `SCAN` pattern: `user` looks for `*user*`, and
anything with `*`, `?` or `[` is used as typed.

A key opens in a tab with its type, time to live, length, memory and
encoding. Strings show as text, JSON indented (Pretty / Raw), up to the first
MB. Hashes, lists, sets, sorted sets and streams fill the results grid 500
entries at a time; stream fields become columns.

The console (from a database's hover icon or menu, or a connection's menu)
runs commands one per line, as `redis-cli` reads them, with command-name
completion and shell-style highlighting (there is no Redis grammar; Bash colors
the command, strings, numbers and comments): `secondary-enter` runs the line under the cursor or the selected
lines, `secondary-alt-enter` every line. The last reply fills the grid; the
Output tab logs each reply the way `redis-cli` prints it. Commands that would
change or hold the connection never run (`SELECT`, `SUBSCRIBE`, `MONITOR`,
blocking pops, `MULTI`; pick the database in the toolbar instead), and `KEYS`
runs on development connections only.

### Writing to Redis

The console starts in Read-only, where commands that write are refused. Use
the Read-only / Write control to switch modes. The console does not offer a
transactional write mode: each command applies as soon as it runs and cannot
be rolled back through Kuery. Writes follow the environment, as in Postgres write mode:

- development asks only before risky commands: `FLUSHDB`, `FLUSHALL`, `DEL`
  or `UNLINK` of ten keys or more, `CONFIG SET`, `SHUTDOWN`, `DEBUG`,
  `SWAPDB`, `CLIENT KILL`, ACL and module changes, and a `RENAME` (or `COPY …
  REPLACE`) onto a key that exists;
- staging asks before every write;
- production needs writes allowed for the connection session first (typing
  its name; never saved, gone when it disconnects; "Stop allowing writes" in
  the status bar takes it back), then asks before every write.

The confirmation lists the commands in order, flags the risky ones, and shows
what each key they change holds now (type, size, time to live and the start
of the value, or "new key"). Every write that runs is logged to the audit
log, with its connection, database and outcome.

A key tab stages changes and applies them the same way: a new string value
(edited as text, keeping the time to live), the time to live, a new name,
deleting the key, and adding entries (+) or changing and removing them from a
row's menu (hash fields, list items at the head or tail, set and sorted-set
members and scores, stream entries). The staged list shows each change with
its command; Apply runs them in order, stops at the first that fails and
keeps the rest, then reloads the key. Removed list items go first, in one
script that checks each still holds the value shown and only then removes
them all, so indexes do not move under the other changes; if another client
changed one of them, nothing is removed and Apply reports which item changed.
On production nothing can be staged until writes are allowed ("Allow
writes…" in the tab).

The dev compose starts a Redis on port 63799 with every key type, keys that
expire, 1,500 products to page through and a second database; the repo's
project has a `local-cache` connection to it, and `prod-cache`, the same
server marked as production, to try the production rules.

## MongoDB

MongoDB is the document family's first driver. Atlas, Amazon DocumentDB,
Azure Cosmos DB (its MongoDB API), FerretDB and Percona Server for MongoDB
are the same driver under other names (aliases in the driver list): what a
connection can do (transactions, plans, activity, who keeps it from
writing) is detected when it opens, never assumed from the product.

### Connecting

The host is one server, or a replica set's members as `a:27017,b:27017`
(the port field is the default for members without one, 27017 when
empty). The database is the one the console starts in; without one, it
starts in `test`, as mongosh does. TLS is on for SRV and off otherwise
unless you pick Require (which checks the server's certificate) or
Disable. The other options are form fields, and only these are kept:

| Option | What it does |
| --- | --- |
| SRV | The host names a cluster whose members come from DNS (`mongodb+srv://`), as Atlas does. |
| Auth database | `authSource`: where the user is defined (`admin` for most). |
| Mechanism | `SCRAM-SHA-256`, `SCRAM-SHA-1` or `MONGODB-X509`. |
| Replica set | `replicaSet`, such as `rs0`. |
| Direct | Talk to the one host named instead of discovering the replica set from it. By default, direct for a single host without a replica set. |
| Read preference | Where reads go. It is not a protection: writes still reach the primary. |
| CA file | `tlsCAFile`, for a private CA such as Amazon DocumentDB's bundle. |
| Client certificate | `tlsCertificateKeyFile`, the certificate and its key in one file, for X.509. |
| Invalid certificates | Connects without checking the server's certificate. Not offered on production connections, which refuse it. |

Pasting a `mongodb://` or `mongodb+srv://` connection string into the host
field fills the form: hosts, database, user, TLS and options, with the
password moved to the system keychain, never into `project.toml`. Options
Kuery does not keep are refused by name; `retryWrites`, `w=majority` and
`appName` are the client's defaults and are dropped. A `/` in the user or
password is written `%2F`. Key file passwords are never options.

Through an SSH host, Kuery reaches a single member: one host, without SRV,
connected to directly (`directConnection=true`). A host list or SRV is
refused with "Through SSH, Kuery reaches a single member". With TLS, the
tunnel is a SOCKS proxy that dials the member by its name, so the
certificate is checked against that name.

### Read-only

MongoDB has no read-only session, so Kuery refuses writes itself, twice:
each console statement is read (never run) and only reads go through on a
read-only connection; then the command Kuery is about to send is checked
again, apart from that reading, and only read commands, aggregations
without `$out` or `$merge` at any depth (in `$facet`, `$lookup` and
`$unionWith` too) and the explains of those leave. For a guarantee, connect
as a user with only the `read` role: Kuery says the server refuses writes
only when at least one user is signed in and none of the privileges the
server reports for it, at connect time, is a write. Otherwise the status
bar's notice says that only Kuery refuses them, and why: a server without
authentication, a connection without a user, or a user that may write.
Other notices: connected to a secondary, a standalone server (no
transactions, so a script's writes are not all or nothing), and a user who
cannot stop its operations on the server (cancelling then only stops
waiting).

### Browsing

In the sidebar a connection lists its databases, then each one's
collections and views with their document counts, and a collection opens
(by its chevron) to its indexes. Its menu has Open Console, Server
Activity (where the user may list operations), Refresh and Disconnect.

A collection opens in a tab, a page at a time (100 documents unless the
bar's limit says otherwise), with a filter bar like Compass's: Filter,
Projection, Sort and Limit, in mongosh's literal syntax (`{status:
"paid", total: {$gt: 100}}`). Columns are the documents' top-level fields,
`_id` first, up to 200; a field first seen in a later page adds a column
without starting over. A field a document lacks shows as a dimmed `—`,
an explicit `null` as NULL. Without a sort, pages follow `_id`; with one,
they skip what came before, and the footer warns that documents that
move can repeat or be missed. The count stops at 10,000 ("more than") and
gives up after a few seconds rather than hold the tab. Views open
read-only, with their pipeline under the bar.

The selected document shows beside the grid as a typed literal that reads
back the same (`NumberLong("5")`, `ObjectId("…")`) or as a tree of its
fields and types, whose menu copies a path or value and filters the
collection by it. The row menu copies the document as a literal, relaxed
Extended JSON or canonical Extended JSON. Export Documents writes every
document the bar matches, as NDJSON (or one JSON array for a `.json`
file), reading through the cursor rather than the loaded page.

The tab also shows the collection's schema, sampled (1,000 documents, or
16 MB of them) and kept for every tab on the connection, beside the
validator the collection declares, and its indexes, with how often each
is used where the user may read it.

### Editing documents

Edit opens the document's literal for editing, Insert starts from the
sampled schema, Duplicate copies a document without its `_id`, and Delete
marks the row. Each change is staged and marked on the grid until Apply,
which sends them through the write review on a session of their own and
logs them to the audit log. An edit is the typed difference between the
document as loaded and as edited: changed fields are `$set`, removed
fields are `$unset` (never turned into `null`), and every other field
keeps its type (`NumberLong` stays a 64-bit integer, `NumberDecimal` a
decimal, and `42.0` a double, where mongosh would store `42.0` as an
integer). Each change applies only to a document that still holds what it
had when loaded (a field that was missing must still be missing); one
that changed meanwhile is reported and left alone. Changing `_id` is
refused: duplicate the document instead. Where the server has
transactions (a replica set or a sharded cluster), Apply is all or
nothing; on a standalone server it stops at the first failure and keeps
the rest staged. Views, and users the server keeps from writing, offer no
edits.

### The console

The console runs mongosh's commands one per statement (statements end at
`;` or at the end of a line outside brackets), read and never evaluated:

- `use <db>`, `show dbs`, `show collections`;
- reads: `find` and `findOne` with `.sort`, `.limit`, `.skip`,
  `.projection`, `.hint`, `.collation`, `.maxTimeMS`, `.batchSize` and
  `.explain()`, and `aggregate`, `countDocuments`,
  `estimatedDocumentCount`, `distinct`, `getIndexes`, `stats`;
- writes: `insertOne`, `insertMany`, `updateOne`, `updateMany`,
  `replaceOne`, `deleteOne`, `deleteMany`, the `findOneAnd…` methods and
  `bulkWrite`; schema changes: `createIndex(es)`, `dropIndex(es)`, `drop`,
  `renameCollection`, `db.createCollection`, `db.createView` and
  `db.dropDatabase`;
- `db.getCollection("a.b")` and `db.getSiblingDB("x")`, and
  `db.runCommand({…})` and `db.adminCommand({…})`, where only `ping`,
  `hello`, `buildInfo`, `serverStatus`, `dbStats`, `collStats`,
  `listCollections`, `listIndexes`, `connectionStatus` and `hostInfo`
  count as reads.

Literals are JSON5 (unquoted keys, single quotes, trailing commas),
`/regex/flags`, `ObjectId()`, `ISODate()`, `new Date()`, `NumberInt()`,
`NumberLong()`, `NumberDecimal()`, `UUID()`, `BinData()`, `Timestamp()`,
`MinKey()`, `MaxKey()` and Extended JSON. `42` is a 32-bit integer (64-bit
when it does not fit) and `42.0` a double. JavaScript is refused with
"Kuery runs MongoDB commands, not JavaScript: one command per statement":
variables, functions, loops, `forEach`, `load()`, `db.eval`, `mapReduce`
and `Mongo()`. Server-side JavaScript (`$where`, `$function`,
`$accumulator`), index builds, `validate` and `compact` are heavy and run
on development connections only.

`secondary-enter` runs the statement under the cursor or the selection,
`secondary-alt-enter` all of them, `secondary-.` stops what runs: the
operation is killed on the server and the console keeps working.
Completion offers collections after `db.`, methods after a collection,
operators and pipeline stages after `$`, and the sampled field paths. The
last statement that returned documents fills the grid, and every
statement's outcome goes to the Output log; Export All runs it again to
write every document it returns.

Explain (`secondary-e`) shows the statement's plan in the Plan tab, and
Explain with Statistics (`secondary-alt-e`) measures it by running it,
which only a read may do: a write is only planned, never run.

The language picker switches the console to Kuery's read-only SQL, which
is translated into the `aggregate` it runs; see
[Kuery's SQL for documents](sql-for-documents.md).

### Writing from the console

The console starts in Read-only. In Write it runs on a session of its own,
and each script that writes goes through the write review first, with a
preview of what each statement would change: exact on a replica set or a
sharded cluster, where the script runs in a transaction that is undone;
estimated on a standalone server, counted from each statement's filter;
unknown for the rest, which makes the statement dangerous. There is no
transactional write mode: a script applies when it runs, all of it or
nothing where the server has transactions, else stopping at the first
failure, and there is no Roll Back. Writes follow the environment as in
[write mode](#write-mode): development asks before dangerous statements
(`updateMany` or `deleteMany` with an empty filter, `drop`,
`dropDatabase`, `dropIndexes("*")`, `$out` onto a collection that exists,
`renameCollection` with `dropTarget`, `replaceOne` without `_id` in its
filter, and user or role commands), staging before every write, and
production needs writes allowed for the connection session first. Every
write, every one refused or failed, and every preview goes to the audit
log.

The dev compose starts a MongoDB 8.0 single-node replica set (`rs0`) on
port 27019 with authentication and the sample `shop` database: root user
`kuery`/`kuery` (auth database `admin`) and read-only user
`kuery_ro`/`kuery` (`read` on `shop`, auth database `shop`), development
only. Its connection string is in `.env.example`. A standalone server
without authentication, for what a standalone lacks, starts with `docker
compose -f dev/compose.yaml --profile standalone up -d mongo-standalone`
on port 27029.

## Diagrams

A schema's diagram opens from its menu in the sidebar ("Open Diagram") or
with "Open Schema Diagram" in the command palette (the schema of the table in
view, else `public`). Each table is a card with its columns (the primary
key's in amber, foreign keys' in blue, types in their short form, `?` when
nullable), or only its keys with "Keys only".

Foreign keys are lines in crow's foot notation, from the referencing column
(three prongs: many) to the key it refers to (two bars: one); a dashed line
with a ring is an optional relation (the column may be NULL). The layout
reads one way: tables others refer to sit on the left and the tables that
depend on them to their right, each layer ordered to cross as few lines as
it can (down to the row each line leaves from) and each card level with the
tables it relates to; tables without relations are set apart on the right.
A relation that skips columns passes through the gaps between their cards
instead of over them.

Cards can be dragged; they snap to a 20 pt grid, and a card dropped on
others pushes them out of its way. Where cards were left is saved in
`.kuery/diagrams/<connection>-<schema>.toml` (only positions, fine to commit).
"Untangle" tidies an arrangement up keeping its columns and about where
each card is: it reorders each column to cross fewer lines, lines cards up
with the tables they relate to and pulls apart the ones that overlap.
"Reset layout" forgets the saved places and goes back to the automatic
layout.

Clicking a table highlights it, its relations and its neighbors, and the
footer says what it refers to (with its delete rule when it cascades or sets
NULL) and what refers to it; double-clicking opens it. With a table selected,
"Neighbors" and "2 hops" narrow the diagram to the tables within one or two
relations of it, laid out on their own ("Whole schema" goes back; cards moved
there are not saved). The diagram zooms in steps (click the percentage for
100%) or to fit the view, and exports what is shown as an SVG image, a
Mermaid `erDiagram` (`.mmd`) or DBML (`.dbml`), to a file or the clipboard.

## Server activity

"Server Activity" in a Postgres or SQL Server connection's menu (or "Show
Server Activity" in the command palette) opens a tab with the server's
sessions:
state, how long each has been at it (its query, or its open transaction
when idle in one), user and application, the lock it waits for and its
query. It refreshes every two seconds on a connection of its own, so a long
query on the others never holds it up; pause it to read. "Busy" shows
sessions that run something, hold a transaction open or block others; "All
sessions" adds idle ones and background processes.

Sessions that need a look stand out: those blocking others (a banner names
the root of each chain and how many sessions wait on it), those waiting,
queries running for over a minute and transactions idle for over a minute,
which keep their locks. Selecting a session shows its query in full, to
copy or open in a query tab, and offers to cancel its query or end the
session. Both are confirmed first; on production they need writes allowed
for the connection session, like any write, and both go to the audit log.

On a MongoDB connection the tab lists running operations (`$currentOp`)
instead: every user's when the user has the `inprog` privilege (the
`clusterMonitor` role has it), else only its own, which the tab says.
Each shows its user, client, database, how long it has run, whether it
waits for a lock, and the command it runs (for a `getMore`, the command
that opened its cursor); "All operations" adds the server's own threads.
MongoDB does not say who holds the lock an operation waits for. Stop
Operation sends `killOp`, confirmed and allowed as above and logged to the
audit log; stopping other users' operations needs the `killop` privilege.
There is no End Session: MongoDB stops operations, not sessions.

## Write mode

Each query tab has three modes, chosen in the toolbar's Read / Write / Full
control or from the command palette ("Read-only Mode", "Write Mode (Transactional)", "Full Write
Mode"):

- **Read-only** (the default) restricts queries to reads. See the
  [SQL Server limitations](#sql-server) before relying on this mode.
- **Write**: changes stay in a transaction until you commit them (below).
- **Full write**: each script is applied as soon as it finishes, all of it or
  nothing (PostgreSQL runs a multi-statement script as one implicit
  transaction), with no Roll Back. A single statement may be one that cannot
  run in a transaction block, such as `VACUUM`. Switching to it with a
  transaction open asks to commit or roll back first.

### Transactions and review

In both write modes:

- The tab opens a connection of its own. In Write, the first script that writes opens a
  transaction that stays open until **Commit** or **Roll Back** in the
  toolbar, next to the statements and rows changed so far. Reads in
  that tab see the uncommitted changes; other tabs and sessions do not.
- In Write, every run gets a savepoint: if a script fails, only its own changes
  are undone and the transaction stays usable.
- Scripts are analysed first. `BEGIN`, `COMMIT` and friends are refused (the
  transaction belongs to the tab), and `UPDATE`/`DELETE` without `WHERE`,
  `TRUNCATE`, `DROP`, dropping columns and `GRANT`/`REVOKE` are flagged.
- What is confirmed depends on the environment: development asks before risky
  statements, staging before every change, production before every change and
  refuses SQL it cannot analyse.
- Production needs writes allowed first, by typing the connection's name, and
  full write needs a second, separate permission (typing the name again). Both
  last for the connection session only (until it disconnects or the app
  quits), are never saved in the project, and "Stop allowing writes" in the
  status bar ends them. A thin amber line under the title bar marks a
  production connection.
- Writes have a 60 s `statement_timeout` and a 5 s `lock_timeout`. A
  transaction with no runs for 10 minutes is rolled back. Closing the tab asks whether to commit; turning
  write mode off with a transaction open asks first too, and so do closing
  the window and quitting (which also ask about unsaved SQL and staged row
  changes).

- **Preview Impact**, in the confirmation or as a command (palette and the
  editor's menu), runs the script inside a transaction (or under a savepoint
  in the open one), lists the rows each statement would change or return,
  and undoes it all; in the review dialog the counts fill its Rows column,
  and Run then runs the script for real. Statements that cannot run in a transaction block (`VACUUM`)
  cannot be previewed.
- Every write run, preview, commit and rollback is appended to an **audit
  log**, `audit.jsonl` in the user config directory (one JSON object per
  line: time, project, connection, environment, mode, action, SQL,
  statements and rows changed, outcome). "Open Audit Log" in the palette
  opens it.

Table tabs keep their own staged row editing, which stays off on production.

## Context menus

Right-click shows what can be done with the thing under the pointer:

- **Sidebar** — a connection: connect or disconnect, new query, refresh the
  catalog, edit, copy its host and database, delete. A schema: new query,
  refresh, copy its name. A table or view: open its data or definition, query
  it in a new tab, copy its name or a `SELECT`. Functions, triggers and enums:
  open them and copy names, signatures or values. Saved queries and folders:
  open, reveal in the file manager, copy the path, delete (asks first).
  History: open in a new tab, copy the SQL, remove it.
- **Tabs** — close, close others, close tabs to the right, close all (tabs with
  unsaved work are left for last and ask one at a time), and reveal or copy
  the file of a saved query or the name of a table.
- **Grids** — copy the value, the row (tab-separated or as JSON) or the column
  name. In table tabs also edit the row, stage its deletion, or filter by the
  value.
- **SQL editor** — run (or run the selection), cancel, cut, copy, paste,
  select all, save, and switch between Read-only, Write and Full write.

## Editor

In the SQL editor `secondary-enter` runs the selection or, without one, the
statement under the cursor (statements are split on semicolons outside
strings, comments and `$$` bodies); `secondary-alt-enter` runs everything, and
`secondary-shift-enter` inserts a new line. `secondary-shift-f` formats the
selection or the whole script (one clause per line, keyword case and function
bodies left as written; undo brings the old text back). Command shortcuts are also bound
inside text fields, so a field's own keys never shadow them.

### Completions and results

The editor completes as you type: keywords (in the case you type them), tables
and views after `FROM`, `JOIN`, `UPDATE` and `INTO` (those outside the
`search_path` schema-qualified), and columns of the tables the statement reads,
also through an alias (`o.` in `select o.| from orders o`). `ctrl-space` asks
for suggestions where typing alone does not, like an empty select list. The
tab loads the catalog when it opens and again after DDL runs or a commit.

In a query tab the editor and the bottom panel are split by a divider you can
drag (double-click it to reset). The panel has a Results tab with the grid,
**Visualize** (which opens the results in their own tab), a Plan tab and an
Output tab that logs each run (SQL, rows and
time, or the error); it collapses to its tab strip with `secondary-j`, its
button or a double-click on the strip, and running a query brings it back.

### Query plans

Plan shows how PostgreSQL runs the statement under the cursor (or the
selection), made readable:

- Explain (`secondary-e`, or the plan button) asks for the estimated plan
  without running anything, so it is safe for any statement, writes
  included.
- Explain Analyze (`secondary-alt-e`, or alt-click the plan button) runs the
  query and measures every step, with buffers. Reads run read-only. A
  statement that writes needs Write or Full write and a yes: it runs for real
  and is rolled back (the data stays as it was, but triggers fire and
  sequences advance), and it is logged to the audit log.
- An `EXPLAIN` typed in the editor also lands in Plan: as a tree when it
  asked for `FORMAT JSON`, as text otherwise (with buttons to explain it
  again as a tree).

The tab starts with a summary (measured or estimated, execution and planning
time, rows, cost, and how much data came from the cache or was read), then
insights in plain words: a full scan that throws most rows away (an index
would help), an estimate off by 10× or more (fresh statistics: `ANALYZE`), a
sort or hash that spilled to disk (`work_mem`), an inner step repeated
thousands of times, and the step that takes most of the time. Below is the
plan as a tree: each step says what it does ("Read all of orders", "Join
through a hash table") with an icon for its kind, estimated against actual
rows (flagged when far off), its time (or cost) and a bar with the share it
takes by itself. Clicking a step opens its conditions, keys, loops,
discarded rows and buffers; the hottest step starts open. The JSON can be
copied.

Tree / Graph switches the plan to a graph: a box per step, root at the top,
joined by lines that thicken with the rows flowing through them. Each box
shows the step's title, its rows and its share, coloured like the tree's
bars; clicking one shows its details and insights beside the graph.

The tab keeps the previous plan. Once there is one, "Compare with previous"
puts the two side by side, for the "before and after creating an index"
workflow: total time and cost before → after (how many times faster), the
steps that changed ("Read all of orders" → "Fetch the matching rows of
orders", with the step types), the ones that are new or gone, the time spent
on each table (or estimated cost, when either plan is an estimate), and the
insights that went away, appeared or are still there. Steps are paired by
table, index and step type, from the strictest match to the loosest.
Clicking a changed step shows it in the plan.

### Profiling results

**Visualize** opens on its **Columns** page: a table of every column: its share of NULLs, its distinct
values, what it holds (the median and range of numbers, the most frequent of
other values, the format of text such as emails or UUIDs) and a small chart.
The columns are summarized the first time the page is shown; a result of more
than five million cells waits for "Summarize columns".

A line over the table names what stands out, and each name opens its column:

- Repeated rows: rows equal to an earlier one in every column (NULL is not
  the empty text). Clicking it shows every copy in the grid.
- No values, Constant, Mostly NULL (half the rows or more).
- Blank (empty or only spaces) and Spaces at the ends, for text.
- Off format: at least 90% of ten or more text values are written one way
  (email, UUID, URL, IPv4 address, number or date) and the rest are not.
- Outliers: a few values (5% at most) beyond 1.5 × IQR.
- Likely key: every value is different.
- Related: two numeric columns with a Pearson r of ±0.7 or more.

With two or more numeric columns that vary, "Correlations" replaces the table
with the pairs that move together (|r| ≥ 0.3) and a grid of every pair,
shaded by r: blue when they rise together, amber when one rises as the other
falls. It compares the first 24 such columns; a pair opens its scatter plot.

Clicking a column opens it in depth beside the list; "Compare with" (or a
⌘-click on another column) sets a second one against it, and the close button
or "All columns" goes back. There is nothing to run: columns, analysis and
options (bins, groups, periods, aggregate…) all update what is on screen. In
the open column, what is about some of its rows (blank values, values off
their format) has a "Show rows" link.

A click on a bar of a histogram, a value in a list, a period of a timeline or
a part of a true/false split shows its rows in the grid, under a bar that
says what the grid is narrowed to and how many rows are left; "Show all rows"
brings the rest back. The totals and the inspector are then of the rows
shown. One filter applies at a time, and exports and copies are still of all
the results.

One column, the analysis picker:

- Auto chooses from the kind and the values: keys get their range,
  booleans a true/false split, integers with few values and short lists of
  text their categories, other numbers a histogram, dates a timeline.
- Numeric: a histogram (bins, log scale, hiding outliers beyond 1.5 × IQR:
  a column flagged for outliers opens without them), a strip under it with
  the middle half, the median and the mean, then the percentiles, mean and
  standard deviation.
- Categorical: the most frequent values with their share (top 5 to 50,
  NULL included on request).
- Temporal: counts by hour, day, week, month or year (too many buckets fall
  back to a coarser one), or by weekday or hour of day to show patterns,
  as a line or as bars. Hours are read as written, offset ignored.
- Text: the distribution of lengths, blank values and the most frequent
  values.

Two columns, offered by what their kinds allow (integers count both as
numbers and as categories):

- By group (number × category): a box plot per group on a shared scale with
  n, mean, median, min and max, and η², the share of the variance the
  groups explain. Smaller groups fold into "Other".
- Cross tab (category × category): counts per pair, shaded, optionally as
  row percentages, with Cramér's V for the strength of the association.
- Over time (date × number): sum, avg, min, max, median or count per
  period, as a line (broken where a period has no values) or as bars.
- Breakdown over time (date × category): stacked bars per period, as counts
  or 100%.
- Correlation (number × number): Pearson and Spearman coefficients, r², and
  a scatter plot with the least-squares line (up to 4,000 points, spread
  evenly over the rows; the coefficients use every pair).

Hidden columns (the eye on a row), the open column and its options are kept by
column name while the tab is open, so re-running a query keeps them (the
previous result is dropped: its rows are gone). Kinds come from Postgres
when a single read runs (the query is prepared first to learn them; numeric
cells then align right in the grid); otherwise they are inferred from the
first thousand values, and the result says so. Everything runs in the
background over the rows the grid holds.

### Build a chart or pivot table in Visualize

Choose **Visualize** in the toolbar of a local file, SQL result or File SQL
result. Visualize opens in its own tab and uses the loaded rows without
running the query again. Its switch moves between three pages: **Columns**
(the column profile), **Chart** (the chart builder) and, once a chart is
added to it, **Dashboard**. **Chart** on an open column in Columns starts a
chart from that column.

The Chart page opens with a chart already drawn: the first measure,
summed, over the first date field by month (a line), or over the first
category (columns). Text columns that hold only ISO dates or timestamps
count as dates. Numeric columns named like keys (`id`, `order_id`,
`customerId`) are listed with the dimensions, not summed.

To compare revenue by region and order status, open
`site/public/examples/orders.csv`. Drag fields from **Dimensions** and
**Measures** onto the controls or choose them from the menus.

| Control | Field |
| --- | --- |
| Group by | `region` |
| Values | `revenue`, `sum` |
| Color | `status` |

![Visualize Chart page with revenue summed by region and coloured by status in orders.csv](screenshots/visualize-chart.png)

Pick a chart type in the first menu of the bar above the chart:

| Type | Shows |
| --- | --- |
| **Compare** | |
| Columns | Vertical bars, one per status side by side |
| Bars | Horizontal bars ranked by value, for long names |
| Columns and lines | The first value as columns, the others as lines on an axis of their own at the right |
| Gap between values | The values of each region as points on a line, such as last year and this one, and the difference |
| Value against target | The first value as a bar, the second as a mark to reach, and the percent reached |
| Scatter | One point per group: the first value across, the second up, sized by a third |
| Table | A heat-shaded pivot table, with a **Total** row and column when the values add up |
| **Over time** | |
| Lines, Area | Trends over a date field |
| Stacked area | How each status adds up to the total over time |
| Waterfall | What each group adds to or takes from the ones before it, and the total they reach |
| **Parts of a whole** | |
| Stacked columns | How each status adds up to a region’s total |
| 100% stacked columns | The share of each status, with every region as tall |
| Donut | Each group’s share of the total; groups past the tenth join **Other** |
| Treemap | Each group as an area, for shares among many groups |
| Funnel | How much of the first stage each group keeps |
| Flow | Bands from each region to each status, as wide as what they share |
| **Distribution** | |
| Histogram | How many rows fall in each range of a numeric field |
| Box plot | The lowest and highest values of each region, its quartiles and its median |
| **Figures and text** | |
| KPI | Each value across all filtered rows |
| KPI with trend | The latest period, its change from the one before and the line that led to it |
| Text | A card with your own words, to go between the charts of a dashboard |

Waterfall, Donut, Treemap, Funnel and Flow draw the first value. Only Flow takes
a split, in **To**. Stacked area, Treemap, Funnel and Flow need values of zero or
more. A funnel starts with the
highest group; choose **Natural order** to keep the stages as they come.

**Explain** adds what the reader should notice. Its menu lists what the chart
type can draw:

| Option | Does |
| --- | --- |
| Highlight | Brings out the groups or the **Color** values you check, and dims the others |
| Annotation… | Writes a few words over one group, such as *Price change* over a month |
| Target line… | Draws a line at a value to reach, with a name of its own |
| Average line | Marks the average, in Columns, Bars, Lines and Area with a single value |
| Trend line | Draws the straight line closest to the values, or to the points of a Scatter |
| Value labels | Writes the value of every mark that has room |
| Note under the title | Adds a sentence or two on what the chart shows |

Targets, annotations and highlights are listed under the filters, where **×**
removes them. They stay with the chart in dashboards, saved views and exports.
Grouping by another field removes the annotations and highlights, which name
groups of the one before.

Move the cursor over a chart to read it in detail. Charts with a vertical scale
follow the cursor: a card lists every value of the group under it, with the
nearest one in bold, and a line or band marks the group. Slices, flows, points,
bars and cells show their own value, and, where it applies, their share of the
total, the change from the period before and how many rows they come from.

Click the title over the chart to type your own. Clear it to go back to the
automatic one. The pencil of a value names it, for example *Income* instead of
*sum(revenue)*, in the chart, its legend and its exports.

Click the completed orders for Europe (215) to inspect the two orders
behind that total. **Back to chart** returns to the same view. The
original results grid stays unchanged. Hover a mark to see its value and
row count. Values on the axes are shortened (1.2K, 3.4M), and each axis
names its field.

Drag `status` onto **Add filter** and pick `completed`. Visualize now totals
five of the six orders. Add `region` and select `Europe` to keep just two.
Filters apply before aggregation. Choose one exact value per field, including
NULL. Search checks the entire column even when only 100 choices are shown.
Click a filter to change it, **×** to remove it, or **Clear all** to remove
all filters.

**Row count** counts every row. Selecting a field and choosing **count**
counts its non-NULL values. Numeric fields also support sum, average,
minimum, maximum and median. Group dates by day, week, month or year.
Missing periods leave gaps in lines. In a pivot, a dash means no rows
matched, while NULL means the rows had no values to aggregate.

#### Order the groups and keep the top ones

**Natural order** keeps dates in time order and categories as they
come. **Highest first** and **Lowest first** order the groups by the
first value, added across every **Color** series. **Bars** and **Donut**
start with the highest first.

**All groups** draws every group, up to 200. Choose **Top 5**, **10**,
**20** or **50** to keep only the largest groups. The title then reads,
for example, *Top 10 · Sum of revenue by order_id*. With **Lowest first**
it keeps the smallest instead (**Bottom 10**). Top N works on fields with
more than 200 values, such as order or customer IDs: Visualize ranks up
to 100,000 groups and draws the first ones. Table calculations such as
**% of total** then cover only the groups shown. The order and the limit
are saved with the view.

#### Plot two measures against each other

Choose **Scatter** to see whether two values move together, for example
units and revenue for each category. Scatter uses the first value across
and the second up. With a single value it adds the next numeric field.
A third value sets the area of each point, which makes it a bubble chart.
Group names appear beside the points when there are 30 or fewer, and
**Color** draws one set of points per series. Hover a point to see both
values.

#### Compare measures and calculate a new one

To compare two measures, drag a field onto **+ Field** or choose it
from its menu. Each measure has its own aggregation. For example, show
both the sum and the median of `revenue`. Use **×** to remove a measure.

For an example with a formula, keep the `completed` filter, clear the
`region` filter and set **Color** to **None**. Keep **sum(revenue)**.
Choose **+ Calculated field**, name it **Revenue per order**, enter the
expression below and choose **Apply**.

```sql
SUM(revenue) / COUNT(DISTINCT order_id)
```

**Columns** now shows two values for Europe. Revenue totals 215 and averages
107.50 per order. Switch to **Table** to see both figures side by side.
Click the calculated field’s name to edit it.

Formulas support `+`, `-`, `*`, `/`, parentheses, numeric constants and
`SUM`, `AVG`, `MEDIAN`, `MIN`, `MAX`, `COUNT` and `COUNT(DISTINCT field)`.
Use double quotes around column names with spaces. Within an aggregate,
arithmetic runs per row. For example, `SUM(revenue - "unit cost")` adds
the differences for rows with both values. Outside an aggregate, arithmetic
combines group totals. Division by zero returns NULL. Visualize evaluates
formulas locally.

#### Compare groups with table calculations

Use **Show as** beside a measure to calculate across the groups in a
chart or pivot. To keep the original amount beside the result, choose
**Show as → Duplicate measure**, then change **Show as** on the copy.
This also works for row counts and calculated fields.

| Show as | Result |
| --- | --- |
| Value | The original aggregate or formula |
| % of total | The group’s share of the sum of the visible values |
| Running total | The sum through the current group, in display order |
| Rank | The largest value ranks first. Ties share a rank, as in 1, 2, 2, 4 |
| Difference from previous | Current value minus the previous group’s value |
| % change from previous | Difference divided by the absolute previous value, multiplied by 100 |

Filters apply first. Each **Color** series has its own total, ranks
and comparisons. A zero denominator gives NULL. Running totals resume
after gaps. Comparisons need both adjacent values, so the first group
and the group after a missing month have no comparison. Choose **Month**
on a date field to compare consecutive months. On a category field,
previous means the preceding category in display order.

Try **Visualize → View → Open view** on `site/public/examples/orders.csv` and
select `site/public/examples/orders-calculations.kuery.json`. Europe ranks
first with 275 of 580 (47.41%). Order 102 brings cumulative revenue to 195
and is 37.5% below order 101. Click Europe to recalculate all four charts
using its three orders. Click again to restore all six.

**KPI** uses the original measures across all filtered rows. Return to a
grouped chart to resume the calculations. Saved views and dashboard
exports keep the calculations. The CSV stores percentages as numbers
on a 0–100 scale, so a 25% share exports as 25.

#### Join sources visually

Open `orders.csv` and `regions.csv` from `site/public/examples` in the same
window. Start **Visualize** on `orders.csv`, then open **Relationships**.

1. Choose `regions.csv` under **Join with**. You can also use **+ Add file**
   or select a finished SQL or File SQL result from another tab.
2. Drag `region` from the left to `region` on the right, or click one field
   on each side. Visualize suggests the keys when exactly one field name matches.
3. Leave the type at **Left** and choose **Apply join**. The new fields
   appear beside the fields from the orders.
4. Group by `market`, sum `revenue` and filter `status` to `completed`.
   International totals 340 and Domestic totals 180. **View joined rows**
   opens the underlying grid.

You can also open **Visualize → View → Open view** on `orders.csv` and select
`site/public/examples/markets.kuery.json` with both CSV tabs open.

| Join | Rows kept |
| --- | --- |
| Inner | Matching pairs only |
| Left | Matching pairs and every unmatched left row |
| Right | Matching pairs and every unmatched right row |
| Full | Matching pairs and unmatched rows from both sides |

Each relationship matches one pair of keys by equality. NULL keys never
match. Duplicate keys create a row for every matching pair, which can
increase sums. Visualize keeps both keys and appends suffixes such as `_2`
to repeated names. Use **Relationships** again to add another source,
remove the last join or reset all joins. A view can have up to eight joins.

Polars runs the joins locally. Files contribute their full contents and
queries contribute the results already loaded into Kuery. **Refresh from tabs**
uses the current results in the other open tabs without running those queries
again. Reload changed files before refreshing. Visualize applies the preview
limits of 10,000 rows and 64 MiB to the final joined result. Check the row
count above the chart before interpreting totals. Large joins can use
more memory than the preview.

#### Build an interactive dashboard

Choose **Start a dashboard** (later **Add to dashboard**) on a chart. Use **Add chart** to configure another
visualization, then choose **Add chart**. Each chart has its own grouping,
measures and chart type. **KPI** calculates each measure across all filtered
rows, including distinct counts and averages.

A dashboard can hold up to 12 charts. Drag a title onto another chart to move
it. The pencil opens a chart in the editor, and **Update chart** applies your
changes. The **…** of a chart has **Full width** and **Half width**, to arrange
charts in rows, **View rows**, **Rename** and **Remove chart**. Double-click a
title to rename the chart in place. Removing the last chart of
a result takes you back to the single chart editor.

![A Visualize dashboard of orders.csv with key figures, revenue by region, orders by status and a pivot table](screenshots/visualize-dashboard.png)

The charts of a result share its rows, joins and filters. Click a bar, point or
pivot cell to filter the entire dashboard by its group and split. Click
the same mark again to remove that selection. **Shift-click** opens the
underlying rows without changing filters. Click a KPI, or choose **View rows** in the **…** of a chart, to
inspect all rows that match the current filters.

To try it, open `site/public/examples/orders.csv`, choose **Visualize →
Open view** and select `site/public/examples/orders-dashboard.kuery.json`.
The six orders total 580. Click **Europe** to see three orders worth 275,
then **completed** to see two orders worth 215. **Clear all** restores the
six orders.

![The same dashboard filtered to Europe: three orders worth 275, split into completed and refunded](screenshots/visualize-filter.png)

**Save dashboard** stores the charts, order, widths, relationships and
shared filters in one file. **Open view** restores the dashboard.
**View → Import charts…** adds charts from another compatible view or dashboard
and keeps the current data, relationships and shared filters.

#### Dashboards with several queries

In a project, a dashboard can draw from up to 16 queries, on the same
connection or on different ones. Choose **New Dashboard** in the **+** at the
end of the tabs, in the **File** menu, or with the **+** next to **Dashboards**
in the sidebar's Queries view. To add queries to the dashboard of a result,
choose **Queries** over its charts.

A new dashboard starts with **Add query**, and shows **Add chart** once a query
has results. Its other controls appear when there is something for them to act
on: filters with the first chart, **Save** with changes to save. **Queries**
lists the queries; the **…** of each one edits it, runs it, or shows its rows
or its columns. The **…** next to **Add chart** imports charts and exports the
dashboard.

![A dashboard with three queries: monthly orders, sales by customer segment and country, and customers by segment](screenshots/dashboard-queries.png)

**Add query** offers:

- **New query…**: one read-only statement on a connection you pick. It is
  kept in the dashboard.
- **Open tabs**: the SQL and the rows of a query tab.
- **Saved queries**: a file of `.kuery/queries`. The dashboard reads the file
  each time it runs, so changes to the query reach it. Editing its SQL from the
  dashboard keeps a copy there and leaves the file as it is.
- **Combine queries…**: a join of two queries of the dashboard.

To combine two queries, pick both, the field they meet on and which rows to
keep: only those in both, or every row of one side or of both. Kuery writes the
SQL, and you can change it: add a third query, a `WHERE` or a `GROUP BY`. It
runs in Kuery ([Polars SQL](#sql-over-open-files)) over the results the
others returned, so they can come from different servers. It runs again
whenever one of them has new rows. If the two keys differ in type, `CAST` one
of them in its query.

![Combine queries joining orders and customers by customer_id, with the LEFT JOIN that Kuery wrote](screenshots/dashboard-combine.png)

Each chart draws from one query. Pick it next to the chart's settings; its
title in the dashboard says which one it is. A filter applies to every query
that has a field of that name, and charts it does not reach say so. To limit it
to one query, choose the query when you add the filter.

A query returns up to 100,000 rows, 128 MiB and 128 columns. Over that it
fails instead of charting part of the rows: aggregate or filter it in SQL.

`secondary-s` keeps the dashboard in `.kuery/dashboards/`, in a file named
after its title, with the SQL of its queries, the names of their connections
and the filter values, and none of the rows. Commit it to share it with your
team. Open it from **Dashboards** in the sidebar: it opens the connections it
needs and runs its queries. The reload button in its header runs them again. After a restart
to update, an open dashboard waits for you to reload it.

Dashboards with several queries only open from their project: **Open view** and
**Paste view** refuse them, so a file someone sends you never runs SQL on your
connections. Results of data files, and results joined under **Relationships**,
cannot be kept in the project; save those as a view.

#### Save and reopen a view

**Save view** writes a portable JSON file with chart settings, fields,
formulas and filter values. For joins it also records secondary source
names, keys and join types. Review names and filters before sharing the
file. It contains no source rows, file paths, connection details or query text.
Open the secondary sources as tabs in the same window before loading a
joined view, including any file originally added through **+ Add file**.
If two sources of the same kind share a name, close the duplicate first.

Open a compatible result, choose **Visualize → View → Open view** and select the
file. Visualize matches columns by name and recalculates the values using the
current rows. Try `site/public/examples/orders.kuery.json` with
`site/public/examples/orders.csv` to load the comparison above.

The chart uses the result held in memory, including any preview limits.
It supports up to 200 groups and 12 series. With a split, each combination
of split value and measure counts as one series. For composite keys, casts
or aggregation over a full file before charting, use File SQL first.

Reopening **Visualize** returns to the same tab. Rerunning the query
or reloading the file updates the chart. Changes to column names, order or
types reset the fields and filters. Closing the source leaves the last result
in Visualize. Closing Visualize discards unsaved changes.

#### Export and share a chart or dashboard

Open **Export** in Visualize, or the **…** of a dashboard of the project, after
the charts finish updating. The export uses
the current filters, chart order and widths. Preview limits still apply.
The dashboard's title, typed over its charts, heads every export and names
the file; a single chart uses its own title. A small "Made with Kuery" line
closes the page.

- **Offline report (.html)** opens in a browser without Kuery or a network
  connection. Expand a chart under **Aggregated data** to read the exact
  values. Review the labels, filter values and totals before sharing.
- **PNG image** and **SVG image** save the complete layout. Choose SVG
  for a scalable image or a particularly large dashboard.
- **PDF document** paginates the layout as images. Large pivot tables
  repeat the column headings.
- **Aggregated data (.csv)** writes one record per chart, group, split
  and measure. The chart number follows the dashboard order. The
  `state` column distinguishes a numeric value (including zero) from
  `null` and `missing` (no matching rows). To export individual records,
  use the source result grid.

For example, open the orders dashboard above and click **Europe**. The
report shows three orders totaling 275. Click **Europe** again to export
all six orders totaling 580.

To share an editable layout, choose **Export → Copy editable view**.
This copies the same JSON as **Save view**, including formulas and filter
values. Open a compatible result and any secondary sources, then choose
**Visualize → View → Paste view**. Visualize recalculates the charts with
the recipient’s data. Save the resulting view to keep a separate copy.

An agent in [Agent Chat](#charts-from-the-agent) can read the active
Visualize tab and propose a chart or dashboard. Kuery shows it only after you
choose **Show View**.

### Export, history and saved queries

The download icon in the panel (or `secondary-shift-e`, the palette or the editor's
menu) saves the results to a file: the extension picks CSV (RFC 4180), TSV
(tabs and line breaks escaped) or JSON (an array of objects; values as text,
NULL as `null`). Export runs in the background. Available formats and performance depend on the result size.

The sidebar's History lists what ran, newest first, with its connection,
outcome and how long ago. It survives restarts: the last 200 entries of each
project are kept in `history/` in the user config directory, never in the
project folder (the SQL may hold data). "Clear" empties it.

Query tabs save with `secondary-s` into `.kuery/queries/`. The first line of
a saved query, `-- connection: <name>`, records its connection and is not
shown in the editor; opening the file from the sidebar's Queries list opens
that connection first if needed.

The repository is itself a project: `cargo run -p kuery -- .` opens it with
connections to the dev Postgres (which trusts local connections, so no
password is needed) and a couple of saved queries.

## Agent chat

Open a project and click **Agent** at the right of the title bar, choose
**View → Toggle Agent Chat** or press `Cmd+Shift+A` on macOS or
`Ctrl+Shift+A` elsewhere. The command palette
and keymap use `agent.toggle`. Hiding the panel keeps its session alive.

1. Install and sign in to a compatible agent you trust.
   The panel's title is the agent you chat with. Click it to choose another
   of the [agents Kuery finds](#agent-commands). Kuery preselects the
   last one you used, or the first available one. During a chat, choosing
   another agent starts a new **Chat only** session with it. To add or change
   agents, choose **Agent settings…** there; see
   [Agent settings](#agent-settings).
   Then choose how to start. **With Kuery tools** shares the SQL connections
   it names, at the level it shows. Change them first in **Permissions…**.
   **Chat only** shares only what you attach. Either one connects the agent
   and loads its models without sending your draft.
2. Type a question. In a query or File SQL tab, **Attach SQL** adds the
   dialect and the text that **Run** would use to your editable draft.
   Select the exact fragment you want to share first. With no selection,
   review the draft carefully because the editor can fall back to the whole
   script. Remove any sensitive values.
3. Press Enter to send or Shift+Enter for a new line. Sending before you
   connect starts a **Chat only** session with the selected provider. Editing
   the draft while it connects cancels that send. **Stop** asks the agent to
   stop and cancels the query it is running through Kuery on the database.
   **Copy** copies the reply. Review any SQL before running
   it in the editor. **⋯ → Disconnect** stops the agent, even if it is waiting
   for a response, and its query with it. Connecting again starts a fresh
   conversation unless you select **Resume from history**.

### Ask from the editor

These shortcuts open Agent Chat and append to the draft. You can use them
before connecting or in **Chat only**. As with **Attach SQL**, you choose
the content manually. Check the connection name, SQL and values in the
draft before sending. Tool permissions govern what the agent can fetch
on its own.

- Select SQL in a query tab and right-click **Ask Agent**. Choose **Explain**,
  **Optimize**, **Fix** or **Refactor**. With no selection, Kuery uses the
  same SQL as **Run**. You can also find these actions in the command palette
  or bind `agent.explain`, `agent.optimize`, `agent.fix` and `agent.refactor`.
- After a failed run, **Ask about error** attaches the error and the SQL
  that failed, even if you have since edited the query.
- On the **Plan** tab, **Analyze plan** asks about bottlenecks and possible
  indexes using the statement and up to 64 KiB of the displayed plan.
  It uses the existing plan without running the query again.
- Right-click a result and choose **Add Row to Agent Chat**. For a range,
  choose **Start Agent Row Range Here** on the first row, then right-click
  the last and choose **Add Rows … to Agent Chat**. Both endpoints are
  included. A selection can contain up to 100 rows, 128 columns and 64 KiB.
- In the explorer, right-click a table and choose **Generate Query with
  Agent…**. Complete the goal below the column names and types.

### Agent commands

When Agent Chat opens, Kuery looks for these programs. It searches your
PATH, the PATH your login shell sets up, and the folders that installers
for Node.js, Bun and Homebrew use. Kuery starts the agent with the same
PATH, so an agent installed with npm finds `node` even when Kuery was opened
from the Dock. If an agent is missing from the list, install it and choose **Look again**
in [Agent settings](#agent-settings), or enter its full path there under **Advanced**.

| Agent | Kuery runs |
| --- | --- |
| Claude Code | `claude`, through its [adapter](https://github.com/agentclientprotocol/claude-agent-acp) |
| Codex | `codex`, through its [adapter](https://github.com/agentclientprotocol/codex-acp) |
| Gemini CLI | `gemini --acp` |
| GitHub Copilot | `copilot --acp` |
| OpenCode | `opencode acp` |
| Cursor | `cursor-agent acp` |
| Google Antigravity | `agy acp` |
| Kiro CLI | `kiro-cli acp` |
| Qwen Code | `qwen --acp` |
| Devin | `devin acp` |
| Kimi CLI | `kimi acp` |
| Mistral Vibe | `vibe-acp` |

Codex and Claude Code need a small adapter to talk to Kuery. The first time
you connect, Kuery downloads a fixed version of it from npm into its cache
folder and points it at the program you already have, so your own version
and sign-in are used. This needs Node.js (22 or later for Claude Code),
Codex 0.166.0 or later and Claude Code 2.1.327 or later.

Opening the panel only looks for agents. Starting or resuming a chat, choosing
another agent during one, or sending a message can start the agent.

If an agent can't start, the panel says why and offers a way to try again or
to use another agent. Your message stays in the draft. **Technical details**
shows what the agent itself reported. **Repair and retry** downloads the
adapter again. Kuery gives up on an agent that hasn't started after 90 seconds.

Support for client-provided MCP servers, which Kuery tools need, varies:

| Agent | Kuery tools |
| --- | --- |
| [Codex adapter](https://github.com/zed-industries/codex-acp) | Supports client-provided MCP servers. |
| [Claude Code adapter](https://github.com/agentclientprotocol/claude-agent-acp) | Supports client-provided MCP servers when allowed by organizational settings. |
| [Antigravity CLI](https://antigravity.google/docs/cli/acp/) | Not documented. Check the MCP indicator. |
| [OpenCode](https://opencode.ai/docs/cli/acp/) | Supports client-provided MCP servers. |

Hover over the level below the message field to check the MCP status. Chat can work even if the
agent ignores client-provided servers.

Kuery passes the project directory to the agent when connecting. The agent
runs locally with your OS permissions. It can access files independently,
send data to a provider and retain its own history. Kuery keeps the chat in
memory for this window.

### Agent settings

Choose **Agent settings…** in the agent menu or in **⋯**, both in the panel
header. **On this computer** lists the agents Kuery found.

- **Use** makes an agent the one new chats start with.
- **Look again** searches for agents installed since the panel opened.

Open **Advanced** for the rest. The gear on an agent sets a different command
and environment variables for that agent only, one `NAME=value` per line, for
example an API key. **Reset** goes back to what Kuery found. **Not found**
lists the other agents Kuery knows, so you can enter the full path of one it
missed.

Under **Another agent**, choose **Add agent** and enter the name, launch
command, arguments and environment variables. Quote paths that contain spaces.
The agent must support [protocol version 1](https://agentclientprotocol.com/protocol/v1/initialization)
over stdio. Open its gear to change or **Remove** it.

Kuery remembers the last agent you used in every project. Agent settings
live in `settings.toml` in the
[user config directory](configuration.md#file-locations), in plain text, so
keep API keys there only on a computer you trust. Opening a project never
launches an agent.

```toml
[acp]
command = "opencode acp"

[acp.providers."Claude Code"]
env = { ANTHROPIC_API_KEY = "…" }

[[acp.custom]]
name = "My agent"
command = "my-agent --acp"
```

### Models and history

Between messages, use the model, mode and reasoning menus below the
message field. Each menu shows the current value. A menu that is missing is
one the provider does not offer for this session.
The agent confirms changes. If it declines, the chat stays open.

Use **Try again** below the last reply to send your last message
again, with the same context. The agent answers in a new turn and still
remembers the first attempt. Kuery does not undo what that attempt
changed, and asks again before each write.

Each of your messages and each reply has a copy button. Replies support
Markdown. Use **Copy** on a code block to copy just that block. When the
agent shares a task plan, Kuery shows the steps and how many are
complete. Expand a tool call to inspect its input and output. The panel
shows up to 8 KiB of each. Once the agent finishes, more than three calls fold
into one line that counts them and says if any failed. Click it to see them.

To continue an earlier chat, select the same provider and click the clock
in the panel header. Choose **Chat only** or **With Kuery tools**. Choose a conversation for this project folder. **Load more** requests
the next page when available. The agent must support both `session/list`
and `session/load`. If it doesn't, start a new chat.

The agent stores the history and decides which messages to replay. Kuery
keeps the displayed conversation in memory. Changing permissions limits
future calls. The agent may still remember content shared earlier.

### Tool permissions

Open your SQL connections first. In **Chat only → Permissions…**, choose the
connections to share and the level of each one. Click the back arrow, then
**Chat only → Connect with Kuery tools**.

| Level | Structure | Queries | Writes |
| --- | --- | --- | --- |
| **Structure only** | Yes | No | No |
| **Ask before each read** | Yes | You approve each one | No |
| **Read only** (default) | Yes | Yes | No |
| **Write with approval** | Yes | Yes | You approve each one |

- Every connection starts at **Read only**, development included. To let an
  agent request writes, choose **Write with approval**. Production must also
  be unlocked for writes, as in the editor.
- **Structure only** shares schemas, tables, keys, indexes and statistics. It
  also keeps back what your tabs show from that connection: SQL, results,
  plans, history, Visualize tabs and `@` mentions of them. **Attach SQL** still
  works, since you choose that text yourself.
- `explain_query` works from **Ask before each read** up without asking. It
  doesn't run the query, but a plan can show literal values. `explain_analyze`
  runs the query, so it always asks, and **Structure only** refuses it.
- With **Ask before each read**, Kuery shows the whole query, its connection
  and environment. It must fit the dialog: up to 2000 characters and 30 lines.

The level in force is always visible below the message field. Change it there
or in **Permissions…**, even while the agent responds; it applies at once,
without reconnecting. In **Permissions…** you can also share another open
connection with the chat you are in, production included, or stop sharing one.
Lowering a level or stopping sharing cancels the agent's queries that are no
longer allowed and discards their pending approvals. A write you already
approved and that started goes on in its **Agent write** tab. What the agent
already read stays in its conversation.

Kuery remembers the levels of development and staging connections for each
project in your local settings, never in the project file. A saved level it
doesn't recognize counts as **Read only**. Production connections are shared by
hand for one chat, and their level lasts as long.

**Levels cover only Kuery's tools.** The agent runs on your computer with your
system permissions, so it could reach a database by itself, for example with
credentials it finds in a file. For a strong guarantee, connect with a database
user that can only read.

- A new or reconnected database is outside the current chat's permissions,
  even if its name matches a previously shared connection. Share it in
  **Permissions…** to use it in the same chat.
- **Advanced: individual tools** turns off single tools for every connection.
  These choices stay in this window. Disabled tools are hidden from the agent
  and Kuery rejects direct calls to them, whatever the level.
- `read_editor`, `read_results` and `read_tab` also cover File SQL, which has no level.
  Turn them off to keep local file queries and results out of automatic reads.
  **Attach SQL** still lets you share a fragment manually in either chat mode.
- Turning off `read_editor` also disables `propose_edit` and `read_tab`, turning
  off `read_results` also disables `read_tab`, turning off `query_sql` also
  disables `run_tab`, and turning off `read_studio` also disables
  `visualize_query`, `open_studio` and `propose_studio_view`.

### AI SQL completions

Inline suggestions are off by default. To try them, open a database query
tab and **Agent Chat**. In **Permissions**, select the connection and enable
**AI SQL completions for this project**. Its level can be any but
**Structure only**. Keep `read_editor`, `list_schemas`,
`list_tables` and `describe_table` enabled. Choose **Connect with Kuery tools**.
You can also toggle suggestions in the level menu below the message field
while connected.

1. Type `SELECT * ` with a trailing space, then pause at the end of the line.
2. After 750 ms, Kuery can ask the agent for a single line of SQL. The
   local completion menu takes priority while open.
3. Press **Tab** to insert the gray text, or **Esc** to dismiss it. Typing or
   moving the cursor cancels the pending suggestion. **Undo** removes an
   accepted suggestion. Review the SQL before running it.

Kuery automatically sends context from the current statement, the dialect
and up to eight relevant tables with up to 20 column names and types each.
It skips comments and masks literal values recognized by the SQL tokenizer.
Queries and identifiers can still contain sensitive information. Turn the
feature off for sensitive work. The prompt excludes result rows, history
and connection settings.

The first request launches the same agent command in a separate session
with its default model and no Kuery MCP tools. The agent runs with your
permissions, may retain prompts and may charge for usage. Switching to
another shared connection starts a separate session on the next request.
Hiding the chat keeps suggestions active. Turning them off or disconnecting
stops the completion process.

The preference is saved per project in your local settings. **Chat only**,
File SQL and unshared connections keep their usual local completions.
If the agent times out or returns an unusable response, keep typing or
press **Ctrl+Space** for the local menu.

### Context mentions

With **Kuery tools** connected, type `@` in the message or click **@**.
Search by name, or type `@tab`, `@result` or `@table` to find a specific
kind of context. Click a match or use **↑** and **↓** followed by **Enter**.
Enter also picks an exact or unique match. **Esc** dismisses the menu
and keeps the text you typed.

Each pick adds a chip above your message. Click it to preview the snapshot
the agent will receive, or click **×** to remove it. You can attach several
items from different tabs without switching tabs or running any SQL.
Review the values before sending. For example, attach two query results and
ask which customers appear in both samples.

| Mention | What it adds |
| --- | --- |
| `@orders` | The table definition. Search for `@public.orders` to narrow the matches and check the connection name. |
| `@public` | Tables in that schema on the chosen connection. |
| `@tab` | The full text of a chosen SQL or File SQL console, up to 32 KiB. |
| `@result` | A sample from a completed SQL or File SQL grid, with the executed SQL when `read_editor` is enabled and it fits in 32 KiB. |
| `@editor` | The SQL selection, current statement or fallback script. |
| `@results` | A sample of the active result grid. |
| `@plan` | The last database query plan in the active SQL tab. Run Explain first. |
| `@history` | Up to five recent SQL queries from project history matching shared connection names, including failed queries. |
| `@studio` | The fields, row count, a sample of rows and the current chart or dashboard in the active Visualize tab. |

Results reflect the grid's filters. Samples include up to 100 rows and
128 columns within a 64 KiB budget. If the result changes or its tab closes,
remove the chip or pick the result again before sending. Picking the same
console or result again replaces its snapshot. Disconnecting clears the chips.

Table and schema suggestions come from loaded catalogs on shared connections.
They use `describe_table` and `list_tables`. The editor and grid use
`read_editor` and `read_results`, and Visualize uses `read_studio`. The plan and history shortcuts attach data
only when you select them. They add no MCP tools.

### Review SQL edits

Select a query and ask “Use `read_editor` and `propose_edit` to simplify this
query while keeping the same columns.” Kuery checks the original SQL against
your active selection or statement before opening the comparison. You can
also choose **Review edit** on a SQL code block in a reply, in either chat
mode. That compares the block with the active editor at the time you click.

Check the tab name and the removed (−) and added (+) lines. Clear **Include
change** for any blocks you want to leave alone. Choose **Apply selected**
to update the editor or **Reject** to discard the proposal. Kuery checks
that the original tab is active and its text is unchanged. Each side of
the comparison can contain up to 32 KiB.

Applying an edit leaves the SQL unexecuted. Check the combined query before
running it. A single **Undo** restores the previous text.

### Charts from the agent

Connect with Kuery tools and ask for the dashboard: “Build a dashboard of
revenue by region and order status from the shop connection.” The agent
writes a query and runs it with `visualize_query`. Kuery opens its rows in a
query tab and in [Visualize](#build-a-chart-or-pivot-table-in-visualize),
with nothing for you to prepare. At **Ask before each read** you approve the
query first, and at **Structure only** the agent cannot run it. The query is
read-only and loads up to 100,000 rows or 128 MiB. A larger result is
refused, so the agent has to aggregate or filter it in SQL.

To chart what you already have, keep the tab with the result or the local
file active and ask for a dashboard of it: the agent opens Visualize with
`open_studio`. In a Visualize tab, it reads the current state with
`read_studio`. All three give the agent the fields and their kinds, the row
count, a sample of up to 100 rows and the current chart or dashboard in the
saved-view format. Type `@studio` to attach the same snapshot to a message
yourself.

For a dashboard with several queries, ask for them: “Build a dashboard with the
orders of the shop connection and the customers of the CRM, and join them by
customer.” The agent adds each query with `add_dashboard_query`, under the same
levels and approval as `visualize_query`, and joins their results with
`cross_dashboard_queries`, which runs in Kuery and reaches nothing but the rows
already in the dashboard. Use `secondary-s` to keep the dashboard in the project.

The agent answers with `propose_studio_view`. Kuery checks the view against
the tab's fields before asking you, then lists each chart's measures, group
and split, and each filter. Choose **Show View** to replace the current chart
or dashboard, or **Cancel** to keep it. Nothing is saved: use **Save
dashboard** or **Save view** to keep the result. A proposal holds 1 to 12 charts with
filters, formulas and table calculations, in the format of a `.kuery.json`
view.

The agent can read a Visualize tab while the tab it came from is open and,
for a SQL result, while its connection is shared with the chat. A dashboard
with several queries needs every connection behind it shared, and its queries
run since it was opened. A Visualize
tab that joins results from other tabs stays private, because those rows can
come from any connection; joins with data files are allowed. Proposals use
the current fields and cannot add relationships. If the data changes before
you answer, Kuery rejects the view and the agent has to read the tab again.

### Tabs the agent works in

The agent can open queries, tables and diagrams in tabs, and go on working in
the query tabs it opened: change their SQL, run them so that you see every row
in the grid, and close them. Try “Open a query with the orders of last month in
a tab, run it and then narrow it to the ones not yet shipped.”

While the agent answers, a spark marks the tab it last worked in, and the chat
says **Working in** with the tab's title. Click that line to go to the tab. The
agent can work in a tab while you look at another. When it brings a tab to the
front while you are typing in the chat, the keyboard stays in the chat.

Your tabs stay yours. The agent can list, show and read the tabs of shared
connections and local files, but it only changes, runs or closes query tabs it
opened. A tab becomes yours as soon as you edit its SQL, save it or switch it
to a write mode; from then on the agent can only suggest edits for you to
review. Running a tab follows the same checks and
[level](#tool-permissions) as `query_sql` and never writes.

### Kuery tools (MCP)

**Connect with Kuery tools** registers a session-specific stdio server in
the [agent session](https://agentclientprotocol.com/protocol/v1/session-setup).
The agent must support MCP servers supplied by its client. Kuery starts a
local relay with a temporary token. There is no server to install or port
to configure. **MCP pending** changes to **MCP** when the agent connects
to the server. The chat lists what the agent does for each message in plain
words, such as “Read orders and customers from shop”. Click a line to see the
tool it used, the exact SQL, the rest of its input and the answer it got.
**Disconnect** ends access. Hiding the panel keeps the
conversation running.

Each conversation opens a read-only session of its own on every SQL connection
it uses, so a slow agent query never holds up the sidebar or your tabs. Stop,
Disconnect, closing the window or the agent cancelling its request cancels
what that session is running on the database, plans and catalog reads
included. Your own queries keep running. So does a write you approved with
**Run in Transaction**: it stays in its **Agent write** tab for you to cancel,
commit or roll back. Reconnecting or closing the connection also closes the
agent's session on it.

With a shared SQL connection, try “List the tables on the active connection,
describe the orders table and open a query to count orders by month.”

| Tools | Scope |
| --- | --- |
| `list_connections`, `list_schemas`, `list_tables`, `describe_table` | Selected SQL connections in this project. Kuery shares names, dialects, environments, levels and catalog metadata. Connection passwords and URLs stay in Kuery. |
| `list_indexes`, `list_constraints` | Index definitions and sizes when available, plus the constraints reported by the driver. |
| `get_relationships` | Incoming and outgoing foreign keys within a schema, including column pairs and delete rules. |
| `get_table_stats` | Estimated rows, storage and structural counts. A null value means the engine did not provide it. |
| `get_table_ddl` | Native CREATE TABLE text for SQLite and MySQL. PostgreSQL and SQL Server return an approximate reconstruction for reference. |
| `compare_schemas` | Compare objects, columns, constraints and indexes in two shared schemas, 20 names per page. No data rows are read. |
| `propose_migration` | Ask to open a migration script of up to 32 KiB in a new read-only query tab for inspection. |
| `read_editor`, `read_results` | The current selection or statement and a sample of the displayed SQL or File SQL result grid. |
| `propose_edit` | Offer a replacement for the selection or statement for review. Requires `read_editor` and leaves the decision to you. |
| `visualize_query` | Run a single SELECT or WITH query under the same checks and approval as `query_sql`, and open all its rows in a query tab and in Visualize. Requires `read_studio`. |
| `open_studio` | Open Visualize on the completed result or data file in the active tab. Requires `read_studio`. |
| `read_studio` | The active Visualize tab: fields and kinds, row count, a sample of rows and the current chart or dashboard as a saved view. |
| `add_dashboard_query` | Run a query as `visualize_query` does and add its rows to the dashboard in the active Visualize tab, or to a new one. Requires `read_studio`. |
| `cross_dashboard_queries` | Add a query that joins or combines the results of the active dashboard's other queries. It runs in Kuery, not in a database. Requires `read_studio`. |
| `propose_studio_view` | Offer a chart or dashboard for the active Visualize tab. Requires `read_studio`. You choose **Show View** or **Cancel**, and nothing is saved. |
| `open_query`, `open_diagram` | Open a new SQL tab without executing it or show a schema diagram. |
| `open_table` | Show you a table's rows in a tab, after your approval at **Ask before each read**. The agent receives none of them. |
| `list_tabs`, `show_tab` | List the open tabs of shared connections and local files, or bring one to the front. |
| `read_tab` | The whole SQL of an SQL or File SQL tab, up to 32 KiB, and a sample of its last result. Requires `read_editor` and `read_results`. |
| `write_tab`, `close_tab` | Replace the SQL of a query tab the agent opened, without running it, or close a tab it opened. Refused once you changed the tab. The agent never closes Visualize tabs. |
| `run_tab` | Run the SQL of a query tab the agent opened as `query_sql` does, and show all its rows there, up to 100,000 or 128 MiB. Requires `query_sql`. |
| `query_sql` | Run a single SELECT or WITH query through Kuery’s read-only checks, after your approval at **Ask before each read**. The sidebar history records the query. |
| `explain_query` | Estimate a single read-only query plan on PostgreSQL or SQL Server without running the query. |
| `explain_analyze` | Ask to execute one read-only query and return its measured plan. Review the SQL and choose **Run and Measure** or **Cancel**. |
| `request_write` | Ask to run one INSERT, UPDATE or DELETE, only at **Write with approval**. Review the SQL, connection and environment in Kuery. Cancel or choose **Run in Transaction**. |

For example, ask “Compare the public schema on staging with development.
Summarize the differences and propose a migration for staging.” Share both
connections first. The agent can pass `next_after_table` as `after_table`
to continue a comparison. Definition text can vary by dialect and schema.
The comparison covers catalog metadata and excludes view bodies and triggers.
Reconstructed DDL can omit identity and generated expressions, partitioning,
storage options, separate indexes and triggers.

For a migration proposal, choose **Cancel** or **Open Draft**. Opening the
draft leaves the database unchanged. Inspect the SQL and target connection
before deciding whether to save it or switch write modes.

Try “Estimate the plan for my current query and explain the most expensive
step.” Both plan tools accept one read-only SELECT or WITH. A measured plan
executes the query and may put load on the server. The plan can include
literal values. Kuery returns up to 64 KiB of plan text and marks longer
plans as `truncated`.

While answering a message, the agent can read shared connections as far as
[their level](#tool-permissions) allows. The editor and data may contain secrets. Use **Chat
only** for sensitive projects. Query and grid samples include at most
100 rows and 128 columns,
with a 64 KiB budget for column names and values. Check `truncated` before
drawing conclusions from a sample.

Some agents ask for permission before forwarding a tool call. Kuery answers
for you: yes to its own tools when the level allows the call or Kuery itself
will ask you, and no to anything else. Kuery asks before each write.
Production also requires the usual session unlock. Approved writes run in
a new **Agent write** tab. Only you can **Commit** or **Roll Back** there.
Stopping the chat does not undo an approved operation. Check the tab for
its outcome. Use the editor for scripts, schema changes and larger writes.

### Agent Queries

"Show Agent Queries" in the command palette (`agent.queries` in the keymap)
opens a tab with everything agents run on this window's databases through
Kuery's tools: queries, plans, catalog reads and approved writes. Each row
shows its state, how long it has taken, the rows received, the agent, the
connection with its environment, the tool and the SQL. Catalog reads have no
SQL to show, as Kuery chooses their statements. What you attach with `@` and
reads a database is listed too, as yours.

| State | Meaning |
| --- | --- |
| Waiting for approval | Kuery asks you first. Nothing has run. |
| Queued | Waits for the agent's session to open or finish something else. |
| Running | Runs on the database. After five seconds it stands out as long. |
| Cancelling | Kuery asked the database to stop it and waits until it does. |
| Done, Cancelled, Failed, Timed out | How it ended. |

**Cancel** stops that one, without asking, and no other; **Cancel All** stops
all that run or wait their turn. The same **Cancel** is on the running tool
call in the chat. The chat goes on: the agent is told "Cancelled by the user.
Do not retry it without asking." One that ends just before the cancel arrives
counts as done. While any runs, the status bar shows how many, and a click
there opens the tab.

Select a row to read its SQL in full and why it failed, copy it, or open it
in a query tab, which does not run it. An approved write also offers **Show
Write Tab**. Cancelling it is the same as cancelling it in that tab: only you
commit or roll back there. "Done" means the statement ended, not that it was
committed.

The elapsed time counts from when Kuery handed over the first statement, so
it includes the network, and leaves out the wait before it. The rows are those
received, up to 101: one more than the agent gets, to know if there are more.
Neither says how much CPU or memory the server uses; see
[Server activity](#server-activity) for its side. The list keeps the last 200
that finished, in memory only, and is gone when the window closes.

## Commands and shortcuts

Every command lives in one registry (`crates/app/src/commands.rs`) with a
stable id, a title, its default shortcuts and the key context they apply in.
The command palette (`secondary-k` or `secondary-shift-p`) searches them, plus
the tables of the open connections and the recent projects, and runs the same
action a shortcut would.

### Customize the keymap

Change shortcuts in `keymap.toml` in the [user config directory](configuration.md#file-locations).
`KUERY_KEYMAP` overrides the file path.
"Open Keymap File" creates it with every command listed, and "Reload Keymap"
applies changes without restarting:

```toml
[bindings]
"cmd-w" = "tab.close"     # shortcut = command id
"secondary-t" = ""        # an empty command unbinds a default shortcut
```

`secondary` is `cmd` on macOS and `ctrl` elsewhere. By default
`secondary-w` closes the active tab and `secondary-shift-w` the window.

## Writing data

SQL query tabs start read-only. Explicit Write and Full write modes follow the policies described in [Write mode](#write-mode). File SQL stays read-only. For table-tab editing, each change
becomes an `UPDATE`, `INSERT` or `DELETE` generated by `kuery_core::edit`,
addressed by primary key and, for updates, guarded by the values the row had
when it was loaded. The SQL is shown before saving, and all staged changes run
in one transaction that rolls back if any statement does not touch exactly one
row. Views and tables without a primary key are read-only.

## TLS

`sslmode` follows libpq semantics (`disable`, `allow`, `prefer`, `require`,
`verify-ca`, `verify-full`), in a URL or a `key=value` string; the chain is
verified against the system root certificates. Without `sslmode`, a
local database (`localhost`, `127.0.0.1`, `::1` or a Unix socket) connects
without TLS and everything else uses `prefer`. Details in `crates/pg/src/tls.rs`.

The TLS tests need a Postgres with `ssl = on`; if `KUERY_TLS_DATABASE_URL`
is not set, they do nothing:

```bash
docker run -d --rm --name kuery-tls -p 54330:5432 \
  -e POSTGRES_USER=kuery -e POSTGRES_PASSWORD=kuery -e POSTGRES_DB=kuery \
  postgres:16 -c ssl=on \
  -c ssl_cert_file=/etc/ssl/certs/ssl-cert-snakeoil.pem \
  -c ssl_key_file=/etc/ssl/private/ssl-cert-snakeoil.key
KUERY_TLS_DATABASE_URL=postgres://kuery:kuery@localhost:54330/kuery \
  cargo test -p kuery-pg -- --ignored
```

## Fonts and icons

Kuery's application icon is `crates/app/assets/branding/kuery.png` (1024 × 1024,
with transparency). It is embedded in the welcome screen, sets the macOS Dock
icon even during development, and is passed to X11 windows. Windows builds embed
the multi-size `kuery.ico` as resource 1. The matching `kuery.icns` is available
for macOS app bundles. The image was generated with the built-in ImageGen tool;
the complete prompt is recorded in `crates/app/assets/branding/generation.txt`.

The UI uses IBM Plex Sans, and the editor and table use JetBrains Mono, both
licensed under the SIL Open Font License 1.1 (`crates/app/assets/fonts/*/OFL.txt`).
They are embedded in the binary and registered with gpui's text system at
startup. The icons missing from gpui-kit's default set (lock, database, table,
key, link, funnel, sort, trash, code, pencil, refresh, bottom panel) come from Lucide (ISC, `crates/app/assets/icons/LICENSE-LUCIDE`) and are served
by `AppAssets`, which delegates the rest to `gpui_kit::assets::Assets`.

## Crash reports

A panic writes its message and backtrace to `panic.log` in the user config
directory and keeps the latest one in `crash-report.json` next to it
(`crates/app/src/crash_report.rs`). Once the windows of the next start are
open, Kuery asks "Kuery closed unexpectedly. Send a report?" in the active
window; the report file is removed either way, so it is offered once. Only
**Send Report** sends it, to the Sentry project `binaretech/kuery`, as a
fatal `panic` event tagged with the release (`kuery@<version>`), `os` and
`arch`.

Before sending, the message has its home folder (`HOME`, or `USERPROFILE`
on Windows, with either slash and in any case) replaced by `~`, and text in
double quotes (or in single quotes that start a word), the value after
`password`, `passwd`, `pwd`, `secret`, `token`, `api_key`, `apikey`,
`access_key` or `access_token` and `=` or `:`, and everything between `://`
and the last `@` before a space in URLs replaced by `<redacted>`. Text outside
quotes stays, so a value a message prints without quotes is sent as is. The
backtrace keeps its function names, with the home folder replaced. The panic hook's own
frames are dropped, so the trace ends where the panic happened. Sending goes
through the workspace `reqwest`; the `sentry` crate is only used for the
event types and backtrace parsing.

### Log messages in a report

`crates/app/src/diagnostics.rs` is Kuery's log: `diagnostics::info`, `warn`
and `error` print a line to stderr and keep the latest 100 in memory. The
panic hook copies them into the report, and **Send Report** sends them in the
same envelope as Sentry logs, with the event's trace id (so Sentry shows them
on the crash), the `sentry.release` attribute and the OpenTelemetry severity
number. Their messages and text attributes are scrubbed like the panic
message. Nothing is sent without a report the user agreed to send.

Write a log message as a fixed sentence and put what varies in attributes,
named after the OpenTelemetry conventions where one fits:

```rust
crate::diagnostics::error("Connection failed", &[("db.system.name", spec.driver.clone().into())]);
crate::diagnostics::warn("Could not read the saved session", &[("error.type", "Io".into())]);
```

Never log queries, values, hosts, user names or full paths: scrubbing only
catches what it recognizes. `diagnostics::io_error_type` gives an I/O error's
kind (`PermissionDenied`) for `error.type`, without the path. Use `info` for
something that happened, `warn` for a failure Kuery works around and `error`
for one the user will notice.

The DSN is compiled in from `KUERY_SENTRY_DSN` (`option_env!`). The Release
workflow sets it from the repository secret of the same name; builds without
it, or with it empty, never send and drop the report on the next start. To
try it locally, build with `KUERY_SENTRY_DSN=<dsn> cargo build -p kuery`.

Release builds keep their symbol table but not debug info, so reports name
the functions but not file and line yet.

## CI

`.github/workflows/ci.yml` runs `cargo fmt`, `clippy -D warnings` and
`cargo test --workspace` on macOS, Windows and Linux, plus the ignored
`kuery-pg` tests against `postgres:16` (and a second Postgres with TLS) on Linux,
and the ignored `kuery-mongo` tests against the dev compose's MongoDB 7.0
replica set and standalone server (8.0 does not start on the runner's
kernel). A check also keeps `kuery-mongo` on rustls with `ring` alone.
The Rust toolchain is pinned in `rust-toolchain.toml` (gpui uses APIs stabilized after Rust 1.93).

`.github/workflows/release.yml` builds release binaries for Linux (x86_64),
macOS (Apple Silicon and Intel, as an ad-hoc signed `Kuery.app`) and Windows
(x86_64), with the `KUERY_SENTRY_DSN` secret compiled in for crash reports
(see [Crash reports](#crash-reports)). When a push to `main` carries a `[workspace.package] version` with
no `vX.Y.Z` tag yet, it tags that version and publishes the binaries as a
GitHub release with a `SHA256SUMS` file, in the same run (a tag pushed with
the workflow's token starts no other run). A `v*` tag pushed by hand is
released too, if it matches the `Cargo.toml` version. Running the workflow by
hand from a branch (Actions → Release → Run workflow) only builds the
archives and keeps them as workflow artifacts.

The version comes from release-plz (`release-plz.toml`): running the Release
PR workflow by hand from `main` (`.github/workflows/release-pr.yml`) opens a
release pull request, or updates the open one, that raises the version from
the conventional commits since the last tag (`feat:` minor, other commits
patch, `!` or `BREAKING CHANGE` major, or minor until 1.0) and adds them to `CHANGELOG.md`.
Merging it releases that version; wait for that Release run to tag it before
running Release PR again, or it proposes the same version. If a release fails after its tag was
pushed, later pushes skip it (the tag exists): re-run the failed jobs, or run
the Release workflow by hand from the tag.
