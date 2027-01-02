//! Visualize: one tab for a result's columns, charts and dashboard.
//!
//! A pivot cell and its mark always refer to the same rows, even with
//! duplicate result column names.
mod dashboard;
mod export;
mod figures;
mod filters;
mod flow;
mod hover;
mod marks;
mod measures;
mod notes;
mod queries;
mod query_editor;
mod relationships;
mod tracks;
pub(crate) use queries::{OpenQuery, ProjectQueries};
pub(crate) use relationships::{SourceRequest, StudioInput};
mod views;
pub(crate) use views::{Board, DataSource, board_title};

use super::*;
use crate::chrome::Pane as _;
use crate::query_tab::{RunQuery, SaveQuery};
use crate::results::ResultsDelegate;
use crate::results_pane::ResultsPane;
use dashboard::{Chart, Dashboard, Plot};
use filters::Filter;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::table::TableState;
use gpui_kit::{App, Entity, FocusHandle, Focusable, PathBuilder, canvas, point};
use kuery_core::pivot::{self, Calculation, Measure, Pivot, Spec};
use notes::{Focus, Notes, QUIET, fit};

#[derive(Clone)]
struct Metric {
    base: Measure,
    calculation: Calculation,
    /// What the user calls it; the field and its aggregate when empty.
    label: String,
}

impl Metric {
    /// Sums and counts add up across groups; averages, ranks and shares do not.
    fn adds(&self) -> bool {
        self.calculation == Calculation::Value
            && matches!(
                self.base,
                Measure::Rows | Measure::Column(_, Aggregate::Sum | Aggregate::Count)
            )
    }
}

impl From<Measure> for Metric {
    fn from(base: Measure) -> Self {
        Self {
            base,
            calculation: Calculation::Value,
            label: String::new(),
        }
    }
}

/// A title or name as typed, in the length saved views keep.
fn clean(text: &str) -> String {
    let text: String = text.trim().chars().take(200).collect();
    text.trim_end().to_owned()
}

#[derive(Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Shape {
    #[default]
    Bars,
    Stacked,
    Lines,
    Area,
    Pivot,
    Kpi,
    /// Bars that run left to right.
    Horizontal,
    Donut,
    /// One point per group: the first value across, the second up, and its
    /// size by the third.
    Scatter,
    /// Stacked, with every group as tall: each split's share.
    StackedPercent,
    /// The first value as columns, the others as lines on an axis of their own.
    Combo,
    /// Each group adds to, or takes from, the ones before it.
    Waterfall,
    Funnel,
    Treemap,
    /// Lines on top of each other, filled.
    StackedArea,
    /// The values of a group as points on one line, and the gap between them.
    Dumbbell,
    /// The first value as a bar, and the second as the mark to reach.
    Bullet,
    /// How many rows fall in each range of the first field in the values.
    Histogram,
    /// The quartiles of the first field in the values, for each group.
    BoxPlot,
    /// Bands from each group to each value of the split.
    Flow,
    /// The latest figure, its change and the line that led to it.
    Trend,
    /// Words, with no data.
    Text,
}

/// The chart types, in the groups their menu lists them in.
const SHAPES: [(&str, &[Shape]); 5] = [
    (
        "Compare",
        &[
            Shape::Bars,
            Shape::Horizontal,
            Shape::Combo,
            Shape::Dumbbell,
            Shape::Bullet,
            Shape::Scatter,
            Shape::Pivot,
        ],
    ),
    (
        "Over time",
        &[
            Shape::Lines,
            Shape::Area,
            Shape::StackedArea,
            Shape::Waterfall,
        ],
    ),
    (
        "Parts of a whole",
        &[
            Shape::Stacked,
            Shape::StackedPercent,
            Shape::Donut,
            Shape::Treemap,
            Shape::Funnel,
            Shape::Flow,
        ],
    ),
    ("Distribution", &[Shape::Histogram, Shape::BoxPlot]),
    ("Figures and text", &[Shape::Kpi, Shape::Trend, Shape::Text]),
];

impl Shape {
    /// Whether it draws a series for each value of the split field.
    fn splits(self) -> bool {
        !matches!(
            self,
            Shape::Combo | Shape::Kpi | Shape::Bullet | Shape::BoxPlot | Shape::Text
        ) && !self.single()
    }

    /// Whether it draws the first value only.
    fn single(self) -> bool {
        matches!(
            self,
            Shape::Donut
                | Shape::Waterfall
                | Shape::Funnel
                | Shape::Treemap
                | Shape::Histogram
                | Shape::Trend
        )
    }

    /// Whether it groups or orders the rows in a way of its own.
    fn special(self) -> bool {
        matches!(
            self,
            Shape::Kpi | Shape::Histogram | Shape::BoxPlot | Shape::Trend | Shape::Text
        )
    }

    /// Whether the order of its groups, and how many it keeps, can change.
    fn ordered(self) -> bool {
        !matches!(
            self,
            Shape::Kpi | Shape::Histogram | Shape::Trend | Shape::Text
        )
    }

    /// Whether it needs two values for each group.
    fn pairs(self) -> bool {
        matches!(
            self,
            Shape::Scatter | Shape::Combo | Shape::Bullet | Shape::Dumbbell
        )
    }

    /// Whether a line can mark the average of its values.
    fn averages(self) -> bool {
        self.trends() || self == Shape::Horizontal
    }

    /// Whether a line can show where its values go from group to group.
    fn trends(self) -> bool {
        matches!(self, Shape::Bars | Shape::Lines | Shape::Area)
    }

    /// Whether a line can mark a value to reach.
    fn targets(self) -> bool {
        self.averages()
            || matches!(
                self,
                Shape::Stacked | Shape::StackedPercent | Shape::StackedArea | Shape::Combo
            )
    }

    /// Whether its groups run along an axis, with room for words over them.
    fn annotates(self) -> bool {
        matches!(self, Shape::Waterfall | Shape::Histogram)
            || (self.targets() && self != Shape::Horizontal)
    }

    /// Whether some of its groups can stand out from the others.
    fn highlights(self) -> bool {
        !matches!(self, Shape::Kpi | Shape::Trend | Shape::Text)
    }

    fn stack(self) -> Stack {
        match self {
            Shape::Stacked | Shape::StackedArea => Stack::Total,
            Shape::StackedPercent => Stack::Share,
            _ => Stack::None,
        }
    }

    fn icon(self) -> AppIcon {
        match self {
            Shape::Bars => AppIcon::Chart,
            Shape::Stacked => AppIcon::ChartStacked,
            Shape::Lines => AppIcon::ChartLine,
            Shape::Area => AppIcon::ChartArea,
            Shape::Pivot => AppIcon::Pivot,
            Shape::Kpi => AppIcon::Gauge,
            Shape::Horizontal => AppIcon::ChartBar,
            Shape::Donut => AppIcon::ChartPie,
            Shape::Scatter => AppIcon::ChartScatter,
            Shape::StackedPercent => AppIcon::Percent,
            Shape::Combo => AppIcon::ChartCombo,
            Shape::Waterfall => AppIcon::ChartWaterfall,
            Shape::Funnel => AppIcon::Filter,
            Shape::Treemap => AppIcon::ChartTreemap,
            Shape::StackedArea => AppIcon::ChartLayers,
            Shape::Dumbbell => AppIcon::ChartGap,
            Shape::Bullet => AppIcon::Target,
            Shape::Histogram => AppIcon::ChartHistogram,
            Shape::BoxPlot => AppIcon::ChartBox,
            Shape::Flow => AppIcon::ChartFlow,
            Shape::Trend => AppIcon::Trend,
            Shape::Text => AppIcon::TextType,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Shape::Bars => "Columns",
            Shape::Stacked => "Stacked columns",
            Shape::Lines => "Lines",
            Shape::Area => "Area",
            Shape::Pivot => "Table",
            Shape::Kpi => "KPI",
            Shape::Horizontal => "Bars",
            Shape::Donut => "Donut",
            Shape::Scatter => "Scatter",
            Shape::StackedPercent => "100% stacked columns",
            Shape::Combo => "Columns and lines",
            Shape::Waterfall => "Waterfall",
            Shape::Funnel => "Funnel",
            Shape::Treemap => "Treemap",
            Shape::StackedArea => "Stacked area",
            Shape::Dumbbell => "Gap between values",
            Shape::Bullet => "Value against target",
            Shape::Histogram => "Histogram",
            Shape::BoxPlot => "Box plot",
            Shape::Flow => "Flow",
            Shape::Trend => "KPI with trend",
            Shape::Text => "Text",
        }
    }
}

/// How many groups a chart keeps, after ordering them.
const LIMITS: [Option<usize>; 5] = [None, Some(5), Some(10), Some(20), Some(50)];

/// The order of a chart's groups.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Natural,
    Descending,
    Ascending,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Sort::Natural => "Natural order",
            Sort::Descending => "Highest first",
            Sort::Ascending => "Lowest first",
        }
    }

    fn is_natural(&self) -> bool {
        *self == Sort::Natural
    }
}

/// The source owns only a weak back-reference. Closing it leaves the last
/// result available here without keeping the SQL editor or connection alive.
pub(crate) struct Studio {
    title: SharedString,
    /// The queries the charts draw from. One opened on a tab's result starts
    /// with that one.
    queries: Vec<queries::Query>,
    /// The query in the Columns and Chart pages.
    current: u64,
    next_query: u64,
    /// What `set` gives while there is no query.
    empty: ResultSet,
    /// The project this is in, which has the saved queries and connections.
    project: Option<ProjectQueries>,
    /// Set for a dashboard of the project: it stays one with no charts.
    board: Option<views::BoardFile>,
    query_editor: Option<query_editor::Draft>,
    /// The list of queries is in view, next to the dashboard.
    queries_open: bool,
    /// The Columns page is in view, over the chart or the dashboard.
    columns_page: bool,
    /// The name the dashboard and its exports carry.
    board_title: Entity<InputState>,
    title_text: String,
    /// A title read from a saved view, put in the field when next drawn.
    pending_title: Option<String>,
    /// Edits the title of the chart in the editor, or of the tile being
    /// renamed.
    chart_input: Entity<InputState>,
    /// The title of the chart in the editor; the automatic one when empty.
    chart_title: String,
    /// A chart title to put in the field when next drawn.
    pending_chart_title: Option<String>,
    /// The tile whose title is being typed, and the one it had.
    renaming: Option<(usize, String)>,
    model: relationships::Model,
    dashboard: Dashboard,
    focus: FocusHandle,
    analysis_version: u64,
    task: Option<Task<()>>,
    spec: Option<Spec>,
    measures: Vec<Metric>,
    formula: Option<measures::Editor>,
    view_path: Option<std::path::PathBuf>,
    view_notice: Option<String>,
    shape: Shape,
    sort: Sort,
    /// Keep only the first groups: a Top (or Bottom) N.
    limit: Option<usize>,
    /// What the chart in the editor says about its data.
    notes: Notes,
    /// Edits the note of the chart in the editor.
    note_input: Entity<TextareaState>,
    /// A note to put in the field when next drawn.
    pending_note: Option<String>,
    /// The field for the note shows, even with nothing in it.
    note_open: bool,
    /// The target or annotation being typed.
    form: Option<notes::Form>,
    /// What the cursor is over, in the charts that follow it.
    pointed: Option<hover::Pointed>,
    output: Option<Result<Pivot, &'static str>>,
    filters: Vec<Filter>,
    /// The field whose values are listed, and a query that has it.
    filter_field: Option<(u64, usize)>,
    /// The query the filter being chosen is limited to.
    filter_only: Option<u64>,
    search: Entity<InputState>,
    choices: Vec<Match>,
    lookup: Option<Task<()>>,
    details: Option<Entity<ResultsPane>>,
}

impl Focusable for Studio {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(title) = self.pending_title.take() {
            self.board_title
                .update(cx, |input, cx| input.set_value(title, window, cx));
        }
        if let Some(title) = self.pending_chart_title.take() {
            self.chart_input
                .update(cx, |input, cx| input.set_value(title, window, cx));
        }
        if let Some(note) = self.pending_note.take() {
            self.note_input
                .update(cx, |input, cx| input.set_value(note, window, cx));
        }
        let root = v_flex()
            .size_full()
            .key_context("Studio")
            .pane(&self.focus)
            .on_action(cx.listener(|this, _: &SaveQuery, window, cx| {
                if this.board.is_some() || (this.project.is_some() && this.dashboard.showing()) {
                    this.save_board(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| {
                if this.query_editor.is_some() {
                    this.run_draft(window, cx);
                } else if this.mixed() {
                    this.run_all(cx);
                }
            }))
            .text_size(px(12.5));
        if self.query_editor.is_some() {
            return root.child(self.render_query_editor(cx));
        }
        if self.columns().is_empty() && !self.mixed() {
            return root.child(message(
                "No results available. Run the query or reload the file.",
            ));
        }
        if self.model.busy() {
            return root.child(message("Joining sources…"));
        }
        if self.model.editing() {
            return root.child(self.relationship_editor(cx));
        }
        if let Some(details) = &self.details {
            let back = if self.columns_page {
                "Back to columns"
            } else if self.dashboard.showing() {
                "Back to dashboard"
            } else {
                "Back to chart"
            };
            return root
                .child(
                    bar()
                        .child(
                            back_button(back).on_click(cx.listener(|this, _, window, cx| {
                                this.details = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                        )
                        .child(charts::footnote("Underlying rows")),
                )
                .child(div().flex_1().min_h_0().child(details.clone()));
        }
        let page = if self.page() != Page::Dashboard && self.columns().is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .child(message(self.unavailable(self.current)))
                .into_any_element()
        } else if self.columns_page {
            div()
                .flex_1()
                .min_h_0()
                .children(self.query(self.current).map(|query| query.profile.clone()))
                .into_any_element()
        } else if self.dashboard.showing() {
            div()
                .flex_1()
                .min_h_0()
                .child(self.render_dashboard(window, cx))
                .into_any_element()
        } else {
            let width = f32::from(window.viewport_size().width);
            div()
                .flex_1()
                .min_h_0()
                .child(self.render_chart(cx.theme().mono_font_family.clone(), width, cx))
                .into_any_element()
        };
        // A dashboard of the project has its own header, and no pages.
        let bar = match (&self.board, self.page()) {
            (Some(_), Page::Dashboard) => None,
            (Some(_), page) => Some(self.board_bar(page, cx).into_any_element()),
            (None, _) => Some(self.top_bar(cx).into_any_element()),
        };
        root.children(bar).child(page)
    }
}

/// The 44px strip over a page of Visualize.
fn bar() -> Div {
    h_flex()
        .h(px(44.))
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(10.))
        .border_b_1()
        .border_color(color(theme::HAIRLINE))
}

fn back_button(text: &'static str) -> Stateful<Div> {
    h_flex()
        .id("studio-back")
        .pressable(text)
        .h(px(26.))
        .pl(px(4.))
        .pr(px(8.))
        .gap(px(4.))
        .rounded(px(6.))
        .text_color(color(theme::TEXT_SECONDARY))
        .hover(|s| s.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT)))
        .child(Icon::new(IconName::ChevronLeft).size(px(13.)))
        .child(text)
}

/// The pages of Visualize, in the order of the switch.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Columns,
    Chart,
    Dashboard,
}

