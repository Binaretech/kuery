# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.13.0](https://github.com/Binaretech/kuery/compare/v0.12.0...v0.13.0) - 2026-12-31

### Added

- *(app)* start agent chats with or without your databases, and read them with less clutter
- *(app)* try the last message to the agent again
- *(app)* copy the messages you send to the agent
- *(app)* share connections with the agent, or stop, during a chat
- *(app)* give dashboards one header with only the controls that apply

### Fixed

- *(app)* wrap the chart toolbar in narrow windows

### Other

- Merge branch 'feat/copy-own-messages' into feat/agent-panel-redesign
- Merge remote-tracking branch 'origin/feat/copy-own-messages' into feat/agent-panel-redesign

## [0.12.0](https://github.com/Binaretech/kuery/compare/v0.11.0...v0.12.0) - 2026-12-29

### Added

- *(app)* choose between a query and a dashboard when opening a new tab
- *(app)* let agents add queries to a dashboard and cross their results
- *(app)* build dashboards from several queries, joined across connections
- *(app)* let agents work in their own tabs, and mark the tab they are in
- *(app)* say in plain words what the agent does, once per action
- *(app)* let agents open Visualize and build a dashboard from a chat request

### Changed

- *(app)* cut comments that repeat the code

### Fixed

- *(app)* say plainly what dashboard queries, filters and empty details are
- *(app)* make text on blue buttons and in the list of queries easier to read
- *(app)* reach every button, tab and list with the keyboard and show where the focus is
- *(app)* keep the colors and names of a donut's legend in narrow charts
- *(app)* stop cutting off the bottom of letters in dashboard titles

## [0.11.0](https://github.com/Binaretech/kuery/compare/v0.10.1...v0.11.0) - 2026-12-28

### Added

- *(app)* [**breaking**] set what agents may do on each connection, read only by default
- *(app)* see and cancel the queries agents run on your databases
- *(app)* redesign agent chat and mention any open SQL tab or result

### Fixed

- *(app)* stop the agent's query on the database when you stop the agent
- *(app)* connect to the installed Codex and Claude Code and explain agent errors
- *(core)* cancel abandoned catalog reads without stopping other queries

## [0.10.1](https://github.com/Binaretech/kuery/compare/v0.10.0...v0.10.1) - 2026-12-26

### Performance

- *(app)* use less processor while a query runs

## [0.10.0](https://github.com/Binaretech/kuery/compare/v0.9.0...v0.10.0) - 2026-12-14

### Added

- *(app)* find installed ACP agents so connecting needs no typed command
- *(app)* let the agent read Visualize and propose charts and dashboards
- watch and stop running MongoDB operations
- query MongoDB with read-only SQL and see the native query it runs
- show MongoDB schemas, indexes and query plans
- edit, insert and delete MongoDB documents with review
- write to MongoDB from the console with review and audit
- query MongoDB in a console with completion
- connect to MongoDB and browse its databases and collections

### Changed

- *(mongo)* keep one check for database names and plain names

### Fixed

- *(mongo)* refuse SQL numbers too large for a Double
- *(mongo)* keep a script's transaction when a read in it stops early
- *(mongo)* refuse a pasted connection string whose password holds a bare ?

## [0.9.0](https://github.com/Binaretech/kuery/compare/v0.8.0...v0.9.0) - 2026-12-14

### Added

- build charts, pivot tables and dashboards in Visualize
- *(app)* suggest SQL inline from the connected ACP agent
- watch and stop running MongoDB operations
- query MongoDB with read-only SQL and see the native query it runs
- show MongoDB schemas, indexes and query plans
- edit, insert and delete MongoDB documents with review
- write to MongoDB from the console with review and audit
- query MongoDB in a console with completion
- connect to MongoDB and browse its databases and collections

### Changed

- *(mongo)* keep one check for database names and plain names

### Fixed

- *(mongo)* refuse SQL numbers too large for a Double
- *(mongo)* keep a script's transaction when a read in it stops early
- *(mongo)* refuse a pasted connection string whose password holds a bare ?

### Other

- *(app)* upgrade gpui-kit to 1.0.0

## [0.8.0](https://github.com/Binaretech/kuery/compare/v0.7.0...v0.8.0) - 2026-12-13

### Added

- *(app)* inspect tables, compare schemas and review migration drafts with MCP
- *(app)* ask agents about SQL, errors, plans and selected rows from the editor
- *(app)* attach SQL context, review edits and follow ACP agent activity
- *(app)* choose ACP models, resume chats and control access to SQL tools
- *(app)* chat with ACP agents and use Kuery’s SQL tools over MCP
- watch and stop running MongoDB operations
- query MongoDB with read-only SQL and see the native query it runs
- show MongoDB schemas, indexes and query plans
- edit, insert and delete MongoDB documents with review
- write to MongoDB from the console with review and audit
- query MongoDB in a console with completion
- connect to MongoDB and browse its databases and collections

### Changed

- *(mongo)* keep one check for database names and plain names

### Fixed

- *(mongo)* refuse SQL numbers too large for a Double
- *(mongo)* keep a script's transaction when a read in it stops early
- *(mongo)* refuse a pasted connection string whose password holds a bare ?

## [0.7.0](https://github.com/Binaretech/kuery/compare/v0.6.0...v0.7.0) - 2026-11-26

### Added

- query results in File SQL, expand profiling charts, and reconnect dropped connections
- watch and stop running MongoDB operations
- query MongoDB with read-only SQL and see the native query it runs
- show MongoDB schemas, indexes and query plans
- edit, insert and delete MongoDB documents with review
- write to MongoDB from the console with review and audit
- query MongoDB in a console with completion
- connect to MongoDB and browse its databases and collections

### Changed

