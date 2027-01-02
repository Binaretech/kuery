//! Each measure has its own aggregation or a named arithmetic expression.
use super::*;

pub(super) struct Editor {
    slot: Option<usize>,
    name: Entity<InputState>,
    expression: Entity<InputState>,
    error: Option<&'static str>,
    /// Only names the measure, which keeps its field.
    naming: bool,
}

impl Studio {
    fn edit_formula(&mut self, slot: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let (name, expression) = match slot.and_then(|i| self.measures.get(i)).map(|m| &m.base) {
            Some(Measure::Formula { name, expression }) => (name.clone(), expression.clone()),
            _ => (String::new(), String::new()),
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Measure name")
                .default_value(name)
        });
        let expression = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("SUM(revenue) / COUNT(*)")
                .default_value(expression)
        });
        name.update(cx, |name, cx| name.focus(window, cx));
        self.formula = Some(Editor {
            slot,
            name,
            expression,
            error: None,
            naming: false,
        });
        cx.notify();
    }

    /// Asks for the name that legends, axes and figures show for a measure.
    fn edit_label(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(metric) = self.measures.get(slot) else {
            return;
        };
        let automatic = readable(&metric.base.label(self.columns()));
        let label = metric.label.clone();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(automatic)
                .default_value(label)
        });
        name.update(cx, |name, cx| name.focus(window, cx));
        cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.apply_formula(window, cx);
            }
        })
        .detach();
        self.formula = Some(Editor {
            slot: Some(slot),
            name,
            expression: cx.new(|cx| InputState::new(window, cx)),
            error: None,
            naming: true,
        });
        cx.notify();
    }

    fn apply_formula(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.formula else { return };
        if editor.naming {
            let label = clean(editor.name.read(cx).value().as_ref());
            if let Some(metric) = editor.slot.and_then(|i| self.measures.get_mut(i)) {
                metric.label = label;
            }
            self.formula = None;
            window.focus(&self.focus, cx);
            self.build_chart(cx);
            return;
        }
        let measure = Measure::Formula {
            name: editor.name.read(cx).value().trim().to_owned(),
            expression: editor.expression.read(cx).value().trim().to_owned(),
        };
        let slot = editor.slot;
        if let Err(error) = measure.validate(self.columns()) {
            self.formula.as_mut().unwrap().error = Some(error);
            cx.notify();
            return;
        }
        if let Some(i) = slot {
            self.measures[i].base = measure;
        } else {
            self.measures.push(measure.into());
        }
        self.formula = None;
        window.focus(&self.focus, cx);
        self.build_chart(cx);
    }

    fn formula_form(&self, editor: &Editor, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().gap_2()
            .child(option_row()
                .child(div().w(px(if editor.naming { 240. } else { 158. }))
                    .child(Input::new(&editor.name).small()))
                .when(!editor.naming, |row| row
                    .child(div().flex_1().min_w(px(205.)).child(Input::new(&editor.expression).small())))
                .child(chrome::pill_button("formula-apply", "Apply", true)
                    .on_click(cx.listener(|this, _, window, cx| this.apply_formula(window, cx))))
                .child(chrome::pill_button("formula-cancel", "Cancel", false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.formula = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))))
            .child(charts::footnote(if editor.naming {
                "The name this value has in the chart. Leave it empty for the field’s own."
            } else {
                "SUM, AVG, MEDIAN, MIN, MAX, COUNT, COUNT(DISTINCT field)  ·  +  -  *  /  ·  Quote field names with spaces."
            }))
            .when_some(editor.error, |form, error| form.child(div().text_color(color(theme::AMBER)).child(error)))
    }

    fn aggregation(
        &self,
        slot: usize,
        i: usize,
        op: Aggregate,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let numeric = self.kind(i).is_numeric();
        div().child(
            picker(("visual-op", slot), None, op.label().into(), true)
                .tooltip("How the rows of a group are combined")
                .dropdown_menu(move |mut menu, _, _| {
                    for agg in Aggregate::ALL {
                        if numeric || agg == Aggregate::Count {
                            menu = menu.item(
                                item(agg.label(), &weak, move |this, _, cx| {
                                    if let Some(Measure::Column(index, operation)) =
                                        this.measures.get_mut(slot).map(|m| &mut m.base)
                                        && *index == i
                                    {
                                        *operation = agg;
                                        this.build_chart(cx);
                                    }
                                })
                                .checked(agg == op),
                            );
                        }
                    }
                    menu
                }),
        )
    }

    fn set_calculation(
        &mut self,
        slot: usize,
        mode: Calculation,
        duplicate: bool,
        cx: &mut Context<Self>,
    ) {
        if self.shape == Shape::Kpi || slot >= self.measures.len() {
            return;
        }
        if duplicate {
            if self.measures.len() >= pivot::MAX_SERIES {
                return;
            }
            let mut copy = self.measures[slot].clone();
            copy.calculation = mode;
            copy.label.clear();
            self.measures.insert(slot + 1, copy);
        } else {
            let metric = &mut self.measures[slot];
            if metric.calculation != mode {
                metric.label.clear();
            }
            metric.calculation = mode;
        }
        self.build_chart(cx);
    }

    fn calculation_picker(
        &self,
        slot: usize,
        selected: Calculation,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let can_duplicate = self.measures.len() < pivot::MAX_SERIES;
        div().child(
            picker(
                ("visual-calculation", slot),
                Some((AppIcon::Chart.into(), theme::TEXT_TERTIARY)),
                selected.label().into(),
                selected != Calculation::Value,
            )
            .tooltip("Show the value as a share, running total, rank or change")
            .dropdown_menu(move |mut menu, _, _| {
                use Calculation::*;
                for mode in [
                    Value,
                    PercentOfTotal,
                    RunningTotal,
                    Rank,
                    Difference,
                    PercentChange,
                ] {
                    let name = match mode {
                        Difference => "Difference from previous",
                        PercentChange => "% change from previous",
                        Rank => "Rank (highest first)",
                        _ => mode.label(),
                    };
                    menu = menu.item(
                        item(name, &weak, move |this, _, cx| {
                            this.set_calculation(slot, mode, false, cx)
                        })
                        .checked(mode == selected),
                    );
                }
                if can_duplicate {
                    menu = menu.separator().item(item(
                        "Duplicate measure",
                        &weak,
                        move |this, _, cx| this.set_calculation(slot, selected, true, cx),
                    ));
                }
                menu
            }),
        )
    }

    pub(super) fn measure_controls(&self, spec: Spec, cx: &mut Context<Self>) -> AnyElement {
        if let Some(editor) = &self.formula {
            return self.formula_form(editor, cx).into_any_element();
        }
        let controls = option_row()
            .items_center()
            .children(self.measures.iter().enumerate().map(|(slot, metric)| {
                let measure = &metric.base;
                // One measure reads as one unit: field, aggregate, calculation.
                let row = h_flex()
                    .items_center()
                    .gap(px(4.))
                    .p(px(3.))
                    .rounded(px(10.))
                    .bg(color(theme::GROUND))
                    .border_1()
                    .border_color(color(theme::HAIRLINE));
                let row = match measure {
                    Measure::Formula { name, expression } => {
                        let tip = expression.clone();
                        row.child(
                            Button::new(("formula", slot))
                                .ghost()
                                .compact()
                                .h(px(30.))
                                .rounded(px(7.))
                                .bg(color(theme::CONTROL))
                                .border_1()
                                .border_color(color(theme::CONTROL_BORDER))
                                .child(
                                    div()
                                        .max_w(px(210.))
                                        .truncate()
                                        .child(format!("ƒx  {name}")),
                                )
                                .tooltip(tip)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_formula(Some(slot), window, cx)
                                })),
                        )
                    }
                    Measure::Column(i, op) => row
                        .child(self.shelf(Shelf::Measure(slot), spec, cx))
                        .child(self.aggregation(slot, *i, *op, cx)),
                    Measure::Rows => row.child(self.shelf(Shelf::Measure(slot), spec, cx)),
                };
                row.when(
                    !matches!(self.shape, Shape::Kpi | Shape::Histogram | Shape::BoxPlot),
                    |row| row.child(self.calculation_picker(slot, metric.calculation, cx)),
                )
                // A formula has a name of its own.
                .when(!matches!(measure, Measure::Formula { .. }), |row| {
                    let tip = match metric.label.as_str() {
                        "" => "Name this value".to_owned(),
                        label => format!("Named “{label}”"),
                    };
                    row.child(
                        chrome::icon_button(("name-measure", slot), AppIcon::Pencil, tip, true)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_label(slot, window, cx)
                            })),
                    )
                })
                .when(
                    self.measures.len() > 1 || matches!(measure, Measure::Formula { .. }),
                    |row| {
                        row.child(
                            chrome::icon_button(
                                ("remove-measure", slot),
                                IconName::Close,
                                "Remove measure",
                                true,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.measures.remove(slot);
                                    if this.measures.is_empty() {
                                        this.measures.push(Measure::Rows.into());
                                    }
                                    this.build_chart(cx);
                                },
                            )),
                        )
                    },
                )
            }))
            .when(self.measures.len() < pivot::MAX_SERIES, |row| {
                row.child(self.shelf(Shelf::Measure(self.measures.len()), spec, cx))
                    .child(
                        toggle("new-formula", "ƒx Calculated field", false).on_click(
                            cx.listener(|this, _, window, cx| this.edit_formula(None, window, cx)),
                        ),
                    )
            });
        let calculated = self
            .measures
            .iter()
            .any(|m| m.calculation != Calculation::Value);
        let hint = if self.shape == Shape::Kpi {
            "KPI uses the original measures. Switch back to a grouped chart for table calculations."
        } else if spec.series.is_some() {
            "Calculated after filtering, in group order within each split."
        } else {
            "Calculated after filtering, in group order."
        };
        v_flex()
            .gap_1()
            .child(controls)
            .when(calculated, |body| body.child(charts::footnote(hint)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn duplicate_and_recalculate_one_measure(cx: &mut TestAppContext) {
        let (window, panel, _source) = super::super::tests::open_studio(cx);
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                studio.shape = Shape::Pivot;
                studio.assign(Shelf::Group, Some(1), cx);
                studio.assign(Shelf::Measure(0), Some(2), cx);
                studio.set_calculation(0, Calculation::Value, true, cx);
                studio.set_calculation(1, Calculation::RunningTotal, false, cx);
            })
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            panel.update(cx, |studio, cx| {
                let pivot = studio.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.cells[1][0].as_ref().unwrap().value, Some(12.));
                assert_eq!(pivot.cells[1][1].as_ref().unwrap().value, Some(7.));
                studio.copy_view(cx);
                studio.set_calculation(1, Calculation::Rank, false, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            panel.update(cx, |studio, cx| {
                let pivot = studio.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.cells[1][1].as_ref().unwrap().value, Some(1.));
                studio.paste_view(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let studio = panel.read(cx);
            assert_eq!(studio.measures[1].calculation, Calculation::RunningTotal);
            let mut chart = studio.chart();
            chart.shape = Shape::Kpi;
            let kpi = chart.build(studio.set(), &[]).unwrap();
            assert_eq!(kpi.calculations, [Calculation::Value; 2]);
            assert_eq!(kpi.cells[0][1].as_ref().unwrap().value, Some(7.));
        });
    }

    #[gpui::test]
    fn a_named_value_keeps_its_name_until_its_field_changes(cx: &mut TestAppContext) {
        let (window, panel, _source) = super::super::tests::open_studio(cx);
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.assign(Shelf::Measure(0), Some(2), cx);
                panel.edit_label(0, window, cx);
                let editor = panel.formula.as_ref().unwrap();
                editor
                    .name
                    .update(cx, |input, cx| input.set_value(" Revenue ", window, cx));
            });
            window.draw(cx).clear(cx);
            panel.update(cx, |panel, cx| panel.apply_formula(window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                let pivot = panel.output.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(pivot.measures, ["Revenue"]);
                panel.assign(Shelf::Measure(0), Some(2), cx);
                assert_eq!(panel.measures[0].label, "Revenue");
                // A rank is not the revenue.
                panel.set_calculation(0, Calculation::Rank, true, cx);
                assert_eq!(panel.measures[1].label, "");
                panel.assign(Shelf::Measure(0), None, cx);
                assert_eq!(panel.measures[0].label, "");
            })
        });
    }

    #[gpui::test]
    fn edits_calculated_measures_beside_other_values(cx: &mut TestAppContext) {
        let (window, panel, _source) = super::super::tests::open_studio(cx);
        cx.update_window(window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.assign(Shelf::Measure(0), Some(2), cx);
                panel.assign(Shelf::Measure(1), None, cx);
                panel.assign(Shelf::Series, Some(0), cx);
                panel.edit_formula(None, window, cx);
                let editor = panel.formula.as_ref().unwrap();
                editor
                    .name
                    .update(cx, |input, cx| input.set_value("Mean", window, cx));
                editor
                    .expression
                    .update(cx, |input, cx| input.set_value("SUM(bad)", window, cx));
                panel.apply_formula(window, cx);
                assert!(panel.formula.as_ref().unwrap().error.is_some());
                assert_eq!(panel.measures.len(), 2);
            });
            window.draw(cx).clear(cx);
            panel.update(cx, |panel, cx| {
                let editor = panel.formula.as_ref().unwrap();
                editor.expression.update(cx, |input, cx| {
                    input.set_value("SUM(amount) / COUNT(*)", window, cx)
                });
                panel.apply_formula(window, cx);
                assert!(panel.formula.is_none());
            });
        })
        .unwrap();
        cx.run_until_parked();
        for shape in [
            Shape::Bars,
            Shape::Lines,
            Shape::Stacked,
            Shape::Area,
            Shape::Pivot,
        ] {
            cx.update_window(window, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    let pivot = panel.output.as_ref().unwrap().as_ref().unwrap();
                    assert_eq!(pivot.rows, 3);
                    assert_eq!(pivot.cells[0].len(), 6);
                    assert_eq!(pivot.cells[0][5].as_ref().unwrap().value, Some(-2.5));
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
                panel.edit_formula(Some(2), window, cx);
                let editor = panel.formula.as_ref().unwrap();
                editor
                    .expression
                    .update(cx, |input, cx| input.set_value("MAX(amount)", window, cx));
                panel.apply_formula(window, cx);
                assert_eq!(panel.measures.len(), 3);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let pivot = panel.read(cx).output.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(pivot.cells[0][5].as_ref().unwrap().value, Some(3.));
        });
    }
}
