//! Studio joins run on a fresh lazy plan for the entire chain. The visible
//! preview is never used as an intermediate table for the next join.
use super::*;
use gpui_kit::EntityId;
use kuery_files::{
    ColumnSchema, FileDataset, FileFingerprint, FileSource, Join, JoinKind, PreviewRequest,
    PreviewScope, SqlFile, SqlSource, SqlTable,
};
use serde::{Deserialize, Serialize};

mod editor;

pub(super) const MAX_LINKS: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum SourceRequest {
    Edit,
    Open,
    Paste,
    Reload,
    Refresh,
}

impl EventEmitter<SourceRequest> for Studio {}

#[derive(Clone)]
pub(crate) struct StudioInput {
    sql: SqlSource,
    fields: Vec<String>,
}

impl StudioInput {
    pub(crate) fn file(
        source: FileSource,
        fingerprint: FileFingerprint,
        columns: Vec<ColumnSchema>,
    ) -> Self {
        let name = source
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Self {
            sql: SqlSource::File(SqlFile {
                name,
                source,
                fingerprint,
            }),
            fields: columns.into_iter().map(|c| c.name).collect(),
        }
    }

    pub(crate) fn result(name: String, profile: &ProfilePanel) -> Option<Self> {
        let results = profile.set.as_ref()?;
        if results.columns().is_empty() {
            return None;
        }
        Some(Self::held(name, results.clone()))
    }

    fn held(name: String, results: ResultSet) -> Self {
        let fields = kuery_files::result_columns(&results)
            .into_iter()
            .map(|c| c.name)
            .collect();
        Self {
            sql: SqlSource::Table(SqlTable { name, results }),
            fields,
        }
    }

    fn description(&self) -> String {
        match &self.sql {
            SqlSource::File(file) => format!("{} · full file", file.name),
            SqlSource::Table(t) => {
                format!("{} · {} rows", t.name, thousands(t.results.rows() as u64))
            }
        }
    }
}

/// Only a display name, source kind and key names are persisted. A view
/// cannot request arbitrary filesystem reads or issue database queries.
#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Recipe {
    source: String,
    file: bool,
    left: String,
    right: String,
    join: String,
}

impl Recipe {
    pub(super) fn from_join(link: &Join) -> Self {
        Self {
            source: link.right.name().to_owned(),
            file: matches!(link.right, SqlSource::File(_)),
            left: link.left_key.clone(),
            right: link.right_key.clone(),
            join: link.kind.label().into(),
        }
    }

    fn bind(&self, sources: &[StudioInput]) -> Result<Join, String> {
        let mut matches = sources.iter().filter(|s| {
            s.sql.name() == self.source && self.file == matches!(s.sql, SqlSource::File(_))
        });
        let source = matches.next().ok_or_else(|| {
            format!(
                "Open “{}” in this window before loading the view.",
                self.source
            )
        })?;
        if matches.next().is_some() {
            return Err(format!(
                "More than one source is named “{}”. Close duplicate tabs first.",
                self.source
            ));
        }
        let kind = JoinKind::ALL
            .into_iter()
            .find(|k| k.label() == self.join)
            .ok_or("Unknown join type.")?;
        Ok(Join {
            right: source.sql.clone(),
            left_key: self.left.clone(),
            right_key: self.right.clone(),
            kind,
        })
    }
}

#[derive(Clone)]
pub(super) struct Base {
    input: StudioInput,
    set: ResultSet,
    scope: Option<String>,
}

impl Base {
    pub(super) fn restore(
        &self,
        recipes: &[Recipe],
        sources: &[StudioInput],
    ) -> Result<Joined, String> {
        let links = recipes
            .iter()
            .map(|recipe| recipe.bind(sources))
            .collect::<Result<Vec<_>, _>>()?;
        self.run(links)
    }

    fn run(&self, links: Vec<Join>) -> Result<Joined, String> {
        if links.len() > MAX_LINKS {
            return Err("Visualize supports up to 8 joins per view.".into());
        }
        if links.is_empty() {
            return Ok(Joined {
                set: self.set.clone(),
                scope: self.scope.clone(),
                links,
            });
        }
        let result = kuery_files::join_sources(&self.input.sql, &links, PreviewRequest::default())
            .map_err(|e| e.to_string())?;
        let count = thousands(result.results.rows() as u64);
        let scope = match result.scope {
            PreviewScope::Complete => format!("{count} joined rows"),
            PreviewScope::PrefixLimited { .. } => {
                format!("First {count} joined rows · preview limit reached")
            }
        };
        Ok(Joined {
            set: result.results,
            scope: Some(scope),
            links,
        })
    }
}

pub(super) struct Joined {
    pub set: ResultSet,
    scope: Option<String>,
    links: Vec<Join>,
}

struct Draft {
    selected: usize,
    left: Option<usize>,
    right: Option<usize>,
    kind: JoinKind,
    error: Option<String>,
}

pub(super) struct Model {
    id: EntityId,
    pub base: Base,
    pub links: Vec<Join>,
    pub available: Vec<StudioInput>,
    draft: Option<Draft>,
    task: Option<Task<()>>,
}

impl Model {
    pub fn new(id: EntityId, name: String) -> Self {
        Self {
            id,
            base: Base {
                input: StudioInput::held(name, ResultSet::default()),
                set: ResultSet::default(),
                scope: None,
            },
            links: Vec::new(),
            available: Vec::new(),
            draft: None,
            task: None,
        }
    }

    pub fn reload(&mut self, set: &ResultSet, scope: Option<String>) {
        self.task = None;
        self.draft = None;
        self.available.clear();
        self.base = Base {
            input: StudioInput::held(self.base.input.sql.name().to_owned(), set.clone()),
            set: set.clone(),
            scope,
        };
    }

