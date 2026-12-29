use super::*;

#[derive(Clone)]
struct Key {
    right: bool,
    index: usize,
    name: String,
}

impl Render for Key {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(color(theme::SELECTION))
            .text_color(color(theme::TEXT))
            .child(self.name.clone())
    }
}

fn wire() -> Div {
    h_flex()
        .flex_1()
        .min_w(px(16.))
        .child(chrome::dot(theme::ACCENT))
        .child(div().flex_1().h(px(1.)).bg(color(theme::ACCENT)))
        .child(chrome::dot(theme::ACCENT))
}

impl Studio {
    fn connect_key(&mut self, key: Key, drag: Option<&Key>, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.model.draft else {
            return;
        };
        if let Some(drag) = drag {
            if drag.right == key.right {
                return;
            }
            if drag.right {
                draft.right = Some(drag.index);
            } else {
                draft.left = Some(drag.index);
            }
        }
        if key.right {
            draft.right = Some(key.index);
        } else {
            draft.left = Some(key.index);
        }
        draft.error = None;
        cx.notify();
    }

    fn key_panel(
        &self,
        right: bool,
        title: String,
        fields: &[String],
        selected: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let side = if right { "right-keys" } else { "left-keys" };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_md()
            .border_1()
            .border_color(color(theme::CONTROL_BORDER))
            .bg(color(theme::SIDEBAR))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .bg(color(theme::CONTROL))
                    .child(chrome::dot(if selected.is_some() {
                        theme::ACCENT
                    } else {
                        theme::TEXT_QUIET
                    }))
                    .child(
                        div().truncate().child(
                            selected
                                .and_then(|i| fields.get(i).cloned())
                                .unwrap_or_else(|| "Pick a key".into()),
                        ),
                    ),
            )
            .child(
                div()
                    .id(side)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .children(fields.iter().enumerate().map(|(index, name)| {
                        let key = Key {
                            right,
                            index,
                            name: name.clone(),
                        };
                        let target = key.clone();
                        let label = name.clone();
                        div()
                            .id((side, index))
                            .pressable(name.clone())
                            .px_2()
                            .py_1()
                            .truncate()
                            .rounded_md()
                            .cursor_pointer()
                            .when(selected == Some(index), |v| {
                                v.bg(color(theme::SELECTION))
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .hover(|s| s.bg(color(theme::ACTIVE)))
                            .child(name.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(label.clone()).build(window, cx)
                            })
                            .on_drag(key.clone(), |key, _, _, cx| cx.new(|_| key.clone()))
                            .drag_over::<Key>(|s, _, _, _| s.bg(color(theme::SELECTION)))
                            .on_drop(cx.listener(move |this, key: &Key, _, cx| {
                                this.connect_key(target.clone(), Some(key), cx)
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.connect_key(key.clone(), None, cx)
                            }))
                    })),
            )
    }

