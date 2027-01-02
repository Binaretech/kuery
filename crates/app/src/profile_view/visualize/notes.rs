//! What a chart says about its data: the groups it brings out, the lines that
//! measure it, and the words around it.
use super::*;
use gpui_kit::component::input::Textarea;

/// The marks of a chart out of its highlight, next to the others.
pub(super) const QUIET: f32 = 0.25;
const MAX_NOTE: usize = 1000;
const MAX_ENTRIES: usize = 20;

/// A value to reach, and its name.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Target {
    pub value: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

/// A few words on one group, by the name it has in the chart.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Annotation {
    pub at: String,
    pub text: String,
}

fn off(on: &bool) -> bool {
    !on
}

/// Saved with its chart. Older releases ignore it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Notes {
    /// Mark the average of the values with a line.
    #[serde(default, skip_serializing_if = "off")]
    pub average: bool,
    /// Draw the straight line closest to the values.
    #[serde(default, skip_serializing_if = "off")]
    pub trend: bool,
    /// Write the value of every mark that has room.
    #[serde(default, skip_serializing_if = "off")]
    pub values: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    /// Groups or values of the split, by name. The others step back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlight: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<Annotation>,
    /// Under the title, or all there is in a text card.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// A line across a chart at one value.
pub(super) struct Line {
    pub value: f64,
    pub text: String,
    pub tone: u32,
}

impl Notes {
    /// Within the sizes saved views keep, whoever wrote it.
    pub fn cleaned(mut self) -> Self {
        self.note = self.note.trim().chars().take(MAX_NOTE).collect();
        self.target = self.target.filter(|target| target.value.is_finite());
        if let Some(target) = &mut self.target {
            target.label = clean(&target.label);
        }
        self.highlight.truncate(MAX_ENTRIES);
        self.annotations.truncate(MAX_ENTRIES);
        for annotation in &mut self.annotations {
            annotation.text = clean(&annotation.text);
        }
        self.annotations.retain(|a| !a.text.is_empty());
        self
    }

    /// The lines a chart of this shape draws over its values.
    pub fn lines(&self, pivot: &Pivot, shape: Shape) -> Vec<Line> {
        let average = self.average.then(|| average(shape, pivot)).flatten();
        let average = average.map(|value| Line {
            value,
            text: format!("Average {}", short_value(pivot, 0, value)),
            tone: theme::AMBER,
        });
        let target = self.target.as_ref().filter(|_| shape.targets());
        let target = target.map(|target| {
            let name = match target.label.as_str() {
                "" => "Target",
                label => label,
            };
            let value = if shape == Shape::StackedPercent {
                formatted(target.value, true)
            } else {
                short_value(pivot, 0, target.value)
            };
            Line {
                value: target.value,
                text: format!("{name} {value}"),
                tone: theme::GREEN,
            }
        });
        average.into_iter().chain(target).collect()
    }

    /// Where the trend of one value per group starts and ends.
    pub fn trend(&self, pivot: &Pivot, shape: Shape) -> Option<(f64, f64)> {
        if !self.trend || !shape.trends() || pivot.cells[0].len() != 1 {
            return None;
        }
        let points: Vec<_> = pivot
            .cells
            .iter()
            .enumerate()
            .filter_map(|(r, row)| Some((r as f64, row[0].as_ref()?.value?)))
            .collect();
        let (slope, start) = fit(&points)?;
        Some((start, start + slope * (pivot.cells.len() - 1) as f64))
    }

    /// The annotations of the groups in `names`, by their place.
    pub fn placed<'a>(&'a self, names: &[String]) -> Vec<(usize, &'a str)> {
        self.annotations
            .iter()
            .filter_map(|a| Some((names.iter().position(|n| *n == a.at)?, a.text.as_str())))
            .collect()
    }
}

