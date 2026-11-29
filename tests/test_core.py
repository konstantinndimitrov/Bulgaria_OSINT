import io
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from bgosint import (analysis, db, declarations, donations, eop, eufunds, geo, graph, ingest_tr, media, nlp, ocr,
                     opensanctions, ted, users)

FIX = Path(__file__).parent / "fixtures"

TED_NOTICE = {  # реална структура на отговора на TED API v3
    "publication-number": "1-2024", "publication-date": "2024-02-01+01:00", "contract-conclusion-date": ["2024-02-01+02:00"],
    "buyer-name": {"bul": ["ОБЩИНА ТЕСТ"]}, "buyer-identifier": ["000000001"],
    "winner-name": {"bul": ["АЛФА ТЕСТ ЕООД", "АЛФА ТЕСТ ЕООД"]}, "winner-identifier": ["111111111", "111111111"],
    "result-value-notice": "195583", "tender-value-cur": ["BGN"], "received-submissions-type-val": ["1", "1"],
    "procedure-type": "open", "notice-title": {"bul": "България – Строителство – Ремонт на улица"},
}


DONATIONS = [  # реална структура на отговора на ЕРИК (без данните за контакт)
    {"fullName": "Георги  Новов Новов", "donateTo": "ПАРТИЯ ТЕСТ - Партия", "donationDate": "2024-03-10T00:00:00",
     "donationType": "Парично", "donationPrice": 5000.0, "donationValue": 0.0},
    {"fullName": "Иван Тестов", "donateTo": "ПАРТИЯ ТЕСТ - Партия", "donationDate": "2024-03-11T00:00:00",
     "donationType": "Парично", "donationPrice": 100.0, "donationValue": 0.0},
]


RIGGED = [  # Алфа и Делта са на един адрес и „се състезават“; общината възлага все на Алфа с една оферта
    dict(TED_NOTICE, **{"publication-number": f"{i}-2024", "contract-conclusion-date": [f"2024-0{i}-01+02:00"],
                        "organisation-name-tenderer": {"bul": ["АЛФА ТЕСТ ЕООД", "ДЕЛТА ТЕСТ ЕООД"]},
                        "organisation-identifier-tenderer": ["111111111", "444444444"]})
    for i in range(3, 9)]


@pytest.fixture
def conn(tmp_path):
    c = db.connect(str(tmp_path / "t.db"))
    ingest_tr.run(FIX, c)
    ted.store(c, ted.parse(TED_NOTICE))
    for n in RIGGED:
        ted.store(c, ted.parse(n))
    opensanctions.import_csv(c, FIX / "bg_parliament.csv", "bg_parliament")
    donations.store(c, 93, "Избори тест", DONATIONS)
    eufunds.import_csv(c, FIX / "BG-pp21-27-test.csv")
    eop.import_csv(c, FIX / "eop" / "contracts2024-eop.csv", "ЦАИС ЕОП")
    declarations.import_year(c, "2025", FIX / "kpk")
    opensanctions.import_sanctions(c, FIX / "sanctions.csv")
    opensanctions.import_positions(c, FIX / "bg_parliament.ftm.json")
    db.reindex(c)
    analysis.run(c)
    return c


def test_import_tr(conn):
    alfa = conn.execute("SELECT * FROM entities WHERE id='c:111111111'").fetchone()
    assert alfa["legal_form"] == "ЕООД" and "София" in alfa["address"] and alfa["registered"] == "2024-01-15"
    assert alfa["capital"] == "2556 EUR"
    beta = conn.execute("SELECT * FROM entities WHERE id='c:222222222'").fetchone()
    assert beta["kind"] == "company" and beta["name"] == "БЕТА ХОЛДИНГ ГРУП"  # преименуване
    # чужденец с рождена дата не се слива по датата, а по име + идентификатор
    assert conn.execute("SELECT id FROM entities WHERE name='JOHN DOE'").fetchone()["id"] == "p:john doe|hashX"