- *(mongo)* keep one check for database names and plain names

### Fixed

- *(mongo)* refuse SQL numbers too large for a Double
- *(mongo)* keep a script's transaction when a read in it stops early
- *(mongo)* refuse a pasted connection string whose password holds a bare ?

## [0.6.0](https://github.com/Binaretech/kuery/compare/v0.5.0...v0.6.0) - 2026-11-11

### Added

- open the Profile on every column, with findings, correlations and a click through to the rows
- *(app)* send Kuery's last log messages with a crash report
- *(app)* tint the status bar amber while a production connection is active
- *(app)* right-align numbers and their headers in every results grid
- *(app)* give File SQL the query tab's Run button, result tabs and table chips
- watch and stop running MongoDB operations
- query MongoDB with read-only SQL and see the native query it runs
- show MongoDB schemas, indexes and query plans
- edit, insert and delete MongoDB documents with review
- write to MongoDB from the console with review and audit
- query MongoDB in a console with completion
- connect to MongoDB and browse its databases and collections

### Changed

- *(mongo)* keep one check for database names and plain names

### Fixed

- *(app)* revoke production write access in open tabs on disconnect
- *(app)* keep each saved password for the server it was saved for
- *(app)* make quiet text readable against the dark background
- *(core)* refuse query_to_xml and replication slot functions in read-only queries
- *(mongo)* refuse SQL numbers too large for a Double
- *(mongo)* keep a script's transaction when a read in it stops early
- *(mongo)* refuse a pasted connection string whose password holds a bare ?
- *(mysql)* read strings as the read-only check does whatever the sql_mode
- *(pg)* read strings as the read-only check does whatever the server setting

### Other

- Merge remote-tracking branch 'origin/main' into claude/sentry-configs-merge-42a89c

## [0.5.0](https://github.com/Binaretech/kuery/compare/v0.4.5...v0.5.0) - 2026-11-01

### Added

- watch and stop running MongoDB operations
- query MongoDB with read-only SQL and see the native query it runs
- show MongoDB schemas, indexes and query plans
- edit, insert and delete MongoDB documents with review
- write to MongoDB from the console with review and audit
- query MongoDB in a console with completion
- connect to MongoDB and browse its databases and collections
- *(app)* offer to send a crash report after Kuery closes unexpectedly

### Changed

- *(core)* identify server sessions by an opaque id
- add the document database contract, read-only by default
- *(app)* share the connection status and write review between families
- *(core)* run sessions on a worker any driver contract can share
- *(mongo)* keep one check for database names and plain names

### Fixed

- *(app)* redact more secret keys and slashed URL passwords in crash reports
- *(app)* remove the Windows home folder from crash reports
- refuse writes on production Redis connections in the driver too
- *(core)* stop a collection's count when another one starts
- *(core)* stop a run cancelled before it starts instead of letting it run
- *(mongo)* refuse SQL numbers too large for a Double
- *(mongo)* keep a script's transaction when a read in it stops early
- *(mongo)* refuse a pasted connection string whose password holds a bare ?

### Other

- Merge main into fix/console-preview-cancel

## [0.4.5](https://github.com/Binaretech/kuery/compare/v0.4.4...v0.4.5) - 2026-10-28

### Changed

- *(app)* open table, diagram, activity and Redis key tabs through focus_or_open
- *(app)* share data file tabs between the project and Data files windows
- quote identifiers only through the SQL dialect
- *(core)* give drivers one place that decides the tunnel address and TLS host name
- *(mysql)* drop the conversion for values the text protocol never returns
- *(pg)* drop the sslrootcert support no connection could use

### Fixed

- check the Redis server certificate against its host name through an SSH tunnel
- *(app)* add the tab right-click menu to the Data files window
- *(app)* show a data file's path when hovering its tab in the Data files window
- *(app)* say when the audit log can't be written instead of failing silently
- *(app)* save recent projects and diagram layouts without risking half-written files
- *(app)* keep the recent projects list when its file cannot be read
- *(app)* copy MySQL and SQL Server function names with their own quotes
- *(app)* keep a hand-written environment when saving a connection
- *(core)* match square brackets literally in SQL Server table filters
- *(core)* send the bytes Redis console hex escapes spell
- *(files)* refuse JSONL files over 256 MiB in File SQL instead of running out of memory
- *(mssql)* check the server certificate against its host name through an SSH tunnel
- *(core)* match brackets literally in SQL Server table filters
- *(mysql)* check the server certificate against its host name through an SSH tunnel
- *(pg)* connect with verify-ca and verify-full chosen in the connection form

## [0.4.4](https://github.com/Binaretech/kuery/compare/v0.4.3...v0.4.4) - 2026-10-26

### Fixed

- *(app)* apply sidebar loads to their connection after a reorder
- *(core)* refuse unreadable MySQL statements where commits are refused

### Other

- *(app)* trim a test helper's comment

## [0.4.3](https://github.com/Binaretech/kuery/compare/v0.4.2...v0.4.3) - 2026-10-26

### Fixed

- *(mysql)* show binary columns as hex and edit rows by them
- *(app)* describe the list item removal instead of showing its script
- *(app)* remove Redis list items only while they are unchanged
- *(app)* keep a query tab open when saving it on close fails
- *(app)* keep tabs still waiting for their connection in the session
- *(core)* end a read's transaction when its setup fails
- *(core)* keep NULL and empty rows when exporting a single column
- *(core)* split and format long single-line SQL in linear time
- *(mysql)* keep binary-charset enums and sets as text
- *(pg)* fail the query instead of the connection on non-UTF-8 text
- *(update)* stop update checks and downloads that stall

### Other

- *(app)* trim the session comments
- license Kuery under GPL-3.0-only
