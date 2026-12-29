//! The editor of one query of a dashboard: SQL on a connection, or SQL that
//! crosses the results of the other queries. The query is only added, or
//! changed, once it ran.
use super::queries::{Loaded, Origin, read_saved, relations};
use super::*;
use crate::completion::{SharedCatalog, SqlCompletions};
use crate::file_query_tab::{Source, catalog_tables};
use gpui_kit::component::input::{Editor, EditorState};
use kuery_files::JoinKind;

/// The two queries a combined one crosses, and the fields they meet on.
struct Cross {
    left: u64,
    right: u64,
    left_key: usize,
    right_key: usize,
    kind: JoinKind,
    /// The SQL the choices wrote. Once the editor holds another, they no
    /// longer replace it by themselves.
    written: String,
}

pub(super) struct Draft {
    /// The query it changes; a new one when unset.
    uid: Option<u64>,
    name: Entity<InputState>,
    /// `None` for one that combines others.
    connection: Option<String>,
    /// The saved query it started from, with its connection and SQL.
    file: Option<(std::path::PathBuf, String, String)>,
    combined: bool,
    cross: Option<Cross>,
    editor: Entity<EditorState>,
    catalog: SharedCatalog,
    catalog_task: Option<Task<()>>,
    run: Option<Task<()>>,
    error: Option<String>,
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Every column of both sides, those of the right renamed after it where
/// the left has the name.
fn cross_sql(
    (left, left_set, left_key): (&str, &ResultSet, usize),
    (right, right_set, right_key): (&str, &ResultSet, usize),
    kind: JoinKind,
) -> Option<String> {
    let columns = |set: &ResultSet| -> Vec<(String, ColumnKind)> {
        kuery_files::result_columns(set)
            .into_iter()
            .map(|column| (column.name, column.kind))
            .collect()
    };
    let (ours, theirs) = (columns(left_set), columns(right_set));
    let (key, key_kind) = ours.get(left_key)?;
    let (match_key, match_kind) = theirs.get(right_key)?;
    let mut used: HashSet<String> = ours.iter().map(|(name, _)| name.clone()).collect();
    let mut fields: Vec<String> = ours
        .iter()
        .map(|(name, _)| format!("  {}.{}", quoted(left), quoted(name)))
        .collect();
    for (name, _) in &theirs {
        let field = format!("{}.{}", quoted(right), quoted(name));
        let mut alias = name.clone();
        let mut n = 1;
        while !used.insert(alias.clone()) {
            alias = match n {
                1 => format!("{right}_{name}"),
                n => format!("{right}_{name}_{n}"),
            };
            n += 1;
        }
        fields.push(match alias == *name {
            true => format!("  {field}"),
            false => format!("  {field} AS {}", quoted(&alias)),
        });
    }
    // Two servers may give one key as a number and the other as text.
    let note = match key_kind == match_kind {
        true => String::new(),
        false => format!(
            "-- {key} and {match_key} may differ in type. If the join fails, CAST them alike \
             in the queries.\n"
        ),
    };
    Some(format!(
        "{note}SELECT\n{}\nFROM {}\n{} JOIN {}\n  ON {}.{} = {}.{}\n",
        fields.join(",\n"),
        quoted(left),
        kind.label().to_uppercase(),
        quoted(right),
        quoted(left),
        quoted(key),
        quoted(right),
        quoted(match_key),
    ))
}

impl Studio {
    fn open_draft(
        &mut self,
        uid: Option<u64>,
        name: String,
        sql: String,
        combined: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let catalog = SharedCatalog::default();
        let completions = SqlCompletions::new(catalog.clone());
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .default_value(sql);
            editor.lsp_mut().completion_provider = Some(Rc::new(completions));
            editor
        });
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name, such as orders_by_month")
                .default_value(name)
        });
        if combined {
            let sources: Vec<Source> = self
                .queries
                .iter()
                .filter(|query| Some(query.uid) != uid && !query.set.columns().is_empty())
                .map(|query| Source::named(&query.name, query.set.clone()))
                .collect();
            let mut known = catalog.borrow_mut();
            known.search_path = vec![String::new()];
            known.tables = catalog_tables(&sources);
        }
        window.focus(&editor.focus_handle(cx), cx);
        self.view_notice = None;
        self.query_editor = Some(Draft {
            uid,
            name,
            connection: None,
            file: None,
            combined,
            cross: None,
            editor,
            catalog,
            catalog_task: None,
            run: None,
            error: None,
        });
        cx.notify();
    }

    /// The project's SQL connections, by name.
    fn sql_connections(&self, cx: &App) -> Vec<String> {
        let Some(project) = &self.project else {
            return Vec::new();
        };
        let project = &project.model.read(cx).project;
        project
            .connections
            .iter()
            .filter(|spec| spec.dialect().is_some())
            .map(|spec| spec.name.clone())
            .collect()
    }

    pub(super) fn new_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connections = self.sql_connections(cx);
        // The one the last query is on, else one already open.
        let used = self
            .queries
            .iter()
            .rev()
            .find_map(|query| match &query.origin {
                Origin::Connection { connection, .. } => Some(connection.clone()),
                _ => query.ran_on.as_ref().map(|(name, _)| name.to_string()),
            });
        let open = self.project.as_ref().and_then(|project| {
            let explorer = project.explorer.read(cx);
            connections
                .iter()
                .find(|name| explorer.db_by_name(name).is_some())
                .cloned()
        });
        let connection = used.or(open).or_else(|| connections.first().cloned());
        self.open_draft(None, String::new(), String::new(), false, window, cx);
        if let Some(connection) = connection {
            self.draft_on(connection, cx);
        }
    }

    pub(super) fn edit_query(&mut self, uid: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.query(uid) else {
            return;
        };
        let (name, origin) = (query.name.clone(), query.origin.clone());
        match origin {
            Origin::Tab => {}
            Origin::Combined(sql) => self.open_draft(Some(uid), name, sql, true, window, cx),
            Origin::Connection { connection, sql } => {
                self.open_draft(Some(uid), name, sql, false, window, cx);
                self.draft_on(connection, cx);
            }
            Origin::File(path) => {
                let folder = self
                    .project
                    .as_ref()
                    .map(|project| project.model.read(cx).project.queries_dir());
                match read_saved(&folder.unwrap_or_default(), &path) {
                    Ok((connection, sql)) => {
                        self.open_draft(Some(uid), name, sql.clone(), false, window, cx);
                        self.draft_on(connection.clone(), cx);
                        if let Some(draft) = &mut self.query_editor {
                            draft.file = Some((path, connection, sql));
                        }
                    }
                    Err(error) => self.view_notice = Some(error),
                }
                cx.notify();
            }
        }
    }

    /// Puts the draft on `connection`, and loads what completion offers if it
    /// is open.
    fn draft_on(&mut self, connection: String, cx: &mut Context<Self>) {
        let db = self
            .project
            .as_ref()
            .and_then(|project| project.explorer.read(cx).db_by_name(&connection));
        let Some(draft) = &mut self.query_editor else {
            return;
        };
        draft.connection = Some(connection);
        *draft.catalog.borrow_mut() = Default::default();
        draft.catalog_task = db.map(|db| {
            let load = db.session.completion_catalog();
            let shared = draft.catalog.clone();
            cx.spawn(async move |_, _| {
                if let Ok(loaded) = load.await {
                    *shared.borrow_mut() = loaded;
                }
            })
        });
        cx.notify();
    }

    /// Opens on the join of two queries, by a field they both have if there
    /// is one.
    pub(super) fn new_combination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready: Vec<u64> = self
            .queries
            .iter()
            .filter(|query| !query.set.columns().is_empty())
            .map(|query| query.uid)
            .collect();
        let Some(&left) = ready.first() else {
            return;
        };
        let right = ready.get(1).copied().unwrap_or(left);
        self.open_draft(None, "combined".into(), String::new(), true, window, cx);
        if left == right {
            // One query to read: its rows, to aggregate or filter further.
            let name = self.query(left).map(|query| query.name.clone());
            let sql = format!("SELECT * FROM {}\n", quoted(&name.unwrap_or_default()));
            self.write_draft(sql, window, cx);
            return;
        }
        self.cross(left, right, JoinKind::Left, window, cx);
    }

    /// Crosses `left` with `right` by the first field that has the same name
    /// in both, else by the first of each.
    fn cross(
        &mut self,
        left: u64,
        right: u64,
        kind: JoinKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theirs = self.set_of(right).columns();
        let shared = |names_only: bool| {
            self.set_of(left)
                .columns()
                .iter()
                .enumerate()
                .filter(|(_, name)| !names_only || identifier(name))
                .find_map(|(i, name)| Some((i, theirs.iter().position(|other| other == name)?)))
        };
        let (left_key, right_key) = shared(true).or_else(|| shared(false)).unwrap_or_default();
        let written = self
            .query_editor
            .as_ref()
            .and_then(|draft| draft.cross.as_ref())
            .map(|cross| cross.written.clone())
            .unwrap_or_default();
        if let Some(draft) = &mut self.query_editor {
            draft.cross = Some(Cross {
                left,
                right,
                left_key,
                right_key,
                kind,
                written,
            });
        }
        self.write_cross(false, window, cx);
    }

    /// Writes the SQL of the choices, unless the user changed it. `replace`
    /// writes over their changes too.
    fn write_cross(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = &self.query_editor else {
            return;
        };
        let Some(cross) = &draft.cross else {
            return;
        };
        let text = draft.editor.read(cx).text().to_string();
        cx.notify();
        if !replace && !text.trim().is_empty() && text != cross.written {
            return;
        }
        let side =
            |uid: u64, key: usize| Some((self.query(uid)?.name.as_str(), self.set_of(uid), key));
        let sql = side(cross.left, cross.left_key)
            .zip(side(cross.right, cross.right_key))
            .and_then(|(left, right)| cross_sql(left, right, cross.kind));
        if let Some(sql) = sql {
            self.write_draft(sql.clone(), window, cx);
            if let Some(cross) = self.query_editor.as_mut().and_then(|d| d.cross.as_mut()) {
                cross.written = sql;
            }
        }
    }

    fn write_draft(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = &self.query_editor {
            draft
                .editor
                .update(cx, |editor, cx| editor.set_value(sql, window, cx));
        }
    }

    fn change_cross(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Cross),
    ) {
        if let Some(cross) = self.query_editor.as_mut().and_then(|d| d.cross.as_mut()) {
            change(cross);
        }
        self.write_cross(false, window, cx);
    }

    /// The query the draft describes, checked against the others.
    fn drafted(&self, draft: &Draft, cx: &App) -> Result<(String, Origin), String> {
        let sql = draft.editor.read(cx).text().to_string().trim().to_owned();
        if sql.is_empty() {
            return Err("Write the SQL of the query.".into());
        }
        let typed = draft.name.read(cx).value().trim().to_owned();
        let current = draft.uid.and_then(|uid| self.query(uid));
        let name = match current {
            Some(query) if query.name == typed => typed,
            _ if typed.is_empty() => self.free_name("query"),
            _ => {
                let name = crate::file_query_tab::table_name(&typed, "query", &mut HashSet::new());
                let taken =
                    |query: &queries::Query| query.name == name && Some(query.uid) != draft.uid;
                if self.queries.iter().any(taken) {
                    return Err(format!("Another query is called “{name}”."));
                }
                name
            }
        };
        if let Some(query) = current
            && query.name != name
            && let Some(reader) = self.dependents(query.uid).first()
            && let Some(reader) = self.query(*reader)
        {
            return Err(format!(
                "“{}” reads this query as “{}”. Change it there before renaming it.",
                reader.name, query.name
            ));
        }
        if draft.combined {
            if self.inputs(&sql).is_empty() {
                let read = relations(&sql).join(", ");
                return Err(match read.is_empty() {
                    true => "Read the other queries by their names, as tables.".into(),
                    false => format!("This dashboard has no query called {read}."),
                });
            }
            if draft.uid.is_some_and(|uid| self.loops(uid, &sql)) {
                return Err("A query cannot read itself, not even through others.".into());
            }
            return Ok((name, Origin::Combined(sql)));
        }
        let connection = draft
            .connection
            .clone()
            .ok_or("Choose the connection the query runs on.")?;
        let origin = match &draft.file {
            Some((path, from, saved)) if *from == connection && *saved == sql => {
                Origin::File(path.clone())
            }
            _ => Origin::Connection { connection, sql },
        };
        Ok((name, origin))
    }

    pub(super) fn run_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = &self.query_editor else {
            return;
        };
        if draft.run.is_some() {
            return;
        }
        let checked = self.drafted(draft, cx);
        let run = match checked {
            Err(error) => Err(error),
            Ok((name, origin)) => {
                let rows = self.fetch(&origin, cx);
                Ok(cx.spawn_in(window, async move |this, cx| {
                    let rows = rows.await;
                    this.update_in(cx, |this, window, cx| match rows {
                        Ok(rows) => this.finish_draft(name, origin, rows, window, cx),
                        Err(error) => {
                            if let Some(draft) = &mut this.query_editor {
                                draft.run = None;
                                draft.error = Some(error);
                            }
                            cx.notify();
                        }
                    })
                    .ok();
                }))
            }
        };
        if let Some(draft) = &mut self.query_editor {
            match run {
                Ok(task) => {
                    draft.error = None;
                    draft.run = Some(task);
                }
                Err(error) => draft.error = Some(error),
            }
        }
        cx.notify();
    }

    fn finish_draft(
        &mut self,
        name: String,
        origin: Origin,
        rows: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.query_editor.take() else {
            return;
        };
        window.focus(&self.focus, cx);
        match draft.uid {
            Some(uid) => {
                if let Some(query) = self.queries.iter_mut().find(|query| query.uid == uid) {
                    query.name = name;
                    query.origin = origin;
                }
                self.received(uid, Ok(rows), cx);
            }
            None => {
                self.add_query(origin, &name, Some(rows), window, cx);
            }
        }
    }

    /// The choices that write a join: two queries, their keys and what to
    /// keep of each side.
    fn cross_controls(&self, cross: &Cross, cx: &mut Context<Self>) -> impl IntoElement {
        let queries: Vec<(u64, String)> = self
            .queries
            .iter()
            .filter(|query| !query.set.columns().is_empty())
            .filter(|query| Some(query.uid) != self.query_editor.as_ref().and_then(|d| d.uid))
            .map(|query| (query.uid, query.name.clone()))
            .collect();
        let side = |id: &'static str, key_id: &'static str, right: bool, cx: &mut Context<Self>| {
            let (uid, key, other) = match right {
                true => (cross.right, cross.right_key, cross.left),
                false => (cross.left, cross.left_key, cross.right),
            };
            let name = self.query(uid).map_or(String::new(), |q| q.name.clone());
            let fields = self.set_of(uid).columns().to_vec();
            let field = fields.get(key).cloned().unwrap_or_default();
            let options: Vec<_> = queries
                .iter()
                .filter(|(q, _)| *q != other)
                .cloned()
                .collect();
            let (weak, keys) = (cx.entity().downgrade(), cx.entity().downgrade());
            let kind = cross.kind;
            h_flex()
                .gap(px(6.))
                .child(
                    picker(id, None, name.into(), true).dropdown_menu(move |mut menu, _, _| {
                        for (option, name) in &options {
                            let option = *option;
                            let (left, right) = match right {
                                true => (other, option),
                                false => (option, other),
                            };
                            menu = menu.item(
                                item(name.clone(), &weak, move |this, window, cx| {
                                    this.cross(left, right, kind, window, cx)
                                })
                                .checked(option == uid),
                            );
                        }
                        menu
                    }),
                )
                .child(charts::footnote("by"))
                .child(picker(key_id, None, field.into(), true).dropdown_menu(
                    move |mut menu, _, _| {
                        for (i, name) in fields.iter().enumerate() {
                            menu = menu.item(
                                item(name.clone(), &keys, move |this, window, cx| {
                                    this.change_cross(window, cx, |cross| match right {
                                        true => cross.right_key = i,
                                        false => cross.left_key = i,
                                    })
                                })
                                .checked(i == key),
                            );
                        }
                        menu.scrollable(true)
                    },
                ))
        };
        let left = side("cross-left", "cross-left-key", false, cx);
        let right = side("cross-right", "cross-right-key", true, cx);
        let weak = cx.entity().downgrade();
        let kind = cross.kind;
        let keeps = |kind| match kind {
            JoinKind::Inner => "Only rows in both",
            JoinKind::Left => "Every row of the first",
            JoinKind::Right => "Every row of the second",
            JoinKind::Full => "Every row of both",
        };
        let changed = self
            .query_editor
            .as_ref()
            .is_some_and(|draft| *draft.editor.read(cx).text().to_string() != *cross.written);
        option_row()
            .items_center()
            .child(charts::footnote("Join"))
            .child(left)
            .child(charts::footnote("with"))
            .child(right)
            .child(charts::footnote("keeping"))
            .child(
                picker("cross-kind", None, keeps(kind).into(), true).dropdown_menu(
                    move |mut menu, _, _| {
                        for option in JoinKind::ALL {
                            menu = menu.item(
                                item(keeps(option), &weak, move |this, window, cx| {
                                    this.change_cross(window, cx, |cross| cross.kind = option)
                                })
                                .checked(option == kind),
                            );
                        }
                        menu
                    },
                ),
            )
            .when(changed, |row| {
                row.child(
                    chrome::pill_button("cross-write", "Write this join over the SQL", false)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.write_cross(true, window, cx)),
                        ),
                )
            })
    }

    pub(super) fn render_query_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(draft) = &self.query_editor else {
            return v_flex();
        };
        let running = draft.run.is_some();
        let title = match (draft.uid, draft.combined) {
            (Some(_), _) => "Edit query",
            (None, true) => "Combine queries",
            (None, false) => "New query",
        };
        let connection = (!draft.combined).then(|| {
            let weak = cx.entity().downgrade();
            let connections = self.sql_connections(cx);
            let current = draft.connection.clone();
            let label = current
                .clone()
                .unwrap_or_else(|| "Choose a connection".into());
            picker(
                "draft-connection",
                Some((AppIcon::Database.into(), theme::TEXT_SECONDARY)),
                label.into(),
                current.is_some(),
            )
            .dropdown_menu(move |mut menu, _, _| {
                for name in &connections {
                    let chosen = name.clone();
                    menu = menu.item(
                        item(name.clone(), &weak, move |this, _, cx| {
                            this.draft_on(chosen.clone(), cx)
                        })
                        .checked(current.as_ref() == Some(name)),
                    );
                }
                menu
            })
        });
        let hint = if draft.combined {
            let names: Vec<_> = self
                .queries
                .iter()
                .filter(|query| Some(query.uid) != draft.uid)
                .map(|query| query.name.as_str())
                .collect();
            format!(
                "Runs in Kuery over the results of the other queries, whichever connection they \
                 come from. Tables: {}.",
                names.join(", ")
            )
        } else if draft.file.is_some() {
            "A saved query of the project. Changing its SQL here keeps a copy in this dashboard \
             and leaves the saved one as it is."
                .into()
        } else {
            "One read-only statement. It is saved with the dashboard.".into()
        };
        v_flex()
            .size_full()
            .child(
                bar()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().w(px(230.)).child(Input::new(&draft.name).small()))
                    .children(connection)
                    .child(div().flex_1())
                    .child(
                        toggle("draft-cancel", "Cancel", false).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.query_editor = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        chrome::primary_button(
                            "draft-run",
                            IconName::Play,
                            match (running, draft.uid.is_some()) {
                                (true, _) => "Running…",
                                (false, true) => "Run and update",
                                (false, false) => "Run and add",
                            },
                            None,
                        )
                        .when(!running, |button| {
                            button.on_click(
                                cx.listener(|this, _, window, cx| this.run_draft(window, cx)),
                            )
                        }),
                    ),
            )
            .children(draft.cross.as_ref().map(|cross| {
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(color(theme::HAIRLINE))
                    .child(self.cross_controls(cross, cx))
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(Editor::new(&draft.editor).h_full().bordered(false)),
            )
            .children(draft.error.clone().map(|error| {
                div()
                    .px(px(16.))
                    .py(px(8.))
                    .text_color(color(theme::AMBER))
                    .child(error)
            }))
            .child(div().px(px(16.)).py(px(8.)).child(charts::footnote(hint)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use kuery_core::result_set::BatchBuilder;

    #[gpui::test]
    fn crosses_two_queries_from_the_pickers(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (window, studio, _source) = super::super::tests::open_studio(cx);
        cx.run_until_parked();
        let mut set = ResultSet::new(vec!["target".into(), "region".into()]);
        let mut batch = BatchBuilder::new(2, 1);
        batch.push_row(|i| Some(["10", "West"][i]));
        set.push(batch.finish());
        let update =
            |cx: &mut TestAppContext,
             f: &mut dyn FnMut(&mut Studio, &mut Window, &mut Context<Studio>)| {
                cx.update_window(window, |_, window, cx| {
                    studio.update(cx, |studio, cx| f(studio, window, cx));
                    window.draw(cx).clear(cx);
                })
                .unwrap();
                cx.run_until_parked();
            };
        let text = |studio: &Studio, cx: &App| {
            let draft = studio.query_editor.as_ref().unwrap();
            draft.editor.read(cx).text().to_string()
        };
        update(cx, &mut |studio, window, cx| {
            let origin = Origin::Connection {
                connection: "crm".into(),
                sql: "select 1".into(),
            };
            let loaded = Loaded {
                set: set.clone(),
                ran_on: None,
            };
            studio.add_query(origin, "targets", Some(loaded), window, cx);
            studio.new_combination(window, cx);
        });
        update(cx, &mut |studio, window, cx| {
            // It meets on the field both have.
            let sql = text(studio, cx);
            assert!(sql.contains("LEFT JOIN \"targets\""), "{sql}");
            assert!(
                sql.contains("\"orders\".\"region\" = \"targets\".\"region\""),
                "{sql}"
            );
            assert!(sql.contains("AS \"targets_region\""), "{sql}");
            studio.change_cross(window, cx, |cross| cross.kind = JoinKind::Inner);
            assert!(text(studio, cx).contains("INNER JOIN"));
            // What the user wrote stays until they ask for the join again.
            studio.write_draft("select * from nothing".into(), window, cx);
            studio.change_cross(window, cx, |cross| cross.kind = JoinKind::Full);
            assert_eq!(text(studio, cx), "select * from nothing");
            studio.run_draft(window, cx);
            let error = studio.query_editor.as_ref().unwrap().error.clone();
            assert!(error.unwrap().contains("nothing"));
            studio.change_cross(window, cx, |cross| cross.kind = JoinKind::Inner);
            studio.write_cross(true, window, cx);
            studio.run_draft(window, cx);
        });
        for _ in 0..500 {
            cx.run_until_parked();
            if studio.read_with(cx, |studio, _| studio.query_editor.is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        studio.read_with(cx, |studio, _| {
            let query = studio.queries.last().unwrap();
            assert_eq!(query.name, "combined");
            assert_eq!(query.set.rows(), 2);
            assert_eq!(
                query.set.columns(),
                ["region", "date", "amount", "target", "targets_region"]
            );
        });
    }
}
