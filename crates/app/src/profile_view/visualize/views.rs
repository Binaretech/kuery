//! Versioned recipes: filter literals, never results. Only a dashboard of the
//! project ([`Board`]) may hold SQL; any other view that does is refused.
use super::filters::conditions;
use super::*;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct FieldRef {
    pub name: String,
    #[serde(default)]
    occurrence: usize,
}

impl FieldRef {
    pub fn new(columns: &[String], i: usize) -> Self {
        Self {
            name: columns[i].clone(),
            occurrence: columns[..i].iter().filter(|c| **c == columns[i]).count(),
        }
    }

    pub fn index(&self, columns: &[String]) -> Result<usize, String> {
        columns
            .iter()
            .enumerate()
            .filter(|(_, c)| **c == self.name)
            .nth(self.occurrence)
            .map(|(i, _)| i)
            .ok_or_else(|| format!("Missing field “{}” in this result.", self.name))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SavedBase {
    Rows,
    Column { field: FieldRef, aggregate: String },
    Formula { name: String, expression: String },
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedMeasure {
    #[serde(flatten)]
    base: SavedBase,
    #[serde(default, skip_serializing_if = "original_value")]
    calculation: Calculation,
    /// What the user calls it; older releases ignore it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    label: String,
}

fn original_value(calc: &Calculation) -> bool {
    *calc == Calculation::Value
}

#[derive(Serialize, Deserialize)]
struct View {
    kuery_studio: u32,
    /// The dashboard's name; older releases ignore it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    relationships: Vec<relationships::Recipe>,
    /// Those of a project's dashboard, in the order they were added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    queries: Vec<SavedQuery>,
    #[serde(flatten)]
    layout: Layout,
    #[serde(default)]
    filters: Vec<(FieldRef, Option<FilterValue>)>,
    /// The filters, by place, that apply to one query, and its name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    limited: Vec<(usize, String)>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedQuery {
    name: String,
    #[serde(flatten)]
    origin: SavedOrigin,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
enum SavedOrigin {
    Connection {
        connection: String,
        sql: String,
    },
    /// A path in the project's queries folder.
    SavedQuery {
        file: String,
    },
    /// The other queries, which the SQL reads by name.
    Queries {
        sql: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Layout {
    Dashboard { charts: Vec<SavedChart> },
    Single(Box<SavedChart>),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum FilterValue {
    Exact(String),
    Period {
        unit: String,
        label: String,
    },
    /// From `from`, up to but not including `to`.
    Range {
        from: f64,
        to: f64,
    },
}

fn parse_period(name: &str) -> Result<Granularity, &'static str> {
    [
        Granularity::Day,
        Granularity::Week,
        Granularity::Month,
        Granularity::Year,
    ]
    .into_iter()
    .find(|p| p.label() == name)
    .ok_or("Unknown period.")
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct SavedChart {
    pub chart: Shape,
    /// Set in a dashboard with several queries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    pub group: FieldRef,
    period: Option<String>,
    split: Option<FieldRef>,
    measures: Vec<SavedMeasure>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wide: bool,
    /// Older releases ignore it and draw the groups in their natural order.
    #[serde(default, skip_serializing_if = "Sort::is_natural")]
    sort: Sort,
    /// Top N; older releases ignore it and draw every group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<usize>,
    /// Its own title, as a single chart shares the view's keys with the
    /// dashboard's `title`. Older releases ignore it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    chart_title: String,
    #[serde(flatten)]
    pub notes: Notes,
}

impl SavedChart {
    pub fn title(&self) -> String {
        clean(&self.chart_title)
    }

    /// `chart`, by the names its fields have in `columns`.
    pub fn of(columns: &[String], chart: &Chart) -> Self {
        Self {
            sort: chart.sort,
            limit: chart.limit,
            chart_title: chart.title.clone(),
            notes: chart.notes.clone(),
            ..Self::capture(
                columns,
                chart.spec,
                chart.shape,
                &chart.measures,
                chart.wide,
            )
        }
    }

    fn capture(
        columns: &[String],
        spec: Spec,
        chart: Shape,
        measures: &[Metric],
        wide: bool,
    ) -> Self {
        let field = |i| FieldRef::new(columns, i);
        Self {
            chart,
            query: None,
            wide,
            sort: Sort::Natural,
            limit: None,
            chart_title: String::new(),
            notes: Notes::default(),
            group: field(spec.dimension),
            period: spec.period.map(|p| p.label().to_owned()),
            split: spec.series.map(field),
            measures: measures
                .iter()
                .map(|m| SavedMeasure {
                    calculation: m.calculation,
                    label: m.label.clone(),
                    base: match &m.base {
                        Measure::Rows => SavedBase::Rows,
                        Measure::Column(i, op) => SavedBase::Column {
                            field: field(*i),
                            aggregate: op.label().to_owned(),
                        },
                        Measure::Formula { name, expression } => SavedBase::Formula {
                            name: name.clone(),
                            expression: expression.clone(),
                        },
                    },
                })
                .collect(),
        }
    }

    pub fn bind(self, set: &ResultSet) -> Result<Chart, String> {
        if self.measures.is_empty() || self.measures.len() > pivot::MAX_SERIES {
            return Err("A view needs between 1 and 12 measures.".into());
        }
        let title = self.title();
        let columns = set.columns();
        let dimension = self.group.index(columns)?;
        let series = self.split.map(|field| field.index(columns)).transpose()?;
        if series == Some(dimension) {
            return Err("Group and split must be different fields.".into());
        }
        let period = self.period.as_deref().map(parse_period).transpose()?;
        if period.is_some() && !set.kinds()[dimension].is_temporal() {
            return Err(format!("“{}” must be a date field.", columns[dimension]));
        }
        let mut measures = Vec::new();
        for saved in self.measures {
            let measure = match saved.base {
                SavedBase::Rows => Measure::Rows,
                SavedBase::Column { field, aggregate } => {
                    let i = field.index(columns)?;
                    let op = Aggregate::ALL
                        .into_iter()
                        .find(|op| op.label() == aggregate)
                        .ok_or("Unknown aggregation.")?;
                    if op != Aggregate::Count && !set.kinds()[i].is_numeric() {
                        return Err(format!("“{}” must be numeric.", columns[i]));
                    }
                    Measure::Column(i, op)
                }
                SavedBase::Formula { name, expression } => Measure::Formula { name, expression },
            };
            measure.validate(columns)?;
            measures.push(Metric {
                base: measure,
                calculation: saved.calculation,
                label: clean(&saved.label),
            });
        }
        Ok(Chart {
            query: 0,
            pending: None,
            spec: Spec {
                dimension,
                series,
                period,
            },
            shape: self.chart,
            sort: self.sort,
            limit: self.limit.filter(|n| (1..=pivot::MAX_GROUPS).contains(n)),
            measures,
            wide: self.wide,
            title,
            notes: self.notes.cleaned(),
        })
    }
}

/// Where rows of a dashboard come from.
pub(crate) enum DataSource {
    /// The result of the tab with this panel.
    Tab(gpui_kit::EntityId),
    /// The connection of a query, and the session it ran in if it did.
    Connection(SharedString, Option<crate::connection::SessionKey>),
    /// A saved query with no rows yet, whose connection is not known.
    NotRun,
}

/// A view an agent proposed, checked against the data it would show.
pub(crate) struct AgentView {
    bound: Bound,
    /// The data it was checked against.
    version: u64,
    /// What the user is asked to approve, one line per chart or filter.
    pub summary: String,
}

struct Bound {
    title: String,
    charts: Vec<Chart>,
    dashboard: bool,
    filters: Vec<Filter>,
}

/// The data a view may draw from: each query's id, name and result.
type Source<'a> = (u64, &'a str, &'a ResultSet);

/// A saved filter's condition. Whether a period fits is up to the field.
fn condition(value: Option<FilterValue>) -> Result<Match, String> {
    Ok(match value {
        None => Match::Null,
        Some(FilterValue::Exact(v)) => Match::Value(v),
        Some(FilterValue::Period { unit, label }) => Match::Period {
            granularity: parse_period(&unit)?,
            label,
        },
        Some(FilterValue::Range { from, to }) if from < to => Match::Range {
            start: from,
            end: to,
            closed: false,
        },
        Some(FilterValue::Range { .. }) => {
            return Err("A range must go from a lower number to a higher one.".into());
        }
    })
}

/// How a condition is saved.
fn saved_condition(condition: &Match) -> Option<FilterValue> {
    match condition {
        Match::Null => None,
        Match::Value(v) => Some(FilterValue::Exact(v.clone())),
        Match::Period { granularity, label } => Some(FilterValue::Period {
            unit: granularity.label().to_owned(),
            label: label.clone(),
        }),
        Match::Range { start, end, .. } => Some(FilterValue::Range {
            from: *start,
            to: *end,
        }),
        _ => unreachable!("unsupported Studio filter"),
    }
}

impl View {
    fn capture(
        columns: &[String],
        spec: Spec,
        chart: Shape,
        measures: &[Metric],
        filters: &[Filter],
    ) -> Self {
        let mut view = Self {
            kuery_studio: 1,
            title: String::new(),
            relationships: Vec::new(),
            queries: Vec::new(),
            limited: Vec::new(),
            layout: Layout::Single(Box::new(SavedChart::capture(
                columns, spec, chart, measures, false,
            ))),
            filters: filters
                .iter()
                .map(|filter| (filter.field.clone(), saved_condition(&filter.value)))
                .collect(),
        };
        view.kuery_studio = view.required_version();
        view
    }

    // Older releases must reject a calculated chart instead of displaying
    // its underlying measures as though they were calculated values.
    fn required_version(&self) -> u32 {
        let charts = match &self.layout {
            Layout::Dashboard { charts } => charts.as_slice(),
            Layout::Single(chart) => std::slice::from_ref(&**chart),
        };
        if !self.queries.is_empty() || charts.is_empty() {
            5
        } else if charts
            .iter()
            .flat_map(|chart| &chart.measures)
            .any(|m| !original_value(&m.calculation))
        {
            4
        } else if matches!(self.layout, Layout::Dashboard { .. }) {
            3
        } else if !self.relationships.is_empty() {
            2
        } else {
            1
        }
    }

    fn validate_version(&self) -> Result<(), String> {
        if let Layout::Dashboard { charts } = &self.layout
            && (charts.is_empty() || charts.len() > dashboard::MAX_CHARTS)
        {
            return Err("A dashboard needs between 1 and 12 charts.".into());
        }
        if !self.queries.is_empty() {
            return Err(
                "It runs queries of its own. Open it from Dashboards in its project.".into(),
            );
        }
        if self.kuery_studio != self.required_version() {
            return Err("Unsupported Studio view version.".into());
        }
        if self.relationships.len() > relationships::MAX_LINKS {
            return Err("The view contains too many relationships.".into());
        }
        Ok(())
    }

    /// Finds its fields in the results of `sources`. A chart that names no
    /// query draws from the first one.
    fn bind(self, sources: &[Source]) -> Result<Bound, String> {
        self.validate_version()?;
        let find = |name: &Option<String>| -> Result<Source, String> {
            match name {
                None => sources
                    .first()
                    .copied()
                    .ok_or_else(|| "No data.".to_owned()),
                Some(name) => sources
                    .iter()
                    .find(|(_, other, _)| other == name)
                    .copied()
                    .ok_or_else(|| format!("This dashboard has no query called “{name}”.")),
            }
        };
        let (dashboard, charts) = match self.layout {
            Layout::Dashboard { charts } => (true, charts),
            Layout::Single(chart) => (false, vec![*chart]),
        };
        let charts = charts
            .into_iter()
            .map(|chart| {
                let (query, _, set) = find(&chart.query)?;
                Ok(Chart {
                    query,
                    ..chart.bind(set)?
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut filters: Vec<Filter> = Vec::new();
        let limited: std::collections::HashMap<usize, String> = self.limited.into_iter().collect();
        for (n, (field, value)) in self.filters.into_iter().enumerate() {
            if filters.iter().any(|filter| filter.field == field) {
                return Err("Duplicate filter field.".into());
            }
            let value = condition(value)?;
            let only = match limited.get(&n) {
                Some(name) => Some(find(&Some(name.clone()))?.0),
                None => None,
            };
            let mut reached = sources
                .iter()
                .filter(|(uid, _, _)| only.is_none_or(|only| only == *uid))
                .filter_map(|(_, _, set)| Some((set, field.index(set.columns()).ok()?)))
                .peekable();
            if reached.peek().is_none() {
                return Err(format!("Missing field “{}” in this result.", field.name));
            }
            if matches!(value, Match::Period { .. })
                && !reached.any(|(set, i)| set.kinds()[i].is_temporal())
            {
                return Err(format!("“{}” must be a date field.", field.name));
            }
            filters.push(Filter { field, value, only });
        }
        Ok(Bound {
            title: self.title.chars().take(200).collect(),
            dashboard,
            charts,
            filters,
        })
    }

    fn encode(&self) -> Result<String, String> {
        let bytes = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("The view exceeds 1 MiB. Try removing large filters.".into());
        }
        Ok(bytes)
    }

    fn write(&self, path: &Path) -> Result<(), String> {
        crate::paths::write_atomic(path, self.encode()?).map_err(|e| e.to_string())
    }

    fn read(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > LIMIT {
            return Err("The view exceeds 1 MiB.".into());
        }
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid Studio view. {e}"))
    }
}

impl Studio {
    fn capture_view(&self) -> Option<View> {
        let mut view = if self.dashboard.showing() {
            let charts = self.dashboard.charts.iter().map(|chart| {
                let query = self.query(chart.query).map(|query| query.name.clone());
                let saved = match &chart.pending {
                    Some(pending) => SavedChart {
                        wide: chart.wide,
                        chart_title: chart.title.clone(),
                        ..pending.saved.clone()
                    },
                    None => SavedChart::of(&self.names_of(chart.query), chart),
                };
                SavedChart {
                    query: query.filter(|_| self.mixed()),
                    ..saved
                }
            });
            View {
                layout: Layout::Dashboard {
                    charts: charts.collect(),
                },
                filters: self
                    .filters
                    .iter()
                    .map(|filter| (filter.field.clone(), saved_condition(&filter.value)))
                    .collect(),
                kuery_studio: 0,
                title: String::new(),
                relationships: Vec::new(),
                queries: Vec::new(),
                limited: Vec::new(),
            }
        } else {
            if self.columns().is_empty() {
                return None;
            }
            let mut view = View::capture(
                self.columns(),
                self.spec?,
                self.shape,
                &self.measures,
                &self.filters,
            );
            if let Layout::Single(chart) = &mut view.layout {
                chart.sort = self.sort;
                chart.limit = self.limit;
                chart.chart_title.clone_from(&self.chart_title);
                chart.notes = self.notes.clone().cleaned();
                let query = self.query(self.current).map(|query| query.name.clone());
                chart.query = query.filter(|_| self.mixed());
            }
            view
        };
        view.title.clone_from(&self.title_text);
        view.limited = self
            .filters
            .iter()
            .enumerate()
            .filter_map(|(n, filter)| Some((n, self.query(filter.only?)?.name.clone())))
            .collect();
        if self.model.joined() {
            view.relationships = self
                .model
                .links
                .iter()
                .map(relationships::Recipe::from_join)
                .collect();
        }
        view.kuery_studio = view.required_version();
        Some(view)
    }

    /// The results a view can draw from, the one in the editor first.
    fn sources(&self) -> Vec<Source<'_>> {
        let mut sources: Vec<Source> = self
            .queries
            .iter()
            .map(|query| (query.uid, query.name.as_str(), &query.set))
            .collect();
        if let Some(i) = sources.iter().position(|(uid, _, _)| *uid == self.current) {
            sources.swap(0, i);
        }
        sources
    }

    pub(super) fn copy_view(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.capture_view() else {
            return;
        };
        self.view_notice = Some(match view.encode() {
            Ok(text) => {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                "Copied view settings, including filters and formulas. Paste on compatible data."
                    .into()
            }
            Err(e) => e,
        });
        cx.notify();
    }

    pub(super) fn view_directory(&self) -> PathBuf {
        self.view_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_default()
    }

    pub(super) fn save_view(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.capture_view() else {
            return;
        };
        let directory = self.view_directory();
        let suggested = self
            .view_path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .unwrap_or(if self.dashboard.showing() {
                "dashboard.kuery.json"
            } else {
                "analysis.kuery.json"
            });
        let chosen = cx.prompt_for_new_path(&directory, Some(suggested));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = chosen.await else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("kuery.json");
            }
            let target = path.clone();
            let saved = cx
                .background_spawn(async move { view.write(&target) })
                .await;
            this.update(cx, |this, cx| {
                this.view_notice = Some(match saved {
                    Ok(()) => {
                        let text = format!("Saved {}", path.display());
                        this.view_path = Some(path);
                        text
                    }
                    Err(error) => format!("Could not save view. {error}"),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Bring the chart definitions onto the current result without replacing the
    /// dashboard's source, relationships or filters.
    pub(super) fn import_charts(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import charts from a Studio view".into()),
        });
        let version = self.analysis_version;
        let query = self.current;
        let set = self.set().clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let mut view = View::read(&path)?;
                    view.filters.clear();
                    view.limited.clear();
                    view.bind(&[(query, "", &set)]).map(|bound| bound.charts)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.analysis_version != version || !this.dashboard.showing() {
                    return;
                }
                match result {
                    Ok(charts)
                        if charts.len() + this.dashboard.charts.len() <= dashboard::MAX_CHARTS =>
                    {
                        this.dashboard.charts.extend(charts);
                        this.build_chart(cx);
                    }
                    Ok(_) => this.view_notice = Some("Import would exceed 12 charts.".into()),
                    Err(e) => this.view_notice = Some(format!("Could not import charts. {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn open_view(&mut self, cx: &mut Context<Self>) {
        self.restore_view(None, cx);
    }

    pub(super) fn paste_view(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.view_notice = Some("Copy a Studio view first.".into());
            cx.notify();
            return;
        };
        self.restore_view(Some(text), cx);
    }

    fn restore_view(&mut self, clipboard: Option<String>, cx: &mut Context<Self>) {
        let chosen = clipboard.is_none().then(|| {
            cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Open Studio view".into()),
            })
        });
        let version = self.analysis_version;
        let base = self.model.base.clone();
        let query = self.tab_query().map_or(0, |query| query.uid);
        let sources = std::mem::take(&mut self.model.available);
        cx.spawn(async move |this, cx| {
            let path = if let Some(chosen) = chosen {
                let Ok(Ok(Some(paths))) = chosen.await else {
                    return;
                };
                let Some(path) = paths.into_iter().next() else {
                    return;
                };
                Some(path)
            } else {
                None
            };
            let input = path.clone();
            let result = cx
                .background_spawn(async move {
                    let view = match input {
                        Some(path) => View::read(&path)?,
                        None => View::decode(clipboard.as_deref().unwrap_or_default().as_bytes())?,
                    };
                    view.validate_version()?;
                    // Only a join reads source files. A standalone layout
                    // reuses its in-memory result even while files are busy.
                    let joined = {
                        let _permit = if view.relationships.is_empty() {
                            None
                        } else {
                            Some(crate::file_jobs::limiter().acquire().await)
                        };
                        base.restore(&view.relationships, &sources)?
                    };
                    let bound = view.bind(&[(query, "", &joined.set)])?;
                    let results = bound
                        .charts
                        .iter()
                        .map(|chart| {
                            let filters = conditions(&bound.filters, query, &joined.set);
                            chart.build(&joined.set, &filters)
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok::<_, String>((bound, results, joined))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.analysis_version != version
                    || this.formula.is_some()
                    || this.model.editing()
                    || this.model.busy()
                {
                    return;
                }
                match result {
                    Ok((bound, mut results, joined)) => {
                        this.analysis_version += 1;
                        this.task = None;
                        this.install(joined);
                        if let Some(query) = this.tab_query_mut() {
                            query.schema = query
                                .set
                                .columns()
                                .iter()
                                .cloned()
                                .zip(query.set.kinds().iter().copied())
                                .collect();
                        }
                        this.use_chart(&bound.charts[0]);
                        this.filters = bound.filters;
                        this.title_text.clone_from(&bound.title);
                        this.pending_title = Some(bound.title);
                        if bound.dashboard {
                            this.output = None;
                            this.dashboard = Dashboard::loaded(
                                bound.charts,
                                results.into_iter().map(Ok).collect(),
                            );
                        } else {
                            this.dashboard = Dashboard::default();
                            this.output = results.pop().map(Ok);
                        }
                        this.view_notice = Some(path.as_ref().map_or_else(
                            || "Pasted Studio view".into(),
                            |path| format!("Opened {}", path.display()),
                        ));
                        this.view_path = path;
                    }
                    Err(e) => this.view_notice = Some(format!("Could not open view. {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Where the rows of each query come from, for who may read them.
    pub(crate) fn data_sources(&self) -> Vec<DataSource> {
        self.queries
            .iter()
            .filter_map(|query| match (&query.origin, &query.ran_on) {
                (queries::Origin::Tab, _) => Some(DataSource::Tab(query.profile.entity_id())),
                // It has no rows but those of the others.
                (queries::Origin::Combined(_), _) => None,
                (_, Some((name, key))) => {
                    Some(DataSource::Connection(name.clone(), Some(key.clone())))
                }
                // Its SQL can be read, though it has no rows.
                (queries::Origin::Connection { connection, .. }, None) => {
                    Some(DataSource::Connection(connection.clone().into(), None))
                }
                (_, None) => Some(DataSource::NotRun),
            })
            .collect()
    }

    /// Whether the data joins another tab's result, which may come from a
    /// connection the agent is not allowed to read.
    pub(crate) fn joins_results(&self) -> bool {
        self.model
            .links
            .iter()
            .any(|link| !matches!(link.right, kuery_files::SqlSource::File(_)))
    }

    /// The results this Studio shows (sampled by the caller) and what an agent
    /// reads about them: the fields, the row count and the current view in
    /// the saved-view format.
    pub(crate) fn agent_state(&self) -> (ResultSet, serde_json::Value) {
        let fields: Vec<_> = self
            .visible()
            .map(|(i, name)| serde_json::json!({"name": name, "kind": self.kind(i).label()}))
            .collect();
        let page = if self.columns_page {
            "columns"
        } else if self.dashboard.showing() {
            "dashboard"
        } else {
            "chart"
        };
        let view = self
            .capture_view()
            .and_then(|view| serde_json::to_value(view).ok());
        let mut state = serde_json::json!({
            "title": self.title().as_ref(),
            "page": page,
            "rows": self.set().rows(),
            "scope": self.scope(),
            "fields": fields,
            "view": view,
        });
        if self.mixed() {
            let current = self.query(self.current).map(|query| query.name.as_str());
            state["query"] = current.into();
            state["queries"] = self.queries.iter().map(agent_query).collect();
        }
        (self.set().clone(), state)
    }

    /// Checks a view an agent proposes against this Studio's data, so the
    /// user is only asked about one that applies. The view keeps the current
    /// data: an agent cannot add relationships, which read other sources.
    pub(crate) fn check_agent_view(&self, text: &str) -> Result<AgentView, String> {
        if text.len() as u64 > LIMIT {
            return Err("The view exceeds 1 MiB.".into());
        }
        let mut value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("Invalid Studio view. {e}"))?;
        let object = value
            .as_object_mut()
            .ok_or("A Studio view is a JSON object.")?;
        if object
            .get("relationships")
            .is_some_and(|links| links.as_array().is_none_or(|links| !links.is_empty()))
        {
            return Err(
                "Relationships are edited in Kuery. Propose charts on the current fields.".into(),
            );
        }
        if object.contains_key("queries") {
            return Err("Leave out “queries”. Add them with add_dashboard_query.".into());
        }
        object
            .entry("filters")
            .or_insert_with(|| serde_json::json!([]));
        // The version follows from the content: Kuery sets it.
        object.insert("kuery_studio".into(), 1.into());
        let mut view: View =
            serde_json::from_value(value).map_err(|e| format!("Invalid Studio view. {e}"))?;
        view.kuery_studio = view.required_version();
        if self
            .queries
            .iter()
            .all(|query| query.set.columns().is_empty())
        {
            return Err("Studio has no data to chart yet.".into());
        }
        let bound = view.bind(&self.sources())?;
        let mut summary = Vec::new();
        if !bound.title.is_empty() {
            summary.push(format!("“{}”", bound.title));
        }
        for chart in &bound.charts {
            let columns = self.set_of(chart.query).columns();
            let shape = serde_json::to_value(chart.shape)
                .ok()
                .and_then(|shape| shape.as_str().map(str::to_owned))
                .unwrap_or_default();
            let measures: Vec<_> = chart
                .measures
                .iter()
                .map(|m| m.base.label(columns))
                .collect();
            let title = match chart.title.as_str() {
                "" => String::new(),
                title => format!("“{title}” · "),
            };
            if chart.shape == Shape::Text {
                summary.push(format!("{title}text: {}", chart.notes.note));
                continue;
            }
            let mut line = format!(
                "{title}{shape}: {} by {}",
                measures.join(", "),
                columns[chart.spec.dimension]
            );
            if let Some(series) = chart.drawn().series {
                line.push_str(&format!(", split by {}", columns[series]));
            }
            if self.mixed()
                && let Some(query) = self.query(chart.query)
            {
                line.push_str(&format!(", from {}", query.name));
            }
            summary.push(line);
        }
        for filter in &bound.filters {
            let value = match &filter.value {
                Match::Null => "empty".to_owned(),
                Match::Value(v) => format!("“{v}”"),
                other => caption(other),
            };
            summary.push(format!("Filter: {} = {value}", filter.field.name));
        }
        Ok(AgentView {
            bound,
            version: self.analysis_version,
            summary: summary.join("\n"),
        })
    }

    /// Shows a view the user approved, on the data it was checked against.
    pub(crate) fn apply_agent_view(
        &mut self,
        proposal: AgentView,
        cx: &mut Context<Self>,
    ) -> Task<Result<serde_json::Value, String>> {
        if proposal.version != self.analysis_version {
            return Task::ready(Err("The Studio data changed. Read it again.".into()));
        }
        let bound = proposal.bound;
        let sets: Vec<_> = bound
            .charts
            .iter()
            .map(|chart| {
                let set = self.set_of(chart.query).clone();
                let filters = conditions(&bound.filters, chart.query, &set);
                (set, filters)
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let (bound, results) = cx
                .background_spawn(async move {
                    let results = bound
                        .charts
                        .iter()
                        .zip(&sets)
                        .map(|(chart, (set, filters))| chart.build(set, filters))
                        .collect::<Result<Vec<_>, _>>();
                    (bound, results)
                })
                .await;
            let mut results = results.map_err(str::to_owned)?;
            this.update(cx, |this, cx| {
                if this.analysis_version != proposal.version
                    || this.formula.is_some()
                    || this.model.editing()
                    || this.model.busy()
                {
                    return Err("Studio is busy or its data changed. Try again.".to_owned());
                }
                let charts = bound.charts.len();
                this.analysis_version += 1;
                this.task = None;
                this.columns_page = false;
                this.use_chart(&bound.charts[0]);
                this.filters = bound.filters;
                this.title_text.clone_from(&bound.title);
                this.pending_title = Some(bound.title);
                // A dashboard of the project stays one, whatever the layout.
                if bound.dashboard || this.board.is_some() {
                    this.output = None;
                    let kept = this.dashboard.kept;
                    this.dashboard =
                        Dashboard::loaded(bound.charts, results.into_iter().map(Ok).collect());
                    this.dashboard.kept = kept;
                } else {
                    this.dashboard = Dashboard::default();
                    this.output = results.pop().map(Ok);
                }
                this.view_notice = Some("Applied the agent’s view".into());
                cx.notify();
                Ok(serde_json::json!({"applied": true, "charts": charts, "dashboard": bound.dashboard}))
            })
            .map_err(|_| "Studio closed.".to_owned())?
        })
    }

    /// Shown while there are changes to save.
    pub(super) fn save_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.is_dirty().then(|| {
            toggle("save-board", "Save", false)
                .text_color(color(theme::TEXT))
                .child(chrome::dot(theme::AMBER))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.save_board(window, cx);
                }))
        })
    }

    /// Saving, opening and sharing the view; then its export.
    pub(super) fn view_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let save = if self.dashboard.showing() {
            "Save dashboard to a file…"
        } else {
            "Save view to a file…"
        };
        let mixed = self.mixed();
        let charts = self.dashboard.showing();
        let project = self.project.is_some() && charts;
        h_flex()
            .gap(px(8.))
            // A dashboard with queries of its own only lives in its project.
            .when(self.board.is_none(), |row| {
                row.child(
                    picker(
                        "studio-view",
                        Some((AppIcon::Save.into(), theme::TEXT_SECONDARY)),
                        "View".into(),
                        true,
                    )
                    .dropdown_menu(move |mut menu, _, _| {
                        if project {
                            menu = menu.item(item(
                                "Save dashboard in the project",
                                &weak,
                                |this, window, cx| {
                                    this.save_board(window, cx);
                                },
                            ));
                        }
                        if mixed {
                            return menu;
                        }
                        if project {
                            menu = menu.separator();
                        }
                        menu.item(item("Open view…", &weak, |_, _, cx| {
                            cx.emit(SourceRequest::Open)
                        }))
                        .item(item(save, &weak, |this, _, cx| this.save_view(cx)))
                        .when(charts, |menu| {
                            menu.item(item("Import charts…", &weak, |this, _, cx| {
                                this.import_charts(cx)
                            }))
                        })
                        .separator()
                        .item(item("Copy editable view", &weak, |this, _, cx| {
                            this.copy_view(cx)
                        }))
                        .item(item("Paste view", &weak, |_, _, cx| {
                            cx.emit(SourceRequest::Paste)
                        }))
                    }),
                )
            })
            .child(self.export_menu(cx))
    }
}

/// What an agent reads about one query of a dashboard: its fields and how
/// many rows it has, without them.
fn agent_query(query: &queries::Query) -> serde_json::Value {
    let fields: Vec<_> = query
        .set
        .columns()
        .iter()
        .zip(query.set.kinds())
        .map(|(name, kind)| serde_json::json!({"name": name, "kind": kind.label()}))
        .collect();
    let status = match &query.state {
        queries::State::Ready => "ready",
        queries::State::Idle => "not run",
        queries::State::Running(_) | queries::State::Waiting => "running",
        queries::State::Failed(_) => "failed",
    };
    let (connection, sql) = match &query.origin {
        queries::Origin::Tab => (None, None),
        queries::Origin::Connection { connection, sql } => (Some(connection.as_str()), Some(sql)),
        queries::Origin::File(_) => (query.ran_on.as_ref().map(|(name, _)| name.as_ref()), None),
        queries::Origin::Combined(sql) => (None, Some(sql)),
    };
    serde_json::json!({
        "name": query.name,
        "status": status,
        "connection": connection,
        "sql": sql,
        "rows": query.set.rows(),
        "fields": fields,
    })
}

/// The file of a dashboard of the project, and what it held when last saved
/// or opened.
pub(super) struct BoardFile {
    pub path: Option<PathBuf>,
    saved: String,
}

/// A dashboard read from the project, ready to open.
pub(crate) struct Board {
    path: Option<PathBuf>,
    view: View,
    /// The text it had when saved, when what is opened has changes since.
    saved: Option<String>,
}

impl Board {
    /// An empty one, not saved yet.
    pub fn blank() -> Self {
        Self {
            path: None,
            saved: None,
            view: View {
                kuery_studio: 5,
                title: String::new(),
                relationships: Vec::new(),
                queries: Vec::new(),
                limited: Vec::new(),
                layout: Layout::Dashboard { charts: Vec::new() },
                filters: Vec::new(),
            },
        }
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        Self::check(View::read(path)?, Some(path.to_owned()), None)
    }

    /// One open when Kuery restarted, with the changes it had.
    pub fn restored(path: Option<PathBuf>, text: &str, saved: String) -> Result<Self, String> {
        Self::check(View::decode(text.as_bytes())?, path, Some(saved))
    }

    fn check(view: View, path: Option<PathBuf>, saved: Option<String>) -> Result<Self, String> {
        let Layout::Dashboard { charts } = &view.layout else {
            return Err("It is a single chart, not a dashboard.".into());
        };
        if view.kuery_studio != 5 {
            return Err("This version of Kuery does not know its format.".into());
        }
        if charts.len() > dashboard::MAX_CHARTS || view.queries.len() > queries::MAX_QUERIES {
            return Err("It has too many charts or queries.".into());
        }
        let mut names = HashSet::new();
        if let Some(twice) = view.queries.iter().find(|q| !names.insert(q.name.as_str())) {
            return Err(format!("Two of its queries are called “{}”.", twice.name));
        }
        let named = charts.iter().filter_map(|chart| chart.query.as_ref());
        for name in named.chain(view.limited.iter().map(|(_, name)| name)) {
            if !names.contains(name.as_str()) {
                return Err(format!("It has no query called “{name}”."));
            }
        }
        if charts.iter().any(|chart| chart.query.is_none()) {
            return Err("One of its charts names no query.".into());
        }
        Ok(Self { path, view, saved })
    }
}

/// The title of the dashboard at `path`, or the name of its file.
pub(crate) fn board_title(path: &Path) -> String {
    let title = View::read(path).map(|view| view.title).unwrap_or_default();
    if title.trim().is_empty() {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        title
    }
}

impl Studio {
    /// Opens a dashboard of the project. Its queries run if `run` is set,
    /// opening their connections; else they wait for the user to refresh.
    pub(crate) fn open_board(
        board: Board,
        project: ProjectQueries,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let id = cx.entity_id();
        let mut studio = Self::blank(id, "dashboard", Some(project), window, cx);
        let view = board.view;
        for query in view.queries {
            let origin = match query.origin {
                SavedOrigin::Connection { connection, sql } => {
                    queries::Origin::Connection { connection, sql }
                }
                SavedOrigin::SavedQuery { file } => queries::Origin::File(file.into()),
                SavedOrigin::Queries { sql } => queries::Origin::Combined(sql),
            };
            let profile = cx.new(|_| ProfilePanel::default());
            studio.attach(origin, query.name, profile, window, cx);
        }
        let find = |name: &str| {
            let query = studio.queries.iter().find(|query| query.name == name);
            query.map(|query| query.uid)
        };
        let Layout::Dashboard { charts } = view.layout else {
            unreachable!("Board::check only takes dashboards")
        };
        let charts: Vec<Chart> = charts
            .into_iter()
            .filter_map(|chart| Some(Chart::pending(find(chart.query.as_ref()?)?, chart)))
            .collect();
        let filters = view.filters.into_iter().enumerate();
        let filters = filters
            .filter_map(|(n, (field, value))| {
                let limited = view.limited.iter().find(|(place, _)| *place == n);
                Some(Filter {
                    field,
                    value: condition(value).ok()?,
                    only: limited.and_then(|(_, name)| find(name)),
                })
            })
            .collect();
        studio.dashboard = Dashboard::loaded(charts, Vec::new());
        studio.dashboard.kept = true;
        studio.filters = filters;
        studio.title_text.clone_from(&view.title);
        studio.pending_title = Some(view.title);
        // With charts to show, they get the room.
        studio.queries_open = studio.dashboard.charts.is_empty() || !run;
        studio.board = Some(BoardFile {
            path: board.path,
            saved: String::new(),
        });
        let text = studio.board_text().unwrap_or_default();
        if let Some(file) = &mut studio.board {
            file.saved = board.saved.unwrap_or(text);
        }
        if run {
            studio.run_all(cx);
        }
        studio
    }

    pub(crate) fn board_path(&self) -> Option<&Path> {
        self.board.as_ref()?.path.as_deref()
    }

    /// The file, the text as it is now and as it was saved, for a dashboard
    /// of the project.
    pub(crate) fn board_state(&self) -> Option<(Option<PathBuf>, String, String)> {
        let file = self.board.as_ref()?;
        Some((
            file.path.clone(),
            self.board_text().ok()?,
            file.saved.clone(),
        ))
    }

    /// Whether it is a dashboard of the project with changes not saved, or
    /// one not saved yet that has something in it.
    pub(crate) fn is_dirty(&self) -> bool {
        self.board
            .as_ref()
            .is_some_and(|file| self.board_text().is_ok_and(|text| text != file.saved))
    }

    /// The dashboard with its queries, as the project keeps it.
    fn board_text(&self) -> Result<String, String> {
        let charts = self.dashboard.charts.iter().map(|chart| {
            let saved = match &chart.pending {
                Some(pending) => pending.saved.clone(),
                None => SavedChart::of(&self.names_of(chart.query), chart),
            };
            SavedChart {
                query: self.query(chart.query).map(|query| query.name.clone()),
                wide: chart.wide,
                chart_title: chart.title.clone(),
                ..saved
            }
        });
        let queries = self.queries.iter().map(|query| {
            let origin = match query.origin.clone() {
                queries::Origin::Tab => return Err("A result has no query to run again.".into()),
                queries::Origin::Connection { connection, sql } => {
                    SavedOrigin::Connection { connection, sql }
                }
                // One separator on every platform.
                queries::Origin::File(path) => SavedOrigin::SavedQuery {
                    file: path
                        .iter()
                        .map(|part| part.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/"),
                },
                queries::Origin::Combined(sql) => SavedOrigin::Queries { sql },
            };
            Ok(SavedQuery {
                name: query.name.clone(),
                origin,
            })
        });
        View {
            kuery_studio: 5,
            title: self.title_text.clone(),
            relationships: Vec::new(),
            queries: queries.collect::<Result<_, String>>()?,
            layout: Layout::Dashboard {
                charts: charts.collect(),
            },
            filters: self
                .filters
                .iter()
                .map(|filter| (filter.field.clone(), saved_condition(&filter.value)))
                .collect(),
            limited: self
                .filters
                .iter()
                .enumerate()
                .filter_map(|(n, filter)| Some((n, self.query(filter.only?)?.name.clone())))
                .collect(),
        }
        .encode()
    }

    /// Turns the result of a tab into a query of the dashboard's own, which
    /// it can run again without the tab.
    fn leave_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(query) = self.tab_query() else {
            return Ok(());
        };
        if self.model.joined() {
            return Err(
                "A dashboard of the project keeps queries, not relationships between tabs.                  Remove the relationships and combine the queries instead."
                    .into(),
            );
        }
        let (uid, id) = (query.uid, query.profile.entity_id());
        let project = self.project.clone();
        let open = project.and_then(|project| {
            let open = (project.open)(cx);
            open.into_iter().find(|open| open.profile == id)
        });
        let Some(open) = open else {
            return Err(
                "Only results of query tabs can be kept in the project, and the tab must still                  be open. Save the view to a file instead."
                    .into(),
            );
        };
        let set = query.set.clone();
        let old = query.profile.clone();
        old.update(cx, |profile, _| profile.studio = None);
        let profile = cx.new(|_| ProfilePanel::default());
        profile.update(cx, |profile, cx| profile.load(set, cx));
        // Its events come from the new panel from now on.
        let place = self.queries.iter().position(|query| query.uid == uid);
        let new = self.attach(
            queries::Origin::Connection {
                connection: open.db.name.to_string(),
                sql: open.sql,
            },
            String::new(),
            profile,
            window,
            cx,
        );
        let mut fresh = self.queries.pop().expect("just attached");
        debug_assert_eq!(fresh.uid, new);
        if let Some(query) = place.and_then(|place| self.queries.get_mut(place)) {
            query.origin = fresh.origin;
            query.profile = fresh.profile;
            query.state = queries::State::Ready;
            query.ran_on = Some((open.db.name.clone(), open.db.session_key()));
        } else {
            fresh.uid = uid;
            self.queries.push(fresh);
        }
        Ok(())
    }

    /// Keeps the dashboard in the project, in a file named after its title
    /// the first time. Says whether it did.
    pub(crate) fn save_board(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let saved = self.write_board(window, cx);
        self.view_notice = match &saved {
            Ok(()) => None,
            Err(error) => Some(format!("Could not save the dashboard. {error}")),
        };
        cx.notify();
        saved.is_ok()
    }

    fn write_board(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let project = self
            .project
            .clone()
            .ok_or("Open a project to keep dashboards in it.")?;
        self.leave_tab(window, cx)?;
        let text = self.board_text()?;
        let folder = project.model.read(cx).project.dashboards_dir();
        let path = match self.board_path() {
            Some(path) => path.to_owned(),
            None => {
                std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
                let stem = export::file_stem(match self.title_text.as_str() {
                    "" => "dashboard",
                    title => title,
                });
                (1..)
                    .map(|n| match n {
                        1 => folder.join(format!("{stem}.json")),
                        n => folder.join(format!("{stem}-{n}.json")),
                    })
                    .find(|path| !path.exists())
                    .expect("some name is free")
            }
        };
        crate::paths::write_atomic(&path, &text).map_err(|error| error.to_string())?;
        self.dashboard.kept = true;
        self.board = Some(BoardFile {
            path: Some(path),
            saved: text,
        });
        project
            .explorer
            .update(cx, |explorer, cx| explorer.refresh_queries(cx));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuery_core::result_set::BatchBuilder;

    #[gpui::test]
    fn loads_and_saves_the_example_through_studio(cx: &mut gpui::TestAppContext) {
        let (_, panel, source) = super::super::tests::open_studio(cx);
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
        let csv = crate::file_tab::load_source(examples.join("orders.csv")).unwrap();
        let set = kuery_files::FileDataset::open(csv)
            .unwrap()
            .preview(Default::default())
            .unwrap()
            .results;
        cx.update(|cx| source.update(cx, |source, cx| source.load(set, cx)));
        cx.run_until_parked();
        let copy = std::env::temp_dir().join(format!("studio-{}", crate::project::new_id()));
        for path in [
            examples.join("orders.kuery.json"),
            copy.with_extension("kuery.json"),
        ] {
            cx.update(|cx| panel.update(cx, |studio, cx| studio.open_view(cx)));
            cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
            cx.run_until_parked();
            cx.update(|cx| {
                let studio = panel.read(cx);
                assert_eq!(studio.view_path.as_ref(), Some(&path));
                let pivot = studio.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.rows, 5);
                assert_eq!(pivot.groups[1], Match::Value("Europe".into()));
                assert_eq!(pivot.cells[1][0].as_ref().unwrap().value, Some(215.));
                assert_eq!(pivot.cells[1][1].as_ref().unwrap().value, Some(107.5));
            });
            if path.starts_with(&examples) {
                cx.update(|cx| panel.update(cx, |studio, cx| studio.save_view(cx)));
                cx.simulate_new_path_selection(|_| Some(copy.clone()));
                cx.run_until_parked();
                cx.update(|cx| panel.update(cx, |studio, cx| studio.set_filter(2, None, cx)));
                cx.run_until_parked();
            }
        }
        cx.update(|cx| panel.update(cx, |studio, cx| studio.open_view(cx)));
        cx.simulate_path_prompt_response(|_| Some(vec![examples.join("orders.csv")]));
        cx.run_until_parked();
        cx.update(|cx| {
            let studio = panel.read(cx);
            assert!(
                studio
                    .view_notice
                    .as_ref()
                    .unwrap()
                    .contains("Could not open")
            );
            assert_eq!(studio.output.as_ref().unwrap().as_ref().unwrap().rows, 5);
        });
        std::fs::remove_file(copy.with_extension("kuery.json")).unwrap();
    }

    #[test]
    fn saved_view_reopens_after_columns_move_and_uses_new_values() {
        let columns = ["date", "region", "revenue", "status"].map(String::from);
        let spec = Spec {
            dimension: 0,
            period: Some(Granularity::Month),
            series: Some(1),
        };
        let measures = [
            Measure::Column(2, Aggregate::Sum),
            Measure::Formula {
                name: "Per order".into(),
                expression: "SUM(revenue) / COUNT(*)".into(),
            },
        ];
        let view = View::capture(
            &columns,
            spec,
            Shape::Bars,
            &measures.map(Metric::from),
            &[Filter::new(&columns, 3, Match::Value("paid".into()))],
        );
        let path =
            std::env::temp_dir().join(format!("studio-{}.kuery.json", crate::project::new_id()));
        view.write(&path).unwrap();
        let reopened = View::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let mut set = ResultSet::new(
            ["revenue", "status", "date", "region"]
                .map(String::from)
                .to_vec(),
        );
        set.set_kinds(vec![
            ColumnKind::Number,
            ColumnKind::Text,
            ColumnKind::Date,
            ColumnKind::Text,
        ]);
        let mut batch = BatchBuilder::new(4, 3);
        for row in [
            ["10", "paid", "2026-05-11", "West"],
            ["15", "paid", "2026-05-23", "West"],
            ["99", "refunded", "2026-05-24", "East"],
        ] {
            batch.push_row(|i| Some(row[i]));
        }
        set.push(batch.finish());
        let restored = reopened.bind(&[(0, "", &set)]).unwrap();
        assert!(restored.charts[0].shape == Shape::Bars);
        assert_eq!(
            restored.charts[0].spec,
            Spec {
                dimension: 2,
                period: Some(Granularity::Month),
                series: Some(3)
            }
        );
        let filters = conditions(&restored.filters, 0, &set);
        let chart = restored.charts[0].build(&set, &filters).unwrap();
        assert_eq!(chart.rows, 2);
        assert_eq!(chart.cells[0][0].as_ref().unwrap().value, Some(25.));
        assert_eq!(chart.cells[0][1].as_ref().unwrap().value, Some(12.5));
    }

    #[test]
    fn only_calculated_views_need_version_four() {
        let columns = vec!["region".to_owned()];
        let spec = Spec {
            dimension: 0,
            period: None,
            series: None,
        };
        let metric = Metric {
            base: Measure::Rows,
            calculation: Calculation::Rank,
            label: String::new(),
        };
        let mut view = View::capture(&columns, spec, Shape::Pivot, &[metric], &[]);
        assert_eq!(view.kuery_studio, 4);
        let json = view.encode().unwrap();
        assert!(View::decode(json.replace("rank", "mystery").as_bytes()).is_err());
        let restored = View::decode(json.as_bytes())
            .unwrap()
            .bind(&[(0, "", &ResultSet::new(columns.clone()))])
            .unwrap();
        assert_eq!(
            restored.charts[0].measures[0].calculation,
            Calculation::Rank
        );
        view.kuery_studio = 1;
        assert!(view.validate_version().is_err());
        let original = View::capture(&columns, spec, Shape::Pivot, &[Measure::Rows.into()], &[]);
        assert_eq!(original.kuery_studio, 1);
        assert!(!original.encode().unwrap().contains("calculation"));
    }

    #[test]
    fn filters_distinguish_null_empty_text_and_duplicate_names() {
        let columns = ["name", "name", "id"].map(String::from);
        let spec = Spec {
            dimension: 1,
            period: None,
            series: None,
        };
        let filters = [
            Filter::new(&columns, 0, Match::Null),
            Filter::new(&columns, 1, Match::Value(String::new())),
        ];
        let view = || {
            View::capture(
                &columns,
                spec,
                Shape::Pivot,
                &[Measure::Rows.into()],
                &filters,
            )
        };
        let source = ResultSet::new(columns.to_vec());
        let json = serde_json::to_string(&view()).unwrap();
        let restored = serde_json::from_str::<View>(&json)
            .unwrap()
            .bind(&[(0, "", &source)])
            .unwrap();
        assert_eq!(restored.charts[0].spec, spec);
        assert_eq!(restored.filters, filters);
        assert!(
            view()
                .bind(&[(0, "", &ResultSet::new(vec!["name".into()]))])
                .is_err()
        );
        let mut unknown = view();
        unknown.kuery_studio = 2;
        assert!(unknown.bind(&[(0, "", &source)]).is_err());
    }
}
