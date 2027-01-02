<p align="center">
  <img src="crates/app/assets/branding/kuery.png" alt="Kuery logo" width="120" height="120">
</p>

<h1 align="center">Kuery</h1>

<p align="center">
  <strong>A native workspace for databases, SQL and local data exploration.</strong><br>
  Browse databases. Query files. Understand your results.
</p>

<p align="center">
  <a href="https://binaretech.github.io/kuery/">Website</a> ·
  <a href="https://binaretech.github.io/kuery/docs/">Documentation</a> ·
  <a href="#features">Features</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="docs/guide.md">User &amp; development guide</a> ·
  <a href="https://github.com/Binaretech/kuery/releases/latest">Download</a>
</p>

Kuery brings database administration and file analytics into one desktop app.
Work with PostgreSQL, MySQL, MariaDB, SQL Server, SQLite, Redis and MongoDB, or open CSV,
JSON and Parquet files without a database connection. The same results grid and Visualize
views help you move from a query to an explanation of the data.

Built in Rust with [GPUI Kit](https://crates.io/crates/gpui-kit),
[Apache Arrow](https://arrow.apache.org/) results and
[Polars](https://pola.rs/) for local file queries. Desktop targets are macOS,
Windows and Linux.

> **Project status:** early prototype under active development. The features
> below describe the current source tree. [Release builds](https://github.com/Binaretech/kuery/releases/latest)
> may lag behind recent changes and update themselves once installed; file SQL
> is currently a temporary, read-only workspace.

![Kuery querying local sales data with SQL and displaying the grouped results](docs/screenshots/file-sql.jpg)

## Features

| Area | What you can do |
| --- | --- |
| **SQL workspace** | Open multiple query tabs; use syntax highlighting, table/column completion and formatting; run a selection or the statement under the cursor. Database queries also support scripts, cancellation, timeouts and an output log. |
| **[Agent chat](docs/guide.md#agent-chat)** | Choose an agent and the connections and MCP tools to share. Attach tables, results or plans with `@`. Follow each action in plain words, with its SQL one click away, and see which tab the agent is in: it works in tabs of its own. Review SQL edits block by block. Approve each write and review it before committing. |
| **Database explorer** | Browse connections, schemas, tables, views and driver-supported routines, triggers and types. Filter, sort and page table data on the server; inspect columns, keys, indexes and definitions. |
| **Local files** | Open CSV/TSV, JSON arrays, JSONL/NDJSON and Parquet. Inspect native/inferred types, adjust CSV options and distinguish a complete file from a limited preview. |
| **SQL over files** | Use Polars SQL for SELECT, WITH, filters, aggregations, unions and joins across the files registered in a File SQL tab. Queries read complete inputs; the grid limits the displayed output. |
| **Visualize** | Explore missing values, distinct values, distributions, percentiles, categories and timelines. Compare groups with box plots, cross tabs, time breakdowns and numeric correlations. Analysis runs when requested. |
| **[Dashboards](docs/guide.md#dashboards-with-several-queries)** | Put several queries in one dashboard, on the same connection or on different ones, with filters shared between them. Join their results inside Kuery, even across servers. A dashboard is saved in the project with its SQL and none of the rows, and runs its queries again when opened. |
| **Query plans** | Explore supported EXPLAIN output as a tree or graph, inspect step details and compare plans. PostgreSQL plans include timing, row-estimate comparisons and insights. |
| **Schema diagrams** | Explore tables and foreign keys with crow's-foot relationships, keys-only views and saved card positions. |
| **Controlled writes** | Start in read-only mode. Use explicit SQL write modes, transaction commit/rollback and impact previews where supported. Table edits are staged and checked before saving. Environment policies govern development, staging and production. |
| **MongoDB tools** | Browse databases and collections, page through documents with a filter bar, see their sampled schema, indexes and plans, and run mongosh's commands in a console that reads them without evaluating JavaScript. Edit documents with a typed diff, query with read-only SQL translated to the `aggregate` it runs, and watch or stop running operations. |
| **Redis tools** | Browse keys with SCAN, inspect strings/JSON, hashes, lists, sets, sorted sets and streams, and run commands in a dedicated console. Writes use explicit environment-aware controls. |
| **Projects & navigation** | Keep connection definitions, saved SQL, dashboards and diagram positions in a folder-based project. Use recent projects, the command palette, contextual menus, history and configurable shortcuts. |
| **Connectivity** | Use driver-specific TLS settings and OpenSSH tunnels. Connection passwords are stored in the operating system's credential store rather than the project file. |
| **Result workflows** | Copy cells and rows as text, TSV or JSON. Export database SQL query results to CSV, TSV or JSON. File SQL results currently use the shared grid's copy menus. |
| **Updates** | Release builds check for a newer release at startup and every six hours, download and verify it in the background, and offer to restart into it. The status bar's right corner shows the running version (`Version: 0.3.2`) or the update's progress: `Checking for updates`, `New update available`, `Downloading updates`, then `Restart to update` (click it to restart). Check by hand with **Check for Updates…**; turn the automatic check off with **Toggle Automatic Update Checks**. |

## Screenshots

Current captures use synthetic commerce data. They show the actual UI and
results, with no customer data or credentials.

### Query files with SQL

Join local sources and aggregate complete inputs with Polars. The editor lists
registered table names; the result panel reports the output row count and run
time. The opening image shows this workflow.

### Explore the source data

Read a file in the same virtualized grid used for SQL results. Switch between
Data and Columns, or open it in Visualize; change read options and reload when needed.

![CSV file opened in Kuery with typed columns, a complete-file row count and read controls](docs/screenshots/file-data.jpg)

### Understand the result with Visualize

Visualize opens on every column at once (nulls, distinct values, range and
distribution) under a line that names what stands out: constant and mostly
empty columns, outliers, repeated rows, values off their format, columns that
move together. It works on the rows held by the current result.

![Kuery Profile listing every column of an orders file with its nulls, distinct values and distribution, under a line naming what stands out](docs/screenshots/file-profile.jpg)

Open a column for its histogram and percentiles; click a bar to see its rows
in its grid, or **Chart** to start a chart from the column.

![Kuery Profile showing the histogram, quartiles and percentiles of a revenue column with its outliers left out](docs/screenshots/profile-column.jpg)

Correlations compares every two numeric columns; a pair opens its scatter
plot.

![Kuery Profile listing the strongest correlations between numeric columns over a grid of every pair](docs/screenshots/profile-correlations.jpg)

**Chart** builds charts by dragging fields onto Group by, Values and Color:
columns, ranked bars, stacked and 100% stacked columns, columns with lines,
lines, area, waterfall, donut, treemap, funnel, flows, scatter and bubbles,
values against a target, histograms, box plots, a pivot table with totals, and
KPIs with their trend. Highlight a group, annotate a date, draw a target or add a
note to tell what the data says. Order the groups by value, keep the Top or Bottom N
(even across thousands of values), and click any mark to see its rows. Charts
combine into a dashboard that filters together and saves as a view.

### Build a dashboard from several queries

Choose **New Dashboard** in the **+** at the end of the tabs and add new
queries, saved ones or those of open tabs, from any SQL connection of the
project. Each chart draws from one of them. Here orders and customers live in
two databases, and the charts by segment and country use both.

![A Kuery dashboard with three queries: monthly orders, sales by customer segment and country, and customers by segment](docs/screenshots/dashboard-queries.png)

**Combine queries…** joins two of them by a field. Kuery writes the SQL, which
you can edit, and runs it over their results.

![Combine queries joining orders and customers by customer_id, with the LEFT JOIN that Kuery wrote](docs/screenshots/dashboard-combine.png)

### Browse a database

Local files and database connections share the same project workspace. Browse
a SQLite database alongside your file tabs, with server-side browsing controls
and access to the table definition.

![A SQLite orders table open in Kuery's database browser](docs/screenshots/database-browser.jpg)

For additional views, see the [query plan](docs/screenshots/plan-tree.png),
[schema-related workflows](docs/guide.md#diagrams),
[write review](docs/screenshots/write-review.png) and
[Redis console](docs/screenshots/redis-console.png).

## Supported sources

| Source | Browsing | Querying | Notes |
| --- | --- | --- | --- |
| **PostgreSQL** | Schemas, tables, views, routines, triggers, enums and definitions | SQL editor, read-only reads, explicit write modes | Streaming results, plan inspection, TLS and SSH. |
| **MySQL / MariaDB** | Databases presented as schemas, tables, views and routines | SQL editor, read-only reads, explicit write modes | DDL that commits implicitly is refused wherever rollback is promised. |
| **SQL Server** | Databases, schemas, tables, views and routines | SQL editor with `GO` batches, read-only reads, explicit write modes | Query plans and server activity. SQL Server logins only; see the guide for the read-only guarantee. |
| **SQLite** | Local database files, tables, views and definitions | SQL editor, query-only reads, explicit write modes | Existing files only; missing paths do not create an empty database. |
| **Redis** | Standalone databases and keys, including streams | Dedicated command console | Read-only by default. Redis writes apply immediately and cannot be rolled back. |
| **MongoDB** | Databases, collections, views and indexes; documents a page at a time | mongosh's commands (parsed, never evaluated) and [read-only SQL](docs/sql-for-documents.md) | Atlas, DocumentDB, Cosmos DB and FerretDB through the same driver. MongoDB has no read-only session: Kuery refuses writes itself; connect with a `read` user for a guarantee. |
| **CSV / TSV** | File preview, inferred schema and Visualize | Polars SQL | Comma, semicolon or tab; header and NULL options. |
| **JSON / JSONL / NDJSON** | Object records, inferred schema and Visualize | Polars SQL | JSON is an array of objects; JSONL/NDJSON has one object per nonblank line. |
| **Parquet** | File preview, native schema and Visualize | Polars SQL | Preserves native schema metadata; nested and binary values have readable representations. |

Database SQL uses the selected database's dialect. File SQL uses Polars SQL;
SQL features and functions are not interchangeable across engines.

## Getting started

[Run your first SQL query](docs/quickstart.md) with a six-row CSV and check the results without a database.
See the [configuration reference](docs/configuration.md) for app preferences,
keyboard shortcuts and project connection settings.

### Install a release

Download the build for your platform from the
[website](https://binaretech.github.io/kuery/#download) or the
[latest release](https://github.com/Binaretech/kuery/releases/latest):

| Platform | File | Install |
| --- | --- | --- |
| **macOS** (Apple Silicon and Intel) | `kuery-<version>-universal-apple-darwin.dmg` | Open the disk image and drag Kuery onto Applications. A `.zip` of the app is also published. |
| **Windows** x64 | `kuery-<version>-x86_64-pc-windows-msvc.zip` | Unzip it and run `kuery.exe`. |
| **Linux** x86_64 (glibc) | `kuery-<version>-x86_64-unknown-linux-gnu.tar.gz` | Extract it and run `./kuery`. |

Each release lists the archives' SHA-256 checksums in `SHA256SUMS`. Once
installed, Kuery updates itself: it only installs archives whose checksum and
minisign signature match the release's `latest.json`. The automatic check can
also be turned off in [the `settings.toml` file](docs/configuration.md#app-preferences).

```toml
[updates]
check_automatically = false
```

If Kuery closes unexpectedly, the next start asks whether to send a crash
report. Nothing is sent unless you choose **Send Report**. The report holds
the error message and where in Kuery's code it happened, Kuery's last log
messages (such as "Connection opened" with the database type, never its host,
name or queries), with the version and platform; text in quotes (where error messages put queries and values),
passwords, credentials in connection URLs and your home folder are taken out
first. Choosing **Don't Send** discards it. The
details also stay in `panic.log` in the user config directory, for a bug
report. Builds made from source never send reports.

### Open files and folders from the terminal

```bash
kuery ~/projects/shop             # open a folder as a project
kuery orders.csv events.parquet   # open data files in tabs
kuery --help
```

`kuery [PATH...]` opens each folder as a project and each CSV, TSV, JSON,
JSONL/NDJSON or Parquet file in a read-only tab. A data file goes to the
project the same command opened, else the active project window; with no
project window open it gets a window of its own. When Kuery is already
running, the command hands the paths to it and returns; otherwise it starts
Kuery. A missing path or an unsupported file prints an error and exits with
status 1.

| Platform | Getting `kuery` on your PATH |
| --- | --- |
| **macOS** | Run **Install kuery Command** from the Kuery menu or the command palette. It links `/usr/local/bin/kuery` to the app, asking for an administrator password if that folder needs one. Move Kuery to Applications first. |
| **Windows** | Add the folder holding `kuery.exe` to `PATH`. |
| **Linux** | Put the extracted `kuery` in a folder on `PATH`, such as `~/.local/bin`. |

### Run from source

Install the toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml) and
the native build dependencies for your platform. Then:

```bash
git clone https://github.com/Binaretech/kuery.git
cd kuery
cargo run --locked -p kuery
```

The welcome window lets you open a folder or create a project. To open a
project or data file directly:

```bash
cargo run --locked -p kuery -- /path/to/project
```

A development build hands paths only to another development build, never to
an installed Kuery.

On Linux, the current CI build installs:

```bash
sudo apt-get install pkg-config libfontconfig-dev libfreetype-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libx11-xcb-dev libxcb1-dev libvulkan-dev
```

macOS builds need Xcode Command Line Tools; Windows builds use the MSVC
toolchain and its C++ build tools. See the
[development guide](docs/guide.md#development) and
[CI configuration](.github/workflows/ci.yml) for the repository's build setup.

When the checkout lives on an external drive, keep build artifacts on an
internal drive by setting `CARGO_TARGET_DIR`. For example, on macOS:

```bash
export CARGO_TARGET_DIR=/private/tmp/kuery-target
cargo run --locked -p kuery
```

### Explore a local file

1. Open a project folder.
2. Choose **File → Open Data File…**, or press **⌘⇧O** on macOS / **Ctrl+Shift+O** elsewhere.
3. Inspect **Data** or **Columns**, or open **Visualize**. Use **Read options** for CSV settings and preview limits.
4. Open other files if you want to join them, then choose **Query files**.
5. Use the table names listed above the SQL editor. Run with **⌘↵** / **Ctrl+Enter**.

For an opened `orders.csv`, for example:

```sql
SELECT region,
       COUNT(*) AS orders,
       ROUND(SUM(revenue), 2) AS revenue
FROM orders
WHERE status = 'completed'
GROUP BY region
ORDER BY revenue DESC;
```

Each File SQL tab captures the successfully opened sources and their applied
read options when created. Open a new SQL tab to include additional files or
changed options. If a file changes on disk, reload its file tab before opening
a new SQL tab.

### Connect to a database

Use **New Connection…** or the explorer's **+** button. Pick a driver, provide
its connection details and use **Test Connection** before saving. SQLite asks
for a file path; network drivers offer their own TLS settings and optional SSH
tunneling. Saved connection definitions belong to the project; passwords go
to the system credential store.

A project is a regular folder with a small `.kuery/` directory:

```text
my-project/
└── .kuery/
    ├── project.toml      # Project and connection definitions; no passwords
    ├── queries/          # Saved database SQL queries
    ├── dashboards/       # Dashboards, with the queries each one runs
    └── diagrams/         # Diagram positions
```

A MongoDB connection also takes a pasted `mongodb://` or `mongodb+srv://`
connection string in its host field, which fills the form and moves the
password to the credential store; see the [MongoDB guide](docs/guide.md#mongodb).

The sample database stack is optional. The
[development guide](docs/guide.md#development) covers the seeded PostgreSQL,
MySQL, SQL Server, Redis, MongoDB, SQLite and SSH examples.

## Shortcuts

`⌘` on macOS corresponds to `Ctrl` on Windows and Linux for the `secondary`
modifier used by Kuery's keymap.

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Command palette | ⌘K or ⌘⇧P | Ctrl+K or Ctrl+Shift+P |
| Open project | ⌘O | Ctrl+O |
| Open data file | ⌘⇧O | Ctrl+Shift+O |
| Run statement or selection | ⌘↵ | Ctrl+Enter |
| Insert a newline in the SQL editor | ⌘⇧↵ | Ctrl+Shift+Enter |
| Format SQL | ⌘⇧F | Ctrl+Shift+F |
| Cancel query | ⌘. | Ctrl+. |
| Save a database SQL query or a dashboard | ⌘S | Ctrl+S |
| Close tab | ⌘W | Ctrl+W |
| Toggle sidebar | ⌘B | Ctrl+B |
| Toggle agent chat | ⌘⇧A | Ctrl+Shift+A |

Shortcuts are configurable in `keymap.toml`. Open it from the command palette
with **Open Keymap File**, then apply edits with **Reload Keymap**.
[Keymap reference →](docs/guide.md#commands-and-shortcuts)

## Scope and current limitations

- **Preview versus query:** file previews default to 10,000 input rows
  (configurable up to 100,000). File SQL queries read complete inputs and
  display up to 10,000 output rows within a 64 MiB text-buffer budget.
- **Memory:** display limits do not cap Polars' working memory. CSV and
  Parquet use lazy scans; JSON and JSONL are fully loaded and validated for
  SQL. CSV float inference receives an additional precision check before SQL.
- **JSON:** regular JSON documents are limited to 32 MiB; JSONL/NDJSON has a
  32 MiB limit per record and, for File SQL, 256 MiB per file. Schema conflicts and unsupported integer ranges
  produce errors rather than silently discarding values.
- **Statistics:** Visualize analyzes the current displayed result. Numeric
  statistics use f64; temporal grouping reads timestamp hours as written.
- **Dashboards:** up to 16 queries, each returning up to 100,000 rows,
  128 MiB and 128 columns; over that a query fails instead of charting part of
  its rows. Results of data files cannot be kept in a project dashboard.
- **File SQL lifecycle:** tabs are temporary and read-only. One statement runs
  at a time; file-path table functions and writes are disabled. Closing a
  source preview does not remove bindings already captured by a SQL tab.
- **Cancellation:** file reads and queries share two worker slots. Cancelling
  discards the result; an active Polars worker may continue until it finishes.
- **Writes:** database capabilities differ. Read the
  [write-mode guide](docs/guide.md#write-mode) before using explicit write modes.
  Redis changes have no rollback. MongoDB scripts apply as they run, all or
  nothing only where the server has transactions; through SSH, Kuery reaches
  a single member.

## Architecture

Kuery keeps UI code, shared result handling and data engines separate. Database
adapters implement a shared session contract; Polars stays behind the file
crate and returns the same result representation consumed by the grid and
Visualize.

| Crate | Responsibility |
| --- | --- |
| [`kuery`](crates/app) | Desktop UI, editors, explorer, grids, charts, projects and command routing. |
| [`kuery-core`](crates/core) | Arrow-backed results, SQL analysis, session policies, catalog models, statistics and comparisons. |
| [`kuery-pg`](crates/pg) | PostgreSQL adapter, catalog, TLS, streaming and cancellation. |
| [`kuery-mysql`](crates/mysql) | MySQL/MariaDB adapter and database-specific behavior. |
| [`kuery-mssql`](crates/mssql) | SQL Server adapter and database-specific behavior. |
| [`kuery-sqlite`](crates/sqlite) | SQLite adapter and local database access. |
| [`kuery-redis`](crates/redis) | Redis runtime, key browsing, value handling and console commands. |
| [`kuery-mongo`](crates/mongo) | MongoDB driver: connection strings, the mongosh command parser and classifier, the read-only guard, and the SQL translator. |
| [`kuery-files`](crates/files) | Polars readers, schema metadata, bounded previews and read-only file SQL. |
| [`kuery-update`](crates/update) | Release checks, verified downloads and in-place installs for the in-app updater, with no UI dependencies. |

See the [driver architecture](docs/guide.md#drivers) for adapter responsibilities
and the shared conformance tests.

## Development and contributions

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request: first-time
contributors sign the [Contributor License Agreement](CLA.md). Start with the
[user and development guide](docs/guide.md). For a source change,
run the checks appropriate to its scope; the repository's standard checks are:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Tests marked `ignored` require the development databases or SSH bastion; they
are separate from the default suite. CI is configured for macOS, Windows and
Linux, with additional database integration jobs. The
[release workflow](.github/workflows/release.yml) packages Linux x86_64,
macOS and Windows x86_64 builds for tagged releases. The macOS build is a
single universal app (Apple Silicon and Intel, merged with `lipo`), shipped as
a `.dmg` installer and a `.zip`.

The macOS app and disk image are signed with a Developer ID certificate, notarized and stapled
when these repository secrets are set; without them it gets an ad-hoc signature
and macOS blocks it until it is allowed in System Settings → Privacy & Security
→ Open Anyway:

| Secret | Value |
|---|---|
| `MACOS_CERTIFICATE` | The "Developer ID Application" certificate and its private key exported as `.p12`, base64-encoded (`base64 -i cert.p12`) |
| `MACOS_CERTIFICATE_PASSWORD` | The password chosen when exporting the `.p12` |
| `APPLE_API_KEY` | An App Store Connect API key (`AuthKey_XXXX.p8`, "Developer" access), base64-encoded |
| `APPLE_API_KEY_ID` | That key's ID |
| `APPLE_API_ISSUER_ID` | The issuer ID shown above the keys in App Store Connect → Users and Access → Integrations |

Each release also publishes `latest.json`, which the in-app updater reads from
the latest release, and a minisign signature (`.minisig`) for every archive it
installs. The app only installs archives signed by the key whose public half is
[`crates/app/assets/update.pub`](crates/app/assets/update.pub); the release
workflow checks its signatures against that file. The secret half is the
`UPDATE_SIGNING_KEY` repository secret (the passwordless minisign secret key
file's contents). Keep a backup of it: without it, no update can be signed for
the apps already installed.

Releases are versioned from the commit messages, which follow
[Conventional Commits](https://www.conventionalcommits.org). To release, run
the [Release PR workflow](.github/workflows/release-pr.yml) from `main`
(Actions → Release PR → Run workflow): [release-plz](https://release-plz.dev)
(configured in [`release-plz.toml`](release-plz.toml)) opens a "chore: release
X.Y.Z" pull request, or updates the open one; after a release, wait for its
Release run to tag it first. Since the last `vX.Y.Z` tag, a `feat:` commit
raises the minor version, `fix:` and the rest the patch, and a `!` or
`BREAKING CHANGE` the major (the minor until 1.0); the pull request bumps
`[workspace.package] version` in `Cargo.toml` and `Cargo.lock` and adds the
commits to [`CHANGELOG.md`](CHANGELOG.md).
Merging it makes the [Release workflow](.github/workflows/release.yml) tag
`vX.Y.Z` and publish it; any version merged into `main` that has no tag yet is
released the same way. A `v*` tag pushed by hand must match the `Cargo.toml`
version. Opening the pull request needs "Allow GitHub Actions to create and
approve pull requests" (Settings → Actions → General).

### Website

The [website](https://binaretech.github.io/kuery/) is a static Astro project
in [`site/`](site). With Node.js 24 and npm installed, run these commands
from the repository root for local development.

```bash
npm ci --prefix site
npm run dev --prefix site
```

Open `http://localhost:4321/kuery/`. Local development links to the latest
release on GitHub. To preview a specific tag offline, run the following
commands and open `http://localhost:8000/kuery/`.

```bash
.github/scripts/build-site.sh /tmp/kuery-site/kuery v0.7.0
python3 -m http.server 8000 --directory /tmp/kuery-site
```

The [Pages workflow](.github/workflows/pages.yml) runs
[`build-site.sh`](.github/scripts/build-site.sh) without a tag. It fetches the
latest release and contributors from GitHub. Astro validates the download
filenames, renders the page and copies full-size images from `docs/screenshots`
into the static output. Only `_site/` is deployed. Changes to the site on
`main` and new releases trigger deployment. A weekly build refreshes the
contributors list.

The [documentation](https://binaretech.github.io/kuery/docs/) uses
[`docs/quickstart.md`](docs/quickstart.md), [`docs/guide.md`](docs/guide.md),
[`docs/configuration.md`](docs/configuration.md),
[`docs/sql-for-documents.md`](docs/sql-for-documents.md) and sections of this
README. Edit the Markdown at its source. When adding or renaming guide
headings, update the chapter list in [`site/src/docs.ts`](site/src/docs.ts).
Astro builds the pages and search index together.

### Reporting bugs

Include the platform, build/commit, steps to reproduce and a small synthetic
dataset or query where possible. Remove credentials and private data from
screenshots and sample files.

## License

Copyright (C) 2026 Ángel Afonso, Hector Zurga and the Kuery contributors.

Kuery is free software: you can redistribute it and/or modify it under the
terms of the [GNU General Public License, version 3](LICENSE) (GPL-3.0-only).
It is distributed in the hope that it will be useful, but WITHOUT ANY
WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR
A PARTICULAR PURPOSE. See the license for details.

The license applies to every version of Kuery since the first commit,
including source and releases published before this file was added.

## Branding and acknowledgements

The logo above is the same [Kuery application icon](crates/app/assets/branding/kuery.png)
embedded in the desktop app. Platform icon files and its generation record
live in [assets/branding](crates/app/assets/branding).

Kuery bundles **IBM Plex Sans** and **JetBrains Mono** under the SIL Open Font
License 1.1, plus **Lucide** icons under the ISC license. Their notices are
included alongside the [fonts](crates/app/assets/fonts) and
[icons](crates/app/assets/icons/LICENSE-LUCIDE).
