//! Exact-value filters use the same predicates for grouping and drill-down.
//!
//! A filter holds its field by name, so one filter applies to every query of
//! a dashboard that has the field.
use super::views::FieldRef;
use super::*;
use std::collections::BTreeSet;

const PAGE: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Filter {
    pub field: FieldRef,
    pub value: Match,
    /// The only query it applies to; every one with the field when unset.
    pub only: Option<u64>,
}

impl Filter {
    pub fn new(columns: &[String], i: usize, value: Match) -> Self {
        Self {
            field: FieldRef::new(columns, i),
            value,
            only: None,
        }
    }

    /// Whether it may apply to `query`, if that has the field.
    pub fn reaches(&self, query: u64) -> bool {
        self.only.is_none_or(|only| only == query)
    }

    pub fn index(&self, columns: &[String]) -> Option<usize> {
        self.field.index(columns).ok()
    }

    /// The field of `query`'s results it keeps rows by. A period needs dates.
    fn on(&self, query: u64, set: &ResultSet) -> Option<usize> {
        let i = self
            .reaches(query)
            .then(|| self.index(set.columns()))
            .flatten()?;
        let fits = !matches!(self.value, Match::Period { .. }) || set.kinds()[i].is_temporal();
        fits.then_some(i)
    }
}

/// `filters` as conditions on the columns of `query`'s results.
pub(super) fn conditions(filters: &[Filter], query: u64, set: &ResultSet) -> Vec<(usize, Match)> {
    filters
        .iter()
        .filter_map(|filter| Some((filter.on(query, set)?, filter.value.clone())))
        .collect()
}

/// Keep the picker bounded even for high-cardinality fields. Search always
/// scans the source columns, including values outside the first page.
fn choices(fields: &[(ResultSet, usize)], query: &str) -> Vec<Match> {
    let query = query.to_lowercase();
    let mut seen = BTreeSet::new();
    for value in fields
        .iter()
        .flat_map(|(set, field)| set.column_values(*field))
    {
        if query.is_empty() || value.unwrap_or("NULL").to_lowercase().contains(&query) {
            seen.insert(value);
            if seen.len() > PAGE {
                break;
            }
        }
    }
    seen.into_iter()
        .map(|v| v.map_or(Match::Null, |s| Match::Value(s.to_string())))
        .collect()
}

impl Studio {
    /// The filters as they apply to `query`.
    pub(super) fn applied(&self, query: u64) -> Vec<(usize, Match)> {
        conditions(&self.filters, query, self.set_of(query))
    }

    /// Says which filters leave `query` as it is.
    pub(super) fn unfiltered(&self, query: u64) -> Option<String> {
        let set = self.set_of(query);
        let names: Vec<&str> = self
            .filters
            .iter()
            .filter(|filter| !set.columns().is_empty() && filter.on(query, set).is_none())
            .map(|filter| filter.field.name.as_str())
            .collect();
        (!names.is_empty()).then(|| format!("Not filtered by {}", names.join(", ")))
    }

    pub(super) fn filter_label(&self, filter: &Filter) -> String {
        let label = format!("{} = {}", filter.field.name, caption(&filter.value));
        match filter.only.and_then(|only| self.query(only)) {
            Some(query) => format!("{label} · {}", query.name),
            None => label,
        }
    }

    /// The queries with the field, and its place in each.
    fn queries_with(&self, field: &FieldRef) -> Vec<(u64, usize)> {
        self.queries
            .iter()
            .filter_map(|query| Some((query.uid, field.index(query.set.columns()).ok()?)))
            .collect()
    }

    fn select_filter(&mut self, query: u64, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let columns = self.set_of(query).columns();
        if i >= columns.len() {
            return;
        }
        let field = FieldRef::new(columns, i);
        let current = self.filters.iter().find(|filter| filter.field == field);
        self.filter_only = current.and_then(|filter| filter.only);
        self.filter_field = Some((query, i));
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        self.find_values(cx);
    }

