//! Catalog tools operate only on the conversation's own sessions, for connections
//! resolved by the workspace.
//! No tool accepts a SQL expression as an identifier.
use super::{AgentDb, Answer, Operation, RunOptions, TableRef, database_error};
use kuery_core::catalog::{TableDefinition, TableInfo, TableKind};
use kuery_core::sql::Dialect;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) async fn inspect(db: &AgentDb, table: TableRef, op: Operation) -> Answer {
    let overview = db.session.overview().await.map_err(database_error)?;
    let info = overview
        .tables
        .iter()
        .find(|t| t.table == table)
        .ok_or("Table not found in the shared catalog.")?;
    if matches!(op, Operation::GetRelationships(_)) {
        let diagram = db
            .session
            .diagram(table.schema.clone())
            .await
            .map_err(database_error)?;
        let relations: Vec<_> = diagram.relations.iter()
            .filter(|key| key.from == table || key.to == table)
            .map(|key| json!({
                "name":key.name, "from_schema":key.from.schema,"from_table":key.from.name,
                "from_columns":key.from_columns, "to_schema":key.to.schema, "to_table":key.to.name,
                "to_columns":key.to_columns, "on_delete":key.on_delete.label()
            })).collect();
        return Ok(json!({"relationships": relations}));
    }
    let def = db
        .session
        .definition(table.clone())
        .await
        .map_err(database_error)?;
    match op {
        Operation::ListIndexes(_) => Ok(json!({"indexes":def.indexes.iter().map(|idx|json!({
            "name":idx.name, "definition":idx.definition, "unique":idx.unique,
            "primary":idx.primary, "size_bytes":idx.size_bytes
        })).collect::<Vec<_>>()})),
        Operation::ListConstraints(_) => {
            Ok(json!({"constraints":def.constraints.iter().map(|c|json!({
            "name":c.name, "kind":c.kind.label(), "definition":c.definition
        })).collect::<Vec<_>>()}))
        }
        Operation::GetTableStats(_) => stats(db, info, &def).await,
        Operation::GetTableDdl(_) => ddl(db, info, &def).await,
        _ => unreachable!("not a table inspection"),
    }
}

fn literal(d: &Dialect, name: &str) -> Result<String, String> {
    d.quote_literal(name)
        .map_err(|_| "Invalid catalog name.".into())
}

async fn ddl(db: &AgentDb, info: &TableInfo, def: &TableDefinition) -> Answer {
    if !info.kind.is_editable() {
        return Err("Choose a base table for CREATE TABLE SQL.".into());
    }
    let d = db.session.dialect();
    let table = &info.table;
    let qualified = d.quote_qualified(&table.schema, &table.name);
    let (query, column) = match d.name {
        "SQLite" => (
            format!(
                "SELECT sql FROM {}.sqlite_master WHERE type = 'table' AND name = {}",
                d.quote_ident(&table.schema),
                literal(d, &table.name)?
            ),
            0,
        ),
        "MySQL" => (format!("SHOW CREATE TABLE {qualified}"), 1),
        _ => {
            let mut fields = Vec::new();
            for col in &def.columns {
                let mut field = format!("{} {}", d.quote_ident(&col.name), col.data_type);
                if !col.nullable {
                    field.push_str(" NOT NULL");
                }
                if !col.generated
                    && let Some(default) = &col.default
                {
                    field.push_str(" DEFAULT ");
                    field.push_str(default);
                }
                fields.push(field);
            }
            fields.extend(def.constraints.iter().map(|constraint| {
                format!(
                    "CONSTRAINT {} {}",
                    d.quote_ident(&constraint.name),
                    constraint.definition
                )
            }));
            if def.columns.is_empty() {
                return Err("No visible table columns.".into());
            }
            let sql = format!("CREATE TABLE {qualified} (\n  {}\n);", fields.join(",\n  "));
            return Ok(
                json!({"ddl":sql,"source":"reconstructed","warning":"Reference only. Generated and identity expressions, partitioning, storage options, separate indexes and triggers are not reproduced."}),
            );
        }
    };
    let set = db
        .session
        .fetch_all(query, RunOptions::default())
        .await
        .map_err(database_error)?;
    let sql = set
        .cell(0, column)
        .flatten()
        .ok_or("Native DDL unavailable.")?;
    Ok(json!({"ddl":sql,"source":"native"}))
}

fn storage_query(d: &Dialect, table: &TableRef) -> Result<String, String> {
    let schema = literal(d, &table.schema)?;
    let name = literal(d, &table.name)?;
    // Catalog estimates only. Never count or scan the user's rows.
    let query = match d.name {
        "PostgreSQL" => format!(
            "SELECT pg_catalog.pg_table_size(c.oid), pg_catalog.pg_indexes_size(c.oid)
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname={schema} AND c.relname={name}"
        ),
        "MySQL" => format!(
            "SELECT data_length,index_length FROM information_schema.tables
             WHERE table_schema={schema} AND table_name={name}"
        ),
        "SQL Server" => format!(
            "SELECT
                SUM(CASE WHEN p.index_id < 2 THEN CAST(a.used_pages AS bigint) ELSE 0 END)*8192,
                SUM(CASE WHEN p.index_id >= 2 THEN CAST(a.used_pages AS bigint) ELSE 0 END)*8192
             FROM sys.tables t JOIN sys.schemas s ON s.schema_id=t.schema_id
             JOIN sys.partitions p ON t.object_id=p.object_id
             JOIN sys.allocation_units a ON a.container_id=
                CASE WHEN a.type=2 THEN p.partition_id ELSE p.hobt_id END
             WHERE s.name={schema} AND t.name={name}"
        ),
        "SQLite" => format!(
            "SELECT SUM(CASE WHEN name={name} THEN pgsize ELSE 0 END),
                    SUM(CASE WHEN name<>{name} THEN pgsize ELSE 0 END)
             FROM dbstat({schema}) WHERE name IN
                (SELECT name FROM {}.sqlite_master WHERE tbl_name={name} AND type IN ('table','index'))",
            d.quote_ident(&table.schema)
        ),
        _ => return Err("Unsupported statistics dialect.".into()),
    };
    Ok(query)
}