def test_erase_and_transfer(conn):
    link = lambda src, role: conn.execute("SELECT since, until FROM links WHERE src=? AND role=?", (src, role)).fetchone()  # noqa: E731
    assert tuple(link("p:hashA", "управител")) == ("2024-01-15", "2024-03-01")  # конкретно заличаване
    assert link("p:john doe|hashX", "съдружник")["until"] == "2024-03-01"  # празно Erase затваря цялото поле
    assert conn.execute("SELECT until FROM links WHERE src LIKE 'p:мария%' ").fetchone()["until"] == "2024-03-01"
    assert link("p:hashC", "придобил дял")["until"] is None
    kinds = {r["kind"] for r in conn.execute("SELECT kind FROM events WHERE entity_id='c:222222222'")}
    assert {"add", "erase", "rename"} <= kinds


def test_file_dates():
    assert ingest_tr.day_from_digits("20261126") == "2026-11-26"
    assert ingest_tr.day_from_digits("26112026") == "2026-11-26"
    assert ingest_tr.day_from_digits("20112026") == "2026-11-20"  # 20-ти, не 2011 г.
    assert ingest_tr.file_day("trgovski-registr-01012021.xml") == "2021-01-01"
    from bgosint.tr_download import title_day
    assert title_day("&nbsp;–&nbsp;Търговски регистър 23.08.2023г.") == "2023-08-23"
    assert title_day("&nbsp;–&nbsp;20210105") == "2021-01-05"
    assert title_day("1;&nbsp;Търговски регистър 2020-10-12 г.") == ""  # архив за тримесечие, не ден


def test_broken_file_stops_import(tmp_path):
    """HTML вместо XML: импортът спира преди него, за да не се внесат по-новите промени без по-старите."""
    (tmp_path / "20240101.xml").write_text(Path(FIX / "2024/01/20240115.xml").read_text("utf-8"), "utf-8")
    (tmp_path / "20240102.xml").write_text("<!DOCTYPE html><html></html>", "utf-8")
    (tmp_path / "20240103.xml").write_text(Path(FIX / "2024/03/20240301.xml").read_text("utf-8"), "utf-8")
    c = db.connect(str(tmp_path / "t.db"))
    with pytest.raises(SystemExit):
        ingest_tr.run(tmp_path, c)
    assert db.get_meta(c)["tr_imported"] == "20240101.xml"


def test_search(conn):
    assert {r["id"] for r in db.search(conn, "иван тест")} == {"p:hashA", "don:иван тестов"}  # лице от ТР и дарител
    assert "p:hashA" in {r["id"] for r in db.search(conn, "ivan testov")}
    assert [r["id"] for r in db.search(conn, "222222222")] == ["c:222222222"]


def test_ted_dedupes_and_converts(conn):
    rows = conn.execute("SELECT * FROM contracts WHERE notice='1-2024'").fetchall()
    assert len(rows) == 1  # една фирма с две позиции = един договор
    assert rows[0]["currency"] == "EUR" and round(rows[0]["value"]) == 100000 and rows[0]["bids"] == 1
    assert rows[0]["title"] == "Ремонт на улица"
    # обявление без ЕИК: изпълнителят се свързва с известната фирма по име без правната форма
    no_id = dict(TED_NOTICE, **{"publication-number": "2-2024", "winner-name": {"bul": ["„Алфа Тест“ ЕООД"]},
                                "winner-identifier": []})
    ted.store(conn, ted.parse(no_id))
    assert conn.execute("SELECT winner_id FROM contracts WHERE notice='2-2024'").fetchone()[0] == "c:111111111"


def test_paths(conn):
    nodes, links = graph.shortest_path(conn, "p:hashB", "p:hashA", "2024-02-01")
    assert nodes == ["p:hashB", "c:222222222", "c:111111111", "p:hashA"] and len(links) == 3
    assert graph.shortest_path(conn, "p:hashB", "p:hashA", "2024-04-01") is None
    nodes, _ = graph.shortest_path(conn, "p:hashA", "c:000000001")  # през поръчка
    assert nodes[-1] == "c:000000001"
    assert graph.shortest_path(conn, "p:hashA", "c:000000001", groups=("mgmt", "own")) is None


