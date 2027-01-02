//! A board shares one set of predicates. A chart stores the query it draws
//! from and its own axes and measures. Editing uses the regular Studio chart editor.
use super::*;

pub(super) const MAX_CHARTS: usize = 12;

#[derive(Clone)]
pub(super) struct Chart {
    pub query: u64,
    /// Set while its fields are not in the query's columns, because the query
    /// has not run yet or returns others now. The fields below say nothing then.
    pub pending: Option<Pending>,
    pub spec: Spec,
    pub measures: Vec<Metric>,
    pub shape: Shape,
    pub sort: Sort,
    pub limit: Option<usize>,
    pub wide: bool,
    /// What the user calls it; the automatic title when empty.
    pub title: String,
    /// What it says about its data.
    pub notes: Notes,
}

/// A chart kept by the names of its fields until its query has them.
#[derive(Clone)]
pub(super) struct Pending {
    pub saved: views::SavedChart,
    /// What is missing, once the query ran.
    pub reason: Option<String>,
}

impl Chart {
    /// One known only by its saved form, to bind once its query has columns.
    pub fn pending(query: u64, saved: views::SavedChart) -> Self {
        Self {
            query,
            spec: Spec {
                dimension: 0,
                period: None,
                series: None,
            },
            measures: vec![Measure::Rows.into()],
            shape: saved.chart,
            sort: Sort::Natural,
            limit: None,
            wide: saved.wide,
            title: saved.title(),
            notes: saved.notes.clone().cleaned(),
            pending: Some(Pending {
                saved,
                reason: None,
            }),
        }
    }

    /// Finds its fields by name in `set`; `columns` are those it was on.
    pub fn rebind(&mut self, columns: &[String], set: &ResultSet) {
        let saved = match self.pending.take() {
            Some(pending) => pending.saved,
            None => views::SavedChart::of(columns, self),
        };
        let (query, wide) = (self.query, self.wide);
        let title = self.title.clone();
        match saved.clone().bind(set) {
            Ok(chart) => {
                *self = Chart {
                    query,
                    wide,
                    title,
                    ..chart
                }
            }
            Err(reason) => {
                self.pending = Some(Pending {
                    saved,
                    reason: Some(reason),
                })
            }
        }
    }

    /// Groups the rows, with its measures under the names the user gave them.
    pub fn build(
        &self,
        set: &ResultSet,
        filters: &[(usize, Match)],
    ) -> Result<Pivot, &'static str> {
        let mut pivot = self.group(set, filters)?;
        // The names of these are not those of the measures.
        if matches!(self.shape, Shape::Histogram | Shape::BoxPlot | Shape::Text) {
            return Ok(pivot);
        }
        for (name, metric) in pivot.measures.iter_mut().zip(&self.measures) {
            if !metric.label.is_empty() {
                name.clone_from(&metric.label);
            }
        }
        Ok(pivot)
    }

    fn group(&self, set: &ResultSet, filters: &[(usize, Match)]) -> Result<Pivot, &'static str> {
        if self.pending.is_some() || set.columns().is_empty() {
            return Err("This query has no data for the chart yet.");
        }
        let bases = self
            .measures
            .iter()
            .map(|m| m.base.clone())
            .collect::<Vec<_>>();
        if self.shape == Shape::Text {
            return pivot::totals(set, &[Measure::Rows], filters);
        }
        if self.shape == Shape::Kpi {
            return pivot::totals(set, &bases, filters);
        }
        let calculations = self
            .measures
            .iter()
            .map(|m| m.calculation)
            .collect::<Vec<_>>();
        let spec = self.drawn();
        if self.shape == Shape::Trend {
            return pivot::build(set, spec, &bases, filters)?.calculate(&calculations);
        }
        if matches!(self.shape, Shape::Histogram | Shape::BoxPlot) {
            let field = self
                .measured()
                .ok_or("Choose a numeric field in Values to see how it spreads.")?;
            if self.shape == Shape::Histogram {
                return pivot::histogram(set, field, filters);
            }
            let most = if self.limit.is_some() {
                pivot::MAX_RANKED
            } else {
                pivot::MAX_GROUPS
            };
            let mut pivot = pivot::quartiles(set, spec, field, filters, most)?;
            order_groups(&mut pivot, self.ranking(), 2);
            let keep = self.limit.unwrap_or(pivot::MAX_GROUPS);
            pivot.groups.truncate(keep.min(pivot::MAX_GROUPS));
            pivot.cells.truncate(keep.min(pivot::MAX_GROUPS));
            return Ok(pivot);
        }
        let Some(limit) = self.limit else {
            let mut pivot = pivot::build(set, spec, &bases, filters)?;
            order_groups(&mut pivot, self.sort, 0);
            return pivot.calculate(&calculations);
        };
        // A Top N ranks every group, then keeps the first: calculations
        // such as a share of the total then cover only what is shown.
        let mut pivot = pivot::build_ranked(set, spec, &bases, filters)?;
        order_groups(&mut pivot, self.ranking(), 0);
        let keep = limit.min(pivot::MAX_GROUPS);
        pivot.groups.truncate(keep);
        pivot.cells.truncate(keep);
        pivot.calculate(&calculations)
    }
}