#[derive(Clone)]
struct Field(usize, String);

impl Render for Field {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(color(theme::SELECTION))
            .text_color(color(theme::TEXT))
            .child(self.1.clone())
    }
}

#[derive(Clone, Copy)]
enum Shelf {
    Group,
    Measure(usize),
    Series,
}

fn plot_labels(
    pivot: &Pivot,
    spec: Spec,
    shape: Shape,
    dimension: &str,
    limit: Option<(usize, Sort)>,
) -> (String, Vec<String>) {
    let metric = if pivot.measures.len() == 1 || shape.single() || shape == Shape::Flow {
        readable(&pivot.measures[0])
    } else {
        format!("{} measures", pivot.measures.len())
    };
    let columns: Vec<String> = (0..pivot.cells[0].len())
        .map(|c| {
            let name = &pivot.measures[c % pivot.measures.len()];
            if spec.series.is_none() {
                return name.clone();
            }
            let Some(split) = pivot.series.get(c / pivot.measures.len()) else {
                return name.clone();
            };
            let split = caption(split);
            if pivot.measures.len() == 1 {
                split
            } else {
                format!("{split} · {name}")
            }
        })
        .collect();
    let title = match limit {
        Some((n, Sort::Ascending)) => format!("Bottom {n} · {metric} by {dimension}"),
        Some((n, _)) => format!("Top {n} · {metric} by {dimension}"),
        None => format!("{metric} by {dimension}"),
    };
    (title, columns)
}