/// The slope and start of the straight line closest to `points`.
pub(super) fn fit(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    if points.len() < 2 {
        return None;
    }
    let n = points.len() as f64;
    let x = points.iter().map(|p| p.0 / n).sum::<f64>();
    let y = points.iter().map(|p| p.1 / n).sum::<f64>();
    let spread: f64 = points.iter().map(|p| (p.0 - x) * (p.0 - x)).sum();
    let shared: f64 = points.iter().map(|p| (p.0 - x) * (p.1 - y)).sum();
    let slope = shared / spread;
    let start = y - slope * x;
    (slope.is_finite() && start.is_finite()).then_some((slope, start))
}

/// The groups and splits a chart brings out, found once per drawing.
#[derive(Clone, Copy, Default)]
pub(super) struct Focus {
    groups: [u64; 4],
    splits: u64,
}

impl Focus {
    /// Names the chart does not have bring nothing out, nor push it back.
    pub fn new(names: &[String], pivot: &Pivot) -> Self {
        let mut focus = Self::default();
        if names.is_empty() {
            return focus;
        }
        let bits = focus.groups.len() * 64;
        for (r, group) in pivot.groups.iter().enumerate().take(bits) {
            if names.contains(&caption(group)) {
                focus.groups[r / 64] |= 1 << (r % 64);
            }
        }
        for (k, split) in pivot.series.iter().enumerate().take(64) {
            if names.contains(&caption(split)) {
                focus.splits |= 1 << k;
            }
        }
        focus
    }

    fn has_group(self, r: usize) -> bool {
        let bits = self.groups.get(r / 64).copied().unwrap_or(0);
        (bits >> (r % 64)) & 1 == 1
    }

    fn has_split(self, k: usize) -> bool {
        k < 64 && (self.splits >> k) & 1 == 1
    }

    /// Whether anything is brought out.
    pub fn on(self) -> bool {
        self.splits != 0 || self.groups != [0; 4]
    }

    /// Whether the mark of group `r` and split `k` steps back.
    pub fn quiet(self, r: usize, k: usize) -> bool {
        self.on() && !self.has_group(r) && !self.has_split(k)
    }

    /// Whether the line through every group of split `k` does.
    pub fn quiet_split(self, k: usize) -> bool {
        self.splits != 0 && !self.has_split(k)
    }

    /// Whether all of group `r` does.
    pub fn quiet_group(self, r: usize) -> bool {
        self.splits == 0 && self.on() && !self.has_group(r)
    }
}

/// What the menu of notes asks for: a target, or the words on a group.
pub(super) struct Form {
    /// The group of an annotation; a target has none.
    at: Option<String>,
    value: Entity<InputState>,
    text: Entity<InputState>,
    error: Option<&'static str>,
}

/// Text with the line breaks it was typed with.
pub(super) fn paragraphs(text: &str) -> Div {
    div().children(
        text.lines()
            .map(|line| div().min_h(px(8.)).child(line.to_owned())),
    )
}

impl Studio {
    pub(super) fn notes_of(&self, tile: Option<usize>) -> &Notes {
        match tile {
            Some(i) => &self.dashboard.charts[i].notes,
            None => &self.notes,
        }
    }

    pub(super) fn set_notes(&mut self, notes: Notes) {
        self.pending_note = Some(notes.note.clone());
        self.notes = notes;
        self.note_open = false;
        self.form = None;
    }

    /// The names of the groups and splits in the chart, splits first.
    fn names_in_chart(&self) -> (Vec<String>, Vec<String>) {
        match &self.output {
            Some(Ok(pivot)) => (
                pivot.series.iter().map(caption).collect(),
                pivot.groups.iter().map(caption).collect(),
            ),
            _ => Default::default(),
        }
    }