def test_flags_and_rings(conn):
    codes = {r["code"] for r in conn.execute("SELECT code FROM flags WHERE entity_id='c:222222222'")}
    assert "pep" in codes and "offshore" in codes  # ПЕП по име; собственик от БВО
    assert conn.execute("SELECT code FROM flags WHERE entity_id='c:111111111' AND code='single_bid'").fetchone()
    assert conn.execute("SELECT code FROM flags WHERE entity_id='c:111111111' AND code='new_winner'").fetchone()
    # непознатото ПЕП лице без съвпадение не се свързва
    assert not conn.execute("SELECT 1 FROM links WHERE src='os:Q2'").fetchone()
    assert conn.execute("SELECT count(*) FROM flags GROUP BY entity_id, code HAVING count(*) > 1").fetchone() is None


def test_patronymics():
    from bgosint import family
    assert family.patronymics("йордан") >= {"йорданов"}
    assert "димитров" in family.patronymics("димитър") and "петров" in family.patronymics("петър")
    assert "георгиев" in family.patronymics("георги") and "николаев" in family.patronymics("николай")
    assert "илиев" in family.patronymics("илия") and "христов" in family.patronymics("христо")
    parent, child = family.split("ЙОРДАН ДИМИТРОВ УЗУНОВ"), family.split("ДИМИТЪР ЙОРДАНОВ УЗУНОВ")
    # посоката е неопределима (името на дядото), затова и двете посоки дават „родител или дете“
    assert family.relation(parent, child) == "parent" == family.relation(child, parent)
    assert family.relation(family.split("МАРИЯ ЙОРДАНОВА УЗУНОВА"), child) == "sibling"
    assert family.relation(parent, family.split("ДИМИТЪР ЙОРДАНОВ ПЕТРОВ")) is None  # друга фамилия


def test_confidence_and_decisions(conn):
    from bgosint import match
    assert match.score("ИВАН ПЕТРОВ ИВАНОВ", 1) > match.score("ИВАН ПЕТРОВ ИВАНОВ", 4) > match.score("ИВАН ПЕТРОВ ИВАНОВ", 20)
    assert match.score("ИВАН ИВАНОВ", 1) < match.score("ИВАН ПЕТРОВ ИВАНОВ", 1)
    link = lambda: conn.execute("SELECT confidence FROM links WHERE src='os:Q1' AND dst='p:hashB'").fetchone()  # noqa: E731
    assert link()["confidence"] == 45  # уникално, но само две имена: слабо съвпадение
    assert conn.execute("SELECT confidence FROM links WHERE src='os:Q3'").fetchone()[0] == 85  # уникално пълно име
    match.decide(conn, "os:Q1", "p:hashB", "rejected")
    assert link() is None
    opensanctions.import_csv(conn, FIX / "bg_parliament.csv", "bg_parliament")  # повторен импорт
    assert link() is None  # отхвърленото не се връща
    match.decide(conn, "os:Q1", "p:hashB", "confirmed")
    assert link()["confidence"] == 100


def test_family_and_procurement_flags(conn):
    flags = lambda eid: {r["code"] for r in conn.execute("SELECT code FROM flags WHERE entity_id=?", (eid,))}  # noqa: E731
    assert conn.execute("SELECT 1 FROM links WHERE src='p:hashP' AND dst='p:hashS' AND role LIKE '≈ възможен родител%'").fetchone()
    assert conn.execute("SELECT count(*) FROM links WHERE role LIKE '≈ възможен родител%'").fetchone()[0] == 1  # една на двойка
    assert {"family_transfer", "pep_family", "collusion"} <= flags("c:444444444")
    assert {"collusion", "concentration", "single_bid_pair"} <= flags("c:111111111")
    assert "cover_bidder" in flags("c:444444444")  # 6 участия, нито една победа, винаги губи от Алфа
    detail = conn.execute("SELECT detail FROM flags WHERE entity_id='c:111111111' AND code='collusion'").fetchone()[0]
    assert "общ адрес" in detail


