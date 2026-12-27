# Configuration

Kuery reads app preferences from `settings.toml`, keyboard shortcuts from `keymap.toml` and project connections from `.kuery/project.toml`.

## File locations

`settings.toml` and `keymap.toml` apply to every project you open. Both files are optional and live in the same folder by default.

| Platform | User configuration folder |
| --- | --- |
| macOS | `~/Library/Application Support/kuery/` |
| Linux | `$XDG_CONFIG_HOME/kuery/` or `~/.config/kuery/` if unset |
| Windows | `%APPDATA%\kuery\` |

Run **Open Keymap File** from the command palette to open the shortcuts file. Unless you set `KUERY_KEYMAP`, you can create `settings.toml` beside it. Kuery manages `recent.toml` in this folder when you open or remove projects.

Each project has its own `.kuery/project.toml` inside the folder you open. You can share this file with your team. Keep passwords in the system credential store.

## App preferences

These are all the keys Kuery reads from `settings.toml`. You can omit any section to use its defaults.

| Key | Default | Effect |
| --- | --- | --- |
| `sidebar.width` | `256.0` | Width in pixels. Kuery limits it to 200–480 and saves the new width when you drag the divider. |
| `updates.check_automatically` | `true` | Check for updates 10 seconds after launch and every 6 hours when the updater is available. |
| `acp.command` | `""` | Command line to prefill in [Agent chat](guide.md#agent-chat). An empty string leaves the field blank. |
| `acp.inline_completion` | `{}` | Map of project folder paths to booleans. **AI SQL completions for this project** saves the current project's choice here. An absent path means off. |

For example, to widen the sidebar, check for updates manually and prefill an installed agent command, save the following in `settings.toml`.

```toml
[sidebar]
width = 320.0

[updates]
check_automatically = false

[acp]
command = "opencode acp"
```

After editing the file, restart Kuery to apply all three preferences. If Kuery cannot parse the file or a setting has the wrong type, it uses defaults for the whole file. Check that `false` is a boolean and the command is a quoted string.

**Toggle Automatic Update Checks** changes the saved preference. **Check for Updates…** still works with automatic checks off on supported release builds.

Kuery reads the agent command only from your user settings. Opening a project never starts the agent. Choose connections and tools in **Chat only → Permissions…** below the message field before selecting **Connect with Kuery tools**. Production access lasts for one chat. Model selection and history depend on the agent. Kuery manages the port and token automatically.

To enable [AI SQL completions](guide.md#ai-sql-completions) for one project, use the checkbox in **Agent Chat** or add its absolute folder path to your user settings. This preference only applies to shared connections while connected with Kuery tools. It allows automatic requests containing SQL and schema context.

```toml
[acp.inline_completion]
"/work/shop" = true
```

## Keyboard shortcuts

In `keymap.toml`, each entry under `[bindings]` maps a shortcut to a command ID. **Open Keymap File** creates a missing file with the full list of commands and their default shortcuts in comments.

```toml
[bindings]
"secondary-alt-k a" = "agent.toggle"
"secondary-shift-x" = "tab.close"
"secondary-w" = ""
```

Press `secondary-alt-k` and then `a` to toggle agent chat. The example also moves **Close Tab** from `secondary-w` to `secondary-shift-x`. Save the file and run **Reload Keymap** in the command palette.

- `secondary` means Command on macOS and Ctrl on Windows and Linux. You can also use `cmd`, `ctrl`, `alt`, `shift` and `fn` explicitly.
- Join modifiers and keys with `-`. Separate consecutive keystrokes with a space.
- A binding replaces the shortcut in the command's context. An empty string unbinds the shortcut in every context. Delete an override and reload to restore the [default shortcuts](guide.md#commands-and-shortcuts).

## Project settings

Kuery creates `.kuery/project.toml` when you open a new project folder. If you edit it by hand, close the project first and reopen it to load your changes.

```toml
[project]
name = "Store"
workspace = "Analytics"

[[connections]]
id = "store-local"
name = "Local PostgreSQL"
driver = "postgres"
host = "localhost"
port = 5432
database = "store"
user = "analyst"