/// `sum(revenue)` reads as “Sum of revenue”; a calculation keeps its prefix.
fn readable(label: &str) -> String {
    if let Some((head, tail)) = label.rsplit_once(" · ") {
        return format!("{head} · {}", readable(tail));
    }
    for (op, word) in [
        ("sum", "Sum"),
        ("count", "Count"),
        ("avg", "Average"),
        ("min", "Min"),
        ("max", "Max"),
        ("median", "Median"),
    ] {
        if let Some(field) = label
            .strip_prefix(op)
            .and_then(|rest| rest.strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
        {
            return format!("{word} of {field}");
        }
    }
    label.to_owned()
}

fn caption(key: &Match) -> String {
    match key {
        Match::Value(text) if text.is_empty() => "(empty)".into(),
        Match::Value(text) if text == "NULL" || text == "(empty)" => format!("{text:?}"),
        Match::Value(text) => text.clone(),
        Match::Null => "NULL".into(),
        Match::Period { label, .. } => label.clone(),
        Match::Range { start, end, .. } => format!("{} – {}", number(*start), number(*end)),
        _ => unreachable!("pivot axes only contain values, ranges, periods and NULL"),
    }
}

impl Studio {
    /// Opens on the result of a tab, which stays its source.
    pub(crate) fn new(
        source: &Entity<ProfilePanel>,
        title: SharedString,
        project: Option<ProjectQueries>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut studio = Self::blank(source.entity_id(), &title, project, window, cx);
        let weak = cx.entity().downgrade();
        source.update(cx, |p, _| p.studio = Some(weak));
        let name = studio.free_name(&title);
        studio.attach(queries::Origin::Tab, name, source.clone(), window, cx);
        cx.observe(source, |this, source, cx| {
            let changed = this.tab_query().is_some_and(|query| {
                query.profile == source && query.generation != source.read(cx).generation
            });
            if changed {
                this.load(cx);
            }
        })
        .detach();
        studio.load(cx);
        studio
    }

    fn blank(
        id: gpui_kit::EntityId,
        title: &str,
        project: Option<ProjectQueries>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a value"));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.find_values(cx);
            }
        })
        .detach();
        let board_title =
            cx.new(|cx| InputState::new(window, cx).placeholder("Untitled dashboard"));
        cx.subscribe(&board_title, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.title_text = input.read(cx).value().trim().to_string();
                cx.notify();
            }
        })
        .detach();
        let note_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("What the data says, in a sentence or two")
        });
        cx.subscribe_in(
            &note_input,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.notes.note = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        )
        .detach();
        let chart_input = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(
            &chart_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let title = clean(input.read(cx).value().as_ref());
                    match &this.renaming {
                        Some((i, _)) => {
                            if let Some(chart) = this.dashboard.charts.get_mut(*i) {
                                chart.title = title;
                            }
                        }
                        None => this.chart_title = title,
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.renaming = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
                InputEvent::Blur if this.renaming.take().is_some() => cx.notify(),
                _ => {}
            },
        )
        .detach();
        Self {
            dashboard: Dashboard::default(),
            model: relationships::Model::new(id, title.to_string()),
            title: format!("Visualize · {title}").into(),
            queries: Vec::new(),
            current: 0,
            next_query: 0,
            empty: ResultSet::default(),
            project,
            board: None,
            query_editor: None,
            queries_open: false,
            columns_page: false,
            board_title,
            title_text: String::new(),
            pending_title: None,
            chart_input,
            chart_title: String::new(),
            pending_chart_title: None,
            renaming: None,
            focus: cx.focus_handle(),
            analysis_version: 0,
            task: None,
            spec: None,
            measures: vec![Measure::Rows.into()],
            formula: None,
            view_path: None,
            view_notice: None,
            shape: Shape::default(),
            sort: Sort::default(),
            limit: None,
            notes: Notes::default(),
            note_input,
            pending_note: None,
            pointed: None,
            note_open: false,
            form: None,
            output: None,
            filters: Vec::new(),
            filter_field: None,
            filter_only: None,
            search,
            choices: Vec::new(),
            lookup: None,
            details: None,
        }
    }

    /// Names the chart in the editor; empty for the automatic title.
    fn set_chart_title(&mut self, title: String) {
        self.chart_title.clone_from(&title);
        self.pending_chart_title = Some(title);
        self.renaming = None;
    }

    pub(crate) fn title(&self) -> SharedString {
        match &self.board {
            Some(_) if self.title_text.is_empty() => "Untitled dashboard".into(),
            Some(_) => self.title_text.clone().into(),
            None => self.title.clone(),
        }
    }

    fn page(&self) -> Page {
        if self.columns_page {
            Page::Columns
        } else if self.dashboard.showing() {
            Page::Dashboard
        } else {
            Page::Chart
        }
    }

    fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.columns_page = page == Page::Columns;
        if page == Page::Dashboard && !self.dashboard.showing() {
            self.finish_tile(false, cx);
        } else if page == Page::Chart && self.dashboard.showing() {
            // Which of the charts to edit would be a guess: compose a new one.
            self.edit_tile(self.dashboard.charts.len(), cx);
        }
        cx.notify();
    }

    /// The rows the page draws: all of them, or those the filters keep.
    fn scope_text(&self) -> String {
        // Each query has its own count, in the list.
        if self.page() == Page::Dashboard && self.mixed() {
            return String::new();
        }
        let total = self.set().rows();
        let kept = match self.page() {
            Page::Columns => None,
            Page::Chart => match &self.output {
                Some(Ok(pivot)) => Some(pivot.rows),
                _ => None,
            },
            Page::Dashboard => self
                .dashboard
                .results
                .iter()
                .find_map(|result| result.as_ref().ok().map(|p| p.rows)),
        };
        match kept {
            Some(kept) if !self.applied(self.current).is_empty() && !self.columns_page => format!(
                "{} of {} rows",
                thousands(kept as u64),
                thousands(total as u64)
            ),
            _ if self.scope().is_some() && !self.showing_join() => self.status(),
            _ if total == 1 => "1 row".into(),
            _ => format!("{} rows", thousands(total as u64)),
        }
    }

    /// The page switch, what the page draws from, and what applies to the
    /// whole view: its relationships, saving and export.
    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page();
        let charts = self.dashboard.charts.len();
        let mut pages = vec![
            (
                "studio-page-columns",
                AppIcon::Plan,
                "Columns".to_string(),
                Page::Columns,
            ),
            (
                "studio-page-chart",
                AppIcon::Chart,
                "Chart".to_string(),
                Page::Chart,
            ),
        ];
        if charts > 0 {
            pages.push((
                "studio-page-dashboard",
                AppIcon::Activity,
                match charts {
                    0 => "Dashboard".to_string(),
                    n => format!("Dashboard · {n}"),
                },
                Page::Dashboard,
            ));
        }
        bar()
            .child(chrome::segmented().children(pages.into_iter().map(
                |(id, icon, text, target)| {
                    chrome::segment(id, icon, text, page == target)
                        .on_click(cx.listener(move |this, _, _, cx| this.show_page(target, cx)))
                },
            )))
            .when(page != Page::Dashboard && self.mixed(), |row| {
                row.child(self.query_picker(cx))
            })
            .child(
                div()
                    .id("studio-scope")
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(self.scope_text())
                    .when_some(self.scope().cloned(), |scope, text| {
                        scope
                            .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                    }),
            )
            .child(div().flex_1())
            .when(page != Page::Columns && self.formula.is_none(), |row| {
                row.when(self.current_on_tab(), |row| {
                    row.child(
                        toggle(
                            "relationships",
                            if self.model.joined() {
                                format!("Relationships · {}", self.model.links.len())
                            } else {
                                "Relationships".to_string()
                            },
                            self.model.joined(),
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SourceRequest::Edit))),
                    )
                })
                .child(self.view_actions(cx))
            })
    }

    /// The strip over a chart or the columns of a query of a dashboard: what
    /// it is, its query and the way back.
    fn board_bar(&self, page: Page, cx: &mut Context<Self>) -> impl IntoElement {
        let columns = page == Page::Columns;
        let new = self.dashboard.editing == Some(self.dashboard.charts.len());
        bar()
            .when(columns, |row| {
                row.child(
                    back_button("Back to dashboard").on_click(
                        cx.listener(|this, _, _, cx| this.show_page(Page::Dashboard, cx)),
                    ),
                )
            })
            .when(!columns, |row| {
                row.child(div().font_weight(FontWeight::SEMIBOLD).child(if new {
                    "New chart"
                } else {
                    "Edit chart"
                }))
            })
            .child(self.query_picker(cx))
            // The columns page counts its rows itself.
            .when(!columns, |row| {
                row.child(charts::footnote(self.scope_text()))
            })
            .child(div().flex_1())
            .when(!columns && self.formula.is_none(), |row| {
                row.child(self.dashboard_actions(cx))
            })
    }

    /// Shows the rows of the source behind a column's mark.
    fn show_source_rows(&mut self, rows: Rows, window: &mut Window, cx: &mut Context<Self>) {
        let set = self
            .query(self.current)
            .and_then(|query| query.profile.read(cx).set.clone())
            .unwrap_or_default();
        let table = cx.new(|cx| {
            let mut delegate = ResultsDelegate::default();
            delegate.load(set);
            TableState::new(delegate, window, cx).cell_selectable(true)
        });
        self.details = Some(cx.new(|cx| {
            let mut results = ResultsPane::new(table, cx);
            results.filter(rows, cx);
            results
        }));
        cx.notify();
    }

    /// Opens `column` in the chart builder: a measure when it holds numbers,
    /// else what the chart groups by.
    fn chart_column(&mut self, column: &str, cx: &mut Context<Self>) {
        if self.shape == Shape::Text {
            self.shape = Shape::Bars;
        }
        self.columns_page = false;
        if self.dashboard.showing() {
            self.edit_tile(self.dashboard.charts.len(), cx);
        }
        let Some(i) = self.columns().iter().position(|c| c == column) else {
            cx.notify();
            return;
        };
        let shelf = if self.is_measure(i) {
            Shelf::Measure(0)
        } else {
            Shelf::Group
        };
        self.assign(shelf, Some(i), cx);
    }

    pub(crate) fn status(&self) -> String {
        if self.mixed() {
            return String::new();
        }
        self.scope()
            .cloned()
            .unwrap_or_else(|| format!("{} result rows", thousands(self.set().rows() as u64)))
    }

    /// Takes the result its tab has now.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.queries.iter_mut().find(|query| query.on_tab()) else {
            return;
        };
        let uid = query.uid;
        let profile = query.profile.read(cx);
        query.generation = profile.generation;
        query.set = profile.set.clone().unwrap_or_default();
        query.scope.clone_from(&profile.scope);
        self.model.reload(&query.set, query.scope.clone());
        let loaded = !query.set.columns().is_empty();
        self.details = None;
        self.close_values();
        if self.model.joined() && loaded {
            self.analysis_version += 1;
            self.task = None;
            self.output = None;
            cx.emit(SourceRequest::Reload);
        } else {
            self.build_chart(cx);
            self.run_dependents(uid, cx);
        }
    }

    fn columns(&self) -> &[String] {
        self.set().columns()
    }
    fn kind(&self, i: usize) -> ColumnKind {
        self.set().kinds()[i]
    }
    /// A number worth adding up: numeric and not an identifier, which is
    /// listed with the dimensions as Tableau does.
    fn is_measure(&self, i: usize) -> bool {
        self.kind(i).is_numeric() && !identifier(&self.columns()[i])
    }
    fn visible(&self) -> impl Iterator<Item = (usize, &String)> {
        self.columns().iter().enumerate()
    }

    fn show_rows(
        &mut self,
        query: u64,
        mut fields: Vec<(usize, Match)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for condition in self.applied(query) {
            if !fields.contains(&condition) {
                fields.push(condition);
            }
        }
        let set = self.set_of(query).clone();
        let table = cx.new(|cx| {
            let mut delegate = ResultsDelegate::default();
            delegate.load(set);
            TableState::new(delegate, window, cx).cell_selectable(true)
        });
        self.details = Some(cx.new(|cx| {
            let mut results = ResultsPane::new(table, cx);
            if !fields.is_empty() {
                results.filter(Rows::Group(fields), cx);
            }
            results
        }));
        cx.notify();
    }

    fn build_chart(&mut self, cx: &mut Context<Self>) {
        self.output = None;
        self.dashboard.results.clear();
        self.view_notice = None;
        self.analysis_version += 1;
        let version = self.analysis_version;
        self.task = None;
        if !self.mixed() && self.columns().is_empty() {
            cx.notify();
            return;
        }
        self.settle();
        if !self.dashboard.showing() && self.columns().is_empty() {
            cx.notify();
            return;
        }
        if self.spec.is_none() && !self.columns().is_empty() {
            let group = self
                .visible()
                .min_by_key(|(i, _)| match self.kind(*i) {
                    ColumnKind::Date | ColumnKind::Timestamp => 0,
                    ColumnKind::Text | ColumnKind::Boolean => 1,
                    _ => 2,
                })
                .map_or(0, |(i, _)| i);
            let temporal = self.kind(group).is_temporal();
            self.spec = Some(Spec {
                dimension: group,
                period: temporal.then_some(Granularity::Month),
                series: None,
            });
            // Start from a chart worth reading: the first real measure, over
            // time when the result has dates.
            if let Some(i) = (0..self.columns().len()).find(|i| self.is_measure(*i)) {
                self.measures = vec![Measure::Column(i, Aggregate::Sum).into()];
            }
            self.shape = if temporal { Shape::Lines } else { Shape::Bars };
        }
        let charts = if self.dashboard.showing() {
            self.dashboard.charts.clone()
        } else {
            vec![self.chart()]
        };
        let charts: Vec<_> = charts
            .into_iter()
            .map(|chart| {
                let (set, filters) = (self.set_of(chart.query).clone(), self.applied(chart.query));
                (chart, set, filters)
            })
            .collect();
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut results = cx
                .background_spawn(async move {
                    charts
                        .iter()
                        .map(|(chart, set, filters)| chart.build(set, filters))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                if this.analysis_version == version {
                    if this.dashboard.showing() {
                        this.dashboard.results = results;
                    } else {
                        this.output = results.pop();
                    }
                    this.task = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Takes in the columns the queries have now. Charts and filters follow
    /// their fields by name; a result on its own starts over instead.
    fn settle(&mut self) {
        let mixed = self.mixed();
        for q in 0..self.queries.len() {
            let query = &mut self.queries[q];
            if query.set.columns().is_empty() {
                continue;
            }
            let uid = query.uid;
            let schema: Vec<_> = query
                .set
                .columns()
                .iter()
                .cloned()
                .zip(query.set.kinds().iter().copied())
                .collect();
            let kept = schema.starts_with(&query.schema);
            let old = std::mem::replace(&mut query.schema, schema);
            if !kept || (self.spec.is_none() && !mixed) {
                if !mixed {
                    self.dashboard = Dashboard::default();
                    self.filters.clear();
                    self.view_path = None;
                }
                if uid == self.current {
                    self.measures = vec![Measure::Rows.into()];
                    self.formula = None;
                    self.spec = None;
                    self.set_chart_title(String::new());
                }
            }
            let old: Vec<String> = old.into_iter().map(|(name, _)| name).collect();
            let set = self.queries[q].set.clone();
            for chart in &mut self.dashboard.charts {
                if chart.query == uid && (!kept || chart.pending.is_some()) {
                    chart.rebind(&old, &set);
                }
            }
        }
    }

    fn assign(&mut self, shelf: Shelf, field: Option<usize>, cx: &mut Context<Self>) {
        let Some(mut spec) = self.spec else {
            return;
        };
        match shelf {
            Shelf::Group => {
                let Some(i) = field else { return };
                if spec.series == field {
                    spec.series = None;
                }
                if i != spec.dimension {
                    // They name the groups of the other field.
                    self.notes.highlight.clear();
                    self.notes.annotations.clear();
                }
                spec.dimension = i;
                let temporal = self.kind(i).is_temporal();
                spec.period = temporal.then_some(Granularity::Month);
                // Show what suits the field: time as a line in time order,
                // categories as bars.
                if temporal {
                    self.sort = Sort::Natural;
                    if matches!(
                        self.shape,
                        Shape::Horizontal
                            | Shape::Donut
                            | Shape::Funnel
                            | Shape::Treemap
                            | Shape::Flow
                    ) {
                        self.shape = Shape::Lines;
                    }
                } else if matches!(self.shape, Shape::Lines | Shape::Area | Shape::Trend) {
                    self.shape = Shape::Bars;
                } else if self.shape == Shape::StackedArea {
                    self.shape = Shape::Stacked;
                }
            }
            Shelf::Measure(slot) => {
                if slot > self.measures.len() || slot >= pivot::MAX_SERIES {
                    return;
                }
                let measure = field.map_or(Measure::Rows, |i| {
                    let op = if !self.kind(i).is_numeric() {
                        Aggregate::Count
                    } else if let Some(Measure::Column(prev, op)) =
                        self.measures.get(slot).map(|m| &m.base)
                        && self.kind(*prev).is_numeric()
                    {
                        *op
                    } else {
                        Aggregate::Sum
                    };
                    Measure::Column(i, op)
                });
                if slot == self.measures.len() {
                    self.measures.push(measure.into());
                } else {
                    // A name given to one field says nothing of another.
                    let metric = &mut self.measures[slot];
                    let field = |m: &Measure| match m {
                        Measure::Column(i, _) => Some(*i),
                        _ => None,
                    };
                    if field(&metric.base) != field(&measure) {
                        metric.label.clear();
                    }
                    metric.base = measure;
                }
            }
            Shelf::Series => {
                self.notes.highlight.clear();
                spec.series = field.filter(|i| *i != spec.dimension);
            }
        }
        self.spec = Some(spec);
        self.build_chart(cx);
    }

    /// Whether the chart in the editor uses field `i`.
    fn in_use(&self, i: usize) -> bool {
        self.spec
            .is_some_and(|spec| spec.dimension == i || spec.series == Some(i))
            || self
                .measures
                .iter()
                .any(|m| matches!(m.base, Measure::Column(c, _) if c == i))
    }

    fn field_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(FIELDS_WIDTH))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(color(theme::HAIRLINE))
            .bg(color(theme::SIDEBAR))
            .when_some(self.filter_field, |side, field| {
                side.child(self.value_list(field, cx))
            })
            .when(self.filter_field.is_none(), |side| {
                side.child(
                    v_flex()
                        .px(px(12.))
                        .pt(px(12.))
                        .pb(px(6.))
                        .gap(px(2.))
                        .flex_shrink_0()
                        .child(
                            h_flex()
                                .justify_between()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child("Fields"))
                                .child(charts::footnote(thousands(self.columns().len() as u64))),
                        )
                        .child(charts::footnote("Click to chart, or drag onto a shelf")),
                )
                .child(
                    div()
                        .id("visual-fields")
                        .overflow_y_scroll()
                        .flex_1()
                        .px(px(6.))
                        .pb(px(8.))
                        .children([false, true].into_iter().filter_map(|numeric| {
                            let mut fields = self
                                .visible()
                                .filter(|(i, _)| self.is_measure(*i) == numeric)
                                .peekable();
                            fields.peek()?;
                            Some(
                                div()
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .pt(px(10.))
                                            .pb(px(4.))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(color(theme::TEXT_TERTIARY))
                                            .child(if numeric { "MEASURES" } else { "DIMENSIONS" }),
                                    )
                                    .children(fields.map(|(i, name)| {
                                        let (icon, tone) = kind_icon(self.kind(i));
                                        let used = self.in_use(i);
                                        h_flex()
                                            .id(("visual-field", i))
                                            .pressable(name.clone())
                                            .h(px(28.))
                                            .gap(px(8.))
                                            .px(px(6.))
                                            .rounded(px(6.))
                                            .cursor_grab()
                                            .text_color(color(if used {
                                                theme::TEXT
                                            } else {
                                                theme::TEXT_SECONDARY
                                            }))
                                            .when(used, |row| row.bg(color(theme::ACTIVE)))
                                            .hover(|s| {
                                                s.bg(color(theme::ACTIVE_STRONG))
                                                    .text_color(color(theme::TEXT))
                                            })
                                            .child(
                                                Icon::new(icon)
                                                    .size(px(13.))
                                                    .text_color(color(tone)),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(name.clone()),
                                            )
                                            .when(used, |row| row.child(chrome::dot(theme::ACCENT)))
                                            .on_drag(Field(i, name.clone()), |field, _, _, cx| {
                                                cx.new(|_| field.clone())
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.assign(
                                                    if numeric {
                                                        Shelf::Measure(0)
                                                    } else {
                                                        Shelf::Group
                                                    },
                                                    Some(i),
                                                    cx,
                                                );
                                            }))
                                    })),
                            )
                        })),
                )
            })
    }

    fn shelf(&self, shelf: Shelf, spec: Spec, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, selected, empty) = match shelf {
            Shelf::Group => (ElementId::from("visual-group"), Some(spec.dimension), ""),
            Shelf::Measure(slot) => (
                ElementId::from(("visual-value", slot)),
                match self.measures.get(slot).map(|m| &m.base) {
                    Some(Measure::Column(i, _)) => Some(*i),
                    _ => None,
                },
                "Row count",
            ),
            Shelf::Series => (ElementId::from("visual-series"), spec.series, "None"),
        };
        let adding = matches!(shelf, Shelf::Measure(i) if i == self.measures.len());
        let weak = cx.entity().downgrade();
        let entries: Vec<_> = self
            .visible()
            .filter(|(i, _)| !matches!(shelf, Shelf::Series) || *i != spec.dimension)
            .map(|(i, name)| (i, name.clone(), kind_icon(self.kind(i)).0))
            .collect();
        let text = if adding {
            "+ Field".to_owned()
        } else {
            selected.map_or_else(|| empty.to_owned(), |i| self.columns()[i].clone())
        };
        div()
            .rounded(px(8.))
            .drag_over::<Field>(|style, _, _, _| {
                style
                    .bg(color(theme::SELECTION).opacity(0.35))
                    .border_color(color(theme::ACCENT))
            })
            .on_drop(cx.listener(move |this, field: &Field, _, cx| {
                if this.columns().get(field.0) == Some(&field.1) {
                    this.assign(shelf, Some(field.0), cx);
                }
            }))
            .child(
                picker(id, None, text.into(), true).dropdown_menu(move |mut menu, _, _| {
                    if !empty.is_empty() {
                        menu = menu
                            .item(
                                item(empty, &weak, move |this, _, cx| {
                                    this.assign(shelf, None, cx)
                                })
                                .checked(!adding && selected.is_none()),
                            )
                            .separator();
                    }
                    for (i, name, icon) in &entries {
                        let i = *i;
                        menu = menu.item(
                            item(name.clone(), &weak, move |this, _, cx| {
                                this.assign(shelf, Some(i), cx)
                            })
                            .icon(*icon)
                            .checked(selected == Some(i)),
                        );
                    }
                    menu
                }),
            )
    }

    /// What the chart groups by, with the period for dates.
    fn group_controls(&self, spec: Spec, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        option_row()
            .items_center()
            .child(self.shelf(Shelf::Group, spec, cx))
            .when(self.kind(spec.dimension).is_temporal(), |row| {
                let periods = [
                    None,
                    Some(Granularity::Day),
                    Some(Granularity::Week),
                    Some(Granularity::Month),
                    Some(Granularity::Year),
                ];
                let name = |p: Option<Granularity>| p.map_or("Exact", |g| g.label());
                row.child(charts::footnote("per")).child(
                    picker("visual-period", None, name(spec.period).into(), true).dropdown_menu(
                        move |mut menu, _, _| {
                            for period in periods {
                                menu = menu.item(
                                    item(name(period), &weak, move |this, _, cx| {
                                        this.spec = Some(Spec { period, ..spec });
                                        this.build_chart(cx);
                                    })
                                    .checked(period == spec.period),
                                );
                            }
                            menu
                        },
                    ),
                )
            })
    }

    /// The shelves of the chart in the editor: compact labelled lines, like
    /// the Rows, Columns and Marks shelves of a BI tool.
    fn encoding(&self, spec: Spec, cx: &mut Context<Self>) -> impl IntoElement {
        let line = |name: &'static str, content: AnyElement| {
            h_flex()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(58.))
                        .h(px(30.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .text_color(color(theme::TEXT_TERTIARY))
                        .child(name),
                )
                .child(h_flex().flex_1().min_w_0().child(content))
        };
        let (note, marks) = self.notes_shown();
        let (group, split) = match self.shape {
            Shape::Pivot => ("Rows", "Columns"),
            Shape::Donut => ("Slices", ""),
            Shape::Treemap => ("Areas", ""),
            Shape::Funnel => ("Stages", ""),
            Shape::Waterfall => ("Steps", ""),
            Shape::Flow => ("From", "To"),
            Shape::Trend => ("Over", ""),
            Shape::Combo | Shape::Bullet | Shape::BoxPlot => ("Group by", ""),
            Shape::Scatter => ("Points", "Color"),
            _ => ("Group by", "Color"),
        };
        v_flex()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .when(
                !matches!(self.shape, Shape::Kpi | Shape::Histogram),
                |lines| {
                    let mut row = h_flex()
                        .flex_wrap()
                        .gap_x(px(28.))
                        .gap_y(px(6.))
                        .child(line(
                            group,
                            self.group_controls(spec, cx).into_any_element(),
                        ));
                    if !split.is_empty() {
                        row = row.child(line(
                            split,
                            self.shelf(Shelf::Series, spec, cx).into_any_element(),
                        ));
                    }
                    lines.child(row)
                },
            )
            .child(line("Values", self.measure_controls(spec, cx)))
            .child(line("Filters", self.filter_bar(cx).into_any_element()))
            .when(marks, |lines| {
                lines.child(line("Explain", self.notes_bar(cx).into_any_element()))
            })
            .when(note, |lines| {
                lines.child(line(
                    "Note",
                    self.note_field("Note under the title").into_any_element(),
                ))
            })
    }

    /// Switches the mark type. Ranked shapes start from the largest group.
    fn set_shape(&mut self, shape: Shape, cx: &mut Context<Self>) {
        let mut compute = (self.shape != shape && (self.shape.special() || shape.special()))
            || (self.shape.splits() != shape.splits()
                && self.spec.is_some_and(|spec| spec.series.is_some()));
        let rank = matches!(shape, Shape::Horizontal | Shape::Donut | Shape::Funnel)
            && self.sort == Sort::Natural
            && self
                .spec
                .is_some_and(|spec| !self.kind(spec.dimension).is_temporal());
        self.shape = shape;
        self.pointed = None;
        if rank {
            self.sort = Sort::Descending;
        }
        // These need two values: bring in the next measure the data has.
        // Two values of a split make the gap of a dumbbell too.
        let split = shape == Shape::Dumbbell && self.spec.is_some_and(|s| s.series.is_some());
        let pair = shape.pairs() && !split && self.measures.len() < 2;
        if pair {
            let used = |i: usize| {
                self.measures
                    .iter()
                    .any(|m| matches!(m.base, Measure::Column(c, _) if c == i))
            };
            match (0..self.columns().len()).find(|i| self.is_measure(*i) && !used(*i)) {
                Some(i) => self
                    .measures
                    .push(Measure::Column(i, Aggregate::Sum).into()),
                None => self.measures.push(Measure::Rows.into()),
            }
        }
        // These spread the values of a field, which a row count has not.
        if matches!(shape, Shape::Histogram | Shape::BoxPlot)
            && let Some(spec) = self.spec
            && !self
                .chart()
                .measured()
                .is_some_and(|i| self.kind(i).is_numeric())
            && let Some(i) = (0..self.columns().len())
                .filter(|i| self.is_measure(*i))
                .min_by_key(|i| *i == spec.dimension)
        {
            self.measures
                .insert(0, Measure::Column(i, Aggregate::Avg).into());
            self.measures.truncate(pivot::MAX_SERIES);
            compute = true;
        }
        // A trend runs over time: take the first date the data has.
        if shape == Shape::Trend
            && let Some(spec) = self.spec
            && !self.kind(spec.dimension).is_temporal()
            && let Some(i) = (0..self.columns().len()).find(|i| self.kind(*i).is_temporal())
        {
            self.spec = Some(Spec {
                dimension: i,
                period: Some(Granularity::Month),
                series: spec.series.filter(|split| *split != i),
            });
            compute = true;
        }
        if compute || rank || pair {
            self.build_chart(cx);
        } else {
            cx.notify();
        }
    }

    fn sort_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let current = self.sort;
        div().child(
            picker(
                "visual-sort",
                Some((AppIcon::Sort.into(), theme::TEXT_TERTIARY)),
                current.label().into(),
                current != Sort::Natural,
            )
            .tooltip("Order the groups by their first value")
            .dropdown_menu(move |mut menu, _, _| {
                for sort in [Sort::Natural, Sort::Descending, Sort::Ascending] {
                    menu = menu.item(
                        item(sort.label(), &weak, move |this, _, cx| {
                            this.sort = sort;
                            this.build_chart(cx);
                        })
                        .checked(sort == current),
                    );
                }
                menu
            }),
        )
    }

    fn limit_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let current = self.limit;
        let bottom = self.sort == Sort::Ascending;
        let name = move |limit: Option<usize>| match limit {
            None => "All groups".to_string(),
            Some(n) if bottom => format!("Bottom {n}"),
            Some(n) => format!("Top {n}"),
        };
        div().child(
            picker(
                "visual-limit",
                None,
                name(current).into(),
                current.is_some(),
            )
            .tooltip("Keep only the largest groups, ranked by the first value")
            .dropdown_menu(move |mut menu, _, _| {
                for limit in LIMITS {
                    menu = menu.item(
                        item(name(limit), &weak, move |this, _, cx| {
                            this.limit = limit;
                            this.build_chart(cx);
                        })
                        .checked(limit == current),
                    );
                }
                menu
            }),
        )
    }

    fn shape_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let current = self.shape;
        div().child(
            picker(
                "visual-shape",
                Some((current.icon().into(), theme::ACCENT)),
                current.name().into(),
                true,
            )
            .tooltip("Chart type")
            .dropdown_menu(move |mut menu, _, _| {
                for (i, (group, shapes)) in SHAPES.iter().enumerate() {
                    if i > 0 {
                        menu = menu.separator();
                    }
                    menu = menu.label(*group);
                    for shape in shapes.iter().copied() {
                        menu = menu.item(
                            item(shape.name(), &weak, move |this, _, cx| {
                                this.set_shape(shape, cx)
                            })
                            .icon(shape.icon())
                            .checked(shape == current),
                        );
                    }
                }
                menu
            }),
        )
    }

    /// The chart type, the order and what to do with the chart.
    fn chart_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .min_h(px(46.))
            .py(px(8.))
            .flex_wrap()
            .flex_shrink_0()
            .px(px(16.))
            .gap(px(10.))
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(self.shape_picker(cx))
            .when(self.shape.ordered(), |row| {
                row.child(self.sort_picker(cx)).child(self.limit_picker(cx))
            })
            .when(self.shape != Shape::Text, |row| {
                row.child(self.notes_menu(cx))
            })
            .child(div().flex_1())
            .when(
                self.board.is_none()
                    && !self.dashboard.charts.is_empty()
                    && !self.dashboard.showing(),
                |row| {
                    row.child(charts::footnote(format!(
                        "Chart for {}",
                        if self.title_text.is_empty() {
                            "the dashboard"
                        } else {
                            self.title_text.as_str()
                        }
                    )))
                },
            )
            .when(self.board.is_none() && self.formula.is_none(), |row| {
                row.child(self.dashboard_actions(cx))
            })
    }

    fn render_chart(&self, mono: SharedString, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(spec) = self.spec else {
            return message(self.unavailable(self.current)).into_any_element();
        };
        let body = match &self.output {
            _ if self.shape == Shape::Text => self.text_card(None, cx),
            None => message("Grouping rows…").into_any_element(),
            Some(Err(reason)) => message(*reason).into_any_element(),
            Some(Ok(pivot)) if pivot.groups.is_empty() => {
                message(if self.applied(self.current).is_empty() {
                    "No rows to visualize"
                } else {
                    "No rows match these filters."
                })
                .into_any_element()
            }
            Some(Ok(pivot)) => self.plot(
                Plot {
                    query: self.current,
                    spec: self.chart().drawn(),
                    shape: self.shape,
                    height: 0.,
                    width: (width - FIELDS_WIDTH - 140.).max(320.),
                    focus: Focus::default(),
                    tile: None,
                },
                pivot,
                mono,
                cx,
            ),
        };
        h_flex()
            .size_full()
            .items_start()
            .child(self.field_list(cx))
            .child(
                v_flex()
                    .id("visual-body")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .child(self.chart_toolbar(cx))
                    .when(self.shape != Shape::Text, |body| {
                        body.child(self.encoding(spec, cx))
                    })
                    .when(self.showing_join(), |body| {
                        body.child(div().px(px(16.)).pt(px(10.)).child(self.join_summary(cx)))
                    })
                    .when_some(self.view_notice.clone(), |view, notice| {
                        view.child(div().px(px(16.)).pt(px(8.)).child(charts::footnote(notice)))
                    })
                    .child(v_flex().flex_1().min_h(px(280.)).p(px(16.)).child(body)),
            )
            .into_any_element()
    }

    fn plot(
        &self,
        view: Plot,
        pivot: &Pivot,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if view.shape == Shape::Kpi {
            return self.kpi_panel(view, pivot, cx);
        }
        let view = Plot {
            focus: Focus::new(&self.notes_of(view.tile).highlight, pivot),
            ..view
        };
        let fill = view.tile.is_none();
        let spec = view.spec;
        let chart = match view.tile {
            Some(i) => self.dashboard.charts[i].clone(),
            None => self.chart(),
        };
        let dimension = &self.set_of(view.query).columns()[spec.dimension];
        let (title, columns) = self.labels(&chart, pivot, dimension);
        let mut panel = self
            .plot_panel(view.tile, title, cx)
            .when(fill, |p| p.flex_1().min_h_0());
        let legend = !matches!(
            view.shape,
            Shape::Pivot | Shape::Scatter | Shape::BoxPlot | Shape::Flow
        ) && !view.shape.single()
            && (spec.series.is_some() || columns.len() > 1);
        if legend {
            panel = panel.child(
                h_flex()
                    .flex_wrap()
                    .gap_x(px(14.))
                    .gap_y(px(4.))
                    .text_size(px(11.5))
                    .text_color(color(theme::TEXT_SECONDARY))
                    .children(columns.iter().enumerate().map(|(i, name)| {
                        // The target is a mark over the bar, not another bar.
                        let target = view.shape == Shape::Bullet && i > 0;
                        let tone = if target { theme::TEXT } else { COLORS[i] };
                        h_flex()
                            .gap(px(6.))
                            .when(view.shape == Shape::Bullet && i > 1, |name| name.hidden())
                            .child(div().size(px(8.)).rounded(px(2.)).bg(color(tone)))
                            .child(if view.shape == Shape::Combo && i > 0 {
                                format!("{} (right axis)", readable(name))
                            } else {
                                readable(name)
                            })
                    })),
            );
        }
        panel = match view.shape {
            Shape::Pivot => panel.child(
                div()
                    .id(("visual-table-rows", view.id()))
                    .when(fill, |d| d.flex_1().min_h_0())
                    .overflow_y_scroll()
                    .child(self.table(view, pivot, &columns, mono, cx)),
            ),
            Shape::Horizontal => panel.child(self.horizontal(view, pivot, mono, cx)),
            Shape::Donut => panel.child(self.donut(view, pivot, &columns, mono, cx)),
            Shape::Scatter => panel.child(self.scatter(view, pivot, mono, cx)),
            Shape::Funnel => panel.child(self.funnel(view, pivot, mono, cx)),
            Shape::Treemap => panel.child(self.treemap(view, pivot, cx)),
            Shape::Dumbbell | Shape::Bullet | Shape::BoxPlot => {
                panel.child(self.tracks(view, pivot, mono, cx))
            }
            Shape::Flow => panel.child(self.flow(view, pivot, mono, cx)),
            Shape::Trend => panel.child(self.trend(view, pivot, cx)),
            _ => panel.child(self.axes(view, pivot, mono, cx)),
        };
        panel = panel.children(self.hover_card(view, pivot));
        let hint = match view.shape {
            Shape::Stacked | Shape::StackedPercent
                if spec.series.is_none() && pivot.measures.len() == 1 =>
            {
                "Choose a field in Color to stack its values."
            }
            Shape::Scatter if pivot.measures.len() == 2 => {
                "Add a third value to size the points by it. Click a point to see its rows."
            }
            Shape::Histogram => "Each bar counts the rows in a range. Click one to see them.",
            Shape::BoxPlot => {
                "The box holds the middle half of the values, and its line the median. The thin line runs from the lowest to the highest."
            }
            Shape::Bullet => "The percent is the first value over the second, its target.",
            shape if (shape.single() || shape == Shape::Flow) && pivot.measures.len() > 1 => {
                "This chart draws the first value only. Click a mark to see its rows."
            }
            _ => "Click a mark or cell to see its rows.",
        };
        panel
            .when(fill, |p| p.child(charts::footnote(hint)))
            .into_any_element()
    }

    /// The automatic title of `chart`, and the names of its values.
    fn labels(&self, chart: &Chart, pivot: &Pivot, dimension: &str) -> (String, Vec<String>) {
        let (title, columns) =
            plot_labels(pivot, chart.drawn(), chart.shape, dimension, chart.ranked());
        let title = match chart.shape {
            Shape::Histogram => format!("Distribution of {dimension}"),
            Shape::BoxPlot => {
                let columns = self.set_of(chart.query).columns();
                let field = chart.measured().map_or("", |i| columns[i].as_str());
                format!("Spread of {field} by {dimension}")
            }
            Shape::Trend => readable(&pivot.measures[0]),
            _ => title,
        };
        (title, columns)
    }

    /// A heat-shaded crosstab of the groups and values.
    fn table(
        &self,
        view: Plot,
        pivot: &Pivot,
        columns: &[String],
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let spec = view.spec;
        let measures = match view.tile {
            Some(i) => &self.dashboard.charts[i].measures,
            None => &self.measures,
        };
        let additive: Vec<bool> = measures.iter().map(Metric::adds).collect();
        let m = pivot.measures.len();
        let totals = additive.len() == m && additive.iter().any(|a| *a);
        let row_totals = totals && spec.series.is_some();
        let extra = if row_totals { m } else { 0 };
        let n = columns.len() + 1 + extra;
        let width = columns
            .iter()
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0)
            .clamp(14, 36) as f32
            * 7.5
            + 20.;
        let mut grid = div()
            .grid()
            .grid_cols(n as u16)
            .min_w(px(n as f32 * width))
            .gap(px(3.))
            .font_family(mono)
            .text_size(px(12.))
            .child(
                div()
                    .truncate()
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(self.set_of(view.query).columns()[spec.dimension].clone()),
            )
            .children(columns.iter().map(|text| {
                div()
                    .text_right()
                    .truncate()
                    .px_2()
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(readable(text))
            }))
            .children((0..extra).map(|k| {
                div()
                    .text_right()
                    .truncate()
                    .px_2()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child(if m == 1 {
                        "Total".to_string()
                    } else {
                        format!("Total · {}", pivot.measures[k])
                    })
            }));
        let sum = |cells: &mut dyn Iterator<Item = &Option<pivot::Cell>>| -> Option<f64> {
            cells
                .filter_map(|cell| cell.as_ref()?.value)
                .fold(None, |total, v| Some(total.unwrap_or(0.) + v))
        };
        let total_cell = |value: Option<f64>, column: usize, strong: bool| {
            div()
                .py_1()
                .px_2()
                .text_right()
                .truncate()
                .when(strong, |d| d.font_weight(FontWeight::MEDIUM))
                .child(value.map_or_else(|| "—".to_string(), |v| display_value(pivot, column, v)))
        };
        let maxima = heatmap_maxima(pivot);
        for (r, group) in pivot.groups.iter().enumerate() {
            grid = grid.child(div().py_1().truncate().child(caption(group)));
            for (c, cell) in pivot.cells[r].iter().enumerate() {
                let value = cell.as_ref().and_then(|cell| cell.value);
                let max = maxima[c % maxima.len()];
                let shade = value
                    .filter(|_| max > 0.)
                    .map_or(0., |n| (n.abs() / max) as f32);
                let tone = if value.is_some_and(|n| n < 0.) {
                    theme::AMBER
                } else {
                    theme::ACCENT
                };
                grid = grid.child(
                    mark(view, pivot, r, c, cx)
                        .hover(|s| s.bg(color(theme::SELECTION)))
                        .py_1()
                        .px_2()
                        .text_right()
                        .rounded(px(4.))
                        .bg(color(tone).opacity(shade * 0.55))
                        .child(value.map_or_else(
                            || if cell.is_none() { "—" } else { "NULL" }.to_string(),
                            |v| display_value(pivot, c, v),
                        )),
                );
            }
            for (k, add) in additive.iter().enumerate().take(extra) {
                let value = add
                    .then(|| sum(&mut pivot.cells[r].iter().skip(k).step_by(m)))
                    .flatten();
                grid = grid.child(total_cell(value, k, true));
            }
        }
        if totals {
            grid = grid.child(
                div()
                    .py_1()
                    .font_weight(FontWeight::MEDIUM)
                    .border_t_1()
                    .border_color(color(theme::CONTROL_BORDER))
                    .child("Total"),
            );
            for c in 0..columns.len() + extra {
                let k = if c < columns.len() {
                    c % m
                } else {
                    c - columns.len()
                };
                let value = additive[k]
                    .then(|| {
                        if c < columns.len() {
                            sum(&mut pivot.cells.iter().map(|row| &row[c]))
                        } else {
                            sum(&mut pivot
                                .cells
                                .iter()
                                .flat_map(|row| row.iter().skip(k).step_by(m)))
                        }
                    })
                    .flatten();
                grid = grid.child(
                    total_cell(value, k, true)
                        .border_t_1()
                        .border_color(color(theme::CONTROL_BORDER)),
                );
            }
        }
        div()
            .id(("visual-table", view.id()))
            .overflow_x_scroll()
            .child(grid)
    }

    fn axes(
        &self,
        view: Plot,
        pivot: &Pivot,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let area = matches!(view.shape, Shape::Area | Shape::StackedArea);
        let lines = view.shape == Shape::Lines || area;
        let combo = view.shape == Shape::Combo;
        let waterfall = view.shape == Shape::Waterfall;
        let stacked = view.shape.stack() != Stack::None;
        let mut frame = match Frame::new(pivot, view.shape) {
            Ok(frame) => frame,
            Err(error) => return message(error).into_any_element(),
        };
        let notes = self.notes_of(view.tile);
        let references = notes.lines(pivot, view.shape);
        let trend = notes.trend(pivot, view.shape);
        frame.reach(&references, trend);
        let series = frame.series;
        let n = frame.names.len();
        let axes = &frame.left;
        let min_width = if lines {
            36.
        } else if combo {
            40.
        } else {
            (series as f32 * 12.).max(40.)
        };
        let slot = (view.width / n as f32).max(min_width);
        let values = notes.values && view.shape.annotates();
        let labels = values || (!lines && series == 1 && slot >= 44.);
        let top = if labels { 20. } else { 8. };
        let mut plot = div().relative().size_full();
        let mut ticks = div().relative().size_full();
        for value in axes.ticks() {
            let t = axes.y(value) as f32;
            ticks = ticks.child(
                div()
                    .absolute()
                    .right(px(10.))
                    .top(relative(t))
                    .mt(px(-7.))
                    .whitespace_nowrap()
                    .child(axes.label(value)),
            );
            plot = plot.child(
                div()
                    .absolute()
                    .w_full()
                    .h(px(1.))
                    .top(relative(t))
                    .bg(color(theme::HAIRLINE)),
            );
        }
        plot = plot.child(
            div()
                .absolute()
                .w_full()
                .h(px(1.))
                .top(relative(axes.y(0.) as f32))
                .bg(color(theme::CONTROL_BORDER)),
        );
        let dots = n <= 60;
        let pointed = self.pointed(view);
        if let Some((r, _)) = pointed.filter(|(r, _)| *r < n) {
            let width = 1. / n as f32;
            plot = plot.child(
                div()
                    .absolute()
                    .h_full()
                    .map(|guide| {
                        if lines {
                            guide.left(relative((r as f32 + 0.5) * width)).w(px(1.))
                        } else {
                            guide.left(relative(r as f32 * width)).w(relative(width))
                        }
                    })
                    .bg(color(theme::CONTROL_BORDER).opacity(if lines { 1. } else { 0.3 })),
            );
        }
        // The place of every mark of a group: its column, then left, right,
        // top and bottom.
        let mut places: Vec<Vec<(usize, [f32; 4])>> = vec![Vec::new(); n];
        for (c, tone) in COLORS.iter().copied().enumerate().take(series) {
            // The line of a split that is not in the highlight steps back.
            let strength = if view.focus.quiet_split(c / pivot.measures.len()) {
                QUIET
            } else {
                1.
            };
            let axes = frame.axis(c);
            let spans = &axes.spans;
            let y = |v| axes.y(v) as f32;
            let zero = y(0.);
            let lines = lines || (combo && c > 0);
            let points: Vec<_> = spans
                .iter()
                .map(|row| row[c].map(|(_, end)| y(end)))
                .collect();
            // Where the fill of an area ends: zero, or the layer under it.
            let floor: Vec<_> = spans
                .iter()
                .map(|row| {
                    row[c]
                        .filter(|_| stacked)
                        .map_or(zero, |(start, _)| y(start))
                })
                .collect();
            for (r, pos) in points.iter().enumerate() {
                let Some(pos) = *pos else { continue };
                let x = (r as f32 + 0.5) / n as f32;
                let span = spans[r][c].unwrap_or_default();
                let tone = frame.tone(r, span).unwrap_or(tone);
                let value = match pivot.cells.get(r) {
                    Some(row) => row[c].as_ref().and_then(|cell| cell.value),
                    None => Some(span.1),
                };
                // Where its value goes: left, width, top and how far from it.
                let mut label = None;
                let mark = if r == pivot.groups.len() {
                    div().id(("visual-total", view.id()))
                } else {
                    mark(view, pivot, r, c, cx)
                }
                .absolute();
                let near = pointed == Some((r, Some(c)));
                if lines {
                    places[r].push((c, [x, x, pos, pos]));
                    let shown = dots || pointed.is_some_and(|(at, _)| at == r);
                    plot = plot.child(
                        mark.left(relative(x))
                            .top(relative(pos))
                            .ml(px(-5.))
                            .mt(px(-5.))
                            .size(px(10.))
                            .rounded_full()
                            .border_2()
                            .border_color(color(if near { theme::TEXT } else { theme::SIDEBAR }))
                            .when(shown, |dot| dot.bg(color(tone)))
                            .hover(move |s| s.bg(color(tone)).border_color(color(theme::TEXT))),
                    );
                    if values && slot >= 30. {
                        label = Some((r as f32 / n as f32, 1. / n as f32, pos, -21.));
                    }
                } else {
                    let start = y(span.0);
                    // Few groups get bars of a readable width, not slabs.
                    let lanes = if stacked || combo { 1. } else { series as f32 };
                    let band = if view.shape == Shape::Histogram {
                        1.
                    } else {
                        0.72_f32.min(72. * lanes / slot)
                    };
                    let width = band / lanes;
                    let offset = if stacked { 0. } else { c as f32 * width };
                    let left = (r as f32 + (1. - band) / 2. + offset) / n as f32;
                    let rising = pos <= start;
                    // Any height of a column counts as it, unless others
                    // stand on it.
                    let (from, to) = if stacked {
                        (pos.min(start), pos.max(start))
                    } else {
                        (0., 1.)
                    };
                    places[r].push((c, [left, left + width / n as f32, from, to]));
                    plot = plot.child(
                        mark.left(relative(left))
                            .top(relative(pos.min(start)))
                            .w(relative(width * 0.94 / n as f32))
                            .h(relative((start - pos).abs()))
                            .min_h(px(1.))
                            .when(!stacked && rising, |bar| bar.rounded_t(px(3.)))
                            .when(!stacked && !rising, |bar| bar.rounded_b(px(3.)))
                            .bg(color(tone).opacity(if near { 1. } else { 0.86 }))
                            .hover(move |s| s.bg(color(tone))),
                    );
                    let wide = width * slot >= 24.;
                    if stacked {
                        if values && wide && (start - pos).abs() >= 0.06 {
                            label = Some((left, width / n as f32, (start + pos) / 2., -7.));
                        }
                    } else if labels && (series == 1 || wide) {
                        let (at, by) = if rising {
                            (pos, -16.)
                        } else {
                            (start.max(pos), 3.)
                        };
                        label = Some(if series == 1 {
                            (r as f32 / n as f32, 1. / n as f32, at, by)
                        } else {
                            (left, width / n as f32, at, by)
                        });
                    }
                }
                if let (Some((left, width, top, by)), Some(value)) = (label, value) {
                    let text = if view.shape == Shape::StackedPercent {
                        formatted((span.1 - span.0).abs().round(), true)
                    } else {
                        short_value(pivot, c, value)
                    };
                    plot = plot.child(
                        div()
                            .absolute()
                            .left(relative(left))
                            .w(relative(width))
                            .top(relative(top))
                            .mt(px(by))
                            .text_center()
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(color(if stacked && !lines {
                                theme::TEXT
                            } else {
                                theme::TEXT_SECONDARY
                            }))
                            .child(text),
                    );
                }
            }
            if lines {
                plot = plot.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let mut path = PathBuilder::stroke(px(2.));
                            let mut fill = PathBuilder::fill();
                            let at = |i: usize, y: f32| {
                                let x = (i as f32 + 0.5) / n as f32;
                                point(
                                    bounds.origin.x + bounds.size.width * x,
                                    bounds.origin.y + bounds.size.height * y,
                                )
                            };
                            let mut first = 0;
                            for (i, value) in points.iter().enumerate() {
                                let Some(value) = value else {
                                    continue;
                                };
                                let p = at(i, *value);
                                let start = i == 0 || points[i - 1].is_none();
                                let end = i + 1 == n || points[i + 1].is_none();
                                // Isolated months get a point but no invented width.
                                if start && end {
                                    continue;
                                }
                                if start {
                                    path.move_to(p);
                                } else {
                                    path.line_to(p);
                                }
                                if area {
                                    if start {
                                        first = i;
                                        fill.move_to(p);
                                    } else {
                                        fill.line_to(p);
                                    }
                                    if end {
                                        for j in (first..=i).rev() {
                                            fill.line_to(at(j, floor[j]));
                                        }
                                        fill.close();
                                    }
                                }
                            }
                            if area && let Ok(fill) = fill.build() {
                                window.paint_path(
                                    fill,
                                    color(tone).opacity(strength * if stacked { 0.5 } else { 0.2 }),
                                );
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color(tone).opacity(strength));
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                );
            }
        }
        plot = plot.child(self.tracker(
            view,
            move |x, y, size| {
                let r = ((x * n as f32) as usize).min(n - 1);
                let (w, h) = (f32::from(size.width), f32::from(size.height));
                let away = |v: f32, from: f32, to: f32| (from - v).max(v - to).max(0.);
                let far = |[left, right, top, bottom]: [f32; 4]| {
                    away(x, left, right) * w + away(y, top, bottom) * h
                };
                let nearest = places[r]
                    .iter()
                    .min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
                Some((r, nearest.map(|(c, _)| *c)))
            },
            cx,
        ));
        if let Some((from, to)) = trend {
            let inset = 0.5 / n as f32;
            plot = plot.child(dashed(
                (inset, axes.y(from) as f32),
                (1. - inset, axes.y(to) as f32),
            ));
        }
        for reference in references {
            plot = plot.child(
                div()
                    .absolute()
                    .w_full()
                    .top(relative(axes.y(reference.value) as f32))
                    .border_t_1()
                    .border_dashed()
                    .border_color(color(reference.tone))
                    .child(
                        div()
                            .absolute()
                            .right(px(4.))
                            .top(px(-17.))
                            .whitespace_nowrap()
                            .text_size(px(10.5))
                            .text_color(color(reference.tone))
                            .child(reference.text),
                    ),
            );
        }
        let annotations = if view.shape.annotates() {
            notes.placed(&frame.names)
        } else {
            Vec::new()
        };
        for (i, (r, text)) in annotations.into_iter().enumerate() {
            let x = (r as f32 + 0.5) / n as f32;
            let tip = text.to_owned();
            let words = div()
                .id(("annotation", view.id() * 100 + i))
                // Its words show in full, and not the card of the chart.
                .block_mouse_except_scroll()
                .absolute()
                // Close ones would cover each other on one line.
                .top(px((i % 3) as f32 * 20.))
                .max_w(px(200.))
                .truncate()
                .px(px(5.))
                .rounded(px(4.))
                .bg(color(theme::CONTROL))
                .text_size(px(11.))
                .text_color(color(theme::TEXT))
                .child(text.to_owned())
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
            plot = plot
                .child(
                    div()
                        .absolute()
                        .left(relative(x))
                        .h_full()
                        .border_l_1()
                        .border_dashed()
                        .border_color(color(theme::TEXT_SECONDARY)),
                )
                .child(if x <= 0.6 {
                    words.left(relative(x)).ml(px(4.))
                } else {
                    words.right(relative(1. - x)).mr(px(4.))
                });
        }
        // Label every group that fits; thin out the rest evenly.
        let chars = frame
            .names
            .iter()
            .map(|name| name.chars().count().min(18))
            .max()
            .unwrap_or(1) as f32;
        let stride = ((chars * 6.4 + 10.) / slot).ceil().max(1.) as usize;
        let mut names = div().relative().h(px(AXIS_LABELS)).w_full();
        for r in (0..n).step_by(stride) {
            let w = (stride as f32 / n as f32).min(1.);
            let left = ((r as f32 + 0.5) / n as f32 - w / 2.).clamp(0., 1. - w);
            names = names.child(
                div()
                    .absolute()
                    .top(px(6.))
                    .left(relative(left))
                    .w(relative(w))
                    .px_1()
                    .text_center()
                    .truncate()
                    .child(frame.names[r].clone()),
            );
        }
        let scale = |ticks: Div| {
            v_flex()
                .w(px(TICKS_WIDTH))
                .h_full()
                .flex_shrink_0()
                .font_family(mono.clone())
                .text_size(px(10.5))
                .text_color(color(theme::TEXT_TERTIARY))
                .child(div().flex_1().min_h_0().pt(px(top)).child(ticks))
                .child(div().h(px(AXIS_LABELS)).flex_shrink_0())
        };
        let ticks = scale(ticks);
        let right = frame.right.as_ref().map(|axes| {
            let ticks = axes.ticks().into_iter().map(|value| {
                div()
                    .absolute()
                    .left(px(10.))
                    .top(relative(axes.y(value) as f32))
                    .mt(px(-7.))
                    .whitespace_nowrap()
                    .child(axes.label(value))
            });
            scale(div().relative().size_full().children(ticks))
        });
        let chart = h_flex()
            .w_full()
            .when(fill, |chart| chart.flex_1().min_h(px(160.)))
            .when(!fill, |chart| chart.h(px(view.height + AXIS_LABELS)))
            .child(ticks)
            .child(
                div()
                    .id(("visual-scroll", view.id()))
                    .overflow_x_scroll()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        v_flex()
                            .h_full()
                            .min_w(px(n as f32 * min_width))
                            .child(div().flex_1().min_h_0().pt(px(top)).child(plot))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(color(theme::TEXT_SECONDARY))
                                    .child(names),
                            ),
                    ),
            )
            .children(right);
        if !fill {
            return chart.into_any_element();
        }
        let mut across = self.set_of(view.query).columns()[view.spec.dimension].clone();
        if let Some(period) = view.spec.period {
            across = format!("{across} · {}", period.label());
        }
        let up = match view.shape {
            Shape::StackedPercent => Some("Share of the group".to_owned()),
            Shape::Histogram => Some("Rows".to_owned()),
            _ if combo || waterfall || pivot.measures.len() == 1 => {
                Some(readable(&pivot.measures[0]))
            }
            _ => None,
        };
        v_flex()
            .w_full()
            .flex_1()
            .min_h(px(200.))
            .gap(px(4.))
            .children(up.map(|text| axis_title(text, false)))
            .child(chart)
            .child(axis_title(across, true))
            .into_any_element()
    }

    /// One point per group and split: the first value across, the second up.
    fn scatter(
        &self,
        view: Plot,
        pivot: &Pivot,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let m = pivot.measures.len();
        if m < 2 {
            return message("Add a second value: the first runs across, the second up.")
                .into_any_element();
        }
        let splits = pivot.cells[0].len() / m;
        let mut points = Vec::new();
        for (r, row) in pivot.cells.iter().enumerate() {
            for k in 0..splits {
                let value = |c: usize| row[c].as_ref().and_then(|cell| cell.value);
                if let (Some(x), Some(y)) = (value(k * m), value(k * m + 1)) {
                    let size = (m > 2).then(|| value(k * m + 2)).flatten();
                    points.push((r, k, x, y, size));
                }
            }
        }
        if points.is_empty() {
            return message("No group has both values.").into_any_element();
        }
        let (x0, x1, xticks) = tracks::limits(points.iter().map(|p| p.2));
        let trend = self.notes_of(view.tile).trend && splits == 1;
        let trend = trend.then(|| trend_across(&points)).flatten();
        let ends = trend.into_iter().flat_map(|(from, to)| [from.1, to.1]);
        let (y0, y1, yticks) = tracks::limits(points.iter().map(|p| p.3).chain(ends));
        let fx = |v: f64| ((v - x0) / (x1 - x0)) as f32;
        let fy = |v: f64| (1. - (v - y0) / (y1 - y0)) as f32;
        let percent = |c: usize| pivot.calculations[c].is_percent();
        let label = |v: f64, c: usize| {
            if percent(c) {
                formatted(v, true)
            } else {
                compact(v)
            }
        };
        let mut plot = div().relative().size_full();
        let mut left = div().relative().size_full();
        let mut bottom = div().relative().h(px(AXIS_LABELS)).w_full();
        for v in &yticks {
            let t = fy(*v);
            plot = plot.child(
                div()
                    .absolute()
                    .w_full()
                    .h(px(1.))
                    .top(relative(t))
                    .bg(color(theme::HAIRLINE)),
            );
            left = left.child(
                div()
                    .absolute()
                    .right(px(10.))
                    .top(relative(t))
                    .mt(px(-7.))
                    .whitespace_nowrap()
                    .child(label(*v, 1)),
            );
        }
        for v in &xticks {
            let t = fx(*v);
            plot = plot.child(
                div()
                    .absolute()
                    .h_full()
                    .w(px(1.))
                    .left(relative(t))
                    .bg(color(theme::HAIRLINE)),
            );
            bottom = bottom.child(
                div()
                    .absolute()
                    .top(px(6.))
                    .left(relative(t))
                    .w(px(60.))
                    .ml(px(-30.))
                    .text_center()
                    .child(label(*v, 0)),
            );
        }
        if let Some((from, to)) = trend {
            plot = plot.child(dashed((fx(from.0), fy(from.1)), (fx(to.0), fy(to.1))));
        }
        let named = points.len() <= 30;
        // The area of a point follows its third value. Small ones go on top.
        let largest = points
            .iter()
            .filter_map(|point| point.4)
            .fold(0_f64, |max, v| max.max(v.abs()));
        let radius = |size: Option<f64>| match size {
            _ if m < 3 => 6.,
            Some(v) if largest > 0. => 4. + 18. * (v.abs() / largest).sqrt() as f32,
            _ => 4.,
        };
        points.sort_by(|a, b| radius(b.4).total_cmp(&radius(a.4)));
        for (r, k, x, y, size) in &points {
            let (r, k) = (*r, *k);
            let tone = COLORS[k];
            let radius = radius(*size);
            let (px_, py_) = (fx(*x), fy(*y));
            plot = plot.child(
                mark(view, pivot, r, k * m, cx)
                    .absolute()
                    .left(relative(px_))
                    .top(relative(py_))
                    .ml(px(-radius))
                    .mt(px(-radius))
                    .size(px(radius * 2.))
                    .rounded_full()
                    .border_1()
                    .border_color(color(theme::SIDEBAR))
                    .bg(color(tone).opacity(if m < 3 { 0.8 } else { 0.6 }))
                    .hover(move |s| s.bg(color(tone)).border_color(color(theme::TEXT))),
            );
            if named {
                plot = plot.child(
                    div()
                        .absolute()
                        .left(relative(px_))
                        .top(relative(py_))
                        .ml(px(radius + 4.))
                        .mt(px(-7.))
                        .max_w(px(140.))
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(color(theme::TEXT_TERTIARY))
                        .child(caption(&pivot.groups[r])),
                );
            }
        }
        let legend = (splits > 1).then(|| {
            h_flex()
                .flex_wrap()
                .gap_x(px(14.))
                .text_size(px(11.5))
                .text_color(color(theme::TEXT_SECONDARY))
                .children((0..splits).map(|k| {
                    h_flex()
                        .gap(px(6.))
                        .child(div().size(px(8.)).rounded_full().bg(color(COLORS[k])))
                        .child(caption(&pivot.series[k]))
                }))
        });
        let chart = h_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .w(px(TICKS_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .font_family(mono.clone())
                    .text_size(px(10.5))
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(div().flex_1().min_h_0().pt(px(8.)).child(left))
                    .child(div().h(px(AXIS_LABELS)).flex_shrink_0()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pr(px(24.))
                    .child(div().flex_1().min_h_0().pt(px(8.)).child(plot))
                    .child(
                        div()
                            .font_family(mono)
                            .text_size(px(10.5))
                            .text_color(color(theme::TEXT_TERTIARY))
                            .child(bottom),
                    ),
            );
        v_flex()
            .w_full()
            .gap(px(6.))
            .when(fill, |v| v.flex_1().min_h(px(200.)))
            .when(!fill, |v| v.h(px(view.height + AXIS_LABELS)))
            .children(legend)
            .when(fill, |v| {
                v.child(axis_title(readable(&pivot.measures[1]), false))
            })
            .child(chart)
            .when(fill, |v| {
                let mut across = readable(&pivot.measures[0]);
                if let Some(size) = pivot.measures.get(2) {
                    across = format!("{across} · sized by {}", readable(size));
                }
                v.child(axis_title(across, true))
            })
            .into_any_element()
    }

    /// Bars that run left to right: long names stay readable, ranked.
    fn horizontal(
        &self,
        view: Plot,
        pivot: &Pivot,
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let series = pivot.cells[0].len();
        let mut axes = match Axes::new(pivot, Stack::None, 0..series) {
            Ok(axes) => axes,
            Err(error) => return message(error).into_any_element(),
        };
        let references = self.notes_of(view.tile).lines(pivot, view.shape);
        for reference in &references {
            axes.include(reference.value);
        }
        let (low, high) = (axes.low, axes.high);
        let x = |v: f64| ((v - low) / (high - low)) as f32;
        let zero = x(0.);
        let chars = pivot
            .groups
            .iter()
            .map(|g| caption(g).chars().count())
            .max()
            .unwrap_or(1) as f32;
        let label_width = (chars * 6.6 + 12.).clamp(56., 200.);
        let row_height = if series == 1 {
            26.
        } else {
            (series as f32 * 8. + 12.).max(28.)
        };
        let band = 0.7 / series as f32;
        let mut rows = Vec::with_capacity(pivot.groups.len());
        for (r, group) in pivot.groups.iter().enumerate() {
            let mut track = div().relative().flex_1().min_w_0().h_full();
            if low < 0. {
                track = track.child(
                    div()
                        .absolute()
                        .left(relative(zero))
                        .w(px(1.))
                        .h_full()
                        .bg(color(theme::CONTROL_BORDER)),
                );
            }
            for (c, tone) in COLORS.iter().copied().enumerate().take(series) {
                let Some((from, to)) = axes.spans[r][c] else {
                    continue;
                };
                let (a, b) = (x(from.min(to)), x(from.max(to)));
                track = track.child(
                    mark(view, pivot, r, c, cx)
                        .absolute()
                        .left(relative(a))
                        .w(relative(b - a))
                        .min_w(px(1.))
                        .top(relative(0.15 + band * c as f32))
                        .h(relative(band * 0.9))
                        .rounded(px(3.))
                        .bg(color(tone).opacity(0.86))
                        .hover(move |s| s.bg(color(tone))),
                );
            }
            for reference in &references {
                track = track.child(
                    div()
                        .absolute()
                        .left(relative(x(reference.value)))
                        .w(px(1.))
                        .h_full()
                        .bg(color(reference.tone)),
                );
            }
            let value = (series == 1)
                .then(|| pivot.cells[r][0].as_ref().and_then(|cell| cell.value))
                .flatten();
            rows.push(
                h_flex()
                    .h(px(row_height))
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(label_width))
                            .flex_shrink_0()
                            .text_right()
                            .truncate()
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(caption(group)),
                    )
                    .child(track)
                    .when(series == 1, |row| {
                        row.child(
                            div()
                                .w(px(64.))
                                .flex_shrink_0()
                                .font_family(mono.clone())
                                .text_size(px(11.))
                                .text_color(color(theme::TEXT_SECONDARY))
                                .child(
                                    value.map_or_else(String::new, |v| short_value(pivot, 0, v)),
                                ),
                        )
                    }),
            );
        }
        div()
            .id(("visual-rows", view.id()))
            .overflow_y_scroll()
            .w_full()
            .when(fill, |list| list.flex_1().min_h_0())
            .when(!fill, |list| list.h(px(view.height + AXIS_LABELS)))
            .text_size(px(11.5))
            .when(!references.is_empty(), |list| {
                list.child(h_flex().gap(px(14.)).pl(px(label_width + 10.)).children(
                    references.into_iter().map(|reference| {
                        div()
                            .text_color(color(reference.tone))
                            .child(reference.text)
                    }),
                ))
            })
            .child(v_flex().py_1().children(rows))
            .into_any_element()
    }

    /// Each group's share of the first value, largest slices first when sorted.
    fn donut(
        &self,
        view: Plot,
        pivot: &Pivot,
        columns: &[String],
        mono: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fill = view.tile.is_none();
        let values: Vec<f64> = pivot
            .cells
            .iter()
            .map(|row| row[0].as_ref().and_then(|c| c.value).unwrap_or(0.))
            .collect();
        if values.iter().any(|v| *v < 0. || !v.is_finite()) {
            return message("A donut needs values of zero or more. Use bars for gains and losses.")
                .into_any_element();
        }
        let total: f64 = values.iter().sum();
        if total <= 0. {
            return message("Every value is zero or NULL.").into_any_element();
        }
        let shown = hover::slices(values.len());
        let rest: f64 = values[shown..].iter().sum();
        let strength = |quiet: bool| if quiet { QUIET } else { 1. };
        let mut slices: Vec<(f64, u32, f32)> = values[..shown]
            .iter()
            .enumerate()
            .map(|(k, v)| (*v, COLORS[k], strength(view.focus.quiet(k, 0))))
            .collect();
        if shown < values.len() {
            slices.push((rest, OTHER, strength(view.focus.on())));
        }
        let pointed = self.pointed(view).map(|(part, _)| part);
        if let Some(part) = pointed {
            for (k, slice) in slices.iter_mut().enumerate() {
                slice.2 = if k == part { 1. } else { slice.2 * 0.5 };
            }
        }
        let parts = slices.iter().map(|slice| slice.0).collect();
        let tracker = self.tracker(view, hover::ring(parts), cx);
        let size = if fill {
            260.
        } else {
            (view.height + AXIS_LABELS - 8.).min(220.)
        };
        let ring = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let (cx0, cy0) = (left + w / 2., top + h / 2.);
                let outer = w.min(h) / 2.;
                let inner = outer * DONUT_HOLE as f32;
                let at = |radius: f32, angle: f64| {
                    point(
                        px(cx0 + radius * angle.cos() as f32),
                        px(cy0 + radius * angle.sin() as f32),
                    )
                };
                let mut angle = -std::f64::consts::FRAC_PI_2;
                for (value, tone, strength) in &slices {
                    let sweep = value / total * std::f64::consts::TAU;
                    if sweep <= 0. {
                        continue;
                    }
                    let gap = if slices.len() > 1 {
                        0.01_f64.min(sweep / 4.)
                    } else {
                        0.
                    };
                    let (a0, a1) = (angle + gap, angle + sweep - gap);
                    let steps = ((a1 - a0) / 0.03).ceil().max(1.) as usize;
                    let mut path = PathBuilder::fill();
                    for i in 0..=steps {
                        let a = a0 + (a1 - a0) * i as f64 / steps as f64;
                        if i == 0 {
                            path.move_to(at(outer, a));
                        } else {
                            path.line_to(at(outer, a));
                        }
                    }
                    for i in (0..=steps).rev() {
                        path.line_to(at(inner, a0 + (a1 - a0) * i as f64 / steps as f64));
                    }
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color(*tone).opacity(*strength));
                    }
                    angle += sweep;
                }
            },
        )
        .absolute()
        .size_full();
        let center = v_flex()
            .absolute()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(if fill { 22. } else { 16. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(short_value(pivot, 0, total)),
            )
            .child(charts::footnote(columns[0].clone()));
        let share = |v: f64| format!("{:.1}%", v / total * 100.);
        let mut legend: Vec<AnyElement> = Vec::new();
        for (k, value) in values[..shown].iter().enumerate() {
            legend.push(
                mark(view, pivot, k, 0, cx)
                    .h(px(26.))
                    .px(px(8.))
                    .gap(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .when(pointed == Some(k), |row| row.bg(color(theme::ACTIVE)))
                    .hover(|s| s.bg(color(theme::ACTIVE)))
                    .child(
                        div()
                            .size(px(9.))
                            .flex_shrink_0()
                            .rounded(px(2.))
                            .bg(color(COLORS[k])),
                    )
                    .child(
                        div()
                            .flex_1()
                            // Over the share, where there is no room for both.
                            .min_w(px(56.))
                            .truncate()
                            .child(caption(&pivot.groups[k])),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(short_value(pivot, 0, *value)),
                    )
                    .child(
                        div()
                            .w(px(46.))
                            .text_right()
                            .text_color(color(theme::TEXT_TERTIARY))
                            .child(share(*value)),
                    )
                    .into_any_element(),
            );
        }
        if shown < values.len() {
            legend.push(
                h_flex()
                    .h(px(26.))
                    .px(px(8.))
                    .gap(px(8.))
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(
                        div()
                            .size(px(9.))
                            .flex_shrink_0()
                            .rounded(px(2.))
                            .bg(color(OTHER)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("{} others", values.len() - shown)),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .child(short_value(pivot, 0, rest)),
                    )
                    .child(div().w(px(46.)).text_right().child(share(rest)))
                    .into_any_element(),
            );
        }
        h_flex()
            .w_full()
            .when(fill, |chart| chart.flex_1().min_h(px(size + 16.)))
            .when(!fill, |chart| chart.h(px(view.height + AXIS_LABELS)))
            .gap(px(28.))
            .px(px(8.))
            .items_center()
            .text_size(px(12.))
            .child(
                div()
                    .relative()
                    .size(px(size))
                    .flex_shrink_0()
                    .child(ring)
                    .child(center)
                    .child(tracker),
            )
            .child(
                div()
                    .id(("donut-legend", view.id()))
                    .flex_1()
                    .min_w_0()
                    .max_w(px(420.))
                    .max_h_full()
                    .overflow_y_scroll()
                    .child(v_flex().children(legend)),
            )
            .into_any_element()
    }
}