def test_ring_to_ring_path(conn):
    nodes, _ = graph.shortest_path(conn, ["p:hashB", "x"], ["c:111111111", "y"])
    assert nodes[0] == "p:hashB" and nodes[-1] == "c:111111111"


def test_report(conn):
    from bgosint import report
    nodes, links = graph.shortest_path(conn, "p:hashB", "p:hashA")
    rep = report.build(conn, nodes, links)
    texts = " ".join(f["text"] for f in rep["facts"])
    assert "печели поръчка" in texts and "вписан(а) като" in texts and "заличен(а)" in texts
    md = report.markdown("Тест", rep)
    assert "## Хронология" in md and "TED" in md


def test_kpk_declaration_confirms_identity(conn):
    """Длъжностното лице декларира дял в Бета; в ТР Бета има лице със същото име: самоличността е потвърдена."""
    rows = declarations.holdings(FIX / "kpk" / "2025" / "TEST-1.xml")
    assert [r["company"] for r in rows] == ["БЕТА ХОЛДИНГ ГРУП АД", "ДЕЛТА ТЕСТ ЕООД"]
    assert conn.execute("SELECT 1 FROM links WHERE src='kpk:георги новов новов' AND dst='c:222222222' "
                        "AND role='декларирани дялове (КПК)'").fetchone()
    link = conn.execute("SELECT confidence, note FROM links WHERE src='kpk:георги новов новов' AND dst='p:hashC'").fetchone()
    assert link["confidence"] == 100 and "КПК" in link["note"]
    # съпругата е свързано лице по декларация, не догадка
    assert conn.execute("SELECT 1 FROM links WHERE src='kpk:мария иванова новова' AND dst='kpk:георги новов новов' "
                        "AND role='декларира участие на'").fetchone()
    assert "declared" in {r[0] for r in conn.execute("SELECT code FROM flags WHERE entity_id='c:444444444'")}


def test_national_procurement_dedupes_ted(conn):
    rows = conn.execute("SELECT * FROM contracts WHERE id LIKE 'eop:%'").fetchall()
    assert len(rows) == 1  # първият ред е същият договор като в TED
    assert rows[0]["winner_id"] == "c:444444444" and round(rows[0]["value"]) == 50000 and rows[0]["bids"] == 2
    assert rows[0]["id"] == "eop:contracts2024-eop:1"  # файл + ред: позициите с общ документ не се презаписват


def test_sanctions_positions_phoenix(conn):
    flags = lambda eid: {r[0] for r in conn.execute("SELECT code FROM flags WHERE entity_id=?", (eid,))}  # noqa: E731
    assert conn.execute("SELECT count(*) FROM tags WHERE tag='санкции'").fetchone()[0] == 1  # само свързаният с ТР
    assert "sanctioned" in flags("p:hashC") and "sanctioned" in flags("c:222222222")
    assert conn.execute("SELECT start, end FROM positions WHERE entity_id='os:Q3'").fetchone()[:] == ("2023-01-01", "2024-01-01")
    assert "revolving_door" in flags("c:444444444")  # депутат до 2024-01-01, собственик от 2024-01-15
    assert "phoenix" in flags("c:111111111") and "phoenix" in flags("c:444444444")


