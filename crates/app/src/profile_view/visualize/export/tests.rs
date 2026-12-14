use super::*;
use std::path::Path;

#[gpui::test]
fn exports_current_dashboard_and_roundtrips_editable_view(cx: &mut gpui::TestAppContext) {
    let (_, panel, source) = super::super::tests::open_studio(cx);
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
    let file = crate::file_tab::load_source(examples.join("orders.csv")).unwrap();
    let set = kuery_files::FileDataset::open(file)
        .unwrap()
        .preview(Default::default())
        .unwrap()
        .results;
    cx.update(|cx| source.update(cx, |source, cx| source.load(set, cx)));
    cx.run_until_parked();
    cx.update(|cx| panel.update(cx, |studio, cx| studio.open_view(cx)));
    cx.simulate_path_prompt_response(|_| Some(vec![examples.join("orders-dashboard.kuery.json")]));
    cx.run_until_parked();
    let report = cx.update(|cx| panel.read(cx).snapshot().unwrap());
    assert_eq!(report.tiles.len(), 4);
    assert_eq!(report.heading, "Dashboard");
    let svg = report.scene().svg();
    assert_eq!(svg.matches("Kuery").count(), 1);
    assert!(svg.contains(">Made with Kuery</text>"));
    cx.update(|cx| {
        panel.update(cx, |studio, _| {
            studio.title_text = "Q3 <sales> review".into()
        })
    });
    let report = cx.update(|cx| panel.read(cx).snapshot().unwrap());
    assert_eq!(report.heading, "Q3 <sales> review");
    assert_eq!(file_stem(&report.heading), "q3-sales-review");
    let html = String::from_utf8(report.encode(Format::Html).unwrap()).unwrap();
    assert!(html.contains("<title>Q3 &lt;sales&gt; review</title>"));
    assert!(html.contains("<footer>Made with Kuery</footer>"));
    let png = report.encode(Format::Png).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let pdf = report.encode(Format::Pdf).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    let europe = [(1, Match::Value("Europe".into()))];
    cx.update(|cx| {
        panel.update(cx, |studio, cx| {
            studio.cross_filter(&europe, cx);
            assert!(studio.snapshot().is_err());
        })
    });
    cx.run_until_parked();
    let path = std::env::temp_dir().join(format!("kuery-{}", crate::project::new_id()));
    cx.update(|cx| {
        panel.update(cx, |studio, cx| {
            studio.export(Format::Csv, cx);
            studio.copy_view(cx);
            studio.cross_filter(&europe, cx);
        })
    });
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    let path = path.with_extension("csv");
    let csv = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(csv.contains(",275,3,value"));
    assert!(csv.contains("\"completed\"") && csv.contains(",215,2,value"));
    assert!(!csv.contains("America"));
    let text = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(text.contains("Europe") && !text.contains("275"));
    cx.update(|cx| panel.update(cx, |studio, cx| studio.paste_view(cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        let studio = panel.read(cx);
        assert_eq!(studio.filters, europe);
        assert_eq!(studio.title_text, "Q3 <sales> review");
        let shown = studio.board_title.read(cx).value().to_string();
        let pending = studio.pending_title.clone().unwrap_or(shown);
        assert_eq!(pending, "Q3 <sales> review");
        assert!(studio.view_path.is_none());
        let report = studio.snapshot().unwrap();
        let html = String::from_utf8(report.encode(Format::Html).unwrap()).unwrap();
        assert!(html.contains("region = Europe") && html.contains("<td>275</td>"));
        assert!(!html.contains("order_id") && !html.contains("America"));
        assert_eq!(html.matches("<details>").count(), 4);
    });
}

#[gpui::test]
fn exports_single_view_and_escapes_untrusted_labels(cx: &mut gpui::TestAppContext) {
    let (_, panel, _source) = super::super::tests::open_studio(cx);
    cx.run_until_parked();
    let mut report = cx.update(|cx| panel.read(cx).snapshot().unwrap());
    assert_eq!(report.tiles.len(), 1);
    let tile = &mut report.tiles[0];
    tile.data.groups[0] = Match::Value("=1,\"</text><script>\0".into());
    tile.data.cells[0][0] = None;
    tile.data.cells[1][0] = Some(pivot::Cell {
        rows: 1,
        value: None,
    });
    let csv = String::from_utf8(report.csv().unwrap()).unwrap();
    assert!(csv.contains("\"'=1,\"\"") && csv.contains(",,0,missing") && csv.contains(",,1,null"));
    for shape in [Shape::Lines, Shape::Area, Shape::Stacked, Shape::Pivot] {
        report.tiles[0].shape = shape;
        let html = String::from_utf8(report.encode(Format::Html).unwrap()).unwrap();
        assert!(!html.contains("<script>") && !html.contains('\0'));
        assert!(html.contains("&lt;script&gt;"));
    }
    let tile = &mut report.tiles[0];
    tile.data.groups = (0..100).map(|i| Match::Value(format!("Row {i}"))).collect();
    tile.data.cells = vec![tile.data.cells[0].clone(); 100];
    let pages: Vec<_> = report.scene().pages().collect();
    assert!(pages.len() > 1);
    assert!(pages.last().unwrap().contains("Row 99"));
    assert!(Format::Svg.target("data.csv".into()).is_err());
}

#[gpui::test]
fn area_series_break_at_missing_dates_and_keep_zero(cx: &mut gpui::TestAppContext) {
    let (_, panel, _source) = super::super::tests::open_studio(cx);
    cx.run_until_parked();
    let mut report = cx.update(|cx| panel.read(cx).snapshot().unwrap());
    let tile = &mut report.tiles[0];
    tile.shape = Shape::Area;
    tile.data.groups = (1..=5)
        .map(|month| Match::Value(format!("2026-0{month}")))
        .collect();
    tile.data.cells = [Some(-1.), Some(0.), None, Some(2.), Some(4.)]
        .into_iter()
        .map(|v| {
            vec![v.map(|value| pivot::Cell {
                rows: 1,
                value: Some(value),
            })]
        })
        .collect();
    let svg = report.scene().svg();
    assert_eq!(svg.matches(r#"stroke-width="2.5""#).count(), 2);
    assert_eq!(svg.matches(r#"fill-opacity=".2""#).count(), 2);
    assert_eq!(svg.matches("<circle ").count(), 4);
    let csv = String::from_utf8(report.csv().unwrap()).unwrap();
    assert!(csv.contains(",0,1,value") && csv.contains(",-1,1,value"));
}

#[gpui::test]
fn calculations_follow_dashboard_filters_and_roundtrip(cx: &mut gpui::TestAppContext) {
    let (window, panel, source) = super::super::tests::open_studio(cx);
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
    let file = crate::file_tab::load_source(examples.join("orders.csv")).unwrap();
    let set = kuery_files::FileDataset::open(file)
        .unwrap()
        .preview(Default::default())
        .unwrap()
        .results;
    cx.update(|cx| source.update(cx, |source, cx| source.load(set, cx)));
    cx.run_until_parked();
    cx.update(|cx| panel.update(cx, |studio, cx| studio.open_view(cx)));
    cx.simulate_path_prompt_response(|_| {
        Some(vec![examples.join("orders-calculations.kuery.json")])
    });
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let snapshot = cx.update(|cx| panel.read(cx).snapshot().unwrap());
    assert_eq!(snapshot.tiles.len(), 4);
    let html = String::from_utf8(snapshot.encode(Format::Html).unwrap()).unwrap();
    assert!(html.contains("47.41%") && html.contains("-37.5%"));
    let csv = String::from_utf8(snapshot.csv().unwrap()).unwrap();
    assert!(csv.contains("Rank · sum(revenue)\",1,3,value"));
    assert!(csv.contains("Running total · sum(revenue)\",580,1,value"));
    cx.update(|cx| {
        panel.update(cx, |studio, cx| {
            studio.copy_view(cx);
            studio.cross_filter(&[(1, Match::Value("Europe".into()))], cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        panel.update(cx, |studio, cx| {
            let filtered = studio.snapshot().unwrap();
            assert_eq!(
                filtered.tiles[0].data.cells[0][0].as_ref().unwrap().value,
                Some(100.)
            );
            assert_eq!(
                filtered.tiles[1].data.cells[2][0].as_ref().unwrap().value,
                Some(275.)
            );
            studio.paste_view(cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let studio = panel.read(cx);
        assert!(studio.filters.is_empty());
        assert_eq!(
            snapshot.csv().unwrap(),
            studio.snapshot().unwrap().csv().unwrap()
        );
    });
}

#[gpui::test]
fn tmp_dump_export_png(cx: &mut gpui::TestAppContext) {
    let (_, panel, source) = super::super::tests::open_studio(cx);
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/examples");
    let file = crate::file_tab::load_source(examples.join("orders.csv")).unwrap();
    let set = kuery_files::FileDataset::open(file)
        .unwrap()
        .preview(Default::default())
        .unwrap()
        .results;
    cx.update(|cx| source.update(cx, |source, cx| source.load(set, cx)));
    cx.run_until_parked();
    cx.update(|cx| panel.update(cx, |studio, cx| studio.open_view(cx)));
    cx.simulate_path_prompt_response(|_| Some(vec![examples.join("orders-dashboard.kuery.json")]));
    cx.run_until_parked();
    cx.update(|cx| {
        panel.update(cx, |studio, _| {
            studio.title_text = "Q3 revenue review".into()
        })
    });
    let report = cx.update(|cx| panel.read(cx).snapshot().unwrap());
    std::fs::write(
        "/private/tmp/claude-501/s/481806959720/scratchpad/export.png",
        report.encode(Format::Png).unwrap(),
    )
    .unwrap();
}
