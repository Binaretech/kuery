# Notebooks en Markdown: diseño

Fecha: 2026-12-04 · Estado: borrador para aprobación

## Intención

Hoy Kuery permite consultar bases de datos en pestañas SQL independientes, abrir archivos locales (`CSV`, `JSON`, `JSONL`, `Parquet`) y, desde v0.7.0, enviar un resultado en memoria a una pestaña temporal de File SQL para cruzarlo con archivos mediante Polars. Ese flujo resuelve exploraciones puntuales, pero tiene tres límites claros cuando el trabajo es analítico:

1. Una investigación real raramente cabe en una sola consulta: mezcla notas, varias consultas contra distintas conexiones o esquemas, y cruces posteriores sobre resultados o archivos locales.
2. Las pestañas de File SQL son temporales: al cerrar la ventana se pierden las consultas, los vínculos a archivos y el hilo del análisis.
3. No existe una unidad versionable en Git que reúna contexto + consultas reproducibles dentro de `.kuery/` sin arrastrar contraseñas ni volcados de datos.

Un **Notebook de Kuery** resuelve esto como un documento **Markdown (`.md`)** en `.kuery/notebooks/` compuesto por **celdas independientes** (texto Markdown, consultas contra conexiones del proyecto y consultas locales con Polars SQL sobre resultados de celdas previas y archivos).

El éxito se mide así: se abre un `.md` en Kuery, cada celda puede editarse y ejecutarse por su cuenta con su propia conexión o sobre resultados ya obtenidos en memoria, cada resultado se inspecciona con la misma rejilla y `Profile` del resto de la app, el archivo se lee limpio en GitHub/PRs sin ruido de salidas ni secretos, y las garantías de seguridad de Kuery (solo lectura por defecto, revisión de escrituras, auditoría y protección de producción) se mantienen intactas.

## Objetivos

