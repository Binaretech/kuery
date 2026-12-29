//! A table's tab: server-side paginated data with filters and sorting, its
//! definition, and row editing with pending changes.
//!
//! Writing is only possible if the connection allows it (never in production),
//! if it is a table (not a view) and if it has a primary key. Changes are
//! staged, the exact SQL is shown, and they are applied together in one
//! transaction.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, actions, div, px,
};
use kuery_core::browse::{Browse, Direction, Filter, FilterOp, Sort};
use kuery_core::catalog::{ColumnInfo, TableDefinition, TableInfo};
use kuery_core::edit::{self, CellChange, EditTarget, KeyValue, RowChange, WriteStatement};
use kuery_core::session::{QueryError, RunOptions};

actions!(kuery, [ReloadTable, SaveTableChanges]);

use crate::assets::AppIcon;
use crate::audit::{self, AuditAction, AuditRecord};
use crate::chrome::{self, Pane as _, Pressable as _};
use crate::connection::{Db, ReconnectConnection};
use crate::context_menus::{Cell, item};
use crate::definition;
use crate::grid::BrowseDelegate;
use crate::query_tab::describe_error;
use crate::theme::{self, color};
use crate::ui::{format_duration, muted, placeholder, thousands};

type TextSelect = SelectState<SearchableVec<SharedString>>;

const PAGE_SIZES: [u64; 3] = [100, 500, 1000];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TableView {
    Data,
    Definition,
}

enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

enum PageState {
    Idle,
    Loading,
    Loaded { rows: usize, elapsed: Duration },
    Failed(String),
}

enum ApplyState {
    Idle,
    Applying,
    Applied(u64),
    Failed(String),
}

struct FilterRow {
    column: Entity<TextSelect>,
    op: Entity<TextSelect>,
    value: Entity<InputState>,
}

enum InspectorMode {
    Edit { row: usize, key: Vec<KeyValue> },
    Insert,
}

struct Field {
    column: ColumnInfo,
    input: Entity<InputState>,
    original: Option<String>,
    null: bool,
}

impl Field {
    fn value(&self, cx: &gpui_kit::App) -> Option<String> {
        if self.null {
            None
        } else {
            Some(self.input.read(cx).value().to_string())
        }
    }
}

struct Inspector {
    mode: InspectorMode,
    fields: Vec<Field>,
    error: Option<String>,
}

struct Pending {
    summary: String,
    statement: WriteStatement,
}