/// Shared by the interactive chart and all graphical exports. The bounds are
/// rounded out to a 1-2-2.5-5 step so every gridline reads as a round number.
struct Axes {
    spans: Vec<Vec<Option<(f64, f64)>>>,
    low: f64,
    high: f64,
    step: f64,
    percent: bool,
}

/// How the values of a group share its column.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stack {
    None,
    Total,
    /// As a share of the group, so that every one is as tall.
    Share,
}

impl Axes {
    /// The scale of `columns`. The other ones have no spans.
    fn new(
        pivot: &Pivot,
        stack: Stack,
        columns: std::ops::Range<usize>,
    ) -> Result<Self, &'static str> {
        let spans = pivot
            .cells
            .iter()
            .map(|row| {
                let values = row.iter().enumerate().map(|(c, cell)| {
                    let cell = cell.as_ref().filter(|_| columns.contains(&c))?;
                    cell.value
                });
                let mut spans = intervals(values, stack != Stack::None);
                if stack == Stack::Share {
                    as_shares(&mut spans);
                }
                spans
            })
            .collect();
        let percent = stack == Stack::Share
            || columns
                .map(|c| pivot.calculations[c % pivot.measures.len()])
                .all(|c| c.is_percent());
        Self::around(spans, percent)
    }

    fn around(spans: Vec<Vec<Option<(f64, f64)>>>, percent: bool) -> Result<Self, &'static str> {
        let (low, mut high) = spans
            .iter()
            .flatten()
            .flatten()
            .fold((0_f64, 0_f64), |(lo, hi), &(_, v)| (lo.min(v), hi.max(v)));
        if !low.is_finite() || !high.is_finite() {
            return Err("Stacked totals exceed the numeric range. Use grouped bars.");
        }
        if spans.iter().flatten().all(Option::is_none) {
            return Err("All values are NULL. Choose another measure or count rows.");
        }
        if low == high {
            high = 1.;
        }
        let mut axes = Self {
            spans,
            low,
            high,
            step: 1.,
            percent,
        };
        axes.round();
        Ok(axes)
    }

    fn round(&mut self) {
        let step = nice_step((self.high - self.low) / 4.);
        if step.is_finite() && step > 0. && (self.high - self.low) / step <= 12. {
            self.low = (self.low / step).floor() * step;
            self.high = (self.high / step).ceil() * step;
        }
        self.step = step;
    }

    /// Makes room for a line at `value`.
    fn include(&mut self, value: f64) {
        if value.is_finite() && !(self.low..=self.high).contains(&value) {
            self.low = self.low.min(value);
            self.high = self.high.max(value);
            self.round();
        }
    }

    fn label(&self, value: f64) -> String {
        if self.percent {
            formatted(value, true)
        } else {
            compact(value)
        }
    }

    fn y(&self, value: f64) -> f64 {
        let scale = self.high.max(-self.low);
        (self.high / scale - value / scale) / (self.high / scale - self.low / scale)
    }

    /// The gridline values, top first.
    fn ticks(&self) -> Vec<f64> {
        let count = ((self.high - self.low) / self.step).round();
        if !(1. ..=12.).contains(&count) {
            return (0..=4)
                .map(|i| self.high - (self.high - self.low) * f64::from(i) / 4.)
                .collect();
        }
        (0..=count as usize)
            .map(|i| self.high - self.step * i as f64)
            .collect()
    }
}