1. **Formato Markdown limpio en Git**: archivos `.md` dentro de `.kuery/notebooks/` (en cualquier estructura de subcarpetas, como `.kuery/queries/`), con frontmatter TOML opcional (`+++`) y bloques de código cercados estándar (` ```sql ... `). Nunca guardan resultados, contraseñas ni estado de ejecución.
2. **Celdas independientes**: cada celda se ejecuta, cancela, colapsa, reordena, duplica y borra por separado. Editar o ejecutar una celda nunca dispara ejecuciones automáticas ocultas en otras celdas.
3. **Multi-conexión y cruce local**: un mismo notebook puede tener celdas contra distintas conexiones SQL del proyecto (PostgreSQL, MySQL/MariaDB, SQL Server, SQLite) y celdas locales de Polars SQL (`engine=local`) que consultan por nombre los resultados en memoria de celdas nombradas y los archivos locales declarados en el notebook.
4. **Reutilización completa de resultados**: cada celda ejecutable muestra su salida inline colapsable usando los componentes existentes (`ResultsPane`, `ProfilePanel`, `PlanView` cuando aplique, totales, inspector y exportación).
5. **Modo solo lectura por defecto con escritura opcional controlada**: todo notebook abre en modo `Read-only`. El usuario puede habilitar explícitamente un modo de escritura sujeto a las mismas políticas por entorno (`Development`, `Staging`, `Production`), revisión de sentencias, `Preview Impact` y `audit.jsonl` que ya rigen `QueryTab`.
6. **Conexión bajo demanda**: abrir un notebook no abre conexiones de red ni túneles SSH por adelantado; cada conexión se abre la primera vez que se ejecuta una celda que la requiere (como las consultas guardadas).
7. **Navegación y sesión integradas**: creación, apertura, renombrado y borrado desde el sidebar y la paleta de comandos, atajos propios del notebook (`Shift+Enter` para ejecutar y avanzar), y restauración de pestañas abiertas tras actualizar (`session.rs`) sin re-ejecutar consultas.

## No objetivos (v1)

- **Ejecución reactiva automática (estilo Marimo)**: no se re-ejecutan celdas dependientes automáticamente al cambiar una celda superior. Las celdas son independientes; a lo sumo se muestra un aviso pasivo si una entrada cambió.
- **Runtime embebido de Python, R o JavaScript**: no es un clon de Jupyter. El cálculo local se hace con Polars SQL (el motor ya integrado en `kuery-files`).
- **Persistencia de salidas o caché en disco**: las salidas viven solo en memoria mientras la pestaña está abierta. No se incrustan tablas ni gráficos en el `.md` (eso evita diffs ruidosos y filtración accidental de datos de producción en Git).
- **Transacciones abiertas persistentes a través de múltiples celdas y conexiones**: en v1 el modo escritura de un notebook no mantiene bloques `BEGIN … COMMIT` colgados entre celdas de distintas bases de datos (ver "Seguridad y modo escritura" y "Preguntas abiertas").
- **Parámetros interactivos (`:param`), celdas de gráfico fijado (`chart`) y exportación a HTML/PDF**: quedan diseñados como extensión natural para Fase 2, fuera del alcance de v1.
- **Celdas de Redis o mongosh en v1**: la v1 cubre SQL (conexiones SQL + Polars local) y, opcionalmente, el SQL de solo lectura de MongoDB si entra limpio; consolas nativas de Redis y mongosh quedan para una iteración posterior.

## Anti-objetivos

- **Nunca ejecutar escrituras silenciosamente en `Run All` o `Run Below`**: una corrida en lote jamás omite la revisión ni escribe en producción sin desbloqueo explícito de sesión y confirmación.
- **Nunca secuestrar bloques de código ilustrativos dentro del Markdown**: un bloque ` ```sql ` normal escrito como ejemplo dentro de una explicación sigue siendo texto Markdown y no se convierte en celda ejecutable salvo que lleve atributos de Kuery.
- **Nunca fingir completitud**: si una celda local lee el `ResultSet` en memoria de una consulta BD o un archivo recortado por límite de filas/bytes, la cabecera de la celda y el origen de la fuente indican el recuento exacto retenido en memoria.
- **No añadir nuevas dependencias pesadas**: el frontmatter usa `toml` (ya en el workspace), el análisis de referencias usa `sqlparser` (ya en `kuery-core`), el motor local usa `kuery-files` (Polars) y el renderizado Markdown usa `gpui-component` (que ya compila el crate `markdown`).

## Arquitectura existente sobre la que se construye

- `crates/app/src/project.rs`: `.kuery/` ya guarda `project.toml`, `queries/` (archivos `.sql` con cabecera `-- connection: <name>` y recorrido recursivo `walk`) y `diagrams/`. `ConnectionSpec::resolved` ya resuelve rutas relativas respecto a `project.root` y `~/`.
- `crates/files/src/sql.rs`: `query_sources(&[SqlSource], sql, output)` ya acepta en una misma consulta `SqlSource::File(SqlFile)` y `SqlSource::Table(SqlTable { name, results })`, ejecutados en Polars SQL solo lectura.
- `crates/app/src/file_query_tab.rs`: ya implementa la normalización de nombres de tabla (`table_name`), la construcción de `Catalog` para autocompletado sobre fuentes en memoria y archivos (`catalog_tables`), y el puente con `file_jobs`.
- `crates/app/src/query_tab.rs` y `crates/app/src/write_mode.rs`: ya resuelven ejecución streaming por lotes, cancelación, timeouts, `write_mode::review`, `Preview Impact`, desbloqueo por sesión en producción y registro en `audit.jsonl`.
- `crates/app/src/results_pane.rs`, `profile_view.rs` y `plan_view.rs`: son entidades reutilizables alimentadas únicamente por `ResultSet` y `Plan`.
- `crates/app/src/workspace.rs`: maneja `enum Tab` (10 variantes explícitas), apertura de conexiones bajo demanda desde `Explorer`, suscripciones de eventos y barra de estado (`Tab::connection`).
- `crates/app/src/session.rs`: persiste el estado de pestañas antes de reiniciar para actualizar (`TabState`), sin guardar resultados ni re-ejecutar nada.
- `gpui-kit =0.7.3` (`gpui-component`): ya incluye `markdown` en `Cargo.lock` junto a `tree-sitter-sequel`.

## Decisiones

### Tomadas por el dueño

- **Formato en disco**: Markdown (`.md`).
- **Modelo de celdas**: celdas independientes (sin auto-ejecución reactiva forzada).
- **Seguridad**: soporte de modo solo lectura (Read-only por defecto, con posibilidad de habilitar escritura controlada).

### Propuestas (abiertas a cambio)

- **Ubicación en el proyecto**: `<folder>/.kuery/notebooks/`, con cualquier estructura de subcarpetas, espejando `.kuery/queries/`.
- **Frontmatter TOML opcional (`+++`)**: para metadatos del notebook (`default_connection` y fuentes de archivo `[files.<alias>]`). Reutiliza `toml` ya presente en el workspace y evita añadir un parser YAML.
- **Bloques ejecutables en Markdown con atributos explícitos**: el primer token del fence sigue siendo `sql` (para que GitHub, editores y diffs resalten SQL correctamente), acompañado de atributos clave=valor (`connection=...`, `engine=local`, `name=...`, o el marcador `kuery` cuando la celda aún no tiene conexión asignada).
- **Referencia a conexiones por nombre** (igual que `-- connection: <name>` en `queries/`), no por `id` opaco, para que el `.md` sea legible por humanos en revisiones de código.
- **Modo escritura en v1: atómico por celda (sin transacción abierta entre celdas)**, pasando por `write_mode::review` con `Preview Impact`, desbloqueo por sesión en producción y auditoría en `audit.jsonl`. En `Run All` / `Run Below`, la ejecución se detiene antes de cualquier celda que escriba (ver Preguntas abiertas).
- **Lógica pura del documento en `crates/core/src/notebook.rs`**: modelo, parser/serializador `.md`, validación de nombres y extractor de referencias de tablas (con `sqlparser`), sin dependencias de UI ni de Polars.

## Formato del archivo `.md`

Un notebook es un archivo UTF-8 `.md` válido. Ejemplo completo:

````markdown
+++
default_connection = "local-dev"

[files.targets]
path = "data/q4_targets.csv"
separator = ";"
+++

# Análisis de retención Q4

Comparamos las órdenes del trimestre contra las metas locales.
Un bloque de ejemplo como este no se ejecuta:

```sql
SELECT 1;
```

```sql connection=local-dev name=orders
SELECT customer_id, region, total, created_at
FROM orders
WHERE created_at >= '2026-10-01';
```

```sql engine=local name=vs_target
SELECT o.region,
       COUNT(*) AS orders,
       ROUND(SUM(o.total), 2) AS actual,
       t.goal
FROM orders o
JOIN targets t ON o.region = t.region
GROUP BY o.region, t.goal
ORDER BY actual DESC;
```

## Conclusiones

La región norte supera la meta tras el ajuste de octubre.
````

### Reglas del parser y serializador (`core/src/notebook.rs`)

1. **Frontmatter opcional**: solo al inicio del archivo, delimitado por líneas `+++` … `+++`. Campos soportados en v1:
   - `default_connection: Option<String>`
   - `files: BTreeMap<String, NotebookFile>` donde `NotebookFile` contiene `path: String` (relativa a `project.root` o `~/`) y las opciones CSV opcionales (`separator`, `has_header`, `empty_is_null`, `null_value`), espejando `kuery_files::CsvOptions`.
   - Campos desconocidos se rechazan con error claro (o se preservan si se decide permitir metadatos externos; en v1 se recomienda ignorar/preservar o validar de forma estricta — ver Preguntas abiertas).
2. **Bloques ejecutables**: un bloque cercado de nivel superior (3 o más `` ` `` o `~`, fuera de citas o listas) cuyo encabezado empieza por `sql` seguido de al menos un token reconocido por Kuery:
   - `kuery` (marcador explícito para celdas sin conexión ni nombre todavía)
   - `connection=<valor>` (sin espacios, o entrecomillado `"mi conexion"`)
   - `engine=local` (consulta Polars SQL sobre `[files.*]` y celdas nombradas en memoria)
   - `name=<identificador>` (nombre de tabla para exponer el resultado a celdas `engine=local`: `[a-z_][a-z0-9_]*`)
   - `collapsed=true` (opcional: preferencia visual de mantener el editor colapsado; si no interesa persistir estado visual en Git, se omite en v1).
   - Cualquier otro bloque cercado (incluyendo ` ```sql ` sin atributos de Kuery) forma parte de la celda Markdown circundante y no se interpreta como celda ejecutable.
3. **Celdas Markdown**: todo texto entre bloques ejecutables (recortando solo las líneas en blanco separadoras de borde) forma una celda `Cell::Markdown`. Al guardar:
   - Se escribe el frontmatter solo si no está vacío.
   - Las celdas se separan por una línea en blanco.
   - Si el texto de una celda Markdown no fue editado, se conserva verbatim.
   - Un archivo `.md` sin bloques ejecutables abre como un notebook de una sola celda Markdown, listo para añadir celdas SQL.
4. **Nombres duplicados**: dos celdas ejecutables no pueden declarar el mismo `name` (ni colisionar con una clave de `[files.*]`). El parser lo permite abrir sin pérdida de datos, pero señala el conflicto en la cabecera de la celda y `engine=local` exige nombres únicos antes de ejecutar (igual que `kuery_files::sql`).

## Arquitectura propuesta

### 1. Core: `crates/core/src/notebook.rs`

Sin UI, sin tokio, sin Polars:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NotebookMeta {
    pub default_connection: Option<String>,
    pub files: BTreeMap<String, FileDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDecl {
    pub path: String,
    pub separator: Option<char>,
    pub has_header: Option<bool>,
    pub empty_is_null: Option<bool>,
    pub null_value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CellTarget {
    /// Conexión del proyecto, por nombre.
    Connection(String),
    /// Polars SQL sobre archivos declarados y resultados en memoria del notebook.
    Local,
    /// Usa `meta.default_connection` si existe, o pide elegir destino.
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Markdown {
        text: String,
    },
    Query {
        name: Option<String>,
        target: CellTarget,
        sql: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notebook {
    pub meta: NotebookMeta,
    pub cells: Vec<Cell>,
}
```

Funciones puras en este módulo:
- `parse(input: &str) -> Result<Notebook, ParseError>`
- `render(notebook: &Notebook) -> String` (con pruebas de propiedad / round-trip: `parse(&render(&nb)) == Ok(nb)`)
- `referenced_tables(sql: &str) -> Vec<String>`: recorre el AST de `sqlparser` (`TableFactor::Table`, excluyendo CTEs declarados en `WITH`) para saber qué tablas consume una celda `Local`. No bloquea la ejecución si el parser no entiende algún dialecto; solo alimenta avisos de fuentes faltantes o desactualizadas.

### 2. Archivos y ejecución local (`crates/files`)

`kuery_files::sql::query_sources` ya admite `&[SqlSource]` mezclando `SqlSource::File` y `SqlSource::Table`.

Pequeños ajustes necesarios en `crates/files`:
- Permitir abrir archivos declarados en `[files.*]` del notebook leyendo su `FileFingerprint` justo antes de ejecutar (en lugar de exigir una pestaña `FileTab` abierta previamente), manteniendo la comprobación `check_unchanged()` al terminar para no publicar datos a medio reemplazar.
- Exponer un helper `file_columns(&FileSource) -> Result<Vec<ColumnSchema>>` (leyendo solo esquema/cabecera o el primer lote mínimo) para que el autocompletado de celdas `engine=local` conozca las columnas de `[files.*]` sin tener que abrir cada archivo en una pestaña aparte.
- Mantener la ejecución sobre `file_jobs` (mismo límite compartido de 2 workers en segundo plano y política de cancelación).

### 3. Ejecución independiente de celdas y estado en memoria (`crates/app/src/notebook_tab.rs`)

Cada celda en la UI tiene un `CellId(u64)` efímero en memoria y, si es `Query`, su propio estado de ejecución independiente:

```rust
struct QueryCellState {
    editor: Entity<EditorState>,
    completion: SharedCatalog,
    name: Option<String>,
    target: CellTarget,
    run: RunState,           // Idle | Running { task, started, run_id } | Done | Failed(String)
    output: Option<CellOutput>,
    /// Versión (`u64`) de cada fuente nombrada que usó la última corrida local.
    consumed_versions: HashMap<String, u64>,
    /// Se incrementa cada vez que esta celda produce un nuevo `ResultSet`.
    result_version: u64,
    expanded_output: bool,
    output_tab: OutputTab,   // Results | Profile | Plan | Log
    output_height: f32,
}

struct CellOutput {
    results: ResultSet,
    pane: Entity<ResultsPane>,
    profile: Option<Entity<ProfilePanel>>, // perezoso: se crea al abrir la subpestaña Profile
    plan: Option<Entity<PlanView>>,        // perezoso: solo si se pidió Explain
    elapsed: Duration,
    rows_affected: Option<u64>,
    scope: Option<String>,                 // p.ej. "Limited to 10,000 rows"
}
```

Comportamiento clave de la independencia:
- **Ejecutar una celda (`⌘↵`)** solo ejecuta esa celda.
  - Si es `Connection`: resuelve la conexión en `Workspace` (abriéndola si estaba desconectada), verifica modo `Read-only` / `Write` y ejecuta sobre `Db` (o `DocDb` si se habilita SQL de MongoDB). Al terminar, guarda el `ResultSet` en `output`, incrementa `result_version`, y actualiza el catálogo de completado de las celdas `Local`.
  - Si es `Local`: reúne los `SqlSource::File` de `meta.files` (solo los referenciados o todos los válidos) + los `SqlSource::Table` de celdas nombradas que tengan `output`, ejecuta `kuery_files::sql::query_sources`, y guarda las `result_version` consumidas.
  - Si una celda `Local` referencia un `name` de otra celda que aún no tiene resultado en memoria, falla de inmediato con un mensaje accionable (*"`orders` has no results yet"*) y un botón explícito **"Run `orders`"** junto al error (el usuario decide, nada corre a escondidas).
  - Si `orders` se vuelve a ejecutar más tarde, su `result_version` sube; cualquier celda `Local` cuyo `consumed_versions["orders"]` sea menor muestra una píldora discreta *"orders updated"* sin re-ejecutarse sola.
- **Ejecutar varias celdas (`Run All` / `Run Below`)**: corre las celdas ejecutables secuencialmente de arriba abajo, deteniéndose en el primer error, cancelación o barrera de escritura. Nunca ejecuta en paralelo dos celdas contra la misma conexión ni dispara escrituras sin revisión.
- **Memoria**: el usuario puede limpiar la salida de una celda (`Clear Output`) o de todas (`Clear All Outputs`), soltando inmediatamente `ResultSet`, `ResultsPane` y `ProfilePanel`.

### 4. Seguridad y modo escritura

Los notebooks heredan directamente las garantías de Kuery:

| Modo del notebook | Celdas `Local` (Polars) | Celdas `Connection` (solo lectura) | Celdas `Connection` (con escritura) | `Run All` / `Run Below` |
| --- | --- | --- | --- | --- |
| **Read-only** (defecto al abrir) | Permitidas (siempre read-only) | Permitidas en sesión read-only | Rechazadas antes de enviar al servidor | Corre todo; se detiene si topa con una escritura |
| **Write** (opt-in explícito, nunca guardado en el `.md`) | Permitidas | Permitidas | Pasan por `write_mode::review`, `Preview Impact`, desbloqueo por sesión en `Production` y `audit.jsonl` | Se detiene antes de cada celda con escritura y exige revisión/ejecución explícita |

- La barra superior del notebook muestra el selector **Read-only | Write** (con el mismo lenguaje visual que `QueryTab`, sin banners ruidosos).
- Si alguna celda del notebook apunta a una conexión `Production`, su cabecera lleva el tinte ámbar de `theme::AMBER` / `status_tone(Production)`.
- Al desconectar una conexión de producción, su desbloqueo de escritura se revoca también en cualquier notebook abierto (igual que en `QueryTab`).
- Como una pestaña de notebook no tiene una sola conexión, `Tab::connection()` devuelve la conexión de la **celda actualmente enfocada** (o `None` si el foco está en una celda Markdown o Local), manteniendo la barra de estado y la línea ámbar de producción siempre fieles a lo que el usuario está por ejecutar.

### 5. Interfaz y experiencia de usuario (GPUI)

- **Barra superior de la pestaña**:
  - Acciones: `Run All`, `Clear Outputs`, `+ SQL`, `+ Local SQL`, `+ Markdown`, `Files (N)` (popover para añadir/quitar archivos locales de `meta.files`), selector `Read-only | Write`, y `Save` (`⌘S`).
- **Celdas Markdown**:
  - Vista renderizada por defecto (`gpui-component` Markdown); clic en editar o doble clic abre el `Editor` de texto; `Esc` o pérdida de foco vuelve a renderizar.
- **Celdas Query**:
  - Cabecera en una sola línea: selector de destino (`local-dev`, `Local (Polars)`, …), campo inline opcional `as <name>`, botón `Run` / `Cancel`, indicador de tiempo y filas (`1,240 rows · 42 ms`), y menú compacto (`↑`, `↓`, `Explain`, `Duplicate`, `Clear output`, `Delete`).
  - Editor con altura adaptable al contenido (entre 3 y ~20 líneas, con scroll interno a partir de ahí para que la rueda del ratón no quede atrapada en cada celda pequeña).
  - Salida inline debajo del editor, solo cuando existe `output` o error, con altura redimensionable por tirador inferior (`resize_handle`), subpestañas `Results | Profile | Plan | Output`, botón de exportar resultados y botón para colapsar/expandir.
- **Sidebar y paleta**:
  - En `project.rs`: `Project::notebooks_dir()` (`.kuery/notebooks/`) y `Project::notebooks()`.
  - En el sidebar: nueva vista `Mode::Notebooks` en el rail izquierdo (o sección bajo `Queries`, ver Preguntas abiertas) con creación, carpetas, renombrado, revelar y borrado.
  - En la paleta de comandos (`⌘K`): búsqueda de notebooks del proyecto y comando `New Notebook`.
- **Atajos (`Notebook` key context)**:
  - `secondary-enter`: ejecutar celda enfocada.
  - `shift-enter`: ejecutar celda enfocada y mover el foco a la siguiente (si es la última, crea o enfoca nueva celda? Mejor solo avanza, sin crear celdas basura; configurable después).
  - `secondary-shift-enter`: insertar salto de línea dentro del editor.
  - `secondary-.`: cancelar celda en ejecución (o corrida `Run All`).
  - `secondary-s`: guardar notebook.

### 6. Historia y sesión

- **Historial (`history.rs`)**: las celdas `Connection` que se ejecutan se registran en el historial del proyecto (como cualquier consulta ejecutada contra esa conexión); las celdas `Local` no se graban en el historial (consistente con `FileQueryTab`).
- **Sesión (`session.rs`)**: se añade `TabState::Notebook { title, file: Option<PathBuf>, text: String, saved: String }`. Al reiniciar tras actualizar, la pestaña reabre con su Markdown intacto (incluso con cambios sin guardar), en modo Read-only y sin ejecutar ninguna celda.
- **CLI (`cli.rs`)**: `kuery analisis.md` puede abrir un notebook en la ventana del proyecto activo (o en una ventana local para notebooks sin conexiones si solo usa `engine=local` y archivos — opcional en Fase 5).

## Spikes previos recomendados

Antes de escribir código de producción, validar en 1–2 días con prototipos desechables:

1. **Renderizado Markdown en `gpui-kit =0.7.3`**: comprobar qué expone exactamente `gpui_kit::component` / `gpui_component::text::TextView::markdown` para encabezados, listas, tablas, código inline y bloques cercados sobre los colores de `theme.rs` (especialmente contraste sobre `theme::SIDEBAR` y fondo oscuro).
2. **Scroll anidado y auto-altura de múltiples `Editor` + `DataTable` en GPUI**: verificar en una ventana con 15 celdas reales que:
   - un `Editor` corto no secuestre el scroll vertical de la página;
   - una `DataTable` virtualizada dentro de un contenedor de altura fija (p.ej. 280 px) funcione bien dentro de un scroll padre;
   - `ProfilePanel` renderice sin desbordamientos dentro del ancho de una celda.
3. **Extracción de tablas en `sqlparser` 0.63**: confirmar que `referenced_tables` ignora nombres de CTEs (`WITH a AS (...) SELECT * FROM a JOIN orders`) y devuelve solo `orders` en consultas típicas de Polars SQL.

## Entrega por fases

Cada fase es un PR autocontenido y con título de commit listo para `release-plz`:

1. **Spec y spikes**:
   - Este documento + resultados de los 3 spikes añadidos al final.
   - Commit: `docs: design Markdown SQL notebooks`.
2. **Modelo, parser/serializador `.md` y referencias en `kuery-core`**:
   - `crates/core/src/notebook.rs` con pruebas unitarias y de propiedad (`proptest`, ya en el workspace) para round-trip, frontmatter TOML, bloques ilustrativos no ejecutables y extracción de tablas referenciadas.
   - Commit: `refactor(core): add notebook Markdown model and parser`.
3. **Notebooks en solo lectura (Markdown + SQL de conexiones)**:
   - `.kuery/notebooks/` en `project.rs`, entrada en sidebar y paleta, `Tab::Notebook`, `TabState::Notebook`, celdas Markdown (vista + edición), celdas SQL independientes con conexión bajo demanda, completado, cancelación, resultados + Profile + Plan inline y guardado atómico.
   - Commit: `feat: add read-only Markdown SQL notebooks`.
4. **Celdas locales (Polars SQL) y archivos locales en Notebooks**:
   - Soporte de `[files.*]` en frontmatter, selector rápido de archivos en la barra del notebook, resolución de `SqlSource::File` + `SqlSource::Table` por nombre de celda, completado de columnas locales, aviso pasivo *"updated"* cuando cambia una celda fuente y botón *"Run `<name>`"* si falta una salida.
   - Commit: `feat: query notebook results and local files together with SQL`.
5. **Flujo de trabajo en Notebooks (`Run All`, `Shift+Enter`, exportación y CLI)**:
   - `Run All` / `Run Below`, atajos dedicados en `keymap.toml`, `Clear Outputs`, exportación en celdas locales y soporte opcional de `.md` en `cli.rs`.
   - Commit: `feat(app): run multiple notebook cells and export local cell results`.
6. **Modo escritura controlado en Notebooks**:
   - Selector `Read-only | Write`, revisión de sentencias con `write_mode::review`, `Preview Impact`, desbloqueo de sesión en producción, auditoría en `audit.jsonl` y parada segura de `Run All` ante cualquier escritura.
   - Commit: `feat(app): allow reviewed writes in notebook cells`.
7. **Documentación**:
   - Actualizar `README.md`, `docs/guide.md` y `site/` con formato `.md`, ejemplos y reglas de seguridad.
   - Commit: `docs: document SQL notebooks in the README and guide`.

### Horizonte futuro (Fase 2, fuera de esta spec)

- Parámetros declarados en frontmatter (`[params]`) con barra de inputs sobre el notebook.
- Bloques de gráfico/Profile fijados (p.ej. ` ```toml kuery chart `) para persistir visualizaciones clave junto a las conclusiones.
- Exportación de un notebook ya ejecutado a un reporte estático compartible (Markdown con tablas/resumen de Profile o HTML autocontenido con gráficos SVG/PNG).
- Celdas para MongoDB (SQL de solo lectura / mongosh) y Redis.

## Alternativas consideradas

- **Formato `.ipynb` (JSON de Jupyter)**: pésimos diffs en Git, conflictos frecuentes y acoplado al modelo de kernels de Python. Descartado por completo.
- **Formato `.sql` con marcadores `-- %%`** (estilo VS Code / DataGrip): funciona bien para scripts con comentarios breves, pero escribir prosa Markdown real comentada con `--` degrada la legibilidad en GitHub y complica el formato de encabezados/tablas.
- **Frontmatter YAML (`---`)**: muy popular, pero obligaría a introducir una dependencia nueva (`serde_yaml` / `serde_yml`) cuando toda la configuración de Kuery (`project.toml`, `settings.toml`, `keymap.toml`, `recent.toml`) ya usa TOML.
- **DAG reactivo automático (estilo Marimo)**: excelente para notebooks 100% locales en memoria, pero peligroso e impredecible cuando una celda golpea una base de datos remota o costosa, y contrario a la independencia explícita de celdas elegida por el dueño.
- **Crear un crate `kuery-notebook` separado**: innecesario en v1; el modelo y parser son ~400–600 líneas puras que encajan naturalmente en `kuery-core`, mientras la ejecución local ya vive en `kuery-files` y la UI en `crates/app`.
- **Evolucionar `FileQueryTab` directamente en Notebook**: `FileQueryTab` tiene un propósito simple y ligero ("abrir un CSV rápido y lanzarle un SELECT sin proyecto"); sobrecargarlo con celdas y guardado rompería el modo *Data files window* sin proyecto. Ambos conviven bien (incluso un futuro botón *"Save as Notebook"* desde `FileQueryTab`).

## Preguntas abiertas para el dueño

1. **Ubicación en el sidebar**: ¿Prefieres un cuarto icono **Notebooks** en el rail izquierdo (junto a Explorer, Queries e History) o listar **Notebooks** como sección dentro del panel actual de **Queries**?
2. **Modo escritura en v1**: ¿Confirmas que el modo Write del notebook sea **atómico por celda** (estilo Full Write con revisión + `Preview Impact` + auditoría, sin transacciones abiertas persistentes entre celdas), o necesitas también `BEGIN / Commit / Rollback` abierto por conexión dentro del notebook?
3. **Comportamiento de `Run All` frente a escrituras**: si el notebook está en modo Write y el usuario pulsa `Run All`, ¿prefieres que **se detenga antes de la primera celda que escribe** (obligando a ejecutar las escrituras una por una) o que **abra el diálogo de revisión de esa celda** y continúe si el usuario aprueba?
4. **Celdas contra MongoDB**: como MongoDB ya soporta SQL de solo lectura en Kuery, ¿lo incluimos desde la v1 como destino válido de una celda `sql connection=<mongo-conn>`, o limitamos v1 estrictamente a drivers de `Family::Sql`?
5. **Archivos locales fuera del proyecto**: en `[files.*]`, ¿permitimos rutas absolutas o fuera de `project.root` (avisando que no serán portables al compartir en Git), o restringimos las referencias guardadas en el `.md` a rutas relativas dentro del proyecto / `~/`?
6. **Prioridad de los spikes**: ¿Quieres que empecemos ejecutando los 3 spikes (renderizado Markdown en `gpui-kit`, scroll anidado de celdas y extractor de tablas con `sqlparser`) antes de cerrar el plan de implementación?