async fn stats(db: &AgentDb, info: &TableInfo, def: &TableDefinition) -> Answer {
    let query = storage_query(db.session.dialect(), &info.table)?;
    // Some engines restrict access to storage metadata, and dbstat is optional.
    let sizes = db
        .session
        .fetch_all(query, RunOptions::default())
        .await
        .ok();
    let size = |col| {
        sizes
            .as_ref()?
            .cell(0, col)?
            .and_then(|s| s.parse::<u64>().ok())
    };
    Ok(
        json!({"estimated_rows":info.estimated_rows,"data_bytes":size(0),"index_bytes":size(1),
              "columns":def.columns.len(),"indexes":def.indexes.len(),"constraints":def.constraints.len(),
              "triggers":def.triggers.len(),"kind":info.kind.label()}),
    )
}

async fn objects(db: &AgentDb, schema: &str) -> Result<BTreeMap<String, TableKind>, String> {
    let overview = db.session.overview().await.map_err(database_error)?;
    if !overview.schemas.iter().any(|name| name == schema) {
        return Err("Schema not found in the shared catalog.".into());
    }
    Ok(overview
        .tables
        .into_iter()
        .filter(|info| info.table.schema == schema)
        .map(|info| (info.table.name, info.kind))
        .collect())
}

// Compare definitions, ignoring volatile sizes and estimated row counts.
fn structure(def: &TableDefinition) -> Value {
    let columns: Vec<_> = def
        .columns
        .iter()
        .map(|c| {
            json!({
                "name":c.name,"type":c.data_type,"nullable":c.nullable,"default":c.default,
                "generated":c.generated,"primary_key":c.primary_key
            })
        })
        .collect();
    let indexes: BTreeMap<_, _> = def
        .indexes
        .iter()
        .map(|i| {
            (
                &i.name,
                json!({
                    "unique":i.unique,"primary":i.primary,"definition":i.definition
                }),
            )
        })
        .collect();
    let constraints: BTreeMap<_, _> = def
        .constraints
        .iter()
        .map(|c| {
            (
                &c.name,
                json!({
                    "kind":c.kind.label(),"definition":c.definition
                }),
            )
        })
        .collect();
    json!({"columns":columns,"indexes":indexes,"constraints":constraints})
}

pub(super) async fn compare(
    source: &AgentDb,
    source_schema: String,
    target: &AgentDb,
    target_schema: String,
    after: Option<String>,
) -> Answer {
    const PAGE: usize = 20;
    let (left, right) = futures::try_join!(
        objects(source, &source_schema),
        objects(target, &target_schema)
    )?;
    let names: std::collections::BTreeSet<_> = left
        .keys()
        .chain(right.keys())
        .filter(|name| after.as_ref().is_none_or(|cursor| *name > cursor))
        .collect();
    let mut differences = Vec::new();
    let cursor = if names.len() > PAGE {
        names.iter().nth(PAGE - 1).copied()
    } else {
        None
    };
    for name in names.into_iter().take(PAGE) {
        let l = left.get(name);
        let r = right.get(name);
        if l != r {
            differences.push(json!({"table":name,"source_kind":l.map(|k|k.label()),"target_kind":r.map(|k|k.label())}));
        } else {
            let (a, b) = futures::try_join!(
                source
                    .session
                    .definition(TableRef::new(&source_schema, name)),
                target
                    .session
                    .definition(TableRef::new(&target_schema, name))
            )
            .map_err(database_error)?;
            let (a, b) = (structure(&a), structure(&b));
            let mut changes = serde_json::Map::new();
            for field in ["columns", "constraints", "indexes"] {
                if a[field] != b[field] {
                    let pair = json!({"source":a[field],"target":b[field]});
                    let change = if pair.to_string().len() > 8192 {
                        json!({"different":true,"omitted":"Inspect the individual tables for details."})
                    } else {
                        pair
                    };
                    changes.insert(field.into(), change);
                }
            }
            if !changes.is_empty() {
                differences.push(json!({"table":name,"changed":changes}));
            }
        }
    }
    Ok(json!({"differences":differences,"next_after_table":cursor}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuery_core::sql::{MSSQL, MYSQL, POSTGRES, SQLITE};

    #[test]
    fn storage_queries_are_read_only_and_quote_catalog_names() {
        let table = TableRef::new("my'schema", "café's orders");
        for dialect in [&POSTGRES, &MYSQL, &SQLITE, &MSSQL] {
            let sql = storage_query(dialect, &table).unwrap();
            kuery_core::read_only::check_in(dialect, &sql)
                .unwrap_or_else(|err| panic!("{}: {err}", dialect.name));
        }
    }
}
