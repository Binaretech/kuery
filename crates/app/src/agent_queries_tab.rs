//! Agent Queries: what agents run on this window's databases, live ones
//! first, with how long each has taken and a way to cancel it.

use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div, px,
};

use crate::agent_queries::{AgentQueries, AgentQuery, State};
use crate::chrome::{self, Pane as _, Pressable as _};
use crate::query_tab::QueryTab;
use crate::theme::{self, color};
use crate::ui::{format_duration, thousands};

/// How often the elapsed times move.
const TICK: Duration = Duration::from_millis(100);

/// Running for longer than this stands out.
const LONG: Duration = Duration::from_secs(5);

pub enum AgentQueriesEvent {
    /// Open an execution's SQL in a query tab, without running it.
    OpenQuery {
        connection: SharedString,
        sql: SharedString,
    },
    /// Show the tab that runs an approved write.
    ShowWrite(WeakEntity<QueryTab>),
}

pub struct AgentQueriesTab {
    queries: Entity<AgentQueries>,
    selected: Option<u64>,
    /// While anything is live.
    tick: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl EventEmitter<AgentQueriesEvent> for AgentQueriesTab {}

/// `3.4 s`, `2 min`.
fn elapsed(query: &AgentQuery) -> String {
    match query.elapsed() {
        None => String::new(),
        Some(time) if time >= Duration::from_secs(60) => {
            kuery_core::activity::duration(time.as_secs_f64())
        }
        // Hundredths would only flicker.
        Some(time) if query.is_live() => format!("{:.1} s", time.as_secs_f64()),
        Some(time) => format_duration(time),
    }
}

fn is_long(query: &AgentQuery) -> bool {
    query.is_live() && query.elapsed().is_some_and(|time| time > LONG)
}

fn tone(query: &AgentQuery) -> u32 {
    match query.state() {
        State::Failed | State::TimedOut => theme::RED,
        State::Approval | State::Cancelling => theme::AMBER,
        State::Running if is_long(query) => theme::AMBER,
        State::Running => theme::GREEN,
        State::Queued => theme::ACCENT,
        State::Done | State::Cancelled => theme::TEXT_QUIET,
    }
}

impl AgentQueriesTab {
    pub fn new(queries: Entity<AgentQueries>, cx: &mut Context<Self>) -> Self {
        cx.observe(&queries, |this, _, cx| {
            this.tick(cx);
            cx.notify();
        })
        .detach();
        let mut this = Self {
            queries,
            selected: None,
            tick: None,
            focus_handle: cx.focus_handle(),
        };
        this.tick(cx);
        this
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.queries.read(cx).live().is_empty() {
            self.tick = None;
        } else if self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    pub fn status(&self, cx: &App) -> String {
        let queries = self.queries.read(cx);
        let count = |state| {
            let live = queries.live().iter();
            live.filter(|query| query.state() == state).count()
        };
        let queued = count(State::Queued);
        let running = queries.running() - queued;
        let waiting = count(State::Approval);
        let mut parts = Vec::new();
        if running > 0 {
            parts.push(format!("{running} running"));
        }
        if queued > 0 {
            parts.push(format!("{queued} queued"));
        }
        if waiting > 0 {
            parts.push(format!("{waiting} waiting for approval"));
        }
        parts.push(format!("{} finished", queries.finished().len()));
        parts.join(" · ")
    }

    fn cancel(&self, id: u64, cx: &mut Context<Self>) {
        self.queries
            .update(cx, |queries, cx| queries.cancel(id, cx));
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let any = self
            .queries
            .read(cx)
            .live()
            .iter()
            .any(AgentQuery::can_cancel);
        h_flex()
            .h(px(44.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .bg(color(theme::TOOLBAR))
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(
                Icon::new(gpui_kit::assets::IconName::Sparkles)
                    .size(px(14.))
                    .text_color(color(theme::TEXT_TERTIARY)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Agent Queries"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(self.status(cx)),
            )
            .child(div().flex_1())
            .when(any, |bar| {
                bar.child(
                    action("agent-queries-cancel-all", "Cancel All", theme::AMBER).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.queries
                                .update(cx, |queries, cx| queries.cancel_all(cx))
                        }),
                    ),
                )
            })
    }

    fn render_row(&self, query: &AgentQuery, cx: &Context<Self>) -> AnyElement {
        let id = query.id;
        let selected = self.selected == Some(id);
        let mono = cx.theme().mono_font_family.clone();
        let tone = tone(query);
        let long = is_long(query);
        let cell = |width: f32| {
            div()
                .w(px(width))
                .flex_shrink_0()
                .truncate()
                .text_color(color(theme::TEXT_SECONDARY))
        };
        h_flex()
            .id(("agent-query", id))
            .pressable(query.preview.clone())
            .h(px(30.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .text_size(px(12.))
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .when(selected, |row| row.bg(color(theme::ACTIVE_STRONG)))
            .when(!selected, |row| row.hover(|s| s.bg(color(theme::ACTIVE))))
            .child(
                h_flex()
                    .w(px(136.))
                    .flex_shrink_0()
                    .gap(px(6.))
                    .child(chrome::dot(tone))
                    .child(
                        div()
                            .truncate()
                            .text_color(color(theme::TEXT))
                            .child(query.state().label()),
                    )
                    .when(long, |cell| {
                        cell.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(theme::AMBER))
                                .child("long"),
                        )
                    }),
            )
            .child(
                cell(56.)
                    .when(long, |cell| cell.text_color(color(theme::AMBER)))
                    .child(elapsed(query)),
            )
            .child(cell(36.).children(query.rows().map(thousands)))
            .child(cell(84.).child(query.agent.clone()))
            .child(
                h_flex()
                    .w(px(90.))
                    .flex_shrink_0()
                    .gap(px(6.))
                    .child(chrome::dot(query.environment.color()))
                    .child(
                        div()
                            .truncate()
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(query.connection.clone()),
                    ),
            )
            .child(cell(116.).font_family(mono.clone()).child(query.tool))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono)
                    .text_color(color(theme::TEXT_SECONDARY))
                    .child(query.preview.clone()),
            )
            .child(
                // Kept when there is nothing to cancel, so the SQL stays put.
                div()
                    .w(px(56.))
                    .flex_shrink_0()
                    .when(query.can_cancel(), |cell| {
                        cell.child(
                            chrome::pill_button(("agent-query-cancel", id), "Cancel", false)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.cancel(id, cx);
                                })),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = (this.selected != Some(id)).then_some(id);
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_rows(&self, cx: &Context<Self>) -> AnyElement {
        let queries = self.queries.read(cx);
        // The newest first among the live ones too.
        let rows: Vec<_> = queries
            .live()
            .iter()
            .rev()
            .chain(queries.finished())
            .map(|query| self.render_row(query, cx))
            .collect();
        if rows.is_empty() {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(color(theme::TEXT_TERTIARY))
                .child("No agent has used a database in this window yet")
                .into_any_element();
        }
        let heading =
            |width: f32, label: &'static str| div().w(px(width)).flex_shrink_0().child(label);
        let header = h_flex()
            .h(px(26.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .text_size(px(11.))
            .text_color(color(theme::TEXT_QUIET))
            .border_b_1()
            .border_color(color(theme::HAIRLINE))
            .child(heading(136., "STATE"))
            .child(heading(56., "ELAPSED"))
            .child(heading(36., "ROWS"))
            .child(heading(84., "AGENT"))
            .child(heading(90., "CONNECTION"))
            .child(heading(116., "TOOL"))
            .child(div().flex_1().child("SQL"))
            .child(heading(56., ""));
        v_flex()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(
                v_flex()
                    .id("agent-query-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element()
    }

    /// The selected execution in full, and what can be done with it.
    fn render_details(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let id = self.selected?;
        let query = self.queries.read(cx).get(id)?;
        let mut facts = vec![
            query.agent.to_string(),
            query.tool.to_string(),
            format!(
                "{} ({})",
                query.connection,
                query.environment.label().to_lowercase()
            ),
            query.engine.to_string(),
            format!("asked {}", crate::history::ago(query.at)),
        ];
        facts.extend(query.detail.as_ref().map(ToString::to_string));
        let tab = query.tab.clone().filter(|tab| tab.upgrade().is_some());
        let details = v_flex()
            .flex_shrink_0()
            .max_h(px(220.))
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(color(theme::HAIRLINE))
            .bg(color(theme::TOOLBAR))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(color(theme::TEXT_SECONDARY))
                            .child(facts.join(" · ")),
                    )
                    .children(query.sql.clone().map(|sql| {
                        action("agent-query-copy", "Copy SQL", theme::TEXT_SECONDARY).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(sql.to_string()))
                            },
                        )
                    }))
                    .children(query.sql.clone().map(|sql| {
                        let connection = query.connection.clone();
                        action(
                            "agent-query-open",
                            "Open in Query Tab",
                            theme::TEXT_SECONDARY,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(AgentQueriesEvent::OpenQuery {
                                connection: connection.clone(),
                                sql: sql.clone(),
                            })
                        }))
                    }))
                    .children(tab.map(|tab| {
                        action("agent-query-write", "Show Write Tab", theme::ACCENT).on_click(
                            cx.listener(move |_, _, _, cx| {
                                cx.emit(AgentQueriesEvent::ShowWrite(tab.clone()))
                            }),
                        )
                    }))
                    .when(query.can_cancel(), |bar| {
                        bar.child(
                            action("agent-query-stop", "Cancel", theme::AMBER)
                                .on_click(cx.listener(move |this, _, _, cx| this.cancel(id, cx))),
                        )
                    }),
            )
            .child(
                div()
                    .id("agent-query-sql")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.))
                    .text_color(color(theme::TEXT))
                    .child(match &query.sql {
                        Some(sql) => sql.clone(),
                        None => "Reads the catalog: Kuery chooses the statements".into(),
                    }),
            );
        Some(details.into_any_element())
    }
}

fn action(id: &'static str, label: &'static str, tone: u32) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .pressable(label)
        .h(px(26.))
        .px_2()
        .flex_shrink_0()
        .flex()
        .items_center()
        .rounded(px(6.))
        .text_size(px(12.))
        .text_color(color(tone))
        .border_1()
        .border_color(color(theme::CONTROL_BORDER))
        .hover(|s| s.bg(color(theme::ACTIVE)))
        .child(label)
}

impl Focusable for AgentQueriesTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AgentQueriesTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(color(theme::GROUND))
            .pane(&self.focus_handle)
            .child(self.render_toolbar(cx))
            .child(self.render_rows(cx))
            .children(self.render_details(cx))
            .child(
                h_flex()
                    .h(px(28.))
                    .flex_shrink_0()
                    .px_3()
                    .border_t_1()
                    .border_color(color(theme::HAIRLINE))
                    .text_size(px(12.))
                    .text_color(color(theme::TEXT_TERTIARY))
                    .child(
                        "Elapsed time and rows received, as Kuery sees them. \
                         Not the server's CPU or memory.",
                    ),
            )
    }
}