/// What a chart with axes draws, on screen and in exports.
struct Frame {
    left: Axes,
    /// The scale of every value but the first, in a combined chart.
    right: Option<Axes>,
    /// Under the plot: the groups, and the total of a waterfall.
    names: Vec<String>,
    /// How many values or splits each group has.
    series: usize,
    waterfall: bool,
}

impl Frame {
    fn new(pivot: &Pivot, shape: Shape) -> Result<Self, &'static str> {
        let series = if shape.single() {
            1
        } else {
            pivot.cells[0].len()
        };
        let mut names: Vec<_> = pivot.groups.iter().map(caption).collect();
        let (left, right) = match shape {
            Shape::Combo if series < 2 => {
                return Err("Add a second value: the first draws columns, the rest lines.");
            }
            Shape::Combo => (
                Axes::new(pivot, Stack::None, 0..1)?,
                Some(Axes::new(pivot, Stack::None, 1..series)?),
            ),
            Shape::Waterfall => {
                names.push("Total".into());
                let percent = pivot.calculations[0].is_percent();
                (Axes::around(steps(pivot), percent)?, None)
            }
            Shape::StackedArea => (layers(pivot)?, None),
            _ => (Axes::new(pivot, shape.stack(), 0..series)?, None),
        };
        Ok(Self {
            left,
            right,
            names,
            series,
            waterfall: shape == Shape::Waterfall,
        })
    }

    /// Makes room on the left scale for the lines over the values.
    fn reach(&mut self, lines: &[notes::Line], trend: Option<(f64, f64)>) {
        let ends = trend.into_iter().flat_map(|(from, to)| [from, to]);
        for value in lines.iter().map(|line| line.value).chain(ends) {
            self.left.include(value);
        }
    }

    /// The scale of value `c`.
    fn axis(&self, c: usize) -> &Axes {
        match &self.right {
            Some(right) if c > 0 => right,
            _ => &self.left,
        }
    }

    /// The colour of a step of a waterfall: a gain, a loss or the total.
    fn tone(&self, r: usize, (from, to): (f64, f64)) -> Option<u32> {
        self.waterfall.then(|| {
            if r + 1 == self.names.len() {
                COLORS[0]
            } else if to < from {
                COLORS[5]
            } else {
                COLORS[1]
            }
        })
    }
}