def test_media_geo_nlp_users():
    page = ("<td>4 ВЕНДЕТА ЕООД</td><td>ЕИК</td><td>202189306</td><td>Органи на управление</td><td>Петър Димитров Димов</td>"
            "<td>Едноличен собственик на капитала&nbsp;</td><td>Петър Димитров Димов</td><td>Договори за разпространение</td>")
    item = media.parse(page)[0]
    assert item["uic"] == "202189306" and "Едноличен собственик на капитала: Петър Димитров Димов" in item["owners"]
    assert geo.settlement("Държава: БЪЛГАРИЯ Населено място: гр. Исперих, п.к. 7400") == "исперих"
    assert geo.settlement("София (столица)") == "софия"
    text = "Договор между „Алфа Тест“ ЕООД, ЕИК 111111111, представлявано от Иван Петров Иванов, и ГАМА ПРОЕКТ ЕООД."
    assert "Иван Петров Иванов" in nlp.people(text)
    assert {"Алфа Тест ЕООД", "ГАМА ПРОЕКТ ЕООД"} <= nlp.companies(text)
    c = db.connect(":memory:")
    with pytest.raises(ValueError):
        users.add(c, "ana", "къса")
    users.add(c, "ana", "достатъчно-дълга-парола")
    import base64
    ok = "Basic " + base64.b64encode("ana:достатъчно-дълга-парола".encode()).decode()
    bad = "Basic " + base64.b64encode(b"ana:wrong-password").decode()
    assert users.check(c, ok) == "ana" and users.check(c, bad) is None


def test_donations_and_eufunds(conn):
    assert conn.execute("SELECT count(*), sum(amount) FROM donations").fetchone()[:] == (2, 5100.0)
    assert conn.execute("SELECT party FROM donations LIMIT 1").fetchone()[0] == "ПАРТИЯ ТЕСТ"  # без „- Партия“
    # пълно име (3 части) се свързва с ТР, само име и фамилия не
    assert conn.execute("SELECT dst FROM links WHERE src='don:георги новов новов' AND role LIKE '≈%'").fetchone()[0] == "p:hashC"
    assert not conn.execute("SELECT 1 FROM links WHERE src='don:иван тестов' AND role LIKE '≈%'").fetchone()
    p = conn.execute("SELECT * FROM eu_projects WHERE beneficiary_id='c:333333333'").fetchone()
    assert p["eu_budget"] == 85000 and p["start"] == "2024-02-01" and p["period"] == "2021-2027"
    codes = {r["code"] for r in conn.execute("SELECT code FROM flags WHERE entity_id='c:222222222'")}
    assert {"donor", "donor_money"} <= codes  # собственикът е дарител, фирмата получава еврофондове


