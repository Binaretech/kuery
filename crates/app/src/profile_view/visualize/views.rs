//! Portable, versioned recipes. Never serialize a result, SQL or a connection.
//! Filter literals are part of the recipe, including NULL versus empty text.
use super::*;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

const LIMIT: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct FieldRef {
    name: String,
    occurrence: usize,
}

impl FieldRef {
    fn new(columns: &[String], i: usize) -> Self {
        Self {
            name: columns[i].clone(),
            occurrence: columns[..i].iter().filter(|c| **c == columns[i]).count(),
        }
    }

    fn index(&self, columns: &[String]) -> Result<usize, String> {
        columns
            .iter()
            .enumerate()
            .filter(|(_, c)| **c == self.name)
            .nth(self.occurrence)
            .map(|(i, _)| i)
            .ok_or_else(|| format!("Missing field “{}” in this result.", self.name))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SavedBase {
    Rows,
    Column { field: FieldRef, aggregate: String },
    Formula { name: String, expression: String },
}

#[derive(Serialize, Deserialize)]
struct SavedMeasure {
    #[serde(flatten)]
    base: SavedBase,
    #[serde(default, skip_serializing_if = "original_value")]
    calculation: Calculation,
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
    #[serde(flatten)]
    layout: Layout,
    filters: Vec<(FieldRef, Option<FilterValue>)>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Layout {
    Dashboard { charts: Vec<SavedChart> },
    Single(SavedChart),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum FilterValue {
    Exact(String),
    Period { unit: String, label: String },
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

#[derive(Serialize, Deserialize)]
struct SavedChart {
    chart: Shape,
    group: FieldRef,
    period: Option<String>,
    split: Option<FieldRef>,
    measures: Vec<SavedMeasure>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    wide: bool,
    /// Older releases ignore it and draw the groups in their natural order.
    #[serde(default, skip_serializing_if = "Sort::is_natural")]
    sort: Sort,
    /// Top N; older releases ignore it and draw every group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<usize>,
}

impl SavedChart {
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
            wide,
            sort: Sort::Natural,
            limit: None,
            group: field(spec.dimension),
            period: spec.period.map(|p| p.label().to_owned()),
            split: spec.series.map(field),
            measures: measures
                .iter()
                .map(|m| SavedMeasure {
                    calculation: m.calculation,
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

    fn bind(self, set: &ResultSet) -> Result<Chart, String> {
        if self.measures.is_empty() || self.measures.len() > pivot::MAX_SERIES {
            return Err("A view needs between 1 and 12 measures.".into());
        }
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
            });
        }
        Ok(Chart {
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
        })
    }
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
    filters: Vec<(usize, Match)>,
}

impl View {
    fn capture(
        columns: &[String],
        spec: Spec,
        chart: Shape,
        measures: &[Metric],
        filters: &[(usize, Match)],
    ) -> Self {
        let mut view = Self {
            kuery_studio: 1,
            title: String::new(),
            relationships: Vec::new(),
            layout: Layout::Single(SavedChart::capture(columns, spec, chart, measures, false)),
            filters: filters
                .iter()
                .map(|(i, predicate)| {
                    let value = match predicate {
                        Match::Null => None,
                        Match::Value(v) => Some(FilterValue::Exact(v.clone())),
                        Match::Period { granularity, label } => Some(FilterValue::Period {
                            unit: granularity.label().to_owned(),
                            label: label.clone(),
                        }),
                        _ => unreachable!("unsupported Studio filter"),
                    };
                    (FieldRef::new(columns, *i), value)
                })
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
            Layout::Single(chart) => std::slice::from_ref(chart),
        };
        if charts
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
        if self.kuery_studio != self.required_version() {
            return Err("Unsupported Studio view version.".into());
        }
        if self.relationships.len() > relationships::MAX_LINKS {
            return Err("The view contains too many relationships.".into());
        }
        Ok(())
    }

    fn bind(self, set: &ResultSet) -> Result<Bound, String> {
        self.validate_version()?;
        let (dashboard, charts) = match self.layout {
            Layout::Dashboard { charts } => (true, charts),
            Layout::Single(chart) => (false, vec![chart]),
        };
        let charts = charts
            .into_iter()
            .map(|chart| chart.bind(set))
            .collect::<Result<Vec<_>, _>>()?;
        let columns = set.columns();
        let mut filters = Vec::new();
        let mut seen = HashSet::new();
        if self.filters.len() > columns.len() {
            return Err("Too many filters.".into());
        }
        for (field, value) in self.filters {
            let i = field.index(columns)?;
            if !seen.insert(i) {
                return Err("Duplicate filter field.".into());
            }
            let condition = match value {
                None => Match::Null,
                Some(FilterValue::Exact(v)) => Match::Value(v),
                Some(FilterValue::Period { unit, label }) => {
                    if !set.kinds()[i].is_temporal() {
                        return Err(format!("“{}” must be a date field.", columns[i]));
                    }
                    Match::Period {
                        granularity: parse_period(&unit)?,
                        label,
                    }
                }
            };
            filters.push((i, condition));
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
        let spec = self.spec?;
        let mut view = View::capture(
            self.columns(),
            spec,
            self.shape,
            &self.measures,
            &self.filters,
        );
        view.title.clone_from(&self.title_text);
        if let Layout::Single(chart) = &mut view.layout {
            chart.sort = self.sort;
            chart.limit = self.limit;
        }
        if self.model.joined() {
            view.relationships = self
                .model
                .links
                .iter()
                .map(relationships::Recipe::from_join)
                .collect();
        }
        if self.dashboard.showing() {
            view.layout = Layout::Dashboard {
                charts: self
                    .dashboard
                    .charts
                    .iter()
                    .map(|c| SavedChart {
                        sort: c.sort,
                        limit: c.limit,
                        ..SavedChart::capture(self.columns(), c.spec, c.shape, &c.measures, c.wide)
                    })
                    .collect(),
            };
        }
        view.kuery_studio = view.required_version();
        Some(view)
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
        let set = self.set.clone();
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
                    view.bind(&set).map(|bound| bound.charts)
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
                    let bound = view.bind(&joined.set)?;
                    let results = bound
                        .charts
                        .iter()
                        .map(|chart| chart.build(&joined.set, &bound.filters))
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
                        this.schema = this
                            .columns()
                            .iter()
                            .cloned()
                            .zip(this.set.kinds().iter().copied())
                            .collect();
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

    /// The results panel this Studio visualizes, to find the tab it came from.
    pub(crate) fn source_id(&self) -> gpui_kit::EntityId {
        self.source.entity_id()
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
        let state = serde_json::json!({
            "title": self.title.as_ref(),
            "page": page,
            "rows": self.set.rows(),
            "scope": self.scope,
            "fields": fields,
            "view": view,
        });
        (self.set.clone(), state)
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
        // The version follows from the content: Kuery sets it.
        object.insert("kuery_studio".into(), 1.into());
        let mut view: View =
            serde_json::from_value(value).map_err(|e| format!("Invalid Studio view. {e}"))?;
        view.kuery_studio = view.required_version();
        if self.set.columns().is_empty() {
            return Err("Studio has no data to chart yet.".into());
        }
        let bound = view.bind(&self.set)?;
        let columns = self.columns();
        let mut summary = Vec::new();
        if !bound.title.is_empty() {
            summary.push(format!("“{}”", bound.title));
        }
        for chart in &bound.charts {
            let shape = serde_json::to_value(chart.shape)
                .ok()
                .and_then(|shape| shape.as_str().map(str::to_owned))
                .unwrap_or_default();
            let measures: Vec<_> = chart
                .measures
                .iter()
                .map(|m| m.base.label(columns))
                .collect();
            let mut line = format!(
                "{shape}: {} by {}",
                measures.join(", "),
                columns[chart.spec.dimension]
            );
            if let Some(series) = chart.spec.series {
                line.push_str(&format!(", split by {}", columns[series]));
            }
            summary.push(line);
        }
        for (i, condition) in &bound.filters {
            let value = match condition {
                Match::Null => "empty".to_owned(),
                Match::Value(v) => format!("“{v}”"),
                Match::Period { label, .. } => label.clone(),
                _ => String::new(),
            };
            summary.push(format!("Filter: {} = {value}", columns[*i]));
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
        let set = self.set.clone();
        let bound = proposal.bound;
        cx.spawn(async move |this, cx| {
            let (bound, results) = cx
                .background_spawn(async move {
                    let results = bound
                        .charts
                        .iter()
                        .map(|chart| chart.build(&set, &bound.filters))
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
                if bound.dashboard {
                    this.output = None;
                    this.dashboard =
                        Dashboard::loaded(bound.charts, results.into_iter().map(Ok).collect());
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

    /// Opening, saving and sharing the view; then its export.
    pub(super) fn view_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let save = if self.dashboard.showing() {
            "Save dashboard…"
        } else {
            "Save view…"
        };
        h_flex()
            .gap(px(8.))
            .child(
                picker(
                    "studio-view",
                    Some((AppIcon::Save, theme::TEXT_SECONDARY)),
                    "View".into(),
                    true,
                )
                .dropdown_menu(move |menu, _, _| {
                    menu.item(item("Open view…", &weak, |_, _, cx| {
                        cx.emit(SourceRequest::Open)
                    }))
                    .item(item(save, &weak, |this, _, cx| this.save_view(cx)))
                    .separator()
                    .item(item("Copy editable view", &weak, |this, _, cx| {
                        this.copy_view(cx)
                    }))
                    .item(item("Paste view", &weak, |_, _, cx| {
                        cx.emit(SourceRequest::Paste)
                    }))
                }),
            )
            .child(self.export_menu(cx))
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
            &[(3, Match::Value("paid".into()))],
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
        let restored = reopened.bind(&set).unwrap();
        assert!(restored.charts[0].shape == Shape::Bars);
        assert_eq!(
            restored.charts[0].spec,
            Spec {
                dimension: 2,
                period: Some(Granularity::Month),
                series: Some(3)
            }
        );
        let chart = restored.charts[0].build(&set, &restored.filters).unwrap();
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
        };
        let mut view = View::capture(&columns, spec, Shape::Pivot, &[metric], &[]);
        assert_eq!(view.kuery_studio, 4);
        let json = view.encode().unwrap();
        assert!(View::decode(json.replace("rank", "mystery").as_bytes()).is_err());
        let restored = View::decode(json.as_bytes())
            .unwrap()
            .bind(&ResultSet::new(columns.clone()))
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
        let filters = [(0, Match::Null), (1, Match::Value(String::new()))];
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
            .bind(&source)
            .unwrap();
        assert_eq!(restored.charts[0].spec, spec);
        assert_eq!(restored.filters, filters);
        assert!(view().bind(&ResultSet::new(vec!["name".into()])).is_err());
        let mut unknown = view();
        unknown.kuery_studio = 2;
        assert!(unknown.bind(&source).is_err());
    }
}