/// Orders the groups by measure `by`, summed across splits. Table
/// calculations then follow that order, as running totals do in a BI tool.
fn order_groups(pivot: &mut Pivot, sort: Sort, by: usize) {
    if sort == Sort::Natural || pivot.measures.is_empty() {
        return;
    }
    let step = pivot.measures.len();
    let key = |row: &[Option<pivot::Cell>]| -> f64 {
        row.iter()
            .skip(by)
            .step_by(step)
            .filter_map(|cell| cell.as_ref()?.value)
            .sum()
    };
    let mut order: Vec<usize> = (0..pivot.groups.len()).collect();
    order.sort_by(|a, b| {
        let (a, b) = (key(&pivot.cells[*a]), key(&pivot.cells[*b]));
        if sort == Sort::Descending {
            b.total_cmp(&a)
        } else {
            a.total_cmp(&b)
        }
    });
    pivot.groups = order.iter().map(|i| pivot.groups[*i].clone()).collect();
    pivot.cells = order.iter().map(|i| pivot.cells[*i].clone()).collect();
}

impl Chart {
    /// Its fields, without a split that its shape does not draw.
    /// A histogram groups by the field it counts.
    pub fn drawn(&self) -> Spec {
        if self.shape == Shape::Histogram
            && let Some(dimension) = self.measured()
        {
            return Spec {
                dimension,
                period: None,
                series: None,
            };
        }
        Spec {
            series: self.spec.series.filter(|_| self.shape.splits()),
            ..self.spec
        }
    }

    /// The field whose values a histogram or a box plot spreads.
    pub fn measured(&self) -> Option<usize> {
        self.measures.iter().find_map(|m| match m.base {
            Measure::Column(i, _) => Some(i),
            _ => None,
        })
    }

    /// The order a Top N keeps groups in: largest first unless asked otherwise.
    pub fn ranking(&self) -> Sort {
        match (self.limit, self.sort) {
            (Some(_), Sort::Natural) => Sort::Descending,
            (_, sort) => sort,
        }
    }

    pub fn ranked(&self) -> Option<(usize, Sort)> {
        self.limit
            .filter(|_| self.shape.ordered())
            .map(|n| (n, self.ranking()))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Plot {
    pub query: u64,
    pub spec: Spec,
    pub shape: Shape,
    pub height: f32,
    /// About how wide the plot is drawn, to thin out crowded labels.
    pub width: f32,
    /// What the highlight brings out.
    pub focus: Focus,
    pub tile: Option<usize>,
}

impl Plot {
    pub fn id(self) -> usize {
        self.tile.map_or(0, |i| i + 1)
    }
}

#[derive(Default)]
pub(super) struct Dashboard {
    pub charts: Vec<Chart>,
    pub results: Vec<Result<Pivot, &'static str>>,
    // An index at the end means the user is composing a new chart.
    pub editing: Option<usize>,
    /// Stays a dashboard with no charts, as those of a project do.
    pub kept: bool,
}

impl Dashboard {
    pub fn showing(&self) -> bool {
        (self.kept || !self.charts.is_empty()) && self.editing.is_none()
    }

    pub fn loaded(charts: Vec<Chart>, results: Vec<Result<Pivot, &'static str>>) -> Self {
        Self {
            charts,
            results,
            ..Self::default()
        }
    }
}

#[derive(Clone)]
struct DragChart(usize, String);

impl Render for DragChart {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .p_2()
            .bg(color(theme::SELECTION))
            .text_color(color(theme::TEXT))
            .child(self.1.clone())
    }
}

impl Studio {
    pub(super) fn chart(&self) -> Chart {
        Chart {
            query: self.current,
            pending: None,
            spec: self.spec.expect("chart editor has an active result"),
            shape: self.shape,
            sort: self.sort,
            limit: self.limit,
            measures: self.measures.clone(),
            wide: false,
            title: self.chart_title.clone(),
            notes: self.notes.clone().cleaned(),
        }
    }

