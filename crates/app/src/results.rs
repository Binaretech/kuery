//! Results table: a `TableDelegate` over the columnar [`ResultSet`].
//!
//! The table is virtualized; only visible cells are requested and formatted.

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::table::{Column, TableDelegate, TableState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, Styled as _, Window, div, px,
};
use kuery_core::result_set::{Batch, BatchBuilder, ColumnKind, ResultSet};

use crate::context_menus::{Cell, copy_cell_items};
use crate::theme;

/// Items a tab adds to a row's context menu, above the copy items.
pub type RowMenu = Rc<dyn Fn(PopupMenu, usize, u64, &App) -> PopupMenu>;

/// Characters a cell shows in the grid; the inspector shows the whole value.
const CELL_PREVIEW: usize = 200;

#[derive(Default)]
pub struct ResultsDelegate {
    set: ResultSet,
    columns: Vec<Column>,
    running: bool,
    /// Counts the results shown, so a view can tell they were replaced.
    generation: u64,
    /// What the grid is narrowed to and the rows left, shown in place of
    /// all of them. Gone when rows arrive or a new query starts.
    filtered: Option<(String, ResultSet)>,
    /// The cell last right-clicked, for the row's context menu.
    menu_cell: Option<(usize, usize)>,
    row_menu: Option<RowMenu>,
}

impl ResultsDelegate {
    /// Replace a complete preview while retaining the shared grid renderer.
    pub fn load(&mut self, set: ResultSet) {
        self.start();
        self.set_columns(set.columns().to_vec());
        self.set = set;
        self.finish();
    }
    /// Prepares a new query: clears the table and marks it as running.
    pub fn start(&mut self) {
        *self = Self {
            running: true,
            generation: self.generation + 1,
            row_menu: self.row_menu.take(),
            ..Self::default()
        };
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether rows may still arrive.
    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn set_row_menu(&mut self, menu: Option<RowMenu>) {
        self.row_menu = menu;
    }

    pub fn set_columns(&mut self, names: Vec<String>) {
        self.columns = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let width = (name.len() as f32 * 8.0 + 40.0).clamp(140.0, 320.0);
                Column::new(
                    SharedString::from(format!("c{index}")),
                    SharedString::from(name.clone()),
                )
                .width(px(width))
            })
            .collect();
        self.set = ResultSet::new(names);
    }

    /// Shows `rows` under `columns` at once, for results that arrive whole
    /// (Redis replies and key values).
    pub fn show(&mut self, columns: Vec<String>, rows: &[Vec<Option<String>>]) {
        self.start();
        let width = columns.len();
        self.set_columns(columns);
        let mut builder = BatchBuilder::new(width, rows.len());
        for row in rows {
            builder.push_row(|index| row.get(index).and_then(|value| value.as_deref()));
        }
        if builder.rows() > 0 {
            self.push(builder.finish());
        }
        self.finish();
    }

    pub fn set_kinds(&mut self, kinds: Vec<ColumnKind>) {
        self.set.set_kinds(kinds);
    }

    pub fn push(&mut self, batch: Batch) {
        self.filtered = None;
        self.set.push(batch);
    }

    pub fn finish(&mut self) {
        self.running = false;
    }

    pub fn rows(&self) -> usize {
        self.set.rows()
    }

    pub fn memory_size(&self) -> usize {
        self.set.memory_size()
    }

    /// Everything received so far, whatever the grid is narrowed to.
    pub fn results(&self) -> &ResultSet {
        &self.set
    }

    /// The rows in the grid: the results, or those a filter leaves.
    pub fn shown(&self) -> &ResultSet {
        self.filtered.as_ref().map_or(&self.set, |(_, rows)| rows)
    }

    /// What the grid is narrowed to, if it is.
    pub fn filter(&self) -> Option<&str> {
        self.filtered.as_ref().map(|(label, _)| label.as_str())
    }

    /// Narrows the grid to `rows` of the results, named `label`; `None`
    /// shows all of them again. What a view kept about a cell is stale.
    pub fn set_filtered(&mut self, filtered: Option<(String, ResultSet)>) {
        self.filtered = filtered;
        self.generation += 1;
        self.menu_cell = None;
    }

    fn is_numeric(&self, column: usize) -> bool {
        self.set
            .kinds()
            .get(column)
            .is_some_and(|kind| kind.is_numeric())
    }

    fn cell(&self, row: usize, column: usize) -> Cell {
        Cell {
            row,
            column,
            columns: self.set.columns().to_vec(),
            values: (0..self.set.columns().len())
                .map(|index| self.shown().cell(row, index).flatten().map(str::to_owned))
                .collect(),
            absent: false,
        }
    }
}