    pub fn busy(&self) -> bool {
        self.task.is_some()
    }
    pub fn editing(&self) -> bool {
        self.draft.is_some()
    }
    pub fn joined(&self) -> bool {
        !self.links.is_empty()
    }
}

impl Studio {
    pub(crate) fn receive_sources(
        &mut self,
        request: SourceRequest,
        inputs: Vec<(EntityId, StudioInput)>,
        cx: &mut Context<Self>,
    ) {
        self.model.available.clear();
        for (id, input) in inputs {
            if id == self.model.id {
                self.model.base.input = input;
            } else {
                self.model.available.push(input);
            }
        }
        match request {
            SourceRequest::Edit => self.choose_source(0, cx),
            SourceRequest::Open => self.open_view(cx),
            SourceRequest::Paste => self.paste_view(cx),
            SourceRequest::Reload => self.apply_links(self.model.links.clone(), true, cx),
            SourceRequest::Refresh => {
                let inputs = std::mem::take(&mut self.model.available);
                let links = self
                    .model
                    .links
                    .iter()
                    .map(|link| Recipe::from_join(link).bind(&inputs))
                    .collect::<Result<Vec<_>, _>>();
                match links {
                    Ok(links) => self.apply_links(links, false, cx),
                    Err(error) => {
                        self.view_notice = Some(format!("Could not refresh joins. {error}"));
                        cx.notify();
                    }
                }
            }
        }
    }

    pub(super) fn install(&mut self, result: Joined) {
        self.model.draft = None;
        self.model.available.clear();
        self.model.links = result.links;
        if let Some(query) = self.tab_query_mut() {
            query.set = result.set;
            query.scope = result.scope;
        }
        self.close_values();
        self.details = None;
    }

    fn left_fields(&self) -> &[String] {
        if self.model.joined() {
            self.columns()
        } else {
            &self.model.base.input.fields
        }
    }

    fn choose_source(&mut self, selected: usize, cx: &mut Context<Self>) {
        // Suggest an exact same-name key, leaving ambiguous choices to the user.
        let mut pairs = self
            .left_fields()
            .iter()
            .enumerate()
            .filter_map(|(i, name)| {
                self.model
                    .available
                    .get(selected)?
                    .fields
                    .iter()
                    .position(|v| v == name)
                    .map(|j| (i, j))
            });
        let matched = pairs.next().filter(|_| pairs.next().is_none());
        self.model.draft = Some(Draft {
            selected,
            left: matched.map(|p| p.0),
            right: matched.map(|p| p.1),
            kind: JoinKind::Left,
            error: None,
        });
        cx.notify();
    }

    fn apply_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &self.model.draft else {
            return;
        };
        let Some(input) = self.model.available.get(draft.selected) else {
            return;
        };
        let (Some(left), Some(right)) = (draft.left, draft.right) else {
            return;
        };
        let (Some(left_key), Some(right_key)) =
            (self.left_fields().get(left), input.fields.get(right))
        else {
            return;
        };
        let mut links = self.model.links.clone();
        links.push(Join {
            left_key: left_key.clone(),
            right_key: right_key.clone(),
            kind: draft.kind,
            right: input.sql.clone(),
        });
        self.apply_links(links, false, cx);
    }

    fn apply_links(&mut self, links: Vec<Join>, reload: bool, cx: &mut Context<Self>) {
        let base = self.model.base.clone();
        let generation = self.tab_query().map(|query| query.generation);
        self.model.task = Some(cx.spawn(async move |this, cx| {
            let permit = crate::file_jobs::limiter().acquire().await;
            let result = cx
                .background_spawn(async move {
                    let _permit = permit;
                    base.run(links)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.tab_query().map(|query| query.generation) != generation {
                    return;
                }
                this.model.task = None;
                match result {
                    Ok(joined) => {
                        this.install(joined);
                        this.build_chart(cx);
                        if let Some(uid) = this.tab_query().map(|query| query.uid) {
                            this.run_dependents(uid, cx);
                        }
                    }
                    Err(error) if reload => {
                        this.model.links.clear();
                        this.model.available.clear();
                        this.build_chart(cx);
                        this.view_notice = Some(format!(
                            "Join could not be refreshed. Showing the source only. {error}"
                        ));
                    }
                    Err(error) => {
                        if let Some(draft) = &mut this.model.draft {
                            draft.error = Some(error);
                        } else {
                            this.view_notice = Some(format!("Could not refresh joins. {error}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn add_file(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Add data file".into()),
        });
        self.model.task = Some(cx.spawn(async move |this, cx| {
            let result = if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let permit = crate::file_jobs::limiter().acquire().await;
                Some(
                    cx.background_spawn(async move {
                        let _permit = permit;
                        let dataset = FileDataset::open(crate::file_tab::load_source(path)?)
                            .map_err(|e| e.to_string())?;
                        let preview = dataset
                            .preview(PreviewRequest::default())
                            .map_err(|e| e.to_string())?;
                        Ok::<_, String>(StudioInput::file(
                            dataset.source().clone(),
                            preview.fingerprint,
                            preview.schema,
                        ))
                    })
                    .await,
                )
            } else {
                None
            };
            this.update(cx, |this, cx| {
                this.model.task = None;
                match result {
                    Some(Ok(input)) => {
                        this.model.available.push(input);
                        this.choose_source(this.model.available.len() - 1, cx);
                    }
                    Some(Err(error)) => {
                        if let Some(draft) = &mut this.model.draft {
                            draft.error = Some(error);
                        } else {
                            this.view_notice = Some(format!("Could not refresh joins. {error}"));
                        }
                    }
                    None => {}
                }
                cx.notify();
            })
            .ok();
        }));
    }
}