pub struct TableTab {
    db: Db,
    /// The project folder, for the audit log.
    project: PathBuf,
    info: TableInfo,
    definition: Load<TableDefinition>,
    view: TableView,
    browse: Option<Browse>,
    grid: Entity<TableState<BrowseDelegate>>,
    page: PageState,
    /// Whether the last definition or page load failed because the connection was lost.
    connection_lost: bool,
    total: Option<Result<u64, String>>,
    filters: Vec<FilterRow>,
    show_filters: bool,
    page_size: Entity<TextSelect>,
    inspector: Option<Inspector>,
    pending: Vec<Pending>,
    show_sql: bool,
    apply: ApplyState,
    page_task: Option<Task<()>>,
    count_task: Option<Task<()>>,
    apply_task: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl TableTab {
    pub fn new(
        db: Db,
        project: PathBuf,
        info: TableInfo,
        view: TableView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let grid = cx.new(|cx| TableState::new(BrowseDelegate::default(), window, cx));
        let weak = cx.entity().downgrade();
        grid.update(cx, |grid, _| {
            let sort = weak.clone();
            grid.delegate_mut()
                .set_on_sort(Rc::new(move |column, direction, cx| {
                    sort.update(cx, |tab, cx| tab.set_sort(column, direction, cx))
                        .ok();
                }));
            let menu = weak.clone();
            grid.delegate_mut()
                .set_on_menu(Rc::new(move |popup, cell, cx| {
                    cell_menu(&menu, popup, cell, cx)
                }));
        });
        cx.subscribe_in(&grid, window, |this, _, event: &TableEvent, window, cx| {
            if let TableEvent::SelectRow(row) = event {
                this.open_edit(*row, window, cx);
            }
        })
        .detach();

        let sizes: Vec<SharedString> = PAGE_SIZES
            .iter()
            .map(|n| format!("{n} rows").into())
            .collect();
        let page_size = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(sizes),
                Some(IndexPath::new(0)),
                window,
                cx,
            )
        });
        cx.subscribe(
            &page_size,
            |this, select, _: &SelectEvent<SearchableVec<SharedString>>, cx| {
                let index = select
                    .read(cx)
                    .selected_index(cx)
                    .map(|i| i.row)
                    .unwrap_or(0);
                if let Some(browse) = this.browse.as_mut() {
                    browse.page_size = PAGE_SIZES[index.min(PAGE_SIZES.len() - 1)];
                    browse.page = 0;
                }
                this.load_page(cx);
            },
        )
        .detach();

        let mut tab = Self {
            db,
            project,
            info,
            definition: Load::Loading,
            view,
            browse: None,
            grid,
            page: PageState::Idle,
            connection_lost: false,
            total: None,
            filters: Vec::new(),
            show_filters: false,
            page_size,
            inspector: None,
            pending: Vec::new(),
            show_sql: false,
            apply: ApplyState::Idle,
            page_task: None,
            count_task: None,
            apply_task: None,
            focus_handle: cx.focus_handle(),
        };
        tab.load_definition(cx);
        tab
    }

    fn load_definition(&mut self, cx: &mut Context<Self>) {
        self.definition = Load::Loading;
        self.connection_lost = false;
        let load = self.db.session.definition(self.info.table.clone());
        cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                this.connection_lost = matches!(result, Err(QueryError::Connection(_)));
                this.on_definition(result.map_err(describe_error), cx);
            })
            .ok();
        })
        .detach();
    }

    /// The loaded page, for the status bar.
    pub fn page_status(&self) -> Option<String> {
        match &self.page {
            PageState::Loaded { rows, elapsed } => Some(format!(
                "{} rows · loaded in {}",
                thousands(*rows as u64),
                format_duration(*elapsed)
            )),
            _ => None,
        }
    }

    pub fn info(&self) -> &TableInfo {
        &self.info
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Replaces the tab's connection after a reconnect, retrying the definition
    /// or page load if it had failed.
    pub fn set_db(&mut self, db: Db, cx: &mut Context<Self>) {
        self.db = db;
        self.connection_lost = false;
        if matches!(self.definition, Load::Failed(_)) {
            self.load_definition(cx);
        } else if matches!(self.page, PageState::Failed(_)) {
            self.load_page(cx);
        }
        cx.notify();
    }

    pub fn view(&self) -> TableView {
        self.view
    }

    pub fn set_view(&mut self, view: TableView, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    fn definition(&self) -> Option<&TableDefinition> {
        match &self.definition {
            Load::Ready(definition) => Some(definition),
            _ => None,
        }
    }

    fn on_definition(&mut self, result: Result<TableDefinition, String>, cx: &mut Context<Self>) {
        match result {
            Ok(definition) => {
                let names = definition.columns.iter().map(|c| c.name.clone()).collect();
                self.browse = Some(
                    Browse::new(self.info.table.clone(), names)
                        .in_dialect(self.db.session.dialect()),
                );
                let columns = definition.columns.clone();
                self.grid.update(cx, |grid, cx| {
                    grid.delegate_mut().set_columns(columns, None);
                    grid.refresh(cx);
                });
                self.definition = Load::Ready(definition);
                self.load_page(cx);
            }
            Err(error) => self.definition = Load::Failed(error),
        }
        cx.notify();
    }

    /// Why editing is not possible, or `None` if it is.
    fn read_only_reason(&self) -> Option<&'static str> {
        if !self.db.can_write() {
            Some("Read-only connection: row editing is disabled in production.")
        } else if !self.info.kind.is_editable() {
            Some("Views cannot be edited row by row.")
        } else if self
            .definition()
            .is_some_and(|d| d.primary_key().is_empty())
        {
            Some("The table has no primary key: rows cannot be identified for editing.")
        } else {
            None
        }
    }

    fn edit_target(&self) -> Option<EditTarget> {
        let definition = self.definition()?;
        let dialect = self.db.session.dialect();
        Some(EditTarget {
            table: self.info.table.clone(),
            columns: definition.columns.iter().map(|c| c.name.clone()).collect(),
            primary_key: definition.primary_key(),
            binary_columns: definition
                .columns
                .iter()
                .filter(|c| {
                    dialect
                        .binary
                        .as_ref()
                        .is_some_and(|binary| (binary.is_type)(&c.data_type))
                })
                .map(|c| c.name.clone())
                .collect(),
            dialect,
        })
    }

    // Data -----------------------------------------------------------------

    fn load_page(&mut self, cx: &mut Context<Self>) {
        let (Some(browse), Some(definition)) = (&self.browse, self.definition()) else {
            return;
        };
        let pk = definition.primary_key();
        let (page_sql, count_sql) = match (browse.page_sql(&pk), browse.count_sql()) {
            (Ok(page), Ok(count)) => (page, count),
            (Err(error), _) | (_, Err(error)) => {
                self.page = PageState::Failed(error.to_string());
                cx.notify();
                return;
            }
        };

        self.page = PageState::Loading;
        self.connection_lost = false;
        self.inspector = None;
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().set_loading(true);
            grid.clear_selection(cx);
            cx.notify();
        });

        let started = Instant::now();
        let page = self.db.session.fetch_all(page_sql, RunOptions::default());
        self.page_task = Some(cx.spawn(async move |this, cx| {
            let result = page.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(set) => {
                        this.page = PageState::Loaded {
                            rows: set.rows(),
                            elapsed: started.elapsed(),
                        };
                        this.grid.update(cx, |grid, cx| {
                            grid.delegate_mut().clear_marks();
                            grid.delegate_mut().set_page(set);
                            grid.refresh(cx);
                        });
                    }
                    Err(error) => {
                        this.connection_lost = matches!(error, QueryError::Connection(_));
                        this.page = PageState::Failed(describe_error(error));
                        this.grid.update(cx, |grid, cx| {
                            grid.delegate_mut().set_loading(false);
                            cx.notify();
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        }));

        // Counting can be expensive on huge tables: it gets its own timeout.
        let count = self.db.session.fetch_all(
            count_sql,
            RunOptions {
                statement_timeout: Duration::from_secs(5),
                ..RunOptions::default()
            },
        );
        self.count_task = Some(cx.spawn(async move |this, cx| {
            let result = count.await;
            this.update(cx, |this, cx| {
                this.total = Some(result.map_err(describe_error).and_then(|set| {
                    set.cell(0, 0)
                        .flatten()
                        .and_then(|n| n.parse().ok())
                        .ok_or_else(|| "?".into())
                }));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn set_sort(&mut self, column: String, direction: Option<Direction>, cx: &mut Context<Self>) {
        if self.has_pending() {
            return;
        }
        let Some(browse) = self.browse.as_mut() else {
            return;
        };
        browse.sort = direction
            .map(|direction| {
                vec![Sort {
                    column: column.clone(),
                    direction,
                }]
            })
            .unwrap_or_default();
        browse.page = 0;
        self.load_page(cx);
    }

    fn clear_sort(&mut self, cx: &mut Context<Self>) {
        let Some(columns) = self.definition().map(|d| d.columns.clone()) else {
            return;
        };
        if let Some(browse) = self.browse.as_mut() {
            browse.sort.clear();
            browse.page = 0;
            self.grid.update(cx, |grid, cx| {
                grid.delegate_mut().set_columns(columns, None);
                grid.refresh(cx);
            });
            self.load_page(cx);
        }
    }

    fn go_to_page(&mut self, page: u64, cx: &mut Context<Self>) {
        if let Some(browse) = self.browse.as_mut() {
            browse.page = page;
            self.load_page(cx);
        }
    }

    fn page_count(&self) -> Option<u64> {
        let browse = self.browse.as_ref()?;
        match &self.total {
            Some(Ok(total)) => Some(total.div_ceil(browse.page_size.max(1)).max(1)),
            _ => None,
        }
    }

    // Filters --------------------------------------------------------------

    fn toggle_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_filters = !self.show_filters;
        if self.show_filters && self.filters.is_empty() {
            self.add_filter(window, cx);
        }
        cx.notify();
    }

    fn add_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(definition) = self.definition() else {
            return;
        };
        let columns: Vec<SharedString> = definition
            .columns
            .iter()
            .map(|c| c.name.clone().into())
            .collect();
        let ops: Vec<SharedString> = FilterOp::ALL.iter().map(|op| op.label().into()).collect();
        let column = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(columns),
                Some(IndexPath::new(0)),
                window,
                cx,
            )
        });
        let op = cx.new(|cx| {
            SelectState::new(SearchableVec::new(ops), Some(IndexPath::new(0)), window, cx)
        });
        let value = cx.new(|cx| InputState::new(window, cx).placeholder("value"));
        cx.subscribe(
            &op,
            |_, _, _: &SelectEvent<SearchableVec<SharedString>>, cx| cx.notify(),
        )
        .detach();
        cx.subscribe_in(&value, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.apply_filters(cx);
            }
        })
        .detach();
        self.filters.push(FilterRow { column, op, value });
        cx.notify();
    }

    fn remove_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.filters.len() {
            self.filters.remove(index);
        }
        self.apply_filters(cx);
    }

    fn apply_filters(&mut self, cx: &mut Context<Self>) {
        if self.has_pending() {
            return;
        }
        let filters: Vec<Filter> = self
            .filters
            .iter()
            .filter_map(|row| {
                let column = row.column.read(cx).selected_value()?.to_string();
                let op_index = row
                    .op
                    .read(cx)
                    .selected_index(cx)
                    .map(|i| i.row)
                    .unwrap_or(0);
                Some(Filter {
                    column,
                    op: FilterOp::ALL[op_index.min(FilterOp::ALL.len() - 1)],
                    value: row.value.read(cx).value().to_string(),
                })
            })
            .collect();
        if let Some(browse) = self.browse.as_mut() {
            browse.filters = filters;
            browse.page = 0;
        }
        self.load_page(cx);
    }

    /// Filters the table to rows where `column` has `value` (or is NULL).
    /// Reuses a trailing filter row that is still empty.
    fn filter_by(
        &mut self,
        column: String,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_pending() {
            return;
        }
        let Some(column_index) = self
            .definition()
            .and_then(|d| d.columns.iter().position(|c| c.name == column))
        else {
            return;
        };
        let reusable = self
            .filters
            .last()
            .is_some_and(|row| row.value.read(cx).value().is_empty());
        if !reusable {
            self.add_filter(window, cx);
        }
        let Some(row) = self.filters.last() else {
            return;
        };
        let op = if value.is_some() {
            FilterOp::Equals
        } else {
            FilterOp::IsNull
        };
        let op_index = FilterOp::ALL.iter().position(|o| *o == op);
        row.column.update(cx, |select, cx| {
            select.set_selected_index(Some(IndexPath::new(column_index)), window, cx)
        });
        row.op.update(cx, |select, cx| {
            select.set_selected_index(op_index.map(IndexPath::new), window, cx)
        });
        row.value.update(cx, |input, cx| {
            input.set_value(value.unwrap_or_default(), window, cx)
        });
        self.show_filters = true;
        self.apply_filters(cx);
    }

    /// Stages deleting the row, as Delete in the inspector does.
    fn delete_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.open_edit(row, window, cx);
        self.stage_delete(cx);
    }

    fn active_filters(&self) -> usize {
        self.browse.as_ref().map(|b| b.filters.len()).unwrap_or(0)
    }

    // Inspector and changes ------------------------------------------------

    fn open_edit(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(definition) = self.definition() else {
            return;
        };
        let columns = definition.columns.clone();
        let pk = definition.primary_key();
        let originals: Vec<Option<String>> = {
            let grid = self.grid.read(cx).delegate();
            (0..columns.len())
                .map(|index| grid.original(row, index).flatten().map(str::to_owned))
                .collect()
        };
        let key: Vec<KeyValue> = columns
            .iter()
            .zip(&originals)
            .filter(|(column, _)| pk.contains(&column.name))
            .filter_map(|(column, value)| {
                value.clone().map(|value| KeyValue {
                    column: column.name.clone(),
                    value,
                })
            })
            .collect();
        let fields = columns
            .into_iter()
            .zip(originals)
            .map(|(column, original)| self.field(column, original, window, cx))
            .collect();
        self.inspector = Some(Inspector {
            mode: InspectorMode::Edit { row, key },
            fields,
            error: None,
        });
        cx.notify();
    }

    fn open_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(definition) = self.definition() else {
            return;
        };
        let columns: Vec<ColumnInfo> = definition
            .columns
            .iter()
            .filter(|c| !c.generated)
            .cloned()
            .collect();
        let fields = columns
            .into_iter()
            .map(|column| {
                let mut field = self.field(column, None, window, cx);
                // Empty = the column's DEFAULT, not NULL.
                field.null = false;
                field
            })
            .collect();
        self.inspector = Some(Inspector {
            mode: InspectorMode::Insert,
            fields,
            error: None,
        });
        self.grid.update(cx, |grid, cx| grid.clear_selection(cx));
        cx.notify();
    }

    fn field(
        &self,
        column: ColumnInfo,
        original: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Field {
        let hint = match (&original, &column.default) {
            (None, Some(default)) => format!("DEFAULT {default}"),
            (None, None) => "NULL".to_string(),
            _ => String::new(),
        };
        let initial = original.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(hint)
                .default_value(initial)
        });
        let name = column.name.clone();
        cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(field) = this.inspector.as_mut().and_then(|inspector| {
                    inspector.fields.iter_mut().find(|f| f.column.name == name)
                })
            {
                field.null = false;
                cx.notify();
            }
        })
        .detach();
        Field {
            null: original.is_none(),
            column,
            input,
            original,
        }
    }

    fn toggle_null(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self
            .inspector
            .as_mut()
            .and_then(|i| i.fields.get_mut(index))
        {
            field.null = !field.null;
            if field.null {
                field
                    .input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            cx.notify();
        }
    }

    fn stage_inspector(&mut self, cx: &mut Context<Self>) {
        let (Some(inspector), Some(target)) = (self.inspector.as_ref(), self.edit_target()) else {
            return;
        };
        let (change, summary, row) = match &inspector.mode {
            InspectorMode::Edit { row, key } => {
                let cells: Vec<CellChange> = inspector
                    .fields
                    .iter()
                    .filter(|f| !f.column.generated)
                    .map(|f| CellChange {
                        column: f.column.name.clone(),
                        old: f.original.clone(),
                        new: f.value(cx),
                    })
                    .filter(|c| c.old != c.new)
                    .collect();
                let names: Vec<&str> = cells.iter().map(|c| c.column.as_str()).collect();
                let summary = format!("Edit {} · {}", describe_key(key), names.join(", "));
                (
                    RowChange::Update {
                        key: key.clone(),
                        cells,
                    },
                    summary,
                    Some(*row),
                )
            }
            InspectorMode::Insert => {
                let values = inspector
                    .fields
                    .iter()
                    // In a new row, an empty field gets the DEFAULT.
                    .map(|f| (f.column.name.clone(), f.value(cx).filter(|v| !v.is_empty())))
                    .collect::<Vec<_>>();
                let filled: Vec<&str> = values
                    .iter()
                    .filter(|(_, v)| v.is_some())
                    .map(|(n, _)| n.as_str())
                    .collect();
                let summary = if filled.is_empty() {
                    "New row with default values".to_string()
                } else {
                    format!("New row · {}", filled.join(", "))
                };
                (RowChange::Insert { values }, summary, None)
            }
        };

        match edit::build(&target, &change) {
            Ok(statement) => {
                if let (Some(row), RowChange::Update { cells, .. }) = (row, &change) {
                    let columns: Vec<String> = target.columns.clone();
                    self.grid.update(cx, |grid, cx| {
                        for cell in cells {
                            if let Some(index) = columns.iter().position(|c| *c == cell.column) {
                                grid.delegate_mut().mark_edit(row, index, cell.new.clone());
                            }
                        }
                        cx.notify();
                    });
                }
                self.pending.push(Pending { summary, statement });
                self.inspector = None;
                self.apply = ApplyState::Idle;
            }
            Err(error) => {
                if let Some(inspector) = self.inspector.as_mut() {
                    inspector.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn stage_delete(&mut self, cx: &mut Context<Self>) {
        let (Some(inspector), Some(target)) = (self.inspector.as_ref(), self.edit_target()) else {
            return;
        };
        let InspectorMode::Edit { row, key } = &inspector.mode else {
            return;
        };
        let (row, key) = (*row, key.clone());
        match edit::build(&target, &RowChange::Delete { key: key.clone() }) {
            Ok(statement) => {
                self.pending.push(Pending {
                    summary: format!("Delete {}", describe_key(&key)),
                    statement,
                });
                self.grid.update(cx, |grid, cx| {
                    grid.delegate_mut().mark_deleted(row);
                    cx.notify();
                });
                self.inspector = None;
                self.apply = ApplyState::Idle;
            }
            Err(error) => {
                if let Some(inspector) = self.inspector.as_mut() {
                    inspector.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        self.pending.clear();
        self.show_sql = false;
        self.apply = ApplyState::Idle;
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().clear_marks();
            cx.notify();
        });
        cx.notify();
    }

    fn apply_pending(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_empty() || matches!(self.apply, ApplyState::Applying) {
            return;
        }
        let statements: Vec<WriteStatement> =
            self.pending.iter().map(|p| p.statement.clone()).collect();
        let sql = statements
            .iter()
            .map(|statement| format!("{};", statement.sql()))
            .collect::<Vec<_>>()
            .join("\n");
        let count = statements.len();
        self.apply = ApplyState::Applying;
        let apply = self.db.session.apply(statements);
        self.apply_task = Some(cx.spawn(async move |this, cx| {
            let result = apply.await;
            this.update(cx, |this, cx| {
                let (outcome, changed, failed) = match &result {
                    Ok(rows) => (
                        format!("Applied · {count} changes · {rows} rows"),
                        Some((count, *rows)),
                        false,
                    ),
                    Err(error) => (
                        format!(
                            "Apply failed: {} · nothing was kept",
                            describe_error(error.clone())
                        ),
                        None,
                        true,
                    ),
                };
                this.audit(&sql, outcome, changed, failed, cx);
                match result {
                    Ok(rows) => {
                        this.pending.clear();
                        this.show_sql = false;
                        this.apply = ApplyState::Applied(rows);
                        this.load_page(cx);
                    }
                    Err(error) => this.apply = ApplyState::Failed(describe_error(error)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Logs an apply of staged changes to the audit log, off the UI thread.
    fn audit(
        &self,
        sql: &str,
        outcome: String,
        changed: Option<(usize, u64)>,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        let record = AuditRecord::new(
            &self.project,
            self.db.name.as_ref(),
            self.db.environment,
            "Row edits",
            AuditAction::Apply,
            sql,
        )
        .finished(outcome, changed, failed);
        audit::append_in_background(record, cx);
    }

    // Render ---------------------------------------------------------------

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filters = self.active_filters();
        let sort = self.browse.as_ref().and_then(|b| b.sort.first().cloned());
        let writable = self.read_only_reason().is_none() && self.definition().is_some();
        let locked = self.has_pending();
        let data = self.view == TableView::Data;
        let mac = cfg!(target_os = "macos");

        h_flex()
            .h(px(46.))
            .px_3()
            .gap(px(6.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .text_size(px(12.5))
            .child(
                chrome::segmented()
                    .child(
                        chrome::segment("view-data", AppIcon::Table, "Data", data).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.view = TableView::Data;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        chrome::segment("view-definition", IconName::FileText, "Definition", !data)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.view = TableView::Definition;
                                cx.notify();
                            })),
                    ),
            )
            .child(chrome::toolbar_divider())
            .when(data, |row| {
                row.child(
                    h_flex()
                        .id("filters")
                        .pressable("Filter")
                        .h(px(30.))
                        .gap(px(6.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .when(self.show_filters, |b| b.bg(color(theme::ACTIVE)))
                        .text_color(color(theme::TEXT))
                        .hover(|s| s.bg(color(theme::ACTIVE)))
                        .child(Icon::new(AppIcon::Filter).size(px(13.)))
                        .child("Filter")
                        .when(filters > 0, |b| {
                            b.child(
                                div()
                                    .min_w(px(16.))
                                    .h(px(16.))
                                    .px(px(4.))
                                    .rounded(px(8.))
                                    .bg(color(theme::ACCENT_FILL))
                                    .text_color(color(0xffffff))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(filters.to_string()),
                            )
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_filters(window, cx)),
                        ),
                )
                .child(
                    h_flex()
                        .h(px(30.))
                        .gap(px(6.))
                        .px(px(8.))
                        .text_color(color(0xc7c7cc))
                        .child(Icon::new(AppIcon::Sort).size(px(13.)))
                        .child(match &sort {
                            Some(sort) => format!(
                                "{}, {}",
                                sort.column,
                                if sort.direction == Direction::Ascending {
                                    "ascending"
                                } else {
                                    "descending"
                                }
                            ),
                            None => "Primary key order · click a header to sort".into(),
                        })
                        .when(sort.is_some() && !locked, |row| {
                            row.child(
                                div()
                                    .id("clear-sort")
                                    .pressable("Clear sort")
                                    .size(px(18.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.))
                                    .text_color(color(theme::TEXT_TERTIARY))
                                    .hover(|s| {
                                        s.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT))
                                    })
                                    .child(Icon::new(IconName::Close).size(px(11.)))
                                    .on_click(cx.listener(|this, _, _, cx| this.clear_sort(cx))),
                            )
                        }),
                )
                .child(
                    chrome::icon_button(
                        "refresh",
                        AppIcon::Reload,
                        if mac {
                            "Reload  ⌘R"
                        } else {
                            "Reload  Ctrl+R"
                        },
                        !locked,
                    )
                    .when(!locked, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.load_page(cx)))
                    }),
                )
                .child(
                    h_flex()
                        .id("insert")
                        .h(px(30.))
                        .gap(px(6.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .text_color(color(if writable { 0xc7c7cc } else { 0x4a4a50 }))
                        .when(writable, |b| {
                            b.hover(|s| s.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT)))
                                .pressable("Add row")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.view = TableView::Data;
                                    this.open_insert(window, cx);
                                }))
                        })
                        .child(Icon::new(IconName::Plus).size(px(14.)))
                        .child("Add row"),
                )
            })
            .child(div().flex_1())
            .children(self.render_apply_status())
            .children(self.render_changes_pill(cx))
            .when(!self.db.can_write(), |row| {
                row.child(
                    h_flex()
                        .h(px(30.))
                        .gap(px(6.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(color(theme::CONTROL_BORDER))
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(Icon::new(AppIcon::Lock).size(px(12.)))
                        .child("Read-only"),
                )
            })
    }

    /// Staged row changes, in the toolbar: Review shows their SQL.
    fn render_changes_pill(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let pending = self.pending.len();
        if pending == 0 {
            return None;
        }
        let saving = matches!(self.apply, ApplyState::Applying);
        Some(
            chrome::pill()
                .child(chrome::dot(theme::AMBER))
                .child(div().text_color(color(0xc7c7cc)).child(if pending == 1 {
                    "1 change staged".to_string()
                } else {
                    format!("{pending} changes staged")
                }))
                .child(
                    chrome::pill_button(
                        "show-sql",
                        if self.show_sql { "Hide SQL" } else { "Review" },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_sql = !this.show_sql;
                        cx.notify();
                    })),
                )
                .child(
                    chrome::pill_button("discard", "Discard", false).when(!saving, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.discard(cx)))
                    }),
                )
                .child(
                    chrome::pill_button("apply", if saving { "Saving…" } else { "Save" }, true)
                        .when(!saving, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.apply_pending(cx)))
                        }),
                ),
        )
    }

    /// The outcome of the last save, next to the changes.
    fn render_apply_status(&self) -> Option<AnyElement> {
        match &self.apply {
            ApplyState::Failed(error) => Some(
                div()
                    .max_w(px(420.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(color(theme::RED))
                    .child(error.clone())
                    .into_any_element(),
            ),
            ApplyState::Applied(rows) if self.pending.is_empty() => Some(
                div()
                    .text_size(px(12.))
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(format!(
                        "Saved · {}",
                        if *rows == 1 {
                            "1 row".to_string()
                        } else {
                            format!("{rows} rows")
                        }
                    ))
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    fn render_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.has_pending();
        let mut panel = v_flex()
            .px_3()
            .py_2()
            .gap_2()
            .flex_shrink_0()
            .bg(color(0x19191b))
            .border_b_1()
            .border_color(color(theme::HAIRLINE));
        for (index, row) in self.filters.iter().enumerate() {
            let op_index = row
                .op
                .read(cx)
                .selected_index(cx)
                .map(|i| i.row)
                .unwrap_or(0);
            let needs_value = FilterOp::ALL[op_index.min(FilterOp::ALL.len() - 1)].needs_value();
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(52.))
                            .text_size(px(12.))
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(if index == 0 { "Where" } else { "and" }),
                    )
                    .child(div().w(px(180.)).child(Select::new(&row.column).small()))
                    .child(div().w(px(170.)).child(Select::new(&row.op).small()))
                    .when(needs_value, |r| {
                        r.child(div().w(px(260.)).child(Input::new(&row.value).small()))
                    })
                    .child(
                        Button::new(SharedString::from(format!("remove-filter-{index}")))
                            .xsmall()
                            .ghost()
                            .label("Remove")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_filter(index, cx)),
                            ),
                    ),
            );
        }
        panel.child(
            h_flex()
                .gap_2()
                .pl(px(60.))
                .child(
                    Button::new("add-filter")
                        .xsmall()
                        .ghost()
                        .label("+ Add condition")
                        .on_click(cx.listener(|this, _, window, cx| this.add_filter(window, cx))),
                )
                .child(
                    Button::new("apply-filters")
                        .xsmall()
                        .primary()
                        .label("Apply")
                        .disabled(locked)
                        .on_click(cx.listener(|this, _, _, cx| this.apply_filters(cx))),
                )
                .when(locked, |row| {
                    row.child(muted("Save or discard changes to filter."))
                }),
        )
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let inspector = self.inspector.as_ref()?;
        let reason = self.read_only_reason();
        let editable = reason.is_none();
        let mono = cx.theme().mono_font_family.clone();
        let title = match &inspector.mode {
            InspectorMode::Edit { key, .. } => format!("Row {}", describe_key(key)),
            InspectorMode::Insert => "New row".to_string(),
        };

        let mut fields = v_flex().gap_3();
        for (index, field) in inspector.fields.iter().enumerate() {
            let column = &field.column;
            let locked = !editable || column.generated;
            fields = fields.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .text_size(px(12.))
                            .children(column.primary_key.then(|| {
                                Icon::new(AppIcon::Key)
                                    .size(px(11.))
                                    .text_color(color(theme::AMBER))
                            }))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(column.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(px(11.))
                                    .text_color(color(theme::TEXT_TERTIARY))
                                    .child(column.data_type.clone()),
                            )
                            .child(div().flex_1())
                            .when(
                                column.nullable
                                    && !locked
                                    && matches!(inspector.mode, InspectorMode::Edit { .. }),
                                |row| {
                                    row.child(
                                        Button::new(SharedString::from(format!("null-{index}")))
                                            .xsmall()
                                            .ghost()
                                            .label("NULL")
                                            .selected(field.null)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.toggle_null(index, window, cx)
                                            })),
                                    )
                                },
                            ),
                    )
                    .child(Input::new(&field.input).small().disabled(locked))
                    .when_some(column.foreign_key.as_ref(), |col, fk| {
                        col.child(muted(format!("→ {}.{}", fk.table, fk.column)))
                    }),
            );
        }

        let actions = match (&inspector.mode, editable) {
            (_, false) => h_flex().child(muted(reason.unwrap_or_default())),
            (InspectorMode::Edit { .. }, true) => h_flex()
                .gap_2()
                .child(
                    Button::new("delete-row")
                        .small()
                        .ghost()
                        .icon(Icon::new(AppIcon::Trash))
                        .label("Delete row")
                        .on_click(cx.listener(|this, _, _, cx| this.stage_delete(cx))),
                )
                .child(div().flex_1())
                .child(
                    Button::new("stage-row")
                        .small()
                        .primary()
                        .label("Stage change")
                        .on_click(cx.listener(|this, _, _, cx| this.stage_inspector(cx))),
                ),
            (InspectorMode::Insert, true) => h_flex().gap_2().child(div().flex_1()).child(
                Button::new("stage-insert")
                    .small()
                    .primary()
                    .label("Stage change")
                    .on_click(cx.listener(|this, _, _, cx| this.stage_inspector(cx))),
            ),
        };

        Some(
            v_flex()
                .w(px(340.))
                .h_full()
                .flex_shrink_0()
                .bg(color(theme::TOOLBAR))
                .border_l_1()
                .border_color(color(theme::HAIRLINE))
                .child(
                    h_flex()
                        .h(px(40.))
                        .px_3()
                        .gap_2()
                        .border_b_1()
                        .border_color(color(theme::HAIRLINE))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            Button::new("close-inspector")
                                .xsmall()
                                .ghost()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.inspector = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("inspector-fields")
                        .flex_1()
                        .overflow_y_scroll()
                        .p_3()
                        .child(fields),
                )
                .children(inspector.error.clone().map(|error| {
                    div()
                        .px_3()
                        .pb_2()
                        .text_size(px(12.))
                        .text_color(color(theme::RED))
                        .child(error)
                }))
                .child(
                    div()
                        .p_3()
                        .border_t_1()
                        .border_color(color(theme::HAIRLINE))
                        .child(actions),
                )
                .into_any_element(),
        )
    }

    fn render_sql(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let mut list = v_flex().gap_2();
        for pending in &self.pending {
            list = list.child(
                v_flex()
                    .gap(px(2.))
                    .child(muted(pending.summary.clone()))
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(11.5))
                            .text_color(color(theme::TEXT))
                            .child(format!("{};", pending.statement.sql())),
                    ),
            );
        }
        div()
            .id("pending-sql")
            .max_h(px(220.))
            .overflow_y_scroll()
            .flex_shrink_0()
            .px_4()
            .py_3()
            .bg(color(0x111113))
            .border_t_1()
            .border_color(color(theme::HAIRLINE))
            .child(
                v_flex()
                    .gap_2()
                    .child(muted("Runs in a single transaction; if any statement does not affect exactly one row, everything is rolled back."))
                    .child(list),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(browse) = self.browse.as_ref() else {
            return h_flex().h(px(36.)).into_any_element();
        };
        let page = browse.page;
        let pages = self.page_count();
        let locked = self.has_pending() || matches!(self.page, PageState::Loading);
        let total = match &self.total {
            Some(Ok(total)) => format!("{} rows", thousands(*total)),
            Some(Err(_)) => "Total unavailable (counting took too long)".into(),
            None => "Counting…".into(),
        };
        let failure = match &self.page {
            PageState::Failed(error) => Some(error.clone()),
            _ => None,
        };
        let first = page * browse.page_size;
        let shown = match &self.page {
            PageState::Loaded { rows, .. } if *rows > 0 => format!(
                "{}–{} of {total}",
                thousands(first + 1),
                thousands(first + *rows as u64)
            ),
            PageState::Loading => "Loading…".into(),
            _ => total,
        };
        let can_back = !locked && page > 0;
        let can_forward = !locked && !pages.is_some_and(|p| page + 1 >= p);

        h_flex()
            .h(px(36.))
            .px_3()
            .gap(px(10.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(color(theme::HAIRLINE))
            .text_size(px(12.))
            .text_color(color(theme::TEXT_SECONDARY))
            .child(div().child(shown))
            .children(failure.map(|error| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(color(theme::RED))
                    .child(error)
            }))
            .when(self.connection_lost, |row| {
                row.child(
                    chrome::pill_button("reconnect-table", "Reconnect", true).on_click(
                        cx.listener(|this, _, _, cx| {
                            cx.emit(ReconnectConnection(this.db.name.clone()));
                        }),
                    ),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .w(px(130.))
                    .child(Select::new(&self.page_size).xsmall().disabled(locked)),
            )
            .child(
                chrome::icon_button(
                    "prev-page",
                    IconName::ChevronLeft,
                    "Previous Page",
                    can_back,
                )
                .when(can_back, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to_page(page.saturating_sub(1), cx)
                    }))
                }),
            )
            .child(div().child(format!(
                "Page {} of {}",
                page + 1,
                pages.map(|p| p.to_string()).unwrap_or_else(|| "?".into())
            )))
            .child(
                chrome::icon_button(
                    "next-page",
                    IconName::ChevronRight,
                    "Next Page",
                    can_forward,
                )
                .when(can_forward, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| this.go_to_page(page + 1, cx)))
                }),
            )
            .into_any_element()
    }
}