/// The values of each group on top of each other. A missing one is a layer
/// with no height, so that those over it do not break.
fn layers(pivot: &Pivot) -> Result<Axes, &'static str> {
    let value = |cell: &Option<pivot::Cell>| cell.as_ref().and_then(|cell| cell.value);
    if pivot
        .cells
        .iter()
        .flatten()
        .filter_map(value)
        .any(|v| v < 0.)
    {
        return Err("Stacked areas need values of zero or more. Use lines for losses.");
    }
    let spans = pivot
        .cells
        .iter()
        .map(|row| intervals(row.iter().map(|cell| Some(value(cell).unwrap_or(0.))), true))
        .collect();
    Axes::around(spans, pivot.calculations.iter().all(|c| c.is_percent()))
}

/// The first value of each group on top of those before it, then the total.
fn steps(pivot: &Pivot) -> Vec<Vec<Option<(f64, f64)>>> {
    let mut sum = 0.;
    let mut any = false;
    let mut spans: Vec<_> = pivot
        .cells
        .iter()
        .map(|row| {
            let span = row[0].as_ref().and_then(|cell| cell.value).map(|v| {
                let from = sum;
                sum += v;
                any = true;
                (from, sum)
            });
            vec![span]
        })
        .collect();
    spans.push(vec![any.then_some((0., sum))]);
    spans
}