    pub(super) fn use_chart(&mut self, chart: &Chart) {
        self.current = chart.query;
        if chart.pending.is_some() {
            self.spec = None;
            return;
        }
        self.spec = Some(chart.spec);
        self.shape = chart.shape;
        self.sort = chart.sort;
        self.limit = chart.limit;
        self.set_notes(chart.notes.clone());
        self.measures.clone_from(&chart.measures);
        self.set_chart_title(chart.title.clone());
    }

    pub(super) fn edit_tile(&mut self, i: usize, cx: &mut Context<Self>) {
        if i > self.dashboard.charts.len() || i >= MAX_CHARTS {
            return;
        }
        match self.dashboard.charts.get(i).cloned() {
            Some(chart) if chart.pending.is_some() => {
                self.view_notice = Some(self.unavailable(chart.query));
                cx.notify();
                return;
            }
            Some(chart) => self.use_chart(&chart),
            // A new chart starts on a query with data to draw.
            None if self.columns().is_empty() => {
                let ready = self.queries.iter().find(|q| !q.set.columns().is_empty());
                let Some(query) = ready.map(|query| query.uid) else {
                    self.view_notice = Some(if self.queries.is_empty() {
                        "Add a query first: charts draw from its results.".into()
                    } else {
                        "No query of this dashboard has data yet.".into()
                    });
                    cx.notify();
                    return;
                };
                self.reset_editor(query);
            }
            None => {
                self.set_chart_title(String::new());
                self.set_notes(Notes::default());
                if self.shape == Shape::Text {
                    self.shape = Shape::Bars;
                }
            }
        }
        self.columns_page = false;
        self.dashboard.editing = Some(i);
        self.build_chart(cx);
    }

    pub(super) fn finish_tile(&mut self, apply: bool, cx: &mut Context<Self>) {
        let i = self
            .dashboard
            .editing
            .take()
            .unwrap_or(self.dashboard.charts.len());
        if apply {
            if self.dashboard.charts.is_empty() {
                self.view_path = None;
            }
            if self.spec.is_none() {
                self.dashboard.editing = Some(i);
                self.build_chart(cx);
                return;
            }
            let mut chart = self.chart();
            if let Some(existing) = self.dashboard.charts.get_mut(i) {
                chart.wide = existing.wide;
                *existing = chart;
            } else if self.dashboard.charts.len() < MAX_CHARTS {
                self.dashboard.charts.push(chart);
            }
        }
        if let Some(first) = self.dashboard.charts.first().cloned() {
            self.use_chart(&first);
        }
        self.build_chart(cx);
    }

    fn remove_tile(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.dashboard.charts.len() {
            return;
        }
        self.renaming = None;
        let removed = self.dashboard.charts.remove(i);
        if let Some(first) = self.dashboard.charts.first().cloned() {
            self.use_chart(&first);
        } else {
            self.view_path = None;
            self.use_chart(&removed);
        }
        self.build_chart(cx);
    }

    fn move_tile(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let len = self.dashboard.charts.len();
        if from == to || from >= len || to >= len {
            return;
        }
        self.renaming = None;
        let chart = self.dashboard.charts.remove(from);
        self.dashboard.charts.insert(to, chart);
        if self.dashboard.results.len() == len {
            let result = self.dashboard.results.remove(from);
            self.dashboard.results.insert(to, result);
            cx.notify();
        } else {
            self.build_chart(cx);
        }
    }

    /// Keeps the rows of a mark of `query`'s chart, in every query that has
    /// its fields.
    pub(super) fn cross_filter(
        &mut self,
        query: u64,
        fields: &[(usize, Match)],
        cx: &mut Context<Self>,
    ) {
        self.pointed = None;
        let applied = self.applied(query);
        let toggle_off = fields.iter().all(|field| applied.contains(field));
        let columns = self.set_of(query).columns().to_vec();
        self.filters.retain(|filter| {
            !fields
                .iter()
                .any(|(i, _)| filter.reaches(query) && filter.index(&columns) == Some(*i))
        });
        if !toggle_off {
            self.filters.extend(
                fields
                    .iter()
                    .map(|(i, value)| Filter::new(&columns, *i, value.clone())),
            );
        }
        self.build_chart(cx);
    }