fn describe_key(key: &[KeyValue]) -> String {
    key.iter()
        .map(|k| format!("{}={}", k.column, k.value))
        .collect::<Vec<_>>()
        .join(", ")
}

impl EventEmitter<ReconnectConnection> for TableTab {}

impl Focusable for TableTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TableTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let content: AnyElement = match (&self.definition, self.view) {
            (Load::Loading, _) => placeholder("Loading definition…"),
            (Load::Failed(error), _) => placeholder(error.clone()),
            (Load::Ready(definition), TableView::Definition) => {
                definition::render(&self.info, definition, mono)
            }
            (Load::Ready(_), TableView::Data) => h_flex()
                .size_full()
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .child(DataTable::new(&self.grid).stripe(true).bordered(false)),
                )
                .children(self.render_inspector(cx))
                .into_any_element(),
        };

        v_flex()
            .size_full()
            .key_context("TableTab")
            .pane(&self.focus_handle)
            .on_action(cx.listener(|this, _: &SaveTableChanges, _, cx| this.apply_pending(cx)))
            .on_action(cx.listener(|this, _: &ReloadTable, _, cx| {
                if !this.has_pending() {
                    this.load_page(cx);
                }
            }))
            .child(self.render_toolbar(cx))
            .when(self.show_filters && self.view == TableView::Data, |col| {
                col.child(self.render_filters(cx))
            })
            .child(div().flex_1().min_h_0().child(content))
            .when(self.show_sql && !self.pending.is_empty(), |col| {
                col.child(self.render_sql(cx))
            })
            .when(self.view == TableView::Data, |col| {
                col.child(self.render_footer(cx))
            })
    }
}

/// The table tab's items in a cell's context menu, after the copy items.
fn cell_menu(tab: &WeakEntity<TableTab>, menu: PopupMenu, cell: &Cell, cx: &App) -> PopupMenu {
    let Some(state) = tab.upgrade() else {
        return menu;
    };
    let state = state.read(cx);
    let writable = state.read_only_reason().is_none();
    let locked = state.has_pending();
    let row = cell.row;
    let (column, value) = (
        cell.column_name().to_string(),
        cell.value().map(str::to_owned),
    );
    menu.item(
        item("Edit Row…", tab, move |tab, window, cx| {
            tab.open_edit(row, window, cx)
        })
        .icon(AppIcon::Pencil),
    )
    .item(
        item("Delete Row", tab, move |tab, window, cx| {
            tab.delete_row(row, window, cx)
        })
        .icon(AppIcon::Trash)
        .disabled(!writable),
    )
    .separator()
    .item(
        item(
            if value.is_some() {
                "Filter by This Value"
            } else {
                "Filter by NULL"
            },
            tab,
            move |tab, window, cx| tab.filter_by(column.clone(), value.clone(), window, cx),
        )
        .icon(AppIcon::Filter)
        // Filters reload the page, which would drop staged changes.
        .disabled(locked),
    )
}