    pub(super) fn find_values(&mut self, cx: &mut Context<Self>) {
        let Some((query, i)) = self.filter_field else {
            return;
        };
        let field = FieldRef::new(self.set_of(query).columns(), i);
        let fields: Vec<_> = self
            .queries_with(&field)
            .into_iter()
            .filter(|(uid, _)| self.filter_only.is_none_or(|only| only == *uid))
            .map(|(uid, i)| (self.set_of(uid).clone(), i))
            .collect();
        let query = self.search.read(cx).value();
        self.choices.clear();
        self.lookup = Some(cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move { choices(&fields, &query) })
                .await;
            this.update(cx, |this, cx| {
                this.lookup = None;
                this.choices = results;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Forgets the field whose values are listed.
    pub(super) fn close_values(&mut self) {
        self.filter_field = None;
        self.filter_only = None;
        self.lookup = None;
        self.choices.clear();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_values();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Filters by field `i` of the query in the editor.
    #[cfg(test)]
    pub(super) fn set_filter(&mut self, i: usize, value: Option<Match>, cx: &mut Context<Self>) {
        let field = FieldRef::new(self.columns(), i);
        self.filter_by(field, value, None, cx);
    }

    fn filter_by(
        &mut self,
        field: FieldRef,
        value: Option<Match>,
        only: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.filters.retain(|filter| filter.field != field);
        if let Some(value) = value {
            self.filters.push(Filter { field, value, only });
        }
        self.build_chart(cx);
    }

    pub(super) fn filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        // The dashboard filters by the fields of all its queries; the chart
        // editor by those of its own.
        let mut entries: Vec<(u64, usize, String)> = Vec::new();
        let mut seen: Vec<FieldRef> = Vec::new();
        for query in &self.queries {
            if !self.dashboard.showing() && query.uid != self.current {
                continue;
            }
            let columns = query.set.columns();
            for (i, name) in columns.iter().enumerate() {
                let field = FieldRef::new(columns, i);
                if !seen.contains(&field) {
                    seen.push(field);
                    entries.push((query.uid, i, name.clone()));
                }
            }
        }
        option_row()
            .drag_over::<Field>(|style, _, _, _| style.bg(color(theme::SELECTION)))
            .on_drop(cx.listener(|this, field: &Field, window, cx| {
                if this.columns().get(field.0) == Some(&field.1) {
                    this.select_filter(this.current, field.0, window, cx);
                }
            }))
            .child(
                picker(
                    "filter-field",
                    Some((AppIcon::Filter.into(), theme::TEXT_SECONDARY)),
                    "Add filter".into(),
                    true,
                )
                .dropdown_menu(move |mut menu, _, _| {
                    for (query, i, name) in &entries {
                        let (query, i) = (*query, *i);
                        menu = menu.item(item(name.clone(), &weak, move |this, window, cx| {
                            this.select_filter(query, i, window, cx);
                        }));
                    }
                    menu
                }),
            )
            .children(self.filters.iter().enumerate().map(|(n, filter)| {
                let label = self.filter_label(filter);
                let field = filter.field.clone();
                let place = self.queries_with(&field).first().copied();
                h_flex()
                    .rounded_md()
                    .bg(color(theme::CONTROL))
                    .child(
                        div()
                            .id(("edit-filter", n))
                            .pressable(label.clone())
                            .px_2()
                            .py_1()
                            .max_w(px(230.))
                            .truncate()
                            .cursor_pointer()
                            .hover(|s| s.text_color(color(theme::ACCENT)))
                            .child(label.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(label.clone()).build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some((query, i)) = place {
                                    this.select_filter(query, i, window, cx)
                                }
                            })),
                    )
                    .child(
                        chrome::pill_button(("remove-filter", n), "×", false)
                            .aria_label("Remove filter")
                            .tooltip(|window, cx| Tooltip::new("Remove filter").build(window, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_picker(window, cx);
                                this.filter_by(field.clone(), None, None, cx);
                            })),
                    )
            }))
            .when(self.filters.len() > 1, |row| {
                row.child(
                    chrome::pill_button("clear-filters", "Clear all", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.close_picker(window, cx);
                            this.filters.clear();
                            this.build_chart(cx);
                        },
                    )),
                )
            })
    }

    /// Chooses the queries the filter applies to, when several have `field`.
    fn reach_picker(&self, field: &FieldRef, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let options: Vec<(u64, String)> = self
            .queries_with(field)
            .into_iter()
            .filter_map(|(uid, _)| Some((uid, self.query(uid)?.name.clone())))
            .collect();
        if options.len() < 2 {
            return None;
        }
        let weak = cx.entity().downgrade();
        let only = self.filter_only;
        let field = field.clone();
        let label = only.and_then(|uid| self.query(uid)).map_or_else(
            || "Every query with this field".to_owned(),
            |q| q.name.clone(),
        );
        Some(
            v_flex()
                .gap(px(4.))
                .child(charts::footnote("Applies to"))
                .child(
                    picker("filter-reach", None, label.into(), true).dropdown_menu(
                        move |mut menu, _, _| {
                            let every = (None, "Every query with this field".to_owned());
                            let each = options.iter().map(|(uid, name)| (Some(*uid), name.clone()));
                            for (reach, name) in std::iter::once(every).chain(each) {
                                let field = field.clone();
                                menu = menu.item(
                                    item(name, &weak, move |this, _, cx| {
                                        this.filter_only = reach;
                                        let set = this
                                            .filters
                                            .iter_mut()
                                            .find(|filter| filter.field == field);
                                        if let Some(filter) = set {
                                            filter.only = reach;
                                            this.build_chart(cx);
                                        }
                                        this.find_values(cx);
                                    })
                                    .checked(reach == only),
                                );
                            }
                            menu
                        },
                    ),
                ),
        )
    }

    pub(super) fn value_list(
        &self,
        (query, i): (u64, usize),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let field = FieldRef::new(self.set_of(query).columns(), i);
        let set = self.filters.iter().find(|filter| filter.field == field);
        v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(charts::footnote("Filter values"))
                    .child(
                        chrome::pill_button("cancel-filter", "Cancel", false).on_click(
                            cx.listener(|this, _, window, cx| this.close_picker(window, cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(field.name.clone()),
            )
            .children(self.reach_picker(&field, cx))
            .child(Input::new(&self.search).small().cleanable(true))
            .when(self.choices.len() > PAGE, |v| {
                v.child(charts::footnote("First 100 · Search for more"))
            })
            .when(self.choices.is_empty(), |v| {
                v.child(charts::footnote(if self.lookup.is_some() {
                    "Searching…"
                } else {
                    "No matches"
                }))
            })
            .child(
                div()
                    .id("filter-choices")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(
                        self.choices
                            .iter()
                            .take(PAGE)
                            .enumerate()
                            .map(|(n, value)| {
                                let selected = set.is_some_and(|set| set.value == *value);
                                let field = field.clone();
                                let label = caption(value);
                                let value = value.clone();
                                div()
                                    .id(("filter-choice", n))
                                    .pressable(label.clone())
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .truncate()
                                    .cursor_pointer()
                                    .when(selected, |v| v.bg(color(theme::SELECTION)))
                                    .hover(|s| s.bg(color(theme::ACTIVE)))
                                    .child(label.clone())
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(label.clone()).build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let only = this.filter_only;
                                        this.close_picker(window, cx);
                                        let value = Some(value.clone());
                                        this.filter_by(field.clone(), value, only, cx);
                                    }))
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuery_core::result_set::BatchBuilder;

    #[test]
    fn search_finds_values_beyond_the_page_and_distinguishes_null() {
        let mut data = ResultSet::new(vec!["key".into()]);
        let mut batch = BatchBuilder::new(1, PAGE + 4);
        for i in 0..=PAGE {
            let label = i.to_string();
            batch.push_row(|_| Some(&label));
        }
        batch.push_row(|_| None);
        batch.push_row(|_| Some("NULL"));
        batch.push_row(|_| Some("Europe"));
        data.push(batch.finish());
        let data = [(data, 0)];
        assert_eq!(choices(&data, "").len(), PAGE + 1);
        assert_eq!(choices(&data, "eUr"), [Match::Value("Europe".into())]);
        assert_eq!(
            choices(&data, "null"),
            [Match::Null, Match::Value("NULL".into())]
        );
    }
}