    pub(super) fn dashboard_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (label, icon) = match self.dashboard.editing {
            None if self.dashboard.charts.is_empty() => ("Start a dashboard", IconName::Plus),
            None => ("Add to dashboard", IconName::Plus),
            Some(i) if i == self.dashboard.charts.len() => ("Add chart", IconName::Plus),
            _ => ("Update chart", IconName::Check),
        };
        h_flex()
            .gap(px(8.))
            .when(self.dashboard.editing.is_some(), |row| {
                row.child(
                    toggle("cancel-chart", "Cancel", false)
                        .on_click(cx.listener(|this, _, _, cx| this.finish_tile(false, cx))),
                )
            })
            .when(!self.columns().is_empty(), |row| {
                row.child(
                    chrome::primary_button("dashboard-add", icon, label, None)
                        .on_click(cx.listener(|this, _, _, cx| this.finish_tile(true, cx))),
                )
            })
    }

    /// Types over the title of a tile, which shows `title` now.
    pub(super) fn rename_tile(
        &mut self,
        i: usize,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chart) = self.dashboard.charts.get(i) else {
            return;
        };
        self.renaming = Some((i, chart.title.clone()));
        self.pending_chart_title = None;
        self.chart_input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn title_field(&self, label: &'static str) -> Input {
        Input::new(&self.chart_input)
            .appearance(false)
            .aria_label(label)
            .with_size(gpui_kit::component::Size::Size(px(12.5)))
            .h(px(28.))
    }