def test_web(conn, tmp_path, monkeypatch):
    dbfile = conn.execute("PRAGMA database_list").fetchone()["file"]
    monkeypatch.setenv("BGOSINT_DB", dbfile)
    from bgosint.app import app
    w = TestClient(app)
    for url in ["/", "/search?q=ivan", "/e/c:111111111", "/e/p:hashA", "/path?a=p:hashB&b=p:hashA&date=2024-02-01",
                "/flags", "/flags?code=pep", "/rings", "/contracts", "/contracts?single=1", "/peps", "/offshore",
                "/watch", "/cases", "/docs", "/sources"]:
        r = w.get(url)
        assert r.status_code == 200, url
    assert "ИВАН ТЕСТОВ" in w.get("/search", params={"q": "ivan"}).text
    g = w.get("/api/graph/c:111111111", params={"depth": 2, "date": "2024-02-01"}).json()["elements"]
    assert {"p:hashA", "p:hashB"} <= {e["data"]["id"] for e in g}
    assert w.get("/e/c:111111111", params={"date": "x"}).status_code == 200
    assert w.get("/path", params={"a": "x", "b": "y", "date": "не-дата"}).status_code == 400
    assert w.get("/e/c:000").status_code == 404
    # наблюдение
    w.post("/watch/c:111111111")
    assert "АЛФА ТЕСТ" in w.get("/watch").text
    # казус: създаване, добавяне, бележка, връзки, експорт
    r = w.post("/cases", data={"title": "Тест", "entity_id": "p:hashA"})
    cid = r.url.path.rsplit("/", 1)[-1]
    w.post(f"/cases/{cid}/add", data={"entity_id": "p:hashB", "note": "защо"})
    w.post(f"/cases/{cid}/note", data={"text": "бележка"})
    assert "бележка" in w.get(f"/cases/{cid}").text
    export = w.get(f"/cases/{cid}/export.json").json()
    assert {"c:111111111", "c:222222222"} <= {e["id"] for e in export["entities"]}  # пътят минава през фирмите
    assert len(export["links"]) >= 3
    # документ: ЕИК и име се разпознават и влизат в казуса
    r = w.post("/docs", data={"case_id": cid}, files={"file": ("d.txt", "Договор с 111111111 и ПЕТЪР ПРИМЕРОВ".encode())})
    assert "АЛФА ТЕСТ" in r.text and "ПЕТЪР ПРИМЕРОВ" in r.text
    assert w.post("/docs", files={"file": ("x.exe", b"MZ")}).status_code == 400
    for url in ["/donations", "/eufunds", "/e/party:партия тест", "/e/c:333333333", "/matches", "/matches?status=open",
                "/buyers", "/rings/connect", "/e/c:000000001", "/e/c:444444444",
                f"/cases/{cid}/report", "/path/report?a=p:hashB&b=p:hashA"]:
        assert w.get(url).status_code == 200, url
    assert "Хронология" in w.get(f"/cases/{cid}/report", params={"format": "md"}).text
    assert "Доставчици" in w.get("/e/c:000000001").text
    r = w.post("/match/decide", data={"ext_id": "os:Q1", "tr_id": "p:hashB", "status": "rejected"})
    assert r.status_code == 200 and not conn.execute("SELECT 1 FROM links WHERE src='os:Q1' AND dst='p:hashB'").fetchone()
    for url in ["/map", "/api/map", "/media", "/sanctions", "/declarations", "/audit", "/e/c:111111111",
                "/export/c:111111111.graphml", f"/cases/{cid}/export.graphml"]:
        assert w.get(url).status_code == 200, url
    assert "<graphml" in w.get("/export/c:111111111.graphml").text
    assert "Живот на фирмата" in w.get("/e/c:111111111").text
    assert conn.execute("SELECT count(*) FROM audit WHERE target='/match/decide'").fetchone()[0] >= 1
    assert "ГАМА ПРОЕКТ" in w.get("/eufunds").text
    # след първия потребител всичко изисква вход
    users.add(conn, "ana", "достатъчно-дълга-парола")
    assert w.get("/").status_code == 401
    assert w.get("/", auth=("ana", "достатъчно-дълга-парола")).status_code == 200


@pytest.mark.skipif(not ocr.tesseract(), reason="Tesseract не е инсталиран")
def test_ocr_scanned_pdf(conn, monkeypatch):
    """Сканиран PDF (само картина, без текстов слой): ЕИК и име се разпознават с OCR."""
    from PIL import Image, ImageDraw, ImageFont
    img = Image.new("RGB", (1700, 600), "white")
    font = ImageFont.truetype(r"C:\Windows\Fonts\arial.ttf", 48)
    ImageDraw.Draw(img).text((80, 120), "ДОГОВОР\nс АЛФА ТЕСТ, ЕИК 111111111\nпредставлявано от ИВАН ТЕСТОВ", fill="black", font=font, spacing=30)
    buf = io.BytesIO()
    img.save(buf, "PDF", resolution=150)
    text, note = ocr.extract("scan.pdf", buf.getvalue())
    assert "111111111" in text and "OCR" in note
    monkeypatch.setenv("BGOSINT_DB", conn.execute("PRAGMA database_list").fetchone()["file"])
    from bgosint.app import app
    r = TestClient(app).post("/docs", files={"file": ("scan.pdf", buf.getvalue(), "application/pdf")})
    assert "АЛФА ТЕСТ" in r.text and "ИВАН ТЕСТОВ" in r.text and "OCR" in r.text