/// Turns stacked spans into percents of all they hold.
fn as_shares(spans: &mut [Option<(f64, f64)>]) {
    let total: f64 = spans.iter().flatten().map(|(a, b)| (b - a).abs()).sum();
    if total <= 0. {
        return;
    }
    // Without the last digits, the whole stays at 100 and not just over.
    let percent = |v: f64| (v / total * 1e11).round() / 1e9;
    for (from, to) in spans.iter_mut().flatten() {
        (*from, *to) = (percent(*from), percent(*to));
    }
}

/// The ends of the trend of the points of a scatter chart.
type Trend = ((f64, f64), (f64, f64));
fn trend_across(points: &[(usize, usize, f64, f64, Option<f64>)]) -> Option<Trend> {
    let pairs: Vec<_> = points.iter().map(|p| (p.2, p.3)).collect();
    let (slope, start) = fit(&pairs)?;
    let (low, high) = pairs
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p.0), hi.max(p.0))
        });
    let at = |x: f64| (x, start + slope * x);
    Some((at(low), at(high)))
}

/// A dashed line between two places of a plot, from 0 to 1 across and down.
fn dashed(from: (f32, f32), to: (f32, f32)) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = |(x, y): (f32, f32)| {
                point(
                    bounds.origin.x + bounds.size.width * x,
                    bounds.origin.y + bounds.size.height * y,
                )
            };
            let mut path = PathBuilder::stroke(px(1.5)).dash_array(&[px(6.), px(5.)]);
            path.move_to(at(from));
            path.line_to(at(to));
            if let Ok(path) = path.build() {
                window.paint_path(path, color(theme::TEXT_SECONDARY));
            }
        },
    )
    .absolute()
    .size_full()
}

/// The mean of what the groups show, for a chart with one value per group.
fn average(shape: Shape, pivot: &Pivot) -> Option<f64> {
    if !shape.averages() || pivot.cells[0].len() != 1 {
        return None;
    }
    let values = pivot.cells.iter().filter_map(|row| row[0].as_ref()?.value);
    let (sum, n) = values.fold((0., 0_u32), |(sum, n), v| (sum + v, n + 1));
    (n > 0)
        .then(|| sum / f64::from(n))
        .filter(|mean| mean.is_finite())
}

/// The round step nearest `raw`: 1, 2, 2.5 or 5 times a power of ten.
fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0. {
        return 1.;
    }
    let power = 10_f64.powf(raw.log10().floor());
    let unit = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .find(|unit| raw / power <= *unit)
        .unwrap_or(10.);
    unit * power
}

/// Stack each sign outward from zero. Missing values occupy no space.
fn intervals(values: impl Iterator<Item = Option<f64>>, stacked: bool) -> Vec<Option<(f64, f64)>> {
    let mut positive = 0.;
    let mut negative = 0.;
    values
        .map(|value| {
            let v = value?;
            let base = if v < 0. { &mut negative } else { &mut positive };
            let start = if stacked { *base } else { 0. };
            *base = start + v;
            Some((start, *base))
        })
        .collect()
}

/// `id`, `order_id`, `orderId`, `Order ID`: keys, not quantities.
fn identifier(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == "id"
        || ["_id", " id", "-id"].iter().any(|end| lower.ends_with(end))
        || (name.ends_with("Id") || name.ends_with("ID")) && name.len() > 2
}

/// The width of the value labels left of a chart's plot.
const TICKS_WIDTH: f32 = 54.;
/// The height of the group names under a chart's plot.
const AXIS_LABELS: f32 = 24.;
/// Slices a donut draws before folding the rest into one.
const DONUT_SLICES: usize = 10;
/// The radius of the hole of a donut, over that of the ring.
const DONUT_HOLE: f64 = 0.62;
/// The colour of a donut's folded slices.
const OTHER: u32 = 0x5a5a63;

/// The width of the list of fields beside the chart.
const FIELDS_WIDTH: f32 = 216.;

const COLORS: [u32; pivot::MAX_SERIES] = [
    0x439aff, 0x3ecf8e, 0xffb340, 0xbf7aff, 0x64d2ff, 0xff6482, 0xc49f79, 0x8189ff, 0xe7ef94,
    0x64dccf, 0xff8664, 0xccccda,
];

/// When units differ, a large running total must not wash out the ranks
/// or percentages next to it. Keep the scale shared across splits.
fn heatmap_maxima(pivot: &Pivot) -> Vec<f64> {
    let mut maxima = vec![0_f64; pivot.measures.len()];
    for row in &pivot.cells {
        for (i, cell) in row.iter().enumerate() {
            if let Some(value) = cell.as_ref().and_then(|c| c.value) {
                let max = &mut maxima[i % pivot.measures.len()];
                *max = max.max(value.abs());
            }
        }
    }
    if pivot.calculations.iter().all(|c| *c == Calculation::Value) {
        let max = maxima.iter().copied().fold(0., f64::max);
        maxima.fill(max);
    }
    maxima
}

fn formatted(value: f64, percent: bool) -> String {
    if percent {
        let shown = if (0.01..1e12).contains(&value.abs()) {
            (value * 100.).round() / 100.
        } else {
            value
        };
        format!("{}%", number(shown))
    } else {
        number(value)
    }
}

fn display_value(pivot: &Pivot, column: usize, value: f64) -> String {
    formatted(
        value,
        pivot.calculations[column % pivot.measures.len()].is_percent(),
    )
}

/// The name of an axis: above the plot for the values, under it across.
fn axis_title(text: String, across: bool) -> Div {
    div()
        .flex_shrink_0()
        .truncate()
        .text_size(px(11.))
        .text_color(color(theme::TEXT_TERTIARY))
        .when(across, |d| d.text_center().pl(px(TICKS_WIDTH)))
        .child(text)
}