    fn open_form(&mut self, annotates: bool, window: &mut Window, cx: &mut Context<Self>) {
        let at = if annotates {
            let Some(first) = self.names_in_chart().1.into_iter().next() else {
                return;
            };
            Some(first)
        } else {
            None
        };
        let target = self.notes.target.clone().filter(|_| !annotates);
        let (value, label) = match target {
            Some(target) => (target.value.to_string(), target.label),
            None => Default::default(),
        };
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("100000")
                .default_value(value)
        });
        let text = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if annotates {
                    "What happened here"
                } else {
                    "Target"
                })
                .default_value(label)
        });
        for input in [&value, &text] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_form(window, cx);
                }
            })
            .detach();
        }
        let first = if annotates { &text } else { &value };
        first.update(cx, |input, cx| input.focus(window, cx));
        self.form = Some(Form {
            at,
            value,
            text,
            error: None,
        });
        cx.notify();
    }

    fn apply_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let text = clean(form.text.read(cx).value().as_ref());
        match &form.at {
            Some(_) if text.is_empty() => {
                form.error = Some("Write what to say about it.");
                cx.notify();
                return;
            }
            Some(at) => {
                self.notes.annotations.retain(|a| a.at != *at);
                self.notes.annotations.truncate(MAX_ENTRIES - 1);
                self.notes.annotations.push(Annotation {
                    at: at.clone(),
                    text,
                });
            }
            None => {
                let typed = form.value.read(cx).value().replace([',', ' ', '%'], "");
                let Some(value) = stats::parse_number(&typed) else {
                    form.error = Some("Enter the target as a number.");
                    cx.notify();
                    return;
                };
                self.notes.target = Some(Target { value, label: text });
            }
        }
        self.form = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn toggle_highlight(&mut self, name: &str, cx: &mut Context<Self>) {
        let highlight = &mut self.notes.highlight;
        if let Some(i) = highlight.iter().position(|n| n == name) {
            highlight.remove(i);
        } else if highlight.len() < MAX_ENTRIES {
            highlight.push(name.to_owned());
        }
        cx.notify();
    }

    /// What a chart can add to its marks to make a point.
    pub(super) fn notes_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let shape = self.shape;
        let single = self.measures.len() == 1 && self.spec.is_some_and(|s| s.series.is_none());
        let whole = shape == Shape::Scatter && self.spec.is_some_and(|s| s.series.is_none());
        let notes = self.notes.clone();
        let (splits, groups) = self.names_in_chart();
        let ready = !groups.is_empty();
        let noted = self.note_open || !notes.note.is_empty();
        div().child(
            picker(
                "visual-notes",
                Some((AppIcon::TextType.into(), theme::TEXT_TERTIARY)),
                "Explain".into(),
                notes != Notes::default(),
            )
            .tooltip("Highlight, annotate and measure the chart")
            .dropdown_menu(move |mut menu, window, cx| {
                if shape.highlights() && ready {
                    let (splits, groups) = (splits.clone(), groups.clone());
                    let (weak, chosen) = (weak.clone(), notes.highlight.clone());
                    menu = menu.submenu("Highlight", window, cx, move |menu, _, _| {
                        let mut menu = menu.scrollable(true).max_h(px(360.));
                        let entry = |name: &String| {
                            let picked = name.clone();
                            item(name.clone(), &weak, move |this, _, cx| {
                                this.toggle_highlight(&picked, cx)
                            })
                            .checked(chosen.contains(name))
                        };
                        for name in &splits {
                            menu = menu.item(entry(name));
                        }
                        if !splits.is_empty() {
                            menu = menu.separator();
                        }
                        for name in &groups {
                            menu = menu.item(entry(name));
                        }
                        menu
                    });
                }
                if shape.annotates() && ready {
                    menu = menu.item(item("Annotation…", &weak, |this, window, cx| {
                        this.open_form(true, window, cx)
                    }));
                }
                if shape.targets() {
                    menu = menu.item(item("Target line…", &weak, |this, window, cx| {
                        this.open_form(false, window, cx)
                    }));
                }
                if shape.averages() && single {
                    menu = menu.item(
                        item("Average line", &weak, |this, _, cx| {
                            this.notes.average = !this.notes.average;
                            cx.notify();
                        })
                        .checked(notes.average),
                    );
                }
                if shape.trends() && single || whole {
                    menu = menu.item(
                        item("Trend line", &weak, |this, _, cx| {
                            this.notes.trend = !this.notes.trend;
                            cx.notify();
                        })
                        .checked(notes.trend),
                    );
                }
                if shape.annotates() {
                    menu = menu.item(
                        item("Value labels", &weak, |this, _, cx| {
                            this.notes.values = !this.notes.values;
                            cx.notify();
                        })
                        .checked(notes.values),
                    );
                }
                menu.item(
                    item("Note under the title", &weak, |this, window, cx| {
                        this.note_open = true;
                        this.note_input
                            .update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    })
                    .checked(noted),
                )
            }),
        )
    }

    pub(super) fn note_field(&self, label: &'static str) -> impl IntoElement {
        div()
            .w_full()
            .max_w(px(640.))
            .child(Textarea::new(&self.note_input).aria_label(label))
    }

    /// Whether the editor has a line for the note, and one for the rest.
    pub(super) fn notes_shown(&self) -> (bool, bool) {
        let notes = &self.notes;
        let marks = self.form.is_some()
            || notes.target.is_some()
            || !notes.annotations.is_empty()
            || !notes.highlight.is_empty();
        (self.note_open || !notes.note.is_empty(), marks)
    }

    /// The target, annotations and highlights, each to take away.
    pub(super) fn notes_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(form) = &self.form {
            return self.notes_form(form, cx).into_any_element();
        }
        let notes = &self.notes;
        let mut chips: Vec<(String, Notes)> = Vec::new();
        if let Some(target) = &notes.target {
            let name = match target.label.as_str() {
                "" => "Target",
                label => label,
            };
            chips.push((
                format!("{name}: {}", number(target.value)),
                Notes {
                    target: None,
                    ..notes.clone()
                },
            ));
        }
        for i in 0..notes.annotations.len() {
            let mut without = notes.clone();
            let Annotation { at, text } = without.annotations.remove(i);
            chips.push((format!("{at}: {text}"), without));
        }
        for i in 0..notes.highlight.len() {
            let mut without = notes.clone();
            let name = without.highlight.remove(i);
            chips.push((format!("Highlight: {name}"), without));
        }
        option_row()
            .children(chips.into_iter().enumerate().map(|(n, (label, without))| {
                let tip = label.clone();
                h_flex()
                    .rounded_md()
                    .bg(color(theme::CONTROL))
                    .child(
                        div()
                            .id(("note", n))
                            .px_2()
                            .py_1()
                            .max_w(px(230.))
                            .truncate()
                            .child(label)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                    )
                    .child(
                        chrome::pill_button(("remove-note", n), "×", false)
                            .aria_label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.notes = without.clone();
                                cx.notify();
                            })),
                    )
            }))
            .into_any_element()
    }

    fn notes_form(&self, form: &Form, cx: &mut Context<Self>) -> impl IntoElement {
        let row = match &form.at {
            Some(at) => {
                let weak = cx.entity().downgrade();
                let groups = self.names_in_chart().1;
                let current = at.clone();
                option_row()
                    .child(
                        picker("annotated-group", None, at.clone().into(), true).dropdown_menu(
                            move |menu, _, _| {
                                let mut menu = menu.scrollable(true).max_h(px(360.));
                                for name in &groups {
                                    let picked = name.clone();
                                    menu = menu.item(
                                        item(name.clone(), &weak, move |this, _, cx| {
                                            if let Some(form) = &mut this.form {
                                                form.at = Some(picked.clone());
                                                cx.notify();
                                            }
                                        })
                                        .checked(*name == current),
                                    );
                                }
                                menu
                            },
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(205.))
                            .child(Input::new(&form.text).small()),
                    )
            }
            None => option_row()
                .child(div().w(px(140.)).child(Input::new(&form.value).small()))
                .child(div().w(px(200.)).child(Input::new(&form.text).small())),
        };
        v_flex()
            .gap_2()
            .w_full()
            .child(
                row.child(
                    chrome::pill_button("note-apply", "Apply", true)
                        .on_click(cx.listener(|this, _, window, cx| this.apply_form(window, cx))),
                )
                .child(
                    chrome::pill_button("note-cancel", "Cancel", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.form = None;
                            window.focus(&this.focus, cx);
                            cx.notify();
                        },
                    )),
                ),
            )
            .children(
                form.error
                    .map(|error| div().text_color(color(theme::AMBER)).child(error)),
            )
    }

    /// A card with words and no data.
    pub(super) fn text_card(&self, tile: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let panel = self.plot_panel(tile, "Text".to_owned(), cx);
        match tile {
            None => panel
                .flex_1()
                .child(self.note_field("Text of the card"))
                .child(charts::footnote(
                    "Say what the charts around it show, or what to do about it.",
                ))
                .into_any_element(),
            Some(i) => panel
                .child(
                    paragraphs(&self.dashboard.charts[i].notes.note)
                        .pb_2()
                        .text_size(px(14.))
                        .text_color(color(theme::TEXT)),
                )
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{grid, open_studio};
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn a_highlight_quiets_the_others_and_ignores_unknown_names() {
        let mut pivot = grid(&[&[1., 2.], &[3., 4.]]);
        let focus = Focus::new(&["g1".into()], &pivot);
        assert!(focus.quiet(0, 0) && !focus.quiet(1, 0));
        assert!(focus.quiet_group(0) && !focus.quiet_split(0));
        pivot.measures.truncate(1);
        pivot.series = ["x", "y"].map(|v| Match::Value(v.into())).to_vec();
        let focus = Focus::new(&["y".into()], &pivot);
        assert!(focus.quiet(0, 0) && !focus.quiet(0, 1));
        assert!(focus.quiet_split(0) && !focus.quiet_split(1));
        let focus = Focus::new(&["gone".into()], &pivot);
        assert!(!focus.on() && !focus.quiet(0, 0));
    }

    #[test]
    fn a_trend_line_fits_the_values_there_are() {
        assert_eq!(fit(&[(0., 1.), (1., 3.), (2., 5.)]), Some((2., 1.)));
        assert_eq!(fit(&[(1., 1.), (1., 3.)]), None);
        let mut pivot = grid(&[&[1.], &[9.], &[5.]]);
        pivot.cells[1][0] = None;
        let notes = Notes {
            trend: true,
            ..Default::default()
        };
        let (from, to) = notes.trend(&pivot, Shape::Lines).unwrap();
        assert!((from - 1.).abs() < 1e-9 && (to - 5.).abs() < 1e-9);
        assert_eq!(notes.trend(&pivot, Shape::Treemap), None);
    }

    #[test]
    fn a_scale_reaches_its_target() {
        let pivot = grid(&[&[10.], &[20.]]);
        let notes = Notes {
            target: Some(Target {
                value: 90.,
                label: "Plan".into(),
            }),
            ..Default::default()
        };
        let lines = notes.lines(&pivot, Shape::Bars);
        assert_eq!(lines[0].text, "Plan 90");
        let mut frame = Frame::new(&pivot, Shape::Bars).unwrap();
        frame.left.include(90.);
        assert_eq!((frame.left.low, frame.left.high), (0., 100.));
        assert!(notes.lines(&pivot, Shape::Donut).is_empty());
    }

    #[gpui::test]
    fn notes_draw_and_come_back_with_the_view(cx: &mut TestAppContext) {
        let (window, panel, _source) = open_studio(cx);
        cx.run_until_parked();
        let notes = Notes {
            average: true,
            trend: true,
            values: true,
            target: Some(Target {
                value: 10.,
                label: String::new(),
            }),
            highlight: vec!["2026-01".into()],
            annotations: vec![Annotation {
                at: "2026-02".into(),
                text: "The launch".into(),
            }],
            note: "Sales doubled.\nWhy?".into(),
        };
        for shape in [Shape::Lines, Shape::Horizontal, Shape::Scatter, Shape::Text] {
            cx.update(|cx| {
                panel.update(cx, |panel, cx| {
                    panel.set_shape(shape, cx);
                    panel.set_notes(notes.clone());
                })
            });
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
        }
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.copy_view(cx);
                panel.set_notes(Notes::default());
                panel.paste_view(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let panel = panel.read(cx);
            assert!(panel.shape == Shape::Text);
            assert_eq!(panel.notes, notes);
        });
    }
}
