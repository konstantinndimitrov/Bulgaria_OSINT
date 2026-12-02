use std::path::PathBuf;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::Engine;
use tower::ServiceExt;

use super::*;

fn web_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../bgosint")
}

/// Приложение върху малка база: една фирма с флаг; по желание потребител.
fn setup(public: bool, with_user: bool) -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    rusqlite::Connection::open(&path).unwrap();
    let c = bgosint_core::connect(&path).unwrap();
    c.execute_batch(
        "INSERT INTO entities(id, kind, name, name_norm) VALUES('c:206111111', 'company', 'ДАРК ФОРЕСТ', 'дарк форест');
         INSERT INTO flags VALUES('c:206111111', 'new_winner', '', 5);
         INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities;",
    )
    .unwrap();
    if with_user {
        bgosint_core::users::add(&c, "ана", "дълга парола 1").unwrap();
    }
    let app = app(&Config { db: path, public, web_dir: web_dir() }).unwrap();
    (dir, app)
}

async fn get(app: &Router, uri: &str, auth: Option<&str>) -> (StatusCode, String) {
    let mut r = Request::get(uri);
    if let Some(a) = auth {
        r = r.header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(a)));
    }
    let resp = app.clone().oneshot(r.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn search_page_renders_with_risk() {
    let (_d, app) = setup(false, false);
    let (s, html) = get(&app, "/search?q=dark+forest", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("ДАРК ФОРЕСТ") && html.contains("⚑ 5"), "{html}");
    assert!(html.contains("Червени флагове")); // меню за журналисти
}

#[tokio::test]
async fn public_mode_shows_analyses_and_requires_login_for_workspace() {
    let (_d, app) = setup(true, true);
    let (s, html) = get(&app, "/search?q=%D0%B4%D0%B0%D1%80%D0%BA", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("ДАРК ФОРЕСТ") && html.contains("⚑") && html.contains("Вход за журналисти"));
    let (_, json) = get(&app, "/api/search?q=dark", None).await;
    assert!(json.contains("\"score\":5"), "{json}");
    // анализите са публични; работното място (казуси, документи, съвпадения за проверка) иска вход
    for u in ["/flags", "/rings", "/path", "/donations", "/peps", "/declarations", "/sanctions", "/media", "/map", "/offshore"] {
        assert_eq!(get(&app, u, None).await.0, StatusCode::OK, "{u}");
    }
    for u in ["/cases", "/docs", "/matches", "/leads", "/watch", "/audit", "/export/c:206111111"] {
        assert_eq!(get(&app, u, None).await.0, StatusCode::UNAUTHORIZED, "{u}");
    }
    assert_eq!(get(&app, "/", None).await.0, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn login_lockout_after_ten_failures() {
    let (_d, app) = setup(false, true);
    for _ in 0..10 {
        assert_eq!(get(&app, "/search", Some("ана:грешна")).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(get(&app, "/search", Some("ана:дълга парола 1")).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn entity_page_and_apis() {
    let (d, app) = setup(true, true);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch(
        "INSERT INTO entities(id, kind, name) VALUES('p:1', 'person', 'Иван Петров'), ('p:2', 'person', 'Иван Петров'),
           ('c:000000001', 'company', 'ОБЩИНА');
         INSERT INTO links(src, dst, role, since, until, source) VALUES
           ('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР'),
           ('p:2', 'p:1', '≈ възможно същото лице', '', NULL, 'ЦИК');
         INSERT INTO contracts(id, buyer_id, buyer_name, winner_id, winner_name, value, date, bids, title)
           VALUES('t1', 'c:000000001', 'ОБЩИНА', 'c:206111111', 'ДАРК ФОРЕСТ', 120000, '2024-05-01', 1, 'ремонт на улица');",
    )
    .unwrap();
    let me = Some("ана:дълга парола 1");
    let (s, html) = get(&app, "/e/c:206111111", me).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("ремонт на улица") && html.contains("120 000") && html.contains("Иван Петров"), "{html}");
    // анонимно: без ≈ съвпаденията и флаговете
    let (_, html) = get(&app, "/e/p:1", me).await;
    assert!(html.contains("≈ възможно същото лице"));
    let (s, html) = get(&app, "/e/p:1", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!html.contains("≈ възможно същото лице") && !html.contains("Нова фирма печели"));
    assert_eq!(get(&app, "/e/c:999", None).await.0, StatusCode::NOT_FOUND);

    let (_, json) = get(&app, "/api/graph/c:206111111?depth=2", None).await;
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    let ids: Vec<&str> = v["elements"].as_array().unwrap().iter().map(|e| e["data"]["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"p:1") && !ids.contains(&"p:2"), "{ids:?}"); // ≈ е скрито
    assert!(json.contains("\"score\":0"));
    assert_eq!(get(&app, "/api/graph/c:206111111?depth=9", None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(get(&app, "/api/graph/c:206111111?date=2024-13-01", None).await.0, StatusCode::BAD_REQUEST);
    let (_, json) = get(&app, "/api/entity/c:206111111", me).await;
    assert!(json.contains("new_winner") && json.contains("\"links\":1"), "{json}");

    c.execute_batch(
        "INSERT INTO contracts(id, buyer_id, buyer_name, winner_id, winner_name, value, date)
           VALUES('t2', 'c:000000001', 'ОБЩИНА', 'c:206111111', 'ДАРК ФОРЕСТ', 5000, '2023-02-01'),
                 ('t3', 'c:000000001', 'ОБЩИНА', 'c:000000001', 'ОБЩИНА', 9000, '2023-03-01');",
    )
    .unwrap();
    let (_, json) = get(&app, "/api/heatmap/c:000000001", None).await;
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["years"], serde_json::json!(["2023", "2024"]), "{json}");
    assert_eq!(v["suppliers"].as_array().unwrap().len(), 1, "{json}"); // самодоставката е изключена
    assert_eq!(v["suppliers"][0]["cells"].as_array().unwrap().len(), 2);

    let (_, html) = get(&app, "/life/c:206111111", None).await;
    assert!(html.contains("Иван Петров е вписан(а) като управител на ДАРК ФОРЕСТ."), "{html}");
}

#[tokio::test]
async fn list_pages() {
    let (d, app) = setup(true, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    for i in 0..3 {
        c.execute(
            "INSERT INTO contracts(id, buyer_id, buyer_name, winner_id, winner_name, value, bids, title) VALUES(?, 'c:1', 'ОБЩИНА', 'c:206111111', 'ДАРК ФОРЕСТ', 1000, 1, 'x')",
            [format!("t{i}")],
        )
        .unwrap();
    }
    let (s, html) = get(&app, "/contracts?q=%D0%94%D0%90%D0%A0%D0%9A&single=1&min_value=", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("3 договора за 3 000 €"), "{html}");
    assert_eq!(get(&app, "/contracts?page=0", None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(get(&app, "/contracts?single=abc", None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, html) = get(&app, "/buyers", None).await;
    assert!(html.contains("ОБЩИНА") && html.contains("100%"), "{html}");
    assert_eq!(get(&app, "/eufunds?period=2014-2020", None).await.0, StatusCode::OK);
    assert_eq!(get(&app, "/sources", None).await.0, StatusCode::OK);
    assert_eq!(get(&app, "/tr/12", None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&app, "/tr/206111111", None).await.0, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn journalist_pages_render() {
    let (d, app) = setup(false, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch(
        "INSERT INTO entities(id, kind, name) VALUES('p:1', 'person', 'Иван Петров');
         INSERT INTO links(src, dst, role, since, until, source) VALUES('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР');
         INSERT INTO contracts(id, buyer_name, winner_id, winner_name, value, date, bids, title) VALUES('t1', 'ОБЩИНА', 'c:206111111', 'ДАРК ФОРЕСТ', 90000, '2024-05-01', 1, 'ремонт');
         INSERT INTO tags VALUES('p:2', 'санкции', 'OFAC', 'OpenSanctions');
         INSERT INTO entities(id, kind, name, country) VALUES('p:2', 'person', 'Санкциониран', 'bg');
         INSERT INTO links(src, dst, role, since, source, confidence) VALUES('p:2', 'p:1', '≈ възможно същото лице', '', 'OS', 60);
         INSERT INTO ring_info VALUES(1, 'ДАРК ФОРЕСТ', 1, 1, 5, 90000);
         INSERT INTO rings VALUES(1, 'c:206111111'), (1, 'p:1');",
    )
    .unwrap();
    for u in [
        "/", "/leads", "/flags", "/flags?code=new_winner", "/rings", "/rings/1", "/rings/connect?a=1&b=1", "/map", "/api/map", "/media",
        "/sanctions", "/declarations", "/peps?group=local", "/offshore?money=1", "/donations", "/watch", "/cases", "/docs", "/audit",
        "/path?a=p:1&b=c:206111111", "/path/report?a=p:1&b=c:206111111", "/path/report?a=p:1&b=c:206111111&format=md",
        "/export/c:206111111.graphml",
    ] {
        let (s, body) = get(&app, u, None).await;
        assert_eq!(s, StatusCode::OK, "{u}: {body}");
    }
    let (_, html) = get(&app, "/sanctions", None).await;
    assert!(html.contains("≈ 60%"), "{html}");
    let (_, html) = get(&app, "/path?a=p:1&b=c:206111111", None).await;
    assert!(html.contains("/path/report?a=p%3A1&amp;b=c%3A206111111"), "{html}");
    let (_, md) = get(&app, "/path/report?a=p:1&b=c:206111111&format=md", None).await;
    assert!(md.starts_with("# Връзка: Иван Петров → ДАРК ФОРЕСТ") && md.contains("вписан(а) като управител"), "{md}");
    let (_, xml) = get(&app, "/export/c:206111111.graphml", None).await;
    assert!(xml.contains("<data key=\"d3\">управител</data>") && xml.contains("<data key=\"d5\" />"), "{xml}");
}

async fn post(app: &Router, uri: &str, form: &str) -> (StatusCode, String, String) {
    let r = Request::post(uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::REFERER, "http://evil.example/x")
        .body(Body::from(form.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(r).await.unwrap();
    let status = resp.status();
    let loc = resp.headers().get(header::LOCATION).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, loc, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn case_workflow() {
    let (d, app) = setup(false, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch(
        "INSERT INTO entities(id, kind, name) VALUES('p:1', 'person', 'Иван Петров'), ('p:9', 'person', 'И. Петров (ЦИК)');
         INSERT INTO links(src, dst, role, since, until, source) VALUES('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР');
         INSERT INTO links(src, dst, role, since, source, confidence) VALUES('p:9', 'p:1', '≈ възможно същото лице', '', 'ЦИК', 60);
         INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities WHERE id LIKE 'p:%';
         INSERT INTO contracts(id, buyer_name, winner_id, winner_name, value, date, bids, title) VALUES('t1', 'ОБЩИНА', 'c:206111111', 'ДАРК ФОРЕСТ', 90000, '2024-05-01', 1, 'ремонт');",
    )
    .unwrap();
    // нов казус от профила на фирмата
    let (s, loc, _) = post(&app, "/cases", "title=%D0%9A%D0%B0%D0%B7%D1%83%D1%81&entity_id=c%3A206111111").await;
    assert_eq!((s, loc.as_str()), (StatusCode::SEE_OTHER, "/cases/1"));
    assert_eq!(post(&app, "/cases", "title=").await.0, StatusCode::UNPROCESSABLE_ENTITY);
    // добавяне по име; чужд referer не се следва
    let (s, loc, _) = post(&app, "/cases/1/add", "entity_id=%D0%98%D0%B2%D0%B0%D0%BD+%D0%9F%D0%B5%D1%82%D1%80%D0%BE%D0%B2").await;
    assert_eq!((s, loc.as_str()), (StatusCode::SEE_OTHER, "/cases/1"));
    assert_eq!(post(&app, "/cases/9/note", "text=x").await.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, "/cases/1/note", "text=%D0%B1%D0%B5%D0%BB%D0%B5%D0%B6%D0%BA%D0%B0").await.1, "/cases/1");
    post(&app, "/cases/1/claims", "text=%D0%98%D0%B2%D0%B0%D0%BD+%D0%B5+%D1%83%D0%BF%D1%80%D0%B0%D0%B2%D0%B8%D1%82%D0%B5%D0%BB").await;
    assert_eq!(post(&app, "/cases/1/claims/1", "status=confirmed").await.0, StatusCode::BAD_REQUEST); // без „как“
    assert_eq!(post(&app, "/cases/1/claims/1", "status=confirmed&how=%D0%A2%D0%A0").await.1, "/cases/1#claims");
    post(&app, "/cases/1/replies", "party=%D0%9A%D0%BC%D0%B5%D1%82%D0%B0").await;
    post(&app, "/cases/1/sources", "title=%D0%A2%D0%A0&kind=x&confidential=on").await;
    let (s, _, body) = post(&app, "/cases/1/status", "status=published").await;
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    assert_eq!(post(&app, "/cases/1/status", "status=ready").await.0, StatusCode::SEE_OTHER);

    let (s, html) = get(&app, "/cases/1", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("бележка") && html.contains("Кмета") && html.contains("Иван е управител"), "{html}");
    let (_, json) = get(&app, "/cases/1/export.json", None).await;
    assert!(json.contains("поверителен източник") && !json.contains("\"title\":\"ТР\""), "{json}");
    let (_, md) = get(&app, "/cases/1/report?format=md", None).await;
    assert!(md.starts_with("# Казус: Казус"), "{md}");
    let (s, html) = get(&app, "/cases/1/draft", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    let (_, md) = get(&app, "/cases/1/draft?format=md", None).await;
    assert!(md.contains("получила 90 000 €"), "{md}");
    assert_eq!(get(&app, "/cases/1/export.graphml", None).await.0, StatusCode::OK);

    // наблюдение и решение за съвпадение
    assert_eq!(post(&app, "/watch/p:1", "").await.1, "/e/p:1");
    assert_eq!(c.query_row("SELECT count(*) FROM watch", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(post(&app, "/match/decide", "ext_id=p%3A9&tr_id=p%3A1&status=confirmed").await.0, StatusCode::BAD_REQUEST);
    let ev = "%D0%B4%D0%BE%D0%BA%D1%83%D0%BC%D0%B5%D0%BD%D1%82+%D0%BE%D1%82+%D1%80%D0%B5%D0%B3%D0%B8%D1%81%D1%82%D1%8A%D1%80";
    assert_eq!(post(&app, "/match/decide", &format!("ext_id=p%3A9&tr_id=p%3A1&status=confirmed&evidence={ev}")).await.1, "/e/p:1");
    let conf: i64 = c.query_row("SELECT confidence FROM links WHERE src='p:9'", [], |r| r.get(0)).unwrap();
    assert_eq!(conf, 100);
    assert_eq!(post(&app, "/e/p:1/refresh", "").await.0, StatusCode::BAD_REQUEST);
    // всяко действие е в дневника
    let n: i64 = c.query_row("SELECT count(*) FROM audit", [], |r| r.get(0)).unwrap();
    assert!(n >= 8, "{n}");
}

#[tokio::test]
async fn document_upload_finds_names() {
    let (d, app) = setup(false, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch("INSERT INTO cases(id, title, created) VALUES(1, 'К', '2026-01-01');").unwrap();
    let text = "Договор с ДАРК ФОРЕСТ ЕООД, ЕИК 206111111, представлявано от Петър Георгиев Новов.";
    let body = format!(
        "--X\r\nContent-Disposition: form-data; name=\"case_id\"\r\n\r\n1\r\n--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dogovor.txt\"\r\nContent-Type: text/plain\r\n\r\n{text}\r\n--X--\r\n"
    );
    let up = |name: &str, body: String| {
        let body = body.replace("dogovor.txt", name);
        Request::post("/docs").header(header::CONTENT_TYPE, "multipart/form-data; boundary=X").body(Body::from(body)).unwrap()
    };
    let r = app.clone().oneshot(up("dogovor.txt", body.clone())).await.unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    assert_eq!(r.headers()[header::LOCATION], "/docs/1");
    let (s, html) = get(&app, "/docs/1", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("ДАРК ФОРЕСТ") && html.contains("Петър Георгиев Новов"), "{html}"); // известна фирма и непознато лице
    let n: i64 = c.query_row("SELECT count(*) FROM case_items WHERE case_id=1 AND entity_id='c:206111111'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    let r = app.clone().oneshot(up("virus.exe", body)).await.unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(get(&app, "/docs/9", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, "/e/p:1/financials", "").await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn search_by_address_and_person_roles() {
    let (d, app) = setup(false, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch(
        "UPDATE entities SET address_key = '68134 гр софия шипка 6' WHERE id = 'c:206111111';
         INSERT INTO entities(id, kind, name, name_norm) VALUES('p:1', 'person', 'Иван Петров', 'иван петров');
         INSERT INTO links(src, dst, role, since, until, source) VALUES('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР');
         INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities WHERE id = 'p:1';",
    )
    .unwrap();
    let (s, html) = get(&app, "/search?kind=address&q=%D0%A1%D0%BE%D1%84%D0%B8%D1%8F+%D0%A8%D0%B8%D0%BF%D0%BA%D0%B0+6", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("ДАРК ФОРЕСТ"), "{html}");
    let (_, html) = get(&app, "/search?kind=roles&q=%D0%B8%D0%B2%D0%B0%D0%BD+%D0%BF%D0%B5%D1%82%D1%80%D0%BE%D0%B2", None).await;
    assert!(html.contains("ДАРК ФОРЕСТ") && html.contains("управител"), "{html}");
}

#[test]
fn links_filter() {
    let l = |s: &str| super::links(minijinja::Value::from(s)).to_string();
    assert_eq!(l("a <b> & c"), "a &lt;b&gt; &amp; c");
    assert_eq!(l("срещу [[c:1|X <ООД>]] ([[ring:12|един обръч #12]])"), "срещу <a href=\"/e/c:1\">X &lt;ООД&gt;</a> (<a href=\"/rings/12\">един обръч #12</a>)");
    assert_eq!(l("счупен [[c:1|X"), "счупен [[c:1|X");
    assert_eq!(l("[[c:1|Дълго име на фирма]] още думи тук"), "<a href=\"/e/c:1\">Дълго име на фирма</a> още думи тук"); // без съкращаване
}

#[tokio::test]
async fn namesake_warning_and_cert_badges() {
    let (d, app) = setup(false, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch(
        "INSERT INTO entities(id, kind, name, name_norm) VALUES('p:1', 'person', 'Иван Петров', 'иван петров'), ('p:2', 'person', 'Иван Петров', 'иван петров');
         INSERT INTO links(src, dst, role, since, until, source, note, confidence) VALUES
           ('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР', NULL, NULL),
           ('p:2', 'p:1', '≈ възможно същото лице', '', NULL, 'ЦИК', 'възможно: ✓ същото име; – няма град', 60);",
    )
    .unwrap();
    let (s, html) = get(&app, "/e/p:1", None).await;
    assert_eq!(s, StatusCode::OK, "{html}");
    assert!(html.contains("Има 1 друго лице със същото име") && html.contains("/e/p%3A2"), "{html}");
    assert!(html.contains("≈ средна") && html.contains("✓ същото име; – няма град") && html.contains(">точно<"), "{html}");
    let (_, html) = get(&app, "/path?a=p:2&b=p:1&groups=match", None).await;
    assert!(html.contains("Най-слабото звено") && html.contains("≈ средна"), "{html}");
}

#[tokio::test]
async fn history_and_people_at_contract_date() {
    let (d, app) = setup(true, true);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    c.execute_batch(
        "INSERT INTO entities(id, kind, name) VALUES('p:1', 'person', 'Иван Петров'), ('p:3', 'person', 'Мария Колева'), ('kpk:1', 'person', 'Иван Петров');
         INSERT INTO links(src, dst, role, since, until, source, confidence) VALUES
           ('p:1', 'c:206111111', 'управител', '2022-01-01', NULL, 'ТР', NULL),
           ('p:3', 'c:206111111', 'съдружник', '2020-01-01', '2021-01-01', 'ТР', NULL),
           ('kpk:1', 'p:1', '≈ възможно същото лице', '', NULL, 'анализ', 95);
         INSERT INTO positions VALUES('kpk:1', 'кмет', '2023-01-01', NULL, 'КПК');
         INSERT INTO contracts(id, winner_id, value, date) VALUES('t9', 'c:206111111', 500, '2024-05-01'), ('t8', 'c:206111111', 300, '2024-04-01');",
    )
    .unwrap();
    let (s, json) = get(&app, "/api/history/c:206111111", None).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["roles"].as_array().unwrap().len(), 2, "{json}"); // без ≈
    assert_eq!(v["roles"][0]["group"], "own");
    assert_eq!(v["contracts"][0]["date"], "2024-05-01");
    // към датата: само Иван Петров (Мария е излязла); длъжността се вижда и без вход
    let (_, html) = get(&app, "/e/c:206111111", Some("ана:дълга парола 1")).await;
    assert!(html.contains("1 лица · длъжностно лице") && html.contains("тогава кмет") && html.contains("същите ↑"), "{html}");
    let (_, html) = get(&app, "/e/c:206111111", None).await;
    assert!(html.contains("1 лица") && html.contains("тогава кмет"));
}

#[test]
fn source_chips_link_to_primary_record() {
    let meta: bgosint_core::Row = serde_json::from_value(serde_json::json!({"ted_last": "2026-11-29"})).unwrap();
    let tr = crate::sources::info("ТР 2026-11-16", "123456789", &meta);
    assert_eq!(tr["name"], "ТР");
    assert_eq!(tr["date"], "2026-11-16");
    assert!(tr["url"].as_str().unwrap().ends_with("uic=123456789"));
    let ted = crate::sources::info("TED 101383-2026", "", &meta);
    assert_eq!(ted["url"], "https://ted.europa.eu/en/notice/-/detail/101383-2026");
    assert_eq!(ted["date"], "2026-11-29");
    // без ЕИК регистърът няма пряка връзка: началната страница, не счупена връзка
    assert_eq!(crate::sources::info("ТР 2026-11-16", "", &meta)["url"], "https://portal.registryagency.bg/");
    assert_eq!(crate::sources::info("анализ на имената", "", &meta)["url"], "");
    assert_eq!(crate::sources::info("нещо ново", "", &meta)["name"], "нещо ново");
    let f = crate::sources::freshness(&meta, chrono::NaiveDate::from_ymd_opt(2026, 12, 31).unwrap());
    let ted = f.iter().find(|x| x["name"] == "TED").unwrap();
    assert_eq!((ted["age"].as_i64(), ted["stale"].as_bool()), (Some(32), Some(true)));
}

#[tokio::test]
async fn flag_baseline_bars() {
    let (dir, app) = setup(false, false);
    let c = bgosint_core::connect(&dir.path().join("t.db")).unwrap();
    c.execute_batch(
        "INSERT INTO flags VALUES('c:206111111', 'single_bid', '3 от 4 поръчки с една оферта (75%)', 3);
         INSERT INTO flag_rates VALUES('c:206111111', 'single_bid', 0.75, 4, 'строителство (CPV 45)', 0.16, 'нейните възложители', 0.2);",
    )
    .unwrap();
    for uri in ["/e/c:206111111", "/flags?code=single_bid"] /* /flags без код е вече в кеша от setup */ {
        let (s, html) = get(&app, uri, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(html.contains("средно за сектора") && html.contains("строителство (CPV 45)") && html.contains("Флагът е вдигнат"), "{uri}");
        assert!(html.contains(">75%<") && html.contains(">16%<") && html.contains("тежи повече"), "{uri}");
    }
}

#[tokio::test]
async fn methodology_public_validate_needs_login() {
    let (_d, app) = setup(true, true);
    let (s, html) = get(&app, "/methodology", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(html.contains("id=\"single_bid\"") && html.contains("още не е проверен") && html.contains("Право на отговор"), "{html}");
    assert_eq!(get(&app, "/validate", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post(&app, "/validate", "entity_id=c%3A206111111&code=new_winner&verdict=true").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(get(&app, "/validate", Some("ана:дълга парола 1")).await.0, StatusCode::OK);
}

#[tokio::test]
async fn validate_records_verdict() {
    let (d, app) = setup(false, false);
    let c = bgosint_core::connect(d.path().join("t.db")).unwrap();
    bgosint_core::review::sample(&c, &["new_winner"], 20, 5, 1).unwrap();
    let (_, html) = get(&app, "/validate?code=new_winner", None).await;
    assert!(html.contains("ДАРК ФОРЕСТ") && html.contains("value=\"unclear\""), "{html}");
    let (s, loc, _) = post(&app, "/validate", "entity_id=c%3A206111111&code=new_winner&verdict=false&note=%D0%B3%D1%80%D0%B5%D1%88%D0%BA%D0%B0").await;
    assert_eq!((s, loc.as_str()), (StatusCode::SEE_OTHER, "/validate?code=new_winner#c%3A206111111"));
    assert_eq!(post(&app, "/validate", "entity_id=c%3A1&code=new_winner&verdict=maybe").await.0, StatusCode::BAD_REQUEST);
    let (_, html) = get(&app, "/validate?code=new_winner", None).await;
    assert!(html.contains("невярно") && html.contains("грешка") && html.contains("0%"), "{html}");
    assert!(get(&app, "/methodology", None).await.1.contains("0% верни (0 от 1 проверени"));
}