/// A mark's value, short: 1.2M, or the percent of a share.
fn short_value(pivot: &Pivot, column: usize, value: f64) -> String {
    if pivot.calculations[column % pivot.measures.len()].is_percent() {
        formatted(value, true)
    } else {
        compact(value)
    }
}

/// 1.2K, 3.5M, 2B: short labels for axes and marks.
fn compact(value: f64) -> String {
    let abs = value.abs();
    let (scaled, suffix) = if abs >= 1e12 {
        return number(value);
    } else if abs >= 1e9 {
        (value / 1e9, "B")
    } else if abs >= 1e6 {
        (value / 1e6, "M")
    } else if abs >= 1e3 {
        (value / 1e3, "K")
    } else {
        let rounded = (value * 100.).round() / 100.;
        return number(if rounded == 0. { 0. } else { rounded });
    };
    let text = format!("{scaled:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}{suffix}")
}

fn number(value: f64) -> String {
    if value.abs() >= 1e12 || (value != 0. && value.abs() < 0.0001) {
        format!("{value:.3e}")
    } else {
        format_number(value)
    }
}

/// A clickable mark, with its detail on hover.
fn mark(view: Plot, pivot: &Pivot, r: usize, c: usize, cx: &mut Context<Studio>) -> Stateful<Div> {
    let spec = view.spec;
    let mark = div().id((
        "visual-mark",
        (view.id() * pivot::MAX_GROUPS + r) * pivot::MAX_SERIES + c,
    ));
    let quiet = view.focus.quiet(r, c / pivot.measures.len());
    let mark = mark.when(quiet, |mark| mark.opacity(QUIET));
    let mark = mark.debug_selector(|| format!("studio-mark-{}-{r}-{c}", view.id()));
    if pivot.cells[r][c].is_none() {
        return mark;
    }
    let mut fields = vec![(spec.dimension, pivot.groups[r].clone())];
    if let Some(i) = spec.series
        && let Some(split) = pivot.series.get(c / pivot.measures.len())
    {
        fields.push((i, split.clone()));
    }
    // Each caller sets the hover: GPUI takes one hover style per element.
    mark.cursor_pointer()
        // With axes, the whole chart follows the cursor and shows the card.
        .when(!view.shape.annotates(), |mark| {
            mark.tooltip_show_delay(hover::DELAY)
                .tooltip(hover::tooltip(view, r, c, cx))
        })
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            if view.tile.is_some() && !event.modifiers().shift {
                this.cross_filter(view.query, &fields, cx);
            } else {
                this.show_rows(view.query, fields.clone(), window, cx);
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use gpui_kit::{Bounds, Point, WindowBounds, WindowOptions, size};
    use kuery_core::result_set::BatchBuilder;

    fn orders() -> ResultSet {
        let mut set = ResultSet::new(vec!["region".into(), "date".into(), "amount".into()]);
        let mut batch = BatchBuilder::new(3, 3);
        for row in [
            ["West", "2026-01-10", "3"],
            ["West", "2026-01-13", "-8"],
            ["East", "2026-02-02", "12"],
        ] {
            batch.push_row(|i| Some(row[i]));
        }
        set.push(batch.finish());
        set
    }

    #[test]
    fn rounds_axes_and_shortens_their_labels() {
        assert_eq!(nice_step(998_853.7), 1_000_000.);
        assert_eq!(nice_step(0.18), 0.2);
        assert_eq!(nice_step(2.3), 2.5);
        assert_eq!(compact(3_995_414.79), "4M");
        assert_eq!(compact(1_250_000.), "1.25M");
        assert_eq!(compact(-848_610.), "-848.61K");
        assert_eq!(compact(250.), "250");
        assert_eq!(compact(0.125), "0.13");
    }

    #[test]
    fn names_measures_in_words() {
        assert_eq!(readable("sum(revenue)"), "Sum of revenue");
        assert_eq!(readable("avg(unit price)"), "Average of unit price");
        assert_eq!(readable("Rank · sum(revenue)"), "Rank · Sum of revenue");
        assert_eq!(readable("Row count"), "Row count");
    }

    #[test]
    fn lists_identifiers_with_the_dimensions() {
        for name in ["id", "order_id", "orderId", "Order ID", "customerID"] {
            assert!(identifier(name), "{name}");
        }
        for name in ["revenue", "paid", "valid", "units"] {
            assert!(!identifier(name), "{name}");
        }
    }

    #[test]
    fn stacks_gains_and_losses_separately() {
        let values = [Some(3.), Some(-1.), None, Some(-2.), Some(1.)];
        assert_eq!(
            intervals(values.into_iter(), true),
            [
                Some((0., 3.)),
                Some((0., -1.)),
                None,
                Some((-1., -3.)),
                Some((3., 4.))
            ]
        );
        assert_eq!(intervals(values.into_iter(), false)[4], Some((0., 1.)));
    }

    pub(super) fn grid(rows: &[&[f64]]) -> Pivot {
        let width = rows[0].len();
        Pivot {
            groups: (0..rows.len())
                .map(|i| Match::Value(format!("g{i}")))
                .collect(),
            rows: rows.len(),
            measures: (0..width).map(|i| format!("m{i}")).collect(),
            calculations: vec![Calculation::Value; width],
            series: Vec::new(),
            cells: rows
                .iter()
                .map(|row| {
                    let cell = |v: &f64| {
                        Some(pivot::Cell {
                            rows: 1,
                            value: Some(*v),
                        })
                    };
                    row.iter().map(cell).collect()
                })
                .collect(),
        }
    }

    #[test]
    fn the_menu_lists_every_chart_type_once() {
        let listed: Vec<_> = SHAPES.iter().flat_map(|(_, shapes)| *shapes).collect();
        assert_eq!(listed.len(), 22);
        let names: HashSet<_> = listed.iter().map(|shape| shape.name()).collect();
        assert_eq!(names.len(), listed.len());
    }

    #[test]
    fn shares_fill_every_group_to_exactly_100() {
        let pivot = grid(&[&[1., 1., 1.], &[10., 20., 70.], &[0., 0., 0.]]);
        let axes = Axes::new(&pivot, Stack::Share, 0..3).unwrap();
        assert_eq!((axes.low, axes.high), (0., 100.));
        assert_eq!(axes.spans[0][2].unwrap().1, 100.);
        assert_eq!(axes.spans[1][1], Some((10., 30.)));
        assert_eq!(axes.label(25.), "25%");
        // Losses go below zero, and count in the whole.
        let pivot = grid(&[&[3., -1.]]);
        let axes = Axes::new(&pivot, Stack::Share, 0..2).unwrap();
        assert_eq!(axes.spans[0], [Some((0., 75.)), Some((0., -25.))]);
    }

    #[test]
    fn a_waterfall_carries_each_step_to_the_total() {
        let mut pivot = grid(&[&[10.], &[-4.], &[7.], &[2.]]);
        pivot.cells[2][0] = None;
        let frame = Frame::new(&pivot, Shape::Waterfall).unwrap();
        let spans: Vec<_> = frame.left.spans.iter().map(|row| row[0]).collect();
        assert_eq!(
            spans,
            [
                Some((0., 10.)),
                Some((10., 6.)),
                None,
                Some((6., 8.)),
                Some((0., 8.))
            ]
        );
        assert_eq!(frame.names.last().unwrap(), "Total");
        assert_ne!(frame.tone(0, (0., 10.)), frame.tone(1, (10., 6.)));
        assert_eq!(frame.tone(4, (0., 8.)), Some(COLORS[0]));
    }

    #[test]
    fn layers_keep_going_over_a_missing_value() {
        let mut pivot = grid(&[&[1., 2.], &[3., 4.]]);
        pivot.cells[1][0] = None;
        let frame = Frame::new(&pivot, Shape::StackedArea).unwrap();
        assert_eq!(frame.left.spans[1], [Some((0., 0.)), Some((0., 4.))]);
        assert_eq!(frame.left.spans[0][1], Some((1., 3.)));
        assert!(Frame::new(&grid(&[&[-1.]]), Shape::StackedArea).is_err());
    }

    #[gpui::test]
    fn every_chart_type_draws(cx: &mut TestAppContext) {
        let (window, panel, _source) = open_studio(cx);
        cx.run_until_parked();
        for shape in SHAPES.iter().flat_map(|(_, shapes)| *shapes).copied() {
            cx.update(|cx| panel.update(cx, |panel, cx| panel.set_shape(shape, cx)));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            cx.update(|cx| {
                let output = &panel.read(cx).output;
                assert!(matches!(output, Some(Ok(_))), "{}", shape.name());
            });
        }
    }

    #[test]
    fn a_combined_chart_scales_the_lines_apart() {
        let pivot = grid(&[&[1_000., 3.], &[2_000., 5.]]);
        let frame = Frame::new(&pivot, Shape::Combo).unwrap();
        assert_eq!((frame.axis(0).high, frame.axis(1).high), (2_000., 6.));
        assert!(frame.axis(1).spans[0][0].is_none());
        assert!(Frame::new(&grid(&[&[1.]]), Shape::Combo).is_err());
    }

    #[test]
    fn averages_one_value_per_group() {
        let mut pivot = grid(&[&[2.], &[4.], &[9.]]);
        pivot.cells[2][0] = None;
        assert_eq!(average(Shape::Bars, &pivot), Some(3.));
        assert_eq!(average(Shape::Donut, &pivot), None);
        assert_eq!(average(Shape::Bars, &grid(&[&[1., 2.]])), None);
    }

    #[gpui::test]
    fn a_combined_chart_brings_in_a_second_value(cx: &mut TestAppContext) {
        let (window, panel, _source) = open_studio(cx);
        cx.update(|cx| panel.update(cx, |panel, cx| panel.set_shape(Shape::Combo, cx)));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |panel, cx| {
                assert_eq!(panel.measures.len(), 2);
                panel.notes.average = true;
                panel.set_shape(Shape::Bars, cx);
                panel.measures.truncate(1);
                panel.build_chart(cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.update(|cx| assert!(panel.read(cx).chart().notes.average));
    }

    pub(super) fn open_studio(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::AnyWindowHandle,
        Entity<Studio>,
        Entity<ProfilePanel>,
    ) {
        let source = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            let source = cx.new(|_| ProfilePanel::default());
            source.update(cx, |p, cx| p.load(orders(), cx));
            source
        });
        let studio_source = source.clone();
        let (window, panel) = crate::test_support::open_test_window(cx, |cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(1040.), px(540.)),
                    })),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    cx.new(|cx| Studio::new(&studio_source, "Orders".into(), None, window, cx))
                },
            )
        });
        (window, panel, source)
    }

    #[gpui::test]
    fn the_columns_page_charts_a_column_and_shows_its_rows(cx: &mut TestAppContext) {
        let (window, panel, source) = open_studio(cx);
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.show_page(Page::Columns, cx));
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(panel.read(cx).page() == Page::Columns);
            source.update(cx, |_, cx| cx.emit(ProfileEvent::Chart("amount".into())));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let studio = panel.read(cx);
            assert!(studio.page() == Page::Chart);
            assert!(matches!(
                studio.measures[0].base,
                Measure::Column(2, Aggregate::Sum)
            ));
        });
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.show_page(Page::Columns, cx));
            source.update(cx, |_, cx| {
                cx.emit(ProfileEvent::ShowRows(Rows::Matching {
                    column: "region".into(),
                    matching: Match::Value("West".into()),
                }))
            });
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.update(|cx| assert!(panel.read(cx).details.is_some()));
    }

    #[gpui::test]
    fn a_donut_adds_up_the_splits_of_the_chart_it_replaces(cx: &mut TestAppContext) {
        let (window, panel, _source) = open_studio(cx);
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.assign(Shelf::Group, Some(1), cx);
                panel.spec.as_mut().unwrap().period = Some(Granularity::Year);
                panel.assign(Shelf::Measure(0), None, cx);
                panel.assign(Shelf::Series, Some(0), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                let pivot = panel.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.cells[0].len(), 2);
                panel.set_shape(Shape::Donut, cx);
            })
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |panel, cx| {
                let pivot = panel.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.cells[0].len(), 1);
                assert_eq!(pivot.cells[0][0].as_ref().unwrap().value, Some(3.));
                // The split comes back with a chart that draws it.
                panel.set_shape(Shape::Bars, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let pivot = panel.read(cx).output.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(pivot.cells[0].len(), 2);
        });
    }

    #[gpui::test]
    fn visualizes_a_result_and_updates_the_chart_after_a_rerun(cx: &mut TestAppContext) {
        let (window, panel, source) = open_studio(cx);
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.assign(Shelf::Measure(0), Some(2), cx);
                panel.assign(Shelf::Series, Some(0), cx);
            })
        });
        cx.run_until_parked();
        for shape in [
            Shape::Bars,
            Shape::Stacked,
            Shape::Lines,
            Shape::Area,
            Shape::Pivot,
            Shape::Horizontal,
            Shape::Donut,
            Shape::Scatter,
            Shape::StackedPercent,
            Shape::Combo,
            Shape::Waterfall,
            Shape::Funnel,
            Shape::Treemap,
        ] {
            cx.update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    let pivot = panel.output.as_ref().unwrap().as_ref().unwrap();
                    assert_eq!(pivot.cells[0][1].as_ref().unwrap().value, Some(-5.));
                    assert_eq!(pivot.cells[1][0].as_ref().unwrap().value, Some(12.));
                    panel.shape = shape;
                    cx.notify();
                });
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        }
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.assign(Shelf::Series, None, cx);
                panel.shape = Shape::Area;
            });
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |panel, cx| {
                panel.set_filter(0, Some(Match::Value("West".into())), cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                let pivot = panel.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.groups.len(), 1);
                assert_eq!(pivot.cells[0][0].as_ref().unwrap().value, Some(-5.));
                panel.show_rows(0, vec![(1, pivot.groups[0].clone())], window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |panel, cx| {
                assert!(panel.details.is_some());
                panel.details = None;
                panel.set_filter(0, Some(Match::Value("East".into())), cx);
                panel.assign(Shelf::Series, Some(0), cx);
            });
        })
        .unwrap();
        cx.update(|cx| {
            source.update(cx, |source, cx| source.clear(cx));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(panel.read(cx).output.is_none());
            source.update(cx, |source, cx| {
                source.load(orders().keep(|row| row[0] == Some("East")), cx)
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let visual = panel.read(cx);
            assert_eq!(visual.applied(0), [(0, Match::Value("East".into()))]);
            assert_eq!(visual.spec.unwrap().series, Some(0));
            let pivot = visual.output.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(pivot.groups.len(), 1);
            assert_eq!(pivot.cells[0][0].as_ref().unwrap().value, Some(12.));
        });
    }
}