impl TableDelegate for ResultsDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.shown().rows()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    /// Numeric columns' headers sit right, over their figures.
    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .when(self.is_numeric(col_ix), |th| th.justify_end())
            .child(div().truncate().child(self.columns[col_ix].name.clone()))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let numeric = self.is_numeric(col_ix);
        // Numbers in figures of one width; text in the interface face, as in
        // a table's data grid.
        let cell: AnyElement = match self.shown().cell(row_ix, col_ix) {
            Some(Some(text)) => div()
                .when(numeric, |value| value.font_family(mono))
                .truncate()
                .child(cell_preview(text))
                .into_any_element(),
            Some(None) => div()
                .italic()
                .text_color(cx.theme().muted_foreground)
                .child("NULL")
                .into_any_element(),
            None => div().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .when(numeric, |cell| cell.justify_end())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |table, _, _, _| {
                    table.delegate_mut().menu_cell = Some((row_ix, col_ix));
                }),
            )
            .child(cell)
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let column = match self.menu_cell {
            Some((row, column)) if row == row_ix => column,
            _ => 0,
        };
        let menu = match &self.row_menu {
            Some(row_menu) => row_menu(menu, row_ix, self.generation, cx).separator(),
            None => menu,
        };
        copy_cell_items(menu, &self.cell(row_ix, column), None)
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::color(theme::TEXT_TERTIARY))
            .child(if self.running {
                "Running…"
            } else if self.filtered.is_some() {
                "No rows match"
            } else {
                "No rows"
            })
    }

    fn loading(&self, _: &App) -> bool {
        self.running && self.set.rows() == 0 && !self.columns.is_empty()
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        match self.shown().cell(row_ix, col_ix) {
            Some(Some(text)) => text.to_owned(),
            _ => String::new(),
        }
    }
}

/// The start of `text` on one line: a cell is drawn on every frame it is
/// visible, so a value of megabytes must not be copied whole each time.
fn cell_preview(text: &str) -> SharedString {
    let mut preview: String = text
        .chars()
        .take(CELL_PREVIEW)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().nth(CELL_PREVIEW).is_some() {
        preview.push('…');
    }
    preview.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_show_the_start_of_long_values_on_one_line() {
        assert_eq!(cell_preview("a\tb\nc").as_ref(), "a b c");
        let long = "é".repeat(CELL_PREVIEW + 5);
        let preview = cell_preview(&long);
        assert_eq!(preview.chars().count(), CELL_PREVIEW + 1);
        assert!(preview.ends_with('…'));
        assert_eq!(cell_preview(&"x".repeat(CELL_PREVIEW)).len(), CELL_PREVIEW);
    }

    #[test]
    fn a_filter_narrows_the_grid_and_keeps_the_results() {
        let mut delegate = ResultsDelegate::default();
        delegate.show(
            vec!["status".into()],
            &[
                vec![Some("paid".into())],
                vec![Some("failed".into())],
                vec![Some("paid".into())],
            ],
        );
        let generation = delegate.generation();
        let paid = delegate.results().keep(|row| row[0] == Some("paid"));
        delegate.set_filtered(Some(("status = paid".into(), paid)));
        assert_eq!(delegate.shown().rows(), 2);
        assert_eq!(delegate.rows(), 3);
        assert_eq!(delegate.results().rows(), 3);
        assert_eq!(delegate.filter(), Some("status = paid"));
        assert_ne!(delegate.generation(), generation);
        assert_eq!(delegate.cell(1, 0).values, [Some("paid".to_string())]);

        // New results are not narrowed by the old filter.
        delegate.show(vec!["status".into()], &[vec![Some("new".into())]]);
        assert_eq!(delegate.filter(), None);
        assert_eq!(delegate.shown().rows(), 1);
    }

    #[test]
    fn reloaded_preview_replaces_old_columns_rows_and_types() {
        let mut delegate = ResultsDelegate::default();
        delegate.show(
            vec!["old".into(), "removed".into()],
            &[vec![Some("stale".into()), None]],
        );
        let mut set = ResultSet::new(vec!["amount".into()]);
        set.set_kinds(vec![ColumnKind::Number]);
        let mut batch = BatchBuilder::new(1, 2);
        batch.push_row(|_| Some("12.50"));
        batch.push_row(|_| None);
        set.push(batch.finish());
        delegate.load(set);
        assert_eq!(delegate.results().columns(), ["amount"]);
        assert_eq!(delegate.results().kinds(), [ColumnKind::Number]);
        assert_eq!(delegate.rows(), 2);
        assert_eq!(delegate.results().cell(0, 0), Some(Some("12.50")));
        assert_eq!(delegate.results().cell(1, 0), Some(None));
        assert!(!delegate.running);
    }
}
