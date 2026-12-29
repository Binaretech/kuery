//! Dashboards of the project: several queries, on one connection or more.
use super::*;
use crate::mcp::{Answer, Operation, Operation::*};
use kuery_core::session::{RunOptions, collect};

struct Shop {
    dir: PathBuf,
    window: AnyWindowHandle,
    workspace: Entity<WorkspaceView>,
    /// Two servers: `local` has the orders, `crm` the customers.
    dbs: [Db; 2],
}

impl Shop {
    async fn open(cx: &mut TestAppContext, name: &str) -> Self {
        let dir = temp_dir(name);
        std::fs::create_dir_all(dir.join("crm")).unwrap();
        let (window, workspace, query) = open_edited_query(cx, &dir, dir.join("query.sql"));
        let local = query.read_with(cx, |tab, _| tab.db().clone());
        let mut crm = db(&dir.join("crm"));
        crm.name = "crm".into();
        for (db, sql) in [
            (
                &local,
                "create table orders (customer integer, state text, amount real)",
            ),
            (
                &local,
                "insert into orders values (1,'paid',10), (1,'open',5), (2,'paid',7), (9,'paid',1)",
            ),
            (
                &crm,
                "create table customers (customer integer, name text, state text)",
            ),
            (
                &crm,
                "insert into customers values (1,'Ana','paid'), (2,'Ben','open')",
            ),
        ] {
            collect(db.session.run_autocommit(sql.into(), RunOptions::default()))
                .await
                .unwrap();
        }
        workspace.update(cx, |view, cx| {
            view.explorer.update(cx, |tree, _| {
                tree.add_test_database(local.clone());
                tree.add_test_database(crm.clone());
            })
        });
        Self {
            dir,
            window,
            workspace,
            dbs: [local, crm],
        }
    }

    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| {
            self.workspace.update(cx, |view, cx| f(view, window, cx))
        })
        .unwrap()
    }

    /// Calls a tool with the first `shared` connections at `level`.
    fn start(
        &self,
        cx: &mut TestAppContext,
        operation: Operation,
        shared: usize,
        level: Level,
    ) -> gpui_kit::Task<Answer> {
        let grants = Grants::new(
            self.dbs[..shared]
                .iter()
                .map(|db| (db.session_key(), level)),
        );
        self.update(cx, |view, window, cx| {
            let sessions = AgentSessions::default();
            view.agent_operation(operation, &"Agent".into(), &grants, &sessions, window, cx)
        })
    }

    async fn run(&self, cx: &mut TestAppContext, operation: Operation) -> Answer {
        self.start(cx, operation, 2, Level::Read).await
    }

    fn studio(&self, cx: &mut TestAppContext) -> Entity<Studio> {
        self.workspace.read_with(cx, |view, _| {
            let Some(Tab::Studio(studio)) = view.tabs.get(view.active) else {
                panic!("no dashboard in front")
            };
            studio.clone()
        })
    }

    fn save(&self, cx: &mut TestAppContext) -> bool {
        let studio = self.studio(cx);
        cx.update_window(self.window, |_, window, cx| {
            studio.update(cx, |studio, cx| studio.save_board(window, cx))
        })
        .unwrap()
    }

    /// Reads the dashboard until every query is ready.
    async fn ready(&self, cx: &mut TestAppContext) -> serde_json::Value {
        for _ in 0..500 {
            cx.run_until_parked();
            if let Ok(state) = self.run(cx, ReadStudio {}).await {
                let queries = state["queries"].as_array().unwrap();
                if queries.iter().all(|query| query["status"] == "ready") {
                    return state;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the queries never finished")
    }

    /// The orders, the customers and their join, on a new dashboard.
    async fn cross(&self, cx: &mut TestAppContext) -> serde_json::Value {
        self.run(cx, add("local", "orders", "select * from orders"))
            .await
            .unwrap();
        self.run(cx, add("crm", "customers", "select * from customers"))
            .await
            .unwrap();
        let crossed = CrossDashboardQueries {
            name: "by name".into(),
            sql: "select c.name, o.state, o.amount from orders o join customers c \
                  on o.customer = c.customer"
                .into(),
        };
        self.run(cx, crossed).await.unwrap()
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn add(connection: &str, name: &str, sql: &str) -> Operation {
    AddDashboardQuery {
        connection: connection.into(),
        name: name.into(),
        sql: sql.into(),
    }
}

/// One chart per query, and a filter that reaches those with its field.
const VIEW: &str = r#"{"title":"Shop","charts":[
    {"query":"orders","chart":"bars","group":{"name":"state"},"period":null,"split":null,
     "measures":[{"type":"column","field":{"name":"amount","occurrence":0},"aggregate":"sum"}]},
    {"query":"by_name","chart":"bars","group":{"name":"name"},"period":null,"split":null,
     "measures":[{"type":"column","field":{"name":"amount","occurrence":0},"aggregate":"sum"}]}
],"filters":[[{"name":"state"},"paid"]]}"#;

async fn show_view(shop: &Shop, cx: &mut TestAppContext) {
    let mut shown = shop.start(cx, ProposeStudioView { view: VIEW.into() }, 2, Level::Read);
    cx.run_until_parked();
    if !cx.has_pending_prompt() {
        panic!("{:?}", shown.await);
    }
    cx.simulate_prompt_answer("Show View");
    for _ in 0..500 {
        cx.run_until_parked();
        if let Some(answer) = futures::FutureExt::now_or_never(&mut shown) {
            assert_eq!(answer.unwrap()["charts"], 2);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the view was never shown");
}

#[gpui::test]
async fn a_dashboard_crosses_two_connections_and_stays_in_the_project(cx: &mut TestAppContext) {
    let shop = Shop::open(cx, "dashboards").await;
    let state = shop.cross(cx).await;
    // The name is made fit for SQL.
    assert_eq!(state["added"]["name"], "by_name");
    let rows = state["added"]["sample"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().any(|row| row[0] == "Ben"));
    let names: Vec<_> = state["queries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|query| query["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["orders", "customers", "by_name"]);

    show_view(&shop, cx).await;
    let studio = shop.studio(cx);
    assert!(studio.read_with(cx, |studio, _| studio.is_dirty()));
    assert!(shop.save(cx));
    assert!(!studio.read_with(cx, |studio, _| studio.is_dirty()));
    let path = studio.read_with(cx, |studio, _| studio.board_path().unwrap().to_owned());
    assert_eq!(
        path.strip_prefix(&shop.dir).unwrap(),
        Path::new(".kuery/dashboards/shop.json")
    );
    // The queries are kept, and none of their rows.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("select * from customers") && text.contains("\"crm\""));
    assert!(!text.contains("Ana") && !text.contains("test.sqlite"));

    // It opens again from its file, and runs its queries by itself.
    let before = shop.update(cx, |view, window, cx| {
        view.close(view.active, window, cx);
        view.tabs.len()
    });
    assert!(!cx.has_pending_prompt());
    shop.update(cx, |view, window, cx| {
        view.open_dashboard(path.clone(), window, cx);
        view.open_dashboard(path.clone(), window, cx);
        assert_eq!(view.tabs.len(), before + 1);
    });
    let state = shop.ready(cx).await;
    assert_eq!(state["view"]["charts"][1]["query"], "by_name");
    assert_eq!(state["view"]["filters"][0][1], "paid");
    let studio = shop.studio(cx);
    studio.read_with(cx, |studio, _| {
        assert_eq!(studio.title(), "Shop");
        assert!(!studio.is_dirty());
        // The filter reaches both charts: Ana's open order is out.
        assert_eq!(
            studio.test_totals(),
            [
                vec![("paid".into(), Some(18.))],
                vec![("Ana".into(), Some(10.)), ("Ben".into(), Some(7.))]
            ]
        );
    });
}

#[gpui::test]
async fn a_restart_brings_a_dashboard_back_without_running_it(cx: &mut TestAppContext) {
    let shop = Shop::open(cx, "dashboard-restart").await;
    shop.cross(cx).await;
    show_view(&shop, cx).await;
    let saved = shop.workspace.read_with(cx, |view, cx| view.session(cx));
    let restored = saved
        .tabs
        .into_iter()
        .find(|tab| matches!(tab, TabState::Dashboard { .. }))
        .unwrap();
    // It was never saved, so closing it asks.
    shop.update(cx, |view, window, cx| view.close(view.active, window, cx));
    cx.run_until_parked();
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    shop.update(cx, |view, window, cx| {
        let state = WorkspaceState {
            tabs: vec![restored],
            ..Default::default()
        };
        view.restore(state, window, cx);
    });
    cx.run_until_parked();
    let studio = shop.studio(cx);
    assert!(studio.read_with(cx, |studio, _| studio.is_dirty()));
    // Nothing ran: there is nothing to draw until the user refreshes.
    assert_eq!(
        studio.read_with(cx, |studio, _| studio.test_totals()),
        [vec![], vec![]]
    );
    cx.update_window(shop.window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    cx.dispatch_action(shop.window, crate::query_tab::RunQuery);
    shop.ready(cx).await;
    let totals = studio.read_with(cx, |studio, _| studio.test_totals());
    assert_eq!(totals[0], [("paid".into(), Some(18.))]);
}

#[gpui::test]
async fn the_agent_reads_a_dashboard_only_with_every_connection_shared(cx: &mut TestAppContext) {
    let shop = Shop::open(cx, "dashboard-grants").await;
    shop.cross(cx).await;
    let crossing = || CrossDashboardQueries {
        name: "all".into(),
        sql: "select * from customers".into(),
    };
    let view = || ProposeStudioView { view: VIEW.into() };
    // `crm` is not shared: neither its rows nor its SQL may leave.
    for operation in [
        ReadStudio {},
        OpenStudio {},
        crossing(),
        view(),
        add("local", "more", "select 1 as n"),
    ] {
        let name = operation.need().0;
        let refused = shop.start(cx, operation, 1, Level::Read).await.unwrap_err();
        assert!(refused.contains("outside"), "{name}: {refused}");
        assert!(!cx.has_pending_prompt(), "{name}");
    }
    let listed = shop.start(cx, ListTabs {}, 1, Level::Read).await.unwrap();
    assert!(!listed.to_string().contains("visualize"), "{listed}");
    let listed = shop.run(cx, ListTabs {}).await.unwrap();
    assert!(listed.to_string().contains("local, crm"), "{listed}");
    for operation in [ReadStudio {}, crossing()] {
        let refused = shop
            .start(cx, operation, 2, Level::Structure)
            .await
            .unwrap_err();
        assert!(refused.contains("Structure only"), "{refused}");
    }

    // Combining cannot reach files, nor names that are not there.
    for sql in [
        "select * from read_csv('/etc/hosts')",
        "select * from secrets",
    ] {
        let operation = CrossDashboardQueries {
            name: "x".into(),
            sql: sql.into(),
        };
        assert!(shop.run(cx, operation).await.is_err(), "{sql}");
    }
    assert!(
        shop.run(cx, add("crm", "x", "delete from customers"))
            .await
            .is_err()
    );
    let state = shop.run(cx, ReadStudio {}).await.unwrap();
    assert_eq!(state["queries"].as_array().unwrap().len(), 3);

    // Where every read asks, so does this one.
    let asked = shop.start(cx, add("local", "n", "select 1 as n"), 2, Level::Ask);
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    assert!(asked.await.is_err());
}

#[gpui::test]
async fn the_dashboard_of_a_result_is_kept_with_its_query(cx: &mut TestAppContext) {
    let shop = Shop::open(cx, "dashboard-of-result").await;
    let chart = VisualizeQuery {
        connection: "local".into(),
        sql: "select state, amount from orders".into(),
    };
    shop.run(cx, chart).await.unwrap();
    let view = r#"{"title":"","charts":[{"chart":"bars","group":{"name":"state"},"period":null,
        "split":null,"measures":[{"type":"rows"}]}],"filters":[]}"#;
    let shown = shop.start(cx, ProposeStudioView { view: view.into() }, 2, Level::Read);
    cx.run_until_parked();
    cx.simulate_prompt_answer("Show View");
    let_it_run(cx);
    shown.await.unwrap();
    assert!(shop.save(cx));
    let studio = shop.studio(cx);
    let path = studio.read_with(cx, |studio, _| studio.board_path().unwrap().to_owned());
    assert!(path.ends_with("dashboard.json"), "{path:?}");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("select state, amount from orders"), "{text}");

    // It no longer needs the tab, and runs again by itself.
    shop.update(cx, |view, window, cx| {
        let query = view.tabs.len() - 2;
        assert!(matches!(view.tabs[query], Tab::Query(_)));
        view.remove_tab(query, window, cx);
    });
    collect(shop.dbs[0].session.run_autocommit(
        "insert into orders values (3,'paid',1)".into(),
        RunOptions::default(),
    ))
    .await
    .unwrap();
    let focus = |cx: &mut TestAppContext| {
        cx.update_window(shop.window, |_, window, cx| {
            shop.workspace.update(cx, |view, cx| {
                let last = view.tabs.len() - 1;
                view.activate(last, window, cx)
            });
            window.draw(cx).clear(cx);
        })
        .unwrap()
    };
    focus(cx);
    cx.dispatch_action(shop.window, crate::query_tab::RunQuery);
    shop.ready(cx).await;
    let totals = studio.read_with(cx, |studio, _| studio.test_totals());
    assert_eq!(
        totals,
        [[("open".into(), Some(1.)), ("paid".into(), Some(4.))]]
    );

    // A file in a chart or the clipboard cannot bring queries of its own.
    let refused = ProposeStudioView { view: text };
    assert!(shop.run(cx, refused).await.is_err());
}

#[gpui::test]
async fn the_plus_of_the_tabs_offers_a_query_or_a_dashboard(cx: &mut TestAppContext) {
    let shop = Shop::open(cx, "new-tab-menu").await;
    let choose = |cx: &mut TestAppContext, keys: &str| {
        let mut visual = gpui::VisualTestContext::from_window(shop.window, cx);
        visual.run_until_parked();
        let plus = visual.debug_bounds("new-tab").unwrap().center();
        visual.simulate_click(plus, Default::default());
        visual.run_until_parked();
        visual.simulate_keystrokes(keys);
        visual.run_until_parked();
    };
    let count = shop.update(cx, |view, _, _| view.tabs.len());

    choose(cx, "escape");
    assert_eq!(shop.update(cx, |view, _, _| view.tabs.len()), count);

    choose(cx, "down enter");
    shop.update(cx, |view, _, _| {
        assert_eq!(view.tabs.len(), count + 1);
        assert!(matches!(view.tabs[view.active], Tab::Query(_)));
    });

    choose(cx, "down down enter");
    shop.update(cx, |view, _, _| {
        assert_eq!(view.tabs.len(), count + 2);
        assert!(matches!(view.tabs[view.active], Tab::Studio(_)));
    });
}