    fn chain(&self) -> impl IntoElement {
        option_row()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.model.base.input.sql.name().to_string()),
            )
            .children(self.model.links.iter().map(|link| {
                h_flex()
                    .gap_2()
                    .child(charts::footnote(format!(
                        "── {} · {} = {} ──",
                        link.kind.label(),
                        link.left_key,
                        link.right_key
                    )))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(link.right.name().to_string()),
                    )
            }))
    }

    pub(in crate::profile_view::visualize) fn join_summary(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        option_row()
            .child(self.chain())
            .children(
                self.tab_query()
                    .and_then(|q| q.scope.clone())
                    .map(charts::footnote),
            )
            .child(
                chrome::pill_button("refresh-joins", "Refresh from tabs", false)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SourceRequest::Refresh))),
            )
            .child(
                chrome::pill_button("joined-rows", "View joined rows", false).on_click(
                    cx.listener(|this, _, window, cx| {
                        if let Some(uid) = this.tab_query().map(|query| query.uid) {
                            this.show_rows(uid, Vec::new(), window, cx)
                        }
                    }),
                ),
            )
    }

    pub(in crate::profile_view::visualize) fn relationship_editor(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let draft = self.model.draft.as_ref().unwrap();
        let source = self.model.available.get(draft.selected);
        let choices = self
            .model
            .available
            .iter()
            .map(StudioInput::description)
            .collect::<Vec<_>>();
        let selected = draft.selected;
        let kind = draft.kind;
        let weak = cx.entity().downgrade();
        let join = weak.clone();
        let ready = draft.left.is_some()
            && draft.right.is_some()
            && source.is_some()
            && self.model.links.len() < MAX_LINKS;
        let left = if self.model.joined() {
            format!("Joined result · {} sources", self.model.links.len() + 1)
        } else {
            self.model.base.input.description()
        };
        let hint = match kind {
            JoinKind::Inner => "Only matching rows",
            JoinKind::Left => "All rows on the left",
            JoinKind::Right => "All rows on the right",
            JoinKind::Full => "All rows on both sides",
        };
        v_flex().size_full().p_4().gap_3().text_size(px(12.5))
            .child(option_row()
                .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child("Relationships"))
                .child(div().flex_1())
                .child(chrome::pill_button("join-close", "Back to chart", false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.available.clear();
                        this.model.draft = None;
                        cx.notify();
                    })))
                .when(self.model.links.len() == MAX_LINKS, |row| row.child(charts::footnote("8 joins reached")))
                .when(ready, |row| row.child(chrome::pill_button("apply-join", "Apply join", true)
                    .on_click(cx.listener(|this, _, _, cx| this.apply_draft(cx))))))
            .when(self.model.joined(), |view| view.child(option_row().child(self.chain())
                .child(chrome::pill_button("undo-join", "Remove last join", false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut links = this.model.links.clone();
                        links.pop();
                        this.apply_links(links, false, cx);
                    })))
                .child(chrome::pill_button("reset-joins", "Reset joins", false)
                    .on_click(cx.listener(|this, _, _, cx| this.apply_links(Vec::new(), false, cx))))))
            .child(option_row()
                .child(charts::footnote("Join with"))
                .when_some(source, |row, source| row.child(
                    picker("join-source", None, source.description().into(), true).dropdown_menu(move |mut menu, _, _| {
                        for (i, label) in choices.iter().enumerate() {
                            menu = menu.item(item(format!("{} · {label}", i+1), &weak, move |this, _, cx| this.choose_source(i, cx)).checked(i == selected));
                        }
                        menu
                    })))
                .child(chrome::pill_button("join-file", "+ Add file", false)
                    .on_click(cx.listener(|this, _, _, cx| this.add_file(cx))))
                .child(chrome::pill_button("join-refresh", "Refresh sources", false)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SourceRequest::Edit)))))
            .child(charts::footnote("Drag a field onto its match or click a key on each side. Repeated keys produce one row per matching pair."))
            .child(h_flex().flex_1().min_h_0().items_start()
                .child(self.key_panel(false, left, self.left_fields(), draft.left, cx))
                .child(v_flex().pt(px(35.)).gap_2().items_center()
                    .child(h_flex().w(px(174.)).child(wire()).child(
                        picker("join-type",None,kind.label().into(),true).dropdown_menu(move |mut menu, _, _| {
                            for option in JoinKind::ALL {
                                menu = menu.item(item(option.label(), &join, move |this, _, cx| {
                                    if let Some(draft) = &mut this.model.draft {
                                        draft.kind = option;
                                        draft.error = None;
                                        cx.notify();
                                    }
                                }).checked(kind == option));
                            }
                            menu
                        })).child(wire()))
                    .child(charts::footnote(hint)))
                .when_some(source, |row, input| row.child(self.key_panel(true, input.description(), &input.fields, draft.right, cx)))
                .when(source.is_none(), |row| row.child(div().flex_1().h_full().px_3()
                    .child(message("Add a file or open a second result in this window.")))))
            .when_some(draft.error.clone(), |view, error| view.child(div().text_color(color(theme::AMBER)).child(error)))
            .child(charts::footnote("Files use all rows. Queries use their loaded results. Visualize shows up to 10,000 joined rows within the preview budget."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::OpenStudio;
    use crate::data_file_tabs::DataFileTabs;
    use crate::file_window::{FileWindow, Tab};
    use gpui::TestAppContext;
    use gpui_kit::WindowOptions;
    use std::path::Path;

    #[gpui::test]
    fn connects_open_files_and_reopens_saved_relationships(cx: &mut TestAppContext) {
        let (window, files) = crate::test_support::open_test_window(cx, |cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| FileWindow::new(window, cx))
            })
        });
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
        for name in ["orders.csv", "regions.csv"] {
            cx.update_window(window, |_, window, cx| {
                files.update(cx, |files, cx| {
                    files.open_data_path(examples.join(name), window, cx)
                });
            })
            .unwrap();
            cx.run_until_parked();
        }
        let panel = cx
            .update_window(window, |_, window, cx| {
                files.update(cx, |files, cx| {
                    files.activate(0, window, cx);
                    files.open_studio(&OpenStudio, window, cx);
                    let Tab::Studio(panel) = &files.tabs()[2] else {
                        panic!("expected Studio")
                    };
                    panel.clone()
                })
            })
            .unwrap();
        cx.update(|cx| panel.update(cx, |_, cx| cx.emit(SourceRequest::Edit)));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |studio, cx| {
                assert_eq!(studio.model.available.len(), 1);
                let draft = studio.model.draft.as_ref().unwrap();
                assert_eq!((draft.left, draft.right), (Some(1), Some(0)));
                let key = |right, index| Key {
                    right,
                    index,
                    name: "region".into(),
                };
                studio.connect_key(key(true, 0), Some(&key(false, 1)), cx);
                studio.apply_draft(cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |studio, cx| {
                assert_eq!(studio.model.links.len(), 1);
                assert_eq!(studio.set().rows(), 6);
                assert_eq!(studio.columns()[5], "market");
                studio.apply_links(Vec::new(), false, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(panel.read(cx).columns().len(), 4);
            assert!(!panel.read(cx).model.joined());
        });
        let saved =
            std::env::temp_dir().join(format!("market-{}.kuery.json", crate::project::new_id()));
        for path in [examples.join("markets.kuery.json"), saved.clone()] {
            cx.update(|cx| panel.update(cx, |_, cx| cx.emit(SourceRequest::Open)));
            cx.run_until_parked();
            cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
            cx.run_until_parked();
            cx.update(|cx| {
                let studio = panel.read(cx);
                assert_eq!(
                    studio.view_path.as_ref(),
                    Some(&path),
                    "{:?}",
                    studio.view_notice
                );
                let chart = studio.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(chart.rows, 5);
                assert_eq!(chart.cells[0][0].as_ref().unwrap().value, Some(180.));
                assert_eq!(chart.cells[1][0].as_ref().unwrap().value, Some(340.));
            });
            if path != saved {
                cx.update(|cx| panel.update(cx, |studio, cx| studio.save_view(cx)));
                cx.simulate_new_path_selection(|_| Some(saved.clone()));
                cx.run_until_parked();
                assert!(
                    !std::fs::read_to_string(&saved)
                        .unwrap()
                        .contains("site/public")
                );
            }
        }
        cx.update(|cx| panel.update(cx, |_, cx| cx.emit(SourceRequest::Refresh)));
        cx.run_until_parked();
        cx.update(|cx| {
            let studio = panel.read(cx);
            assert!(studio.view_notice.is_none());
            assert_eq!(studio.model.links.len(), 1);
            assert_eq!(studio.output.as_ref().unwrap().as_ref().unwrap().rows, 5);
        });
        std::fs::remove_file(saved).unwrap();
    }
}