    /// The title of the chart in the editor, to type over. `automatic` shows
    /// until there is one.
    fn title_editor(&self, automatic: String) -> impl IntoElement {
        div()
            .relative()
            .h(px(28.))
            .mx(px(-8.))
            .flex_shrink_0()
            .rounded(px(6.))
            .font_weight(FontWeight::MEDIUM)
            .hover(|s| s.bg(color(theme::ACTIVE)))
            .when(self.chart_title.is_empty(), |title| {
                title.child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .right(px(8.))
                        .h_full()
                        .flex()
                        .items_center()
                        .text_color(color(theme::TEXT_SECONDARY))
                        .child(div().truncate().child(automatic)),
                )
            })
            .child(self.title_field("Chart title"))
    }

    /// The frame of a chart. `title` is its automatic one, which the user's
    /// replaces.
    pub(super) fn plot_panel(
        &self,
        tile: Option<usize>,
        title: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(i) = tile else {
            return charts::panel().child(self.title_editor(title));
        };
        let title = match &self.dashboard.charts[i].title {
            own if own.is_empty() => title,
            own => own.clone(),
        };
        // A card of text needs no heading of its own.
        let text = self.dashboard.charts[i].shape == Shape::Text;
        let shown = if text && self.dashboard.charts[i].title.is_empty() {
            String::new()
        } else {
            title.clone()
        };
        let note = self.dashboard.charts[i].notes.note.clone();
        let renaming = matches!(&self.renaming, Some((tile, _)) if *tile == i);
        let wide = self.dashboard.charts[i].wide;
        let query = self.dashboard.charts[i].query;
        let source = (self.queries.len() > 1)
            .then(|| self.query(query).map(|query| query.name.clone()))
            .flatten();
        let unfiltered = self.unfiltered(query);
        let rows = !self.set_of(query).columns().is_empty();
        let weak = cx.entity().downgrade();
        let options = format!("Options of {title}");
        let drag = DragChart(i, title.clone());
        let (named, renamed) = (title.clone(), title.clone());
        let heading = h_flex()
            .gap_1()
            .when(renaming, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .rounded(px(6.))
                        .shadow(chrome::focus_ring(theme::ACCENT))
                        .font_weight(FontWeight::MEDIUM)
                        .on_action(cx.listener(|this, _: &Escape, window, cx| {
                            if let Some((i, before)) = this.renaming.take()
                                && let Some(chart) = this.dashboard.charts.get_mut(i)
                            {
                                chart.title = before;
                            }
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }))
                        .child(self.title_field("Chart title")),
                )
            })
            .when(!renaming, |row| {
                row.child(
                    h_flex()
                        .id(("move-chart", i))
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .hover(|s| s.text_color(color(theme::ACCENT)))
                        .child(charts::footnote("⠿"))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(shown),
                        )
                        .tooltip(move |window, cx| {
                            Tooltip::new(format!("{title} · Drag to move, double-click to rename"))
                                .build(window, cx)
                        })
                        .on_drag(drag, |tile, _, _, cx| cx.new(|_| tile.clone()))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if event.click_count() == 2 {
                                this.rename_tile(i, named.clone(), window, cx);
                            }
                        })),
                )
            })
            .child(
                chrome::icon_button(("edit-chart", i), AppIcon::Pencil, "Edit chart", true)
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_tile(i, cx))),
            )
            .child(
                Button::new(("chart-menu", i))
                    .ghost()
                    .compact()
                    .icon(IconName::Ellipsis)
                    .accessibility_label(options)
                    .tooltip("Chart options")
                    .dropdown_menu(move |menu, _, _| {
                        let renamed = renamed.clone();
                        menu.item(item("Rename", &weak, move |this, window, cx| {
                            this.rename_tile(i, renamed.clone(), window, cx)
                        }))
                        .item(item(
                            if wide { "Half width" } else { "Full width" },
                            &weak,
                            move |this, _, cx| {
                                if let Some(chart) = this.dashboard.charts.get_mut(i) {
                                    chart.wide = !wide;
                                    cx.notify();
                                }
                            },
                        ))
                        .item(
                            item("View rows", &weak, move |this, window, cx| {
                                this.show_rows(query, Vec::new(), window, cx)
                            })
                            .disabled(!rows),
                        )
                        .separator()
                        .item(item(
                            "Remove chart",
                            &weak,
                            move |this, _, cx| this.remove_tile(i, cx),
                        ))
                    }),
            );
        let about: Vec<String> = source.into_iter().chain(unfiltered).collect();
        charts::panel()
            .min_w_0()
            .child(heading)
            .when(!note.is_empty() && !text, |panel| {
                panel.child(
                    notes::paragraphs(&note)
                        .text_size(px(12.))
                        .text_color(color(theme::TEXT_SECONDARY)),
                )
            })
            .when(!about.is_empty() && !text, |panel| {
                panel.child(charts::footnote(about.join(" · ")))
            })
    }

    pub(super) fn kpi_panel(
        &self,
        view: Plot,
        pivot: &Pivot,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Plot { tile, query, .. } = view;
        self.plot_panel(tile, "Key figures".to_owned(), cx)
            .child(
                option_row().children(pivot.measures.iter().enumerate().map(|(i, name)| {
                    let value = pivot.cells[0][i].as_ref().and_then(|cell| cell.value);
                    v_flex()
                        .id((
                            "kpi-value",
                            tile.map_or(0, |i| i + 1) * pivot::MAX_SERIES + i,
                        ))
                        .pressable(name.clone())
                        .flex_grow_1()
                        .min_w(px(125.))
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(color(theme::ACTIVE)))
                        .child(charts::footnote(name.clone()))
                        .child(
                            div()
                                .text_size(px(26.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(value.map_or_else(|| "NULL".to_string(), number)),
                        )
                        .tooltip(|window, cx| {
                            Tooltip::new("View underlying rows").build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_rows(query, Vec::new(), window, cx)
                        }))
                })),
            )
            .into_any_element()
    }

    fn render_tile(&self, i: usize, chart: &Chart, cx: &mut Context<Self>) -> impl IntoElement {
        let view = Plot {
            query: chart.query,
            spec: chart.drawn(),
            shape: chart.shape,
            height: 196.,
            width: if chart.wide { 1000. } else { 480. },
            focus: Focus::default(),
            tile: Some(i),
        };
        let blocked = self.blocked(chart);
        let content = match self.dashboard.results.get(i) {
            _ if chart.shape == Shape::Text => self.text_card(Some(i), cx),
            _ if blocked.is_some() => {
                let title = match &chart.pending {
                    Some(pending) => pending.saved.group.name.clone(),
                    None => self.names_of(chart.query)[chart.spec.dimension].clone(),
                };
                self.plot_panel(Some(i), title, cx)
                    .child(
                        div()
                            .py_4()
                            .child(charts::footnote(blocked.unwrap_or_default())),
                    )
                    .into_any_element()
            }
            Some(Ok(pivot)) if !pivot.groups.is_empty() => {
                self.plot(view, pivot, cx.theme().mono_font_family.clone(), cx)
            }
            other => {
                let status = match other {
                    Some(Err(err)) => *err,
                    None => "Grouping rows…",
                    _ => "No rows match these filters.",
                };
                self.plot_panel(
                    Some(i),
                    self.set_of(chart.query).columns()[chart.spec.dimension].clone(),
                    cx,
                )
                .child(div().py_4().child(charts::footnote(status)))
                .into_any_element()
            }
        };
        div()
            .id(("dashboard-tile", i))
            .p_1()
            .w(relative(if chart.wide { 1. } else { 0.5 }))
            .min_w(px(350.))
            .flex_grow_1()
            .drag_over::<DragChart>(|s, _, _, _| s.bg(color(theme::SELECTION)))
            .on_drop(
                cx.listener(move |this, tile: &DragChart, _, cx| this.move_tile(tile.0, i, cx)),
            )
            .child(content)
    }

    pub(super) fn add_chart_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let next = self.dashboard.charts.len();
        chrome::primary_button("new-chart", IconName::Plus, "Add chart", None)
            .on_click(cx.listener(move |this, _, _, cx| this.edit_tile(next, cx)))
    }

    /// The title of the dashboard and what there is to do with it now.
    fn dashboard_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.dashboard.charts.len();
        let board = self.board.is_some();
        let editing = self.board_title.focus_handle(cx).is_focused(window);
        let title = div()
            .ml(px(-8.))
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .when(editing, |title| {
                title.shadow(chrome::focus_ring(theme::ACCENT))
            })
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                Input::new(&self.board_title)
                    .appearance(false)
                    .with_size(gpui_kit::component::Size::Size(px(18.)))
                    // Its own height cuts the tails off letters this large.
                    .h(px(32.))
                    .line_height(px(24.)),
            );
        h_flex()
            .h(px(52.))
            .flex_shrink_0()
            .px(px(16.))
            .gap(px(8.))
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(title)
            .children(self.save_button(cx))
            .children(self.reload_button(cx))
            .when(self.project.is_some() && !self.queries.is_empty(), |row| {
                row.child(self.queries_toggle(cx))
            })
            .when(board && count > 0, |row| row.child(self.board_menu(cx)))
            .when(count > 0 && count < MAX_CHARTS && self.has_data(), |row| {
                row.child(self.add_chart_button(cx))
            })
    }

    pub(super) fn render_dashboard(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let empty = self.dashboard.charts.is_empty();
        let body = v_flex()
            .p(px(16.))
            .gap(px(12.))
            .when(empty, |v| v.size_full())
            .when(!empty || !self.filters.is_empty(), |v| {
                v.child(self.filter_bar(cx))
            })
            .when(self.model.joined(), |v| v.child(self.join_summary(cx)))
            .when_some(self.view_notice.clone(), |v, text| {
                v.child(charts::footnote(text))
            })
            .when(empty, |v| {
                v.child(div().flex_1().min_h_0().child(self.empty_board(cx)))
            })
            .when(!empty, |v| {
                let tiles = self.dashboard.charts.iter().enumerate();
                v.child(
                    h_flex().flex_wrap().items_start().mx(px(-4.)).children(
                        tiles
                            .map(|(i, chart)| self.render_tile(i, chart, cx).into_any_element())
                            .collect::<Vec<_>>(),
                    ),
                )
            });
        let choosing = self.filter_field.is_some();
        let queries = self.queries_open && !self.queries.is_empty() && !choosing;
        v_flex()
            .size_full()
            .child(self.dashboard_header(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .when(choosing, |row| row.child(self.field_list(cx)))
                    .when(queries, |row| row.child(self.query_list(cx)))
                    .child(
                        div()
                            .id("dashboard-body")
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .overflow_y_scroll()
                            .child(body),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::path::Path;

    #[gpui::test]
    fn shared_filters_update_every_tile_and_preserve_order_when_saved(cx: &mut TestAppContext) {
        let (window, panel, source) = super::super::tests::open_studio(cx);
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
        let file = crate::file_tab::load_source(examples.join("orders.csv")).unwrap();
        let set = kuery_files::FileDataset::open(file)
            .unwrap()
            .preview(Default::default())
            .unwrap()
            .results;
        cx.update(|cx| source.update(cx, |source, cx| source.load(set, cx)));
        cx.run_until_parked();
        cx.update(|cx| panel.update(cx, |studio, cx| studio.open_view(cx)));
        cx.simulate_path_prompt_response(|_| {
            Some(vec![examples.join("orders-dashboard.kuery.json")])
        });
        cx.run_until_parked();
        let europe = [(1, Match::Value("Europe".into()))];
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |studio, _| {
                let board = &studio.dashboard;
                assert_eq!(board.charts.len(), 4, "{:?}", studio.view_notice);
                assert!(board.showing());
                assert_eq!(
                    board.results[0].as_ref().unwrap().cells[0][0]
                        .as_ref()
                        .unwrap()
                        .value,
                    Some(580.)
                );
            });
        })
        .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window, cx);
        let bar = visual
            .debug_bounds("studio-mark-2-1-0")
            .expect("Europe bar");
        let status = visual
            .debug_bounds("studio-mark-3-0-0")
            .expect("completed bar");
        assert!(
            bar.center().x < status.center().x,
            "expected side-by-side charts: {bar:?}, {status:?}"
        );
        visual.simulate_click(bar.center(), Default::default());
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(panel.read(cx).applied(0), europe, "Europe bar at {bar:?}"));
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |studio, cx| {
                assert!(
                    studio
                        .dashboard
                        .results
                        .iter()
                        .all(|r| r.as_ref().unwrap().rows == 3)
                );
                let figures = &studio.dashboard.results[0].as_ref().unwrap().cells[0];
                assert_eq!(figures[0].as_ref().unwrap().value, Some(275.));
                assert_eq!(figures[1].as_ref().unwrap().value, Some(3.));
                studio.move_tile(0, 2, cx);
                assert!(studio.dashboard.charts[2].wide);
                studio.cross_filter(0, &[(2, Match::Value("completed".into()))], cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let saved =
            std::env::temp_dir().join(format!("board-{}.kuery.json", crate::project::new_id()));
        cx.update(|cx| panel.update(cx, |studio, cx| studio.save_view(cx)));
        cx.simulate_new_path_selection(|_| Some(saved.clone()));
        cx.run_until_parked();
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                studio.remove_tile(2, cx);
                studio.cross_filter(0, &europe, cx);
                assert_eq!(studio.filters.len(), 1);
                studio.open_view(cx);
            })
        });
        cx.simulate_path_prompt_response(|_| Some(vec![saved.clone()]));
        cx.run_until_parked();
        std::fs::remove_file(saved).unwrap();
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                assert_eq!(studio.filters.len(), 2);
                let board = &studio.dashboard;
                assert!(board.charts[2].wide && board.charts[2].shape == Shape::Kpi);
                assert_eq!(
                    board.results[2].as_ref().unwrap().cells[0][0]
                        .as_ref()
                        .unwrap()
                        .value,
                    Some(215.)
                );
                assert!(board.results.iter().all(|r| r.as_ref().unwrap().rows == 2));
                studio.import_charts(cx);
            })
        });
        cx.simulate_path_prompt_response(|_| Some(vec![examples.join("orders.kuery.json")]));
        cx.run_until_parked();
        cx.update(|cx| {
            let board = &panel.read(cx).dashboard;
            assert_eq!(board.charts.len(), 5);
            assert_eq!(board.results[4].as_ref().unwrap().rows, 2);
        });
    }

    #[test]
    fn a_top_n_ranks_more_groups_than_a_chart_can_draw() {
        use kuery_core::result_set::BatchBuilder;
        let mut set = ResultSet::new(vec!["product".into(), "sales".into()]);
        let mut batch = BatchBuilder::new(2, 300);
        for i in 0..300 {
            let (name, sales) = (format!("p{i}"), i.to_string());
            batch.push_row(|c| Some(if c == 0 { &name } else { &sales }));
        }
        set.push(batch.finish());
        let mut chart = Chart {
            query: 0,
            pending: None,
            spec: Spec {
                dimension: 0,
                period: None,
                series: None,
            },
            measures: vec![Measure::Column(1, Aggregate::Sum).into()],
            shape: Shape::Horizontal,
            sort: Sort::Natural,
            limit: None,
            wide: false,
            title: String::new(),
            notes: Notes::default(),
        };
        assert!(chart.build(&set, &[]).is_err());
        chart.limit = Some(3);
        let top = chart.build(&set, &[]).unwrap();
        assert_eq!(
            top.groups,
            ["p299", "p298", "p297"].map(|g| Match::Value(g.into()))
        );
        chart.sort = Sort::Ascending;
        let bottom = chart.build(&set, &[]).unwrap();
        assert_eq!(bottom.groups[0], Match::Value("p0".into()));
    }

    #[test]
    fn sorts_groups_by_their_first_value_across_splits() {
        let cell = |v: f64| {
            Some(pivot::Cell {
                value: Some(v),
                rows: 1,
            })
        };
        let mut pivot = Pivot {
            groups: ["a", "b", "c"].map(|g| Match::Value(g.into())).to_vec(),
            rows: 3,
            measures: vec!["sum(x)".into()],
            calculations: vec![Calculation::Value],
            series: Vec::new(),
            cells: vec![vec![cell(2.)], vec![None], vec![cell(5.)]],
        };
        order_groups(&mut pivot, Sort::Descending, 0);
        assert_eq!(pivot.groups[0], Match::Value("c".into()));
        assert_eq!(pivot.cells[0], vec![cell(5.)]);
        order_groups(&mut pivot, Sort::Ascending, 0);
        assert_eq!(
            pivot.groups,
            ["b", "a", "c"].map(|g| Match::Value(g.into()))
        );
    }

    #[gpui::test]
    fn titles_and_value_names_stay_with_their_chart(cx: &mut TestAppContext) {
        let (window, panel, _source) = super::super::tests::open_studio(cx);
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                studio.assign(Shelf::Measure(0), Some(2), cx);
                studio.measures[0].label = "Revenue".into();
                studio.finish_tile(true, cx);
                studio.edit_tile(1, cx);
                // A new chart does not take the title of another.
                assert_eq!(studio.chart_title, "");
                studio.set_chart_title("Every order".into());
                studio.shape = Shape::Kpi;
                studio.finish_tile(true, cx);
            })
        });
        cx.run_until_parked();
        // Typing over the title of a tile names it; Escape takes it back.
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |studio, cx| {
                studio.rename_tile(0, "Revenue by date".into(), window, cx)
            });
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window, cx);
        visual.simulate_input(", growing");
        panel.read_with(&visual, |studio, _| {
            assert_eq!(studio.dashboard.charts[0].title, "Revenue by date, growing");
        });
        visual.simulate_keystrokes("escape");
        panel.read_with(&visual, |studio, _| {
            assert_eq!(studio.dashboard.charts[0].title, "");
            assert!(studio.renaming.is_none());
        });
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                studio.dashboard.charts[0].title = "Sales".into();
                studio.move_tile(0, 1, cx);
                studio.copy_view(cx);
                studio.remove_tile(0, cx);
                studio.dashboard.charts[0].title.clear();
            })
        });
        cx.run_until_parked();
        cx.update(|cx| panel.update(cx, |studio, cx| studio.paste_view(cx)));
        cx.run_until_parked();
        cx.update(|cx| {
            let studio = panel.read(cx);
            let titles: Vec<_> = studio.dashboard.charts.iter().map(|c| &c.title).collect();
            assert_eq!(titles, ["Every order", "Sales"], "{:?}", studio.view_notice);
            for result in &studio.dashboard.results {
                assert_eq!(result.as_ref().unwrap().measures, ["Revenue"]);
            }
        });
    }

    #[gpui::test]
    fn creates_and_edits_tiles_and_reloads_a_period_filter(cx: &mut TestAppContext) {
        let (_, panel, _source) = super::super::tests::open_studio(cx);
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                studio.finish_tile(true, cx);
                studio.edit_tile(1, cx);
                studio.shape = Shape::Kpi;
                studio.measures = vec![Measure::Column(2, Aggregate::Sum).into()];
                studio.finish_tile(true, cx);
                studio.edit_tile(0, cx);
                studio.shape = Shape::Pivot;
                studio.finish_tile(true, cx);
                studio.edit_tile(1, cx);
                studio.shape = Shape::Area;
                studio.finish_tile(false, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                assert!(studio.dashboard.charts[0].shape == Shape::Pivot);
                assert!(studio.dashboard.charts[1].shape == Shape::Kpi);
                let period = studio.dashboard.results[0].as_ref().unwrap().groups[0].clone();
                assert!(matches!(period, Match::Period { .. }));
                studio.cross_filter(0, &[(1, period)], cx);
            })
        });
        cx.run_until_parked();
        let saved =
            std::env::temp_dir().join(format!("period-{}.kuery.json", crate::project::new_id()));
        cx.update(|cx| panel.update(cx, |studio, cx| studio.save_view(cx)));
        cx.simulate_new_path_selection(|_| Some(saved.clone()));
        cx.run_until_parked();
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                studio.filters.clear();
                studio.open_view(cx);
            })
        });
        cx.simulate_path_prompt_response(|_| Some(vec![saved.clone()]));
        cx.run_until_parked();
        std::fs::remove_file(saved).unwrap();
        cx.update(|cx| {
            let studio = panel.read(cx);
            assert!(matches!(studio.filters[0].value, Match::Period { .. }));
            let kpi = studio.dashboard.results[1].as_ref().unwrap();
            assert_eq!(kpi.rows, 2);
            assert_eq!(kpi.cells[0][0].as_ref().unwrap().value, Some(-5.));
        });
    }
}
