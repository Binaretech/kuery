//! Exact-value filters use the same predicates for grouping and drill-down.
use super::*;
use std::collections::BTreeSet;

const PAGE: usize = 100;

/// Keep the picker bounded even for high-cardinality fields. Search always
/// scans the source column, including values outside the first page.
fn choices(set: &ResultSet, field: usize, query: &str) -> Vec<Match> {
    let query = query.to_lowercase();
    let mut seen = BTreeSet::new();
    for value in set.column_values(field) {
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
    fn select_filter(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.columns().len() {
            return;
        }
        self.filter_field = Some(i);
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        self.find_values(cx);
    }

    pub(super) fn find_values(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.filter_field else {
            return;
        };
        let query = self.search.read(cx).value();
        let set = self.set.clone();
        self.choices.clear();
        self.lookup = Some(cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move { choices(&set, field, &query) })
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

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_field = None;
        self.lookup = None;
        self.choices.clear();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn set_filter(&mut self, i: usize, value: Option<Match>, cx: &mut Context<Self>) {
        self.filters.retain(|(field, _)| *field != i);
        if let Some(value) = value {
            self.filters.push((i, value));
        }
        self.build_chart(cx);
    }

    pub(super) fn filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let entries = self.columns().to_vec();
        option_row()
            .drag_over::<Field>(|style, _, _, _| style.bg(color(theme::SELECTION)))
            .on_drop(cx.listener(|this, field: &Field, window, cx| {
                if this.columns().get(field.0) == Some(&field.1) {
                    this.select_filter(field.0, window, cx);
                }
            }))
            .child(
                picker(
                    "filter-field",
                    Some((AppIcon::Filter, theme::TEXT_SECONDARY)),
                    "Add filter".into(),
                    true,
                )
                .dropdown_menu(move |mut menu, _, _| {
                    for (i, name) in entries.iter().enumerate() {
                        menu = menu.item(item(name.clone(), &weak, move |this, window, cx| {
                            this.select_filter(i, window, cx);
                        }));
                    }
                    menu
                }),
            )
            .children(self.filters.iter().map(|(i, value)| {
                let i = *i;
                let label = format!("{} = {}", self.columns()[i], caption(value));
                h_flex()
                    .rounded_md()
                    .bg(color(theme::CONTROL))
                    .child(
                        div()
                            .id(("edit-filter", i))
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
                                this.select_filter(i, window, cx)
                            })),
                    )
                    .child(
                        chrome::pill_button(("remove-filter", i), "×", false)
                            .tooltip(|window, cx| Tooltip::new("Remove filter").build(window, cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_picker(window, cx);
                                this.set_filter(i, None, cx);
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

    pub(super) fn value_list(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child(self.columns()[i].clone()),
            )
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
                                let selected =
                                    self.filters.iter().any(|(f, v)| *f == i && v == value);
                                let label = caption(value);
                                let value = value.clone();
                                div()
                                    .id(("filter-choice", n))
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
                                        this.close_picker(window, cx);
                                        this.set_filter(i, Some(value.clone()), cx);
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
        assert_eq!(choices(&data, 0, "").len(), PAGE + 1);
        assert_eq!(choices(&data, 0, "eUr"), [Match::Value("Europe".into())]);
        assert_eq!(
            choices(&data, 0, "null"),
            [Match::Null, Match::Value("NULL".into())]
        );
    }
}