[[connections]]
id = "store-snapshot"
name = "Snapshot"
driver = "sqlite"
database = "data/store.sqlite"
```

Under `[project]`, `name` is the required display name. `workspace` is an optional label shown alongside the project name. Both are strings. For a project with only local data files, you can omit all `[[connections]]` entries.

### Connection fields

Add one `[[connections]]` block per connection. Keep `id` stable when renaming a connection. Kuery rejects duplicate IDs in the same project.

| Field | If omitted | Meaning |
| --- | --- | --- |
| `id` | Required | Unique string that identifies the connection. |
| `name` | Required | Display name in the sidebar. |
| `driver` | `"postgres"` | Driver ID from the table below. |
| `host` | `""` | Server hostname or address. Required for network connections. |
| `port` | `5432` | Integer from 1 to 65535 for a network port. Omit for SQLite. |
| `database` | `""` | Database name, Redis index as a string, or SQLite file path. |
| `user` | `""` | Login name. Required for PostgreSQL, MySQL, MariaDB and SQL Server. |
| `sslmode` | Driver default | TLS mode as a string. |
| `environment` | Detected | `"development"`, `"staging"` or `"production"`. |
| `ssh` | No tunnel | Optional `[connections.ssh]` table for an SSH host. |
| `options` | Empty table | Extra driver settings under `[connections.options]`. |

Enter passwords in the connection dialog and use **Test Connection** to verify the target. Kuery associates the saved password with the connection ID and destination. Editing the host, database, user, TLS settings or tunnel by hand can prompt you for the password again.

### Drivers and TLS

**Specify the port when editing TOML.** The dialog suggests a port for each driver. The file reader uses `5432` for a missing `port` regardless of driver.

| Driver ID | Dialog port | `database` and `sslmode` |
| --- | --- | --- |
| `postgres` | `5432` | Database required. Defaults to `disable` locally and `prefer` remotely. Also accepts `allow`, `require`, `verify-ca` and `verify-full`. |
| `mysql` | `3306` | MySQL or MariaDB. Optional database. TLS is off by default. Set `require` to enable it. |
| `mssql` | `1433` | Defaults to the login's database. Encrypts when available. Accepts `disable`, `require` and `trust server certificate`. The last skips certificate verification. |
| `sqlite` | None | Required file path. Relative paths start at the project root. Absolute paths and `~/` also work. Omit host, user and TLS. |
| `redis` | `6379` | Defaults to index `"0"`. Leave `user` empty for the default ACL user. TLS is off by default. Set `require` to enable it. |
| `mongodb` | `27017` | Optional starting database. TLS defaults on for SRV or TLS-specific options. Set `disable` or `require` explicitly to override. |

For PostgreSQL, `require` encrypts without checking the server's identity. Use `verify-full` to verify both the certificate chain and hostname. See [PostgreSQL TLS](guide.md#tls).

### Environment detection

Kuery treats local files and local hosts as development. Local hosts include `localhost`, `127.0.0.1`, `[::1]` and `host.docker.internal`. For a host list, every member must be local. With SSH, Kuery checks the SSH host. Other targets default to production.

An explicit `environment` overrides detection. Kuery also accepts `dev` and `local` for development and `stage` for staging. Unknown values count as production. The environment affects [write confirmations](guide.md#write-mode). SQL query tabs start read-only in every environment.

### SSH tunnels

Place `[connections.ssh]` directly under the connection it belongs to. The outer `host` and `port` describe the database as seen from the SSH host.

```toml
[[connections]]
id = "store-reporting"
name = "Reporting"
driver = "postgres"
host = "db.internal.example"
port = 5432
database = "store"
user = "report_reader"
sslmode = "verify-full"
environment = "production"

[connections.ssh]
host = "bastion.example.com"
port = 22
user = "deploy"
identity_file = "~/.ssh/id_ed25519"
```

Only `host` is required in the SSH table. It can be a hostname or an alias from `~/.ssh/config`. Omit `port`, `user` or `identity_file` to use your OpenSSH settings. Kuery uses key or agent authentication. For MongoDB, a tunnel can reach only one member without SRV.

### MongoDB options

Use `[connections.options]` under the MongoDB connection. **Quote every value**, including `"true"` and `"false"`. Option names are case-sensitive.

```toml
[[connections]]
id = "store-documents"
name = "Local MongoDB"
driver = "mongodb"
host = "localhost"
port = 27017
database = "store"
user = "analyst"

[connections.options]
authSource = "admin"
directConnection = "true"
readPreference = "primary"
```

| Option | Values and behavior |
| --- | --- |
| `srv` | `"true"` discovers members through DNS. Supply a single hostname without an embedded port. Defaults to `"false"`. |
| `authSource` | Authentication database, such as `admin`. Omit to use the driver's choice. |
| `authMechanism` | `SCRAM-SHA-256`, `SCRAM-SHA-1` or `MONGODB-X509`. Omit for automatic selection. |
| `replicaSet` | Replica set name, such as `rs0`. Optional. |
| `directConnection` | `"true"` or `"false"`. Defaults to direct for a single host without SRV or a named replica set. |
| `readPreference` | `primary` (default), `primaryPreferred`, `secondary`, `secondaryPreferred` or `nearest`. |
| `tlsCAFile` | Optional path to a trusted CA bundle. |
| `tlsCertificateKeyFile` | Optional path to a file containing the client certificate and private key. |
| `tlsAllowInvalidCertificates` | Defaults to `"false"`. Production connections reject `"true"`. |

You can also paste a connection URI into the host field in the [MongoDB connection dialog](guide.md#mongodb). Kuery separates the password before saving the project.

## Environment variables

Set these in the environment that launches Kuery. Both are optional.

| Variable | Effect |
| --- | --- |
| `KUERY_KEYMAP` | Full path to a custom `keymap.toml`. The open and reload commands use this path. Other preferences stay in the user configuration folder. |
| `KUERY_FOREGROUND` | Set to `1` to keep a release build attached to the terminal. Any value, including `0`, prevents detaching. Unset it to restore the default. |
