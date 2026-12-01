import io
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

import zipfile

from bgosint import (analysis, casework, cik, db, declarations, donations, eop, eufunds, geo, graph, ingest_tr, isun, media,
                     match, nlp, ocr, opensanctions, leads, ministers, parliament, subsidies, ted, users)

FIX = Path(__file__).parent / "fixtures"

TED_NOTICE = {  # реална структура на отговора на TED API v3
    "publication-number": "1-2024", "publication-date": "2024-02-01+01:00", "contract-conclusion-date": ["2024-02-01+02:00"],
    "buyer-name": {"bul": ["ОБЩИНА ТЕСТ"]}, "buyer-identifier": ["000000001"],
    "winner-name": {"bul": ["АЛФА ТЕСТ ЕООД", "АЛФА ТЕСТ ЕООД"]}, "winner-identifier": ["206111111", "206111111"],
    "result-value-notice": "195583", "tender-value-cur": ["BGN"], "received-submissions-type-val": ["1", "1"],
    "procedure-type": "open", "notice-title": {"bul": "България – Строителство – Ремонт на улица"},
}


DONATIONS = [  # реална структура на отговора на ЕРИК (без данните за контакт)
    {"fullName": "Георги  Новов Новов", "donateTo": "ПАРТИЯ ТЕСТ - Партия", "donationDate": "2024-03-10T00:00:00",
     "donationType": "Парично", "donationPrice": 5000.0, "donationValue": 0.0},
    {"fullName": "Иван Тестов", "donateTo": "ПАРТИЯ ТЕСТ - Партия", "donationDate": "2024-03-11T00:00:00",
     "donationType": "Парично", "donationPrice": 100.0, "donationValue": 0.0},
]


ISUN = {  # реална структура на отговора на ИСУН Open Data API (съкратена)
    "projects": [{"id": "BG16RFOP001-1.001-0001", "projectBeneficiary": {"entityId": "b1"}}],
    "contracts": [{"entityId": "w1", "contractId": "BG16RFOP001-1.001-0001(ДОГ-1/01.03.2024)",
                   "signatureDate": "2024-03-01T00:00:00", "amount": 195583.0, "description": "Ремонт на училище",
                   "subcontractEntities": [{"entityId": "s1"}]}],
    "entities": [{"entityId": "b1", "entityUin": "000000001", "entityName": "ОБЩИНА ТЕСТ"},
                 {"entityId": "w1", "entityUin": "222222222", "entityName": "БЕТА ХОЛДИНГ ГРУП ООД"},
                 {"entityId": "s1", "entityUin": "444444444", "entityName": "ДЕЛТА ТЕСТ ЕООД"}],
}

CIK_CANDIDATES = "101;0101. Тест;1;ПАРТИЯ ТЕСТ;101;Георги Новов Новов;\n101;0101. Тест;1;ПАРТИЯ ТЕСТ;102;Иван Тестов;\n"

DFZ_CSV = ('"Име или код на бенефициент";"Фамилно име на бенефициент";"Група";"Област";"Община";"Код";"Интервенция";'
           '"Обща сума"\n"АЛФА ТЕСТ ЕООД";"-";"-";"Видин";"Видин";"-";"Общо";"19558.3"\n'
           '"АЛФА ТЕСТ ЕООД";"-";"-";"Видин";"Видин";"I.1";"Интервенция";"9779.15"\n'
           '"ИВАН";"ТЕСТОВ";"-";"Видин";"Видин";"-";"Общо";"500"\n').encode("cp1251")


RIGGED = [  # Алфа и Делта са на един адрес и „се състезават“; общината възлага все на Алфа с една оферта
    dict(TED_NOTICE, **{"publication-number": f"{i}-2024", "contract-conclusion-date": [f"2024-0{i}-01+02:00"],
                        "organisation-name-tenderer": {"bul": ["АЛФА ТЕСТ ЕООД", "ДЕЛТА ТЕСТ ЕООД"]},
                        "organisation-identifier-tenderer": ["206111111", "444444444"]})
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
    # флаговете ползват само „потвърдено“/„много вероятно“: тук самоличността е потвърдена от журналист
    for ext, tr in (("os:NK-1", "p:hashC"), ("os:Q3", "p:hashP"), ("don:георги новов новов", "p:hashC")):
        match.decide(c, ext, tr, "confirmed", "документ от регистър: тест")
    db.reindex(c)
    analysis.run(c)
    return c


def test_import_tr(conn):
    alfa = conn.execute("SELECT * FROM entities WHERE id='c:206111111'").fetchone()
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
    assert conn.execute("SELECT winner_id FROM contracts WHERE notice='2-2024'").fetchone()[0] == "c:206111111"


def test_paths(conn):
    nodes, links = graph.shortest_path(conn, "p:hashB", "p:hashA", "2024-02-01")
    assert nodes == ["p:hashB", "c:222222222", "c:206111111", "p:hashA"] and len(links) == 3
    assert graph.shortest_path(conn, "p:hashB", "p:hashA", "2024-04-01") is None
    nodes, _ = graph.shortest_path(conn, "p:hashA", "c:000000001")  # през поръчка
    assert nodes[-1] == "c:000000001"
    assert graph.shortest_path(conn, "p:hashA", "c:000000001", groups=("mgmt", "own")) is None


def test_flags_and_rings(conn):
    codes = {r["code"] for r in conn.execute("SELECT code FROM flags WHERE entity_id='c:222222222'")}
    assert "pep" in codes and "offshore" in codes  # ПЕП по име; собственик от БВО
    assert conn.execute("SELECT code FROM flags WHERE entity_id='c:206111111' AND code='single_bid'").fetchone()
    assert conn.execute("SELECT code FROM flags WHERE entity_id='c:206111111' AND code='new_winner'").fetchone()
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
    assert link()["confidence"] == 60  # уникално, но само две имена: „възможно“
    assert link()["confidence"] < match.STRONG  # не влиза във флаговете и следите
    assert conn.execute("SELECT confidence FROM links WHERE src='os:Q3'").fetchone()[0] == 100  # потвърдено в fixture-а
    match.decide(conn, "os:Q1", "p:hashB", "rejected")
    assert link() is None
    opensanctions.import_csv(conn, FIX / "bg_parliament.csv", "bg_parliament")  # повторен импорт
    assert link() is None  # отхвърленото не се връща
    match.decide(conn, "os:Q1", "p:hashB", "confirmed")
    assert link()["confidence"] == 100


def test_identity_levels():
    s = lambda ok, w: ("x", ok, w)  # noqa: E731
    assert match.classify([s(True, 2), s(True, 2), s(False, 1)])[:2] == (90, "много вероятно")
    assert match.classify([s(True, 2), s(True, 1)])[:2] == (60, "възможно")  # само името и слаб признак
    assert match.classify([s(True, 2), s(True, 2), s(False, 2)])[:2] == (30, "съмнително")  # силно ✕ надделява
    assert match.classify([s(True, 2), s(False, 3)])[1] == "различни лица"  # напр. различна рождена дата
    assert match.classify([s(True, 2)], decision="rejected")[1] == "различни лица"
    assert match.classify([s(False, 2)], decision="confirmed")[:2] == (100, "потвърдено")
    assert match.classify([s(True, 2)], documented=True)[0] == 100
    assert match.classify([s(True, 2), s(True, 2), s(True, 2)])[0] < 100  # без документ никога 100
    assert match.level_name(90) == "много вероятно" and match.level_name(60) == "възможно"


def test_identity_evidence(conn):
    def person(eid, name, address=None):
        db.upsert_entity(conn, eid, "person", name, "тест", address=address)
    link = lambda ext, tr: conn.execute("INSERT INTO links VALUES(?, ?, ?, '', NULL, 'тест', NULL, '', 50)",  # noqa: E731
                                        (ext, tr, match.MATCH_ROLE))
    level = lambda ext, tr: match.assess(conn, ext, tr)[1]  # noqa: E731
    # съименници: 4 лица в ТР със същото име -> силно ✕
    for i in range(4):
        person(f"p:dim{i}", "ДИМО ДИМОВ ДИМОВ")
    person("os:D", "ДИМО ДИМОВ ДИМОВ")
    link("os:D", "p:dim0")
    assert ("съименници в ТР: 3", False, 2) in match.evidence(conn, "os:D", "p:dim0")
    assert level("os:D", "p:dim0") == "съмнително"
    # община: фирмата е в Банско; кандидатура в Банско -> много вероятно, в далечна Варна -> противоречие
    conn.executemany("INSERT OR REPLACE INTO places VALUES(?, ?, ?, ?)",
                     [("банско", "Банско", 41.84, 23.49), ("варна", "Варна", 43.21, 27.91)])
    db.upsert_entity(conn, "c:999999999", "company", "ЗЕТА ЕООД", "тест", address="гр. Банско")
    conn.execute("INSERT OR REPLACE INTO company_place VALUES('c:999999999', 'банско')")
    conn.executemany("INSERT OR REPLACE INTO company_place VALUES(?, 'софия')", [(f"c:s{i}",) for i in range(100)])  # Банско е малко
    person("p:zz", "ЗАХАРИ ЗАХАРИЕВ ЗАХАРИЕВ")
    conn.execute("INSERT INTO links VALUES('p:zz', 'c:999999999', 'управител', '2015-01-01', NULL, 'ТР', NULL, '', NULL)")
    person("cik:1:z", "ЗАХАРИ ЗАХАРИЕВ ЗАХАРИЕВ", "община Банско")
    person("cik:2:z", "ЗАХАРИ ЗАХАРИЕВ ЗАХАРИЕВ", "община Варна")
    link("cik:1:z", "p:zz")
    link("cik:2:z", "p:zz")
    assert level("cik:1:z", "p:zz") == "много вероятно"  # единствен с пълното име + фирма в общината
    ev = match.evidence(conn, "cik:2:z", "p:zz")
    assert ("друга кандидатура със същото име в община Банско", False, 2) in ev
    assert level("cik:2:z", "p:zz") == "съмнително"
    # възраст: роля в ТР отпреди пълнолетие спрямо публикуваната рождена дата
    person("os:Y", "ЗАХАРИ ЗАХАРИЕВ ЗАХАРИЕВ")
    conn.execute("INSERT INTO tags VALUES('os:Y', 'ПЕП', 'народен представител роден(а) 2001-05-05', 'тест')")
    link("os:Y", "p:zz")
    assert any("преди пълнолетие" in t and ok is False for t, ok, _ in match.evidence(conn, "os:Y", "p:zz"))
    # reassess записва нивото и причините
    match.reassess(conn)
    r = conn.execute("SELECT confidence, note FROM links WHERE src='cik:1:z'").fetchone()
    assert r["confidence"] == 90 and r["note"].startswith("най-вероятно същото лице: ✓")


def test_common_name_in_big_city(conn):
    """Единствен в ТР с често име и фирма в голям град: не стига за „много вероятно“."""
    for i in range(40):  # „Иван“, „Иванов“ и „Иванов“ са чести поотделно
        db.upsert_entity(conn, f"p:a{i}", "person", f"ИВАН ИВАНОВ ПЕТРОВ{i}", "тест")
        db.upsert_entity(conn, f"p:b{i}", "person", f"ГЕОРГИ{i} ИВАНОВ ИВАНОВ", "тест")
        db.upsert_entity(conn, f"p:c{i}", "person", f"ИВАН ПЕТРОВ{i} ИВАНОВ", "тест")
        conn.execute("INSERT OR REPLACE INTO company_place VALUES(?, 'варна')", (f"c:v{i}",))  # много фирми във Варна
    conn.execute("INSERT OR REPLACE INTO places VALUES('варна', 'Варна', 43.21, 27.91)")
    db.upsert_entity(conn, "c:888888888", "company", "ЕТА ЕООД", "тест", address="гр. Варна")
    conn.execute("INSERT OR REPLACE INTO company_place VALUES('c:888888888', 'варна')")
    db.upsert_entity(conn, "p:ii", "person", "ИВАН ИВАНОВ ИВАНОВ", "тест")
    conn.execute("INSERT INTO links VALUES('p:ii', 'c:888888888', 'управител', '2015-01-01', NULL, 'ТР', NULL, '', NULL)")
    db.upsert_entity(conn, "cik:3:i", "person", "ИВАН ИВАНОВ ИВАНОВ", "тест", address="община Варна")
    match._names.clear()  # честотите на имената се пазят за процеса
    assert match.expected_namesakes(conn, "ИВАН ИВАНОВ ИВАНОВ") > 1
    ev = match.evidence(conn, "cik:3:i", "p:ii")
    assert ("единствен с това име в ТР", True, 1) in ev  # свален до слаб
    assert any(t.startswith("често име в голям град") and ok is False for t, ok, _ in ev)
    assert match.assess(conn, "cik:3:i", "p:ii")[1] == "възможно"


def test_family_and_procurement_flags(conn):
    flags = lambda eid: {r["code"] for r in conn.execute("SELECT code FROM flags WHERE entity_id=?", (eid,))}  # noqa: E731
    assert conn.execute("SELECT 1 FROM links WHERE src='p:hashP' AND dst='p:hashS' AND role LIKE '≈ възможен родител%'").fetchone()
    assert conn.execute("SELECT count(*) FROM links WHERE role LIKE '≈ възможен родител%'").fetchone()[0] == 1  # една на двойка
    assert {"family_transfer", "pep_family", "collusion"} <= flags("c:444444444")
    assert {"collusion", "concentration", "single_bid_pair"} <= flags("c:206111111")
    assert "cover_bidder" in flags("c:444444444")  # 6 участия, нито една победа, винаги губи от Алфа
    detail = conn.execute("SELECT detail FROM flags WHERE entity_id='c:206111111' AND code='collusion'").fetchone()[0]
    assert "общ адрес" in detail


def test_ring_to_ring_path(conn):
    nodes, _ = graph.shortest_path(conn, ["p:hashB", "x"], ["c:206111111", "y"])
    assert nodes[0] == "p:hashB" and nodes[-1] == "c:206111111"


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


def test_kpk_namesakes_stay_apart(conn, tmp_path):
    """Двама души с еднакво име (различен GUID в КПК) са две лица; старият слят запис изчезва."""
    a, b = "AAAAAAAA-0000-0000-0000-000000000001", "BBBBBBBB-0000-0000-0000-000000000002"
    inst = lambda i, f: (f'<Institution Name="{i}"><Person><Name>Стефан Димитров Димитров</Name><Position>'  # noqa: E731
                         f'<Name>Длъжност</Name><Declaration><xmlFile>{f}</xmlFile></Declaration></Position></Person></Institution>')
    d = tmp_path / "2025"
    d.mkdir()
    (d / "list.xml").write_text(f'<root><Category Name="К">{inst("Посолство", a + "1.xml")}{inst("Димитровград", b + "2.xml")}'
                                '</Category></root>', "utf-8")
    for f in (a + "1.xml", b + "2.xml"):
        (d / f).write_bytes((FIX / "kpk" / "2025" / "TEST-1.xml").read_bytes())
    db.upsert_entity(conn, "kpk:стефан димитров димитров", "person", "Стефан Димитров Димитров", "КПК")  # слят от стар внос
    conn.execute("INSERT INTO tags VALUES('kpk:стефан димитров димитров', 'ПЕП', 'стара слята длъжност', 'КПК')")
    declarations.import_year(conn, "2025", tmp_path)
    ids = {r[0] for r in conn.execute("SELECT entity_id FROM tags WHERE detail LIKE 'Длъжност, %'")}
    assert ids == {f"kpk:стефан димитров димитров|{a}", f"kpk:стефан димитров димитров|{b}"}
    assert not conn.execute("SELECT 1 FROM entities WHERE id = 'kpk:стефан димитров димитров'").fetchone()
    assert conn.execute(f"SELECT detail FROM tags WHERE entity_id = 'kpk:стефан димитров димитров|{b}'").fetchone()[0] \
        == "Длъжност, Димитровград (2025)"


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
    assert "phoenix" in flags("c:206111111") and "phoenix" in flags("c:444444444")


def test_media_geo_nlp_users():
    page = ("<td>4 ВЕНДЕТА ЕООД</td><td>ЕИК</td><td>202189306</td><td>Органи на управление</td><td>Петър Димитров Димов</td>"
            "<td>Едноличен собственик на капитала&nbsp;</td><td>Петър Димитров Димов</td><td>Договори за разпространение</td>")
    item = media.parse(page)[0]
    assert item["uic"] == "202189306" and "Едноличен собственик на капитала: Петър Димитров Димов" in item["owners"]
    assert geo.settlement("Държава: БЪЛГАРИЯ Населено място: гр. Исперих, п.к. 7400") == "исперих"
    assert geo.settlement("София (столица)") == "софия"
    text = "Договор между „Алфа Тест“ ЕООД, ЕИК 206111111, представлявано от Иван Петров Иванов, и ГАМА ПРОЕКТ ЕООД."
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


def test_isun_cik_subsidies(conn, tmp_path):
    isun.store(conn, ISUN)
    with zipfile.ZipFile(tmp_path / "mi.zip", "w") as z:
        z.writestr("ОС/local_candidates_29.10.2023.txt", CIK_CANDIDATES)
    cik.run(conn, tmp_path / "mi.zip")
    match.decide(conn, "cik:101:георги новов новов", "p:hashC", "confirmed", "документ от регистър: тест")
    # избран е: подал е декларация пред КПК като съветник в същата община
    db.upsert_entity(conn, "kpk:георги новов новов", "person", "Георги Новов Новов", "КПК")
    conn.execute("INSERT INTO tags VALUES('kpk:георги новов новов', 'ПЕП', 'Общински съветник, Тест (2024)', 'КПК')")
    (tmp_path / "2025-Видин.csv").write_bytes(DFZ_CSV)
    subsidies.import_csv(conn, tmp_path / "2025-Видин.csv", 2025)
    analysis.run(conn)
    c = conn.execute("SELECT * FROM contracts WHERE id LIKE 'isun:%'").fetchone()
    assert (c["buyer_id"], c["winner_id"], round(c["value"])) == ("c:000000001", "c:222222222", 100000)
    assert conn.execute("SELECT 1 FROM links WHERE src='c:444444444' AND dst='c:222222222' AND role='подизпълнител'").fetchone()
    # кандидатът с пълно име се свързва с ТР, а фирмата му печели от същата община
    assert conn.execute("SELECT dst FROM links WHERE src='cik:101:георги новов новов' AND role LIKE '≈%'").fetchone()[0] == "p:hashC"
    assert not conn.execute("SELECT 1 FROM links WHERE src='cik:101:иван тестов' AND role LIKE '≈%'").fetchone()
    codes = {r[0] for r in conn.execute("SELECT code FROM flags WHERE entity_id='c:222222222'")}
    assert {"local_politician", "local_contract"} <= codes
    assert any(l["story"] == "local_money" for l in leads.generate(conn, story="local_money"))
    # субсидиите: само общият ред на фирмата, с ЕИК по еднозначно име; физическото лице не се внася
    rows = conn.execute("SELECT beneficiary_id, round(eu_budget) FROM eu_projects WHERE id LIKE 'dfz:%'").fetchall()
    assert [tuple(r) for r in rows] == [("c:206111111", 10000.0)]


MP_PROFILE = {  # реална структура на /api/v1/mp-profile (съкратена)
    "A_ns_MP_id": 9001, "A_ns_MPL_Name1": "ГЕОРГИ", "A_ns_MPL_Name2": "НОВОВ", "A_ns_MPL_Name3": "НОВОВ",
    "A_ns_CoalL_value": "ПАРТИЯ ТЕСТ",
    "mshipList": [{"A_ns_CT_id": 1, "A_ns_CL_value": "51-во Народно събрание", "A_ns_MP_PosL_value": "член",
                   "A_ns_MSP_date_F": "2024-11-11", "A_ns_MSP_date_T": "2026-03-26"},
                  {"A_ns_CT_id": 3, "A_ns_CL_value": "Комисия по европейските фондове", "A_ns_MP_PosL_value": "член",
                   "A_ns_MSP_date_F": "2024-11-20", "A_ns_MSP_date_T": "9999-12-31"}],
    "legImportList": [{"DAT_DOC": "2025-01-15", "RN_DOC": "51-554-01-1", "ANOT": "Законопроект за изменение на Закона за туризма"}],
}


def test_parliament(conn):
    assert parliament.store(conn, [MP_PROFILE]) == 1
    assert conn.execute("SELECT dst FROM links WHERE src='ns:9001' AND role LIKE '≈%'").fetchone()[0] == "p:hashC"
    match.decide(conn, "ns:9001", "p:hashC", "confirmed", "документ от регистър: тест")
    assert conn.execute("SELECT end FROM positions WHERE entity_id='ns:9001'").fetchone()[0] == "2026-03-26"
    assert conn.execute("SELECT 1 FROM events WHERE entity_id='ns:9001' AND kind='bill'").fetchone()
    analysis.run(conn)
    # собственикът на Бета е в комисията по еврофондове, а Бета получава еврофондове
    detail = conn.execute("SELECT detail FROM flags WHERE entity_id='c:222222222' AND code='mp_interest'").fetchone()[0]
    assert "европейските фондове" in detail and "туризма" not in detail
    assert parliament.store(conn, [MP_PROFILE]) == 1  # повторен внос не дублира
    assert conn.execute("SELECT count(*) FROM events WHERE entity_id='ns:9001'").fetchone()[0] == 1


def test_ministers(conn):
    b = lambda **kw: {k: {"value": v} for k, v in kw.items()}  # реална структура на SPARQL JSON отговора
    rows = [b(p="http://www.wikidata.org/entity/Q1", pLabel="Георги Новов", full="Георги Новов Новов",
              posLabel="министър на туризма", cabLabel="Правителство на Тест", start="2023-06-06T00:00:00Z"),
            b(p="http://www.wikidata.org/entity/Q1", pLabel="Георги Новов", full="Бате Жоро (прякор)",
              posLabel="министър на туризма", cabLabel="Правителство на Тест", start="2023-06-06T00:00:00Z")]
    assert ministers.store(conn, rows) == (1, 1)
    assert conn.execute("SELECT dst FROM links WHERE src='wd:Q1' AND role LIKE '≈%'").fetchone()[0] == "p:hashC"
    pos = conn.execute("SELECT post, start, end FROM positions WHERE entity_id='wd:Q1'").fetchall()
    assert [tuple(r) for r in pos] == [("министър на туризма, Правителство на Тест", "2023-06-06", None)]
    assert conn.execute("SELECT 1 FROM tags WHERE entity_id='wd:Q1' AND tag='ПЕП'").fetchone()


def test_web(conn, tmp_path, monkeypatch):
    dbfile = conn.execute("PRAGMA database_list").fetchone()["file"]
    monkeypatch.setenv("BGOSINT_DB", dbfile)
    from bgosint.app import app
    w = TestClient(app)
    for url in ["/", "/search?q=ivan", "/e/c:206111111", "/e/p:hashA", "/path?a=p:hashB&b=p:hashA&date=2024-02-01",
                "/flags", "/flags?code=pep", "/rings", "/contracts", "/contracts?single=1", "/peps", "/offshore",
                "/watch", "/cases", "/docs", "/sources"]:
        r = w.get(url)
        assert r.status_code == 200, url
    assert "ИВАН ТЕСТОВ" in w.get("/search", params={"q": "ivan"}).text
    g = w.get("/api/graph/c:206111111", params={"depth": 2, "date": "2024-02-01"}).json()["elements"]
    assert {"p:hashA", "p:hashB"} <= {e["data"]["id"] for e in g}
    assert w.get("/e/c:206111111", params={"date": "x"}).status_code == 200
    assert w.get("/path", params={"a": "x", "b": "y", "date": "не-дата"}).status_code == 400
    assert w.get("/e/c:000").status_code == 404
    # наблюдение
    w.post("/watch/c:206111111")
    assert "АЛФА ТЕСТ" in w.get("/watch").text
    # казус: създаване, добавяне, бележка, връзки, експорт
    r = w.post("/cases", data={"title": "Тест", "entity_id": "p:hashA"})
    cid = r.url.path.rsplit("/", 1)[-1]
    w.post(f"/cases/{cid}/add", data={"entity_id": "p:hashB", "note": "защо"})
    w.post(f"/cases/{cid}/note", data={"text": "бележка"})
    assert "бележка" in w.get(f"/cases/{cid}").text
    export = w.get(f"/cases/{cid}/export.json").json()
    assert {"c:206111111", "c:222222222"} <= {e["id"] for e in export["entities"]}  # пътят минава през фирмите
    assert len(export["links"]) >= 3
    # документ: ЕИК и име се разпознават и влизат в казуса
    r = w.post("/docs", data={"case_id": cid}, files={"file": ("d.txt", "Договор с 206111111 и ПЕТЪР ПРИМЕРОВ".encode())})
    assert "АЛФА ТЕСТ" in r.text and "ПЕТЪР ПРИМЕРОВ" in r.text
    assert w.post("/docs", files={"file": ("x.exe", b"MZ")}).status_code == 400
    for url in ["/donations", "/eufunds", "/e/party:партия тест", "/e/c:333333333", "/matches", "/matches?status=open",
                "/buyers", "/rings/connect", "/e/c:000000001", "/e/c:444444444",
                f"/cases/{cid}/report", "/path/report?a=p:hashB&b=p:hashA"]:
        assert w.get(url).status_code == 200, url
    assert "Хронология" in w.get(f"/cases/{cid}/report", params={"format": "md"}).text
    assert "Доставчици" in w.get("/e/c:000000001").text
    assert w.post("/leads/dismiss", data={"key": "rigging:c:206111111", "reason": ""}).status_code == 400
    w.post("/leads/dismiss", data={"key": "rigging:c:206111111", "reason": "скучно"})
    assert "rigging:c:206111111" not in w.get("/leads").text and "скучно" in w.get("/leads?dismissed=1").text
    assert conn.execute("SELECT detail FROM audit WHERE target='rigging:c:206111111'").fetchone()[0] == "скучно"
    w.post("/leads/restore", data={"key": "rigging:c:206111111"})
    assert "rigging:c:206111111" in w.get("/leads").text
    # потвърждение само с доказателство; признаците за самоличност се показват
    assert "три имена" in w.get("/matches").text or "имена" in w.get("/matches").text
    assert w.post("/match/decide", data={"ext_id": "os:Q1", "tr_id": "p:hashB", "status": "confirmed"}).status_code == 400
    assert w.post("/match/decide", data={"ext_id": "os:Q1", "tr_id": "p:hashB", "status": "confirmed",
                                         "evidence": "друго (описано)"}).status_code == 400
    w.post("/match/decide", data={"ext_id": "os:Q1", "tr_id": "p:hashB", "status": "confirmed",
                                  "evidence": "отговор по ЗДОИ", "how": "писмо 123"})
    assert conn.execute("SELECT note FROM match_decisions WHERE ext_id='os:Q1'").fetchone()[0] == "отговор по ЗДОИ: писмо 123"
    r = w.post("/match/decide", data={"ext_id": "os:Q1", "tr_id": "p:hashB", "status": "rejected"})
    assert r.status_code == 200 and not conn.execute("SELECT 1 FROM links WHERE src='os:Q1' AND dst='p:hashB'").fetchone()
    for url in ["/map", "/api/map", "/media", "/sanctions", "/declarations", "/audit", "/e/c:206111111",
                "/export/c:206111111.graphml", f"/cases/{cid}/export.graphml"]:
        assert w.get(url).status_code == 200, url
    assert "<graphml" in w.get("/export/c:206111111.graphml").text
    assert "Живот на фирмата" in w.get("/e/c:206111111").text
    life = w.get("/life/c:206111111").text
    assert "събития" in life and "<li><time>" in life
    assert w.get("/peps", params={"group": "mp", "firms": 1, "q": "представител"}).status_code == 200
    # лице с няколко категории: един ред, всички категории в него
    conn.execute("INSERT INTO tags VALUES('kpk:георги новов новов', 'ПЕП', 'Председател, ПАРТИЯ ТЕСТ (2026)', 'КПК')")
    conn.commit()
    peps = w.get("/peps", params={"q": "новов"}).text
    assert peps.count('href="/e/kpk%3A') == 1 and "Председател, ПАРТИЯ ТЕСТ" in peps and "51-во Народно събрание" in peps
    for url in ["/flags?page=2", "/peps?page=2", "/declarations?page=2", "/matches?page=2", "/leads?page=2"]:
        assert w.get(url).status_code == 200, url
    assert conn.execute("SELECT count(*) FROM audit WHERE target='/match/decide'").fetchone()[0] >= 1
    assert "ГАМА ПРОЕКТ" in w.get("/eufunds").text
    # следи → казус като работно място
    assert "Започни разследване" in w.get("/").text and w.get("/leads?story=rigging").status_code == 200
    r = w.post("/leads/start", data={"key": "rigging:c:206111111"})
    lid = r.url.path.rsplit("/", 1)[-1]
    assert "Твърдения за проверка" in r.text and "АЛФА ТЕСТ" in r.text
    assert w.post("/leads/start", data={"key": "rigging:c:000"}).status_code == 404
    assert w.post(f"/cases/{lid}/status", data={"status": "ready"}).status_code == 409
    w.post(f"/cases/{lid}/hypothesis", data={"hypothesis": "Алфа и Делта са един играч"})
    w.post(f"/cases/{lid}/claims", data={"text": "Общ управител", "url": "https://example.org/tr"})
    w.post(f"/cases/{lid}/replies", data={"party": "АЛФА ТЕСТ", "channel": "имейл"})
    w.post(f"/cases/{lid}/sources", data={"kind": "човек", "title": "служител в общината", "confidential": "true"})
    claim = conn.execute("SELECT id FROM case_claims WHERE case_id=? AND ext_id IS NULL LIMIT 1", (lid,)).fetchone()[0]
    assert w.post(f"/cases/{lid}/claims/{claim}", data={"status": "confirmed"}).status_code == 400  # без „как“
    assert w.post(f"/cases/{lid}/claims/{claim}", data={"status": "confirmed", "how": "решение на КЗК"}).status_code == 200
    page = w.get(f"/cases/{lid}").text
    assert "Алфа и Делта са един играч" in page and "служител в общината" in page and "решение на КЗК" in page
    ex = w.get(f"/cases/{lid}/export.json").json()
    assert ex["claims"] and ex["replies"][0]["party"] == "АЛФА ТЕСТ"
    assert "служител в общината" not in str(ex["sources"])  # поверителният източник не излиза
    assert "Следа" in w.get("/cases").text
    # чернова на материал: потвърденото е в текста, отвореното – само в „Непроверено“, плюс какво пречи
    d = w.get(f"/cases/{lid}/draft").text
    assert "Не е готово за публикуване" in d and "Общ управител" in d and "решение на КЗК" in d
    body = d.split("Непроверено")[0]
    assert "АЛФА ТЕСТ" in body and "служител в общината" not in d  # поверителният източник не излиза
    md = w.get(f"/cases/{lid}/draft", params={"format": "md"}).text
    assert md.startswith("# ") and "## Източници" in md
    # след първия потребител всичко изисква вход
    users.add(conn, "ana", "достатъчно-дълга-парола")
    assert w.get("/").status_code == 401
    assert w.get("/", auth=("ana", "достатъчно-дълга-парола")).status_code == 200
    # публичен режим: без вход само публичните страници, без флагове и ≈ съвпадения
    monkeypatch.setenv("BGOSINT_PUBLIC", "1")
    assert w.get("/", follow_redirects=False).headers["location"] == "/search"
    for url in ["/leads", "/flags", "/cases", "/matches", "/api/map"]:
        assert w.get(url).status_code == 401, url
    assert w.post("/watch/c:206111111").status_code == 401
    page = w.get("/e/c:206111111").text
    assert page.count("⚑") == 0 and "≈ възможно" not in page and "Вход за журналисти" in page
    assert w.get("/api/entity/c:206111111").json()["flags"] == []
    g = w.get("/api/graph/p:hashB", params={"groups": "match,own,mgmt"}).json()["elements"]
    assert all(e["data"].get("group") not in ("match", "family") and not e["data"].get("score") for e in g)
    for url in ["/search?q=ivan", "/contracts?flagged=1", "/buyers", "/eufunds", "/sources", "/life/c:206111111"]:
        r = w.get(url)
        assert r.status_code == 200 and "⚑" not in r.text, url
    assert "Флагове" in w.get("/e/c:206111111", auth=("ana", "достатъчно-дълга-парола")).text
    for _ in range(10):
        w.get("/search", auth=("ana", "грешна-парола-123"))
    assert w.get("/search", auth=("ana", "достатъчно-дълга-парола")).status_code == 429


def test_leads(conn):
    found = {l["key"]: l for l in leads.generate(conn, limit=100)}
    lead = found["politics_money:c:222222222"]  # ПЕП по име + еврофондове
    assert lead["amount"] > 0 and "БЕТА ХОЛДИНГ ГРУП" in lead["sentence"] and "еврофондове" in lead["sentence"]
    assert any(e["url"] for e in lead["evidence"])  # доказателство с линк (Kohesio)
    assert not any(m["tr_id"] == "p:hashB" for m in lead["matches"])  # ≈ ПЕТЪР ПРИМЕРОВ е само „възможно“: не влиза
    assert "rigging:c:206111111" in found
    assert all(l["amount"] for l in found.values() if l["story"] in ("politics_money", "fast_money", "offshore_money"))
    assert "ГЕОРГИ НОВОВ НОВОВ има връзка" in found["sanctions:p:hashC"]["sentence"]  # лице: без „фирмата“
    top = leads.generate(conn, limit=6, distinct=True)
    assert len({l["entity_id"] for l in top}) == len(top)
    assert leads.get(conn, "politics_money:c:222222222")["key"] == lead["key"]
    assert leads.get(conn, "nope:c:1") is None and leads.get(conn, "politics_money:c:000") is None
    # отхвърлена следа не се връща; с причина, и може да се върне
    with pytest.raises(ValueError):
        leads.dismiss(conn, "rigging:c:206111111", "  ")
    leads.dismiss(conn, "rigging:c:206111111", "вече писано", "ана")
    assert "rigging:c:206111111" not in {l["key"] for l in leads.generate(conn, limit=100)}
    assert [l["dismissed"]["reason"] for l in leads.dismissed(conn)] == ["вече писано"]
    leads.restore(conn, "rigging:c:206111111")
    assert "rigging:c:206111111" in {l["key"] for l in leads.generate(conn, limit=100)} and not leads.dismissed(conn)


def test_case_workspace(conn):
    # „много вероятно“, но непотвърдено: влиза в следата и става задължително твърдение в казуса
    conn.execute("UPDATE links SET confidence = 90 WHERE src = 'os:Q1' AND dst = 'p:hashB'")
    cid = casework.start_from_lead(conn, leads.get(conn, "politics_money:c:222222222"))
    assert casework.start_from_lead(conn, leads.get(conn, "politics_money:c:222222222")) == cid  # не дублира
    case = conn.execute("SELECT * FROM cases WHERE id=?", (cid,)).fetchone()
    assert case["status"] == "lead" and "БЕТА ХОЛДИНГ ГРУП" in case["hypothesis"]
    assert {"c:222222222", "p:hashB"} <= {r[0] for r in conn.execute("SELECT entity_id FROM case_items WHERE case_id=?", (cid,))}
    assert casework.sources(conn, cid)  # линковете от следата влизат в дневника
    assert leads.get(conn, "politics_money:c:222222222")["case_id"] == cid
    claims = casework.claims(conn, cid)
    pep = next(k for k in claims if k["tr_id"] == "p:hashB")
    assert pep["state"] == "open"
    assert casework.set_status(conn, cid, "checking") == []
    b = casework.blockers(conn, cid, "ready")
    assert any("≈" in x for x in b) and any("не са проверени" in x for x in b)
    # обикновено твърдение не се потвърждава без „как“
    other = next(k for k in claims if not k["ext_id"])
    with pytest.raises(ValueError):
        casework.check_claim(conn, cid, other["id"], "confirmed", "")
    for k in claims:
        if k["ext_id"]:
            casework.check_claim(conn, cid, k["id"], "confirmed" if k["tr_id"] == "p:hashB" else "refuted", "ЛК, проверено")
        else:
            casework.check_claim(conn, cid, k["id"], "confirmed", "документ в ТР")
    # ≈ решението е за самоличност: записва се в базата и важи и извън казуса
    assert conn.execute("SELECT status FROM match_decisions WHERE ext_id=? AND tr_id='p:hashB'", (pep["ext_id"],)).fetchone()[0] == "confirmed"
    assert {k["state"] for k in casework.claims(conn, cid) if k["tr_id"] == "p:hashB"} == {"confirmed"}
    assert casework.set_status(conn, cid, "ready") == []
    # публикуване: нужно е право на отговор, с отговор или изтекъл срок
    assert "никой не е потърсен" in casework.blockers(conn, cid, "published")[0]
    casework.add_reply(conn, cid, "БЕТА ХОЛДИНГ ГРУП", "имейл", "2026-11-01")
    rid = casework.replies(conn, cid)[0]["id"]
    assert casework.replies(conn, cid)[0]["deadline"] == "2026-11-08"
    assert casework.blockers(conn, cid, "published", today="2026-11-05")  # срокът тече
    assert casework.blockers(conn, cid, "published", today="2026-11-09") == []  # срокът изтече без отговор
    casework.answer_reply(conn, cid, rid, "Отказват коментар.")
    assert casework.set_status(conn, cid, "published", today="2026-11-05") == []
    assert casework.set_status(conn, cid, "checking") == []  # назад винаги може


@pytest.mark.skipif(not ocr.tesseract(), reason="Tesseract не е инсталиран")
def test_ocr_scanned_pdf(conn, monkeypatch):
    """Сканиран PDF (само картина, без текстов слой): ЕИК и име се разпознават с OCR."""
    from PIL import Image, ImageDraw, ImageFont
    img = Image.new("RGB", (1700, 600), "white")
    font = ImageFont.truetype(r"C:\Windows\Fonts\arial.ttf", 48)
    ImageDraw.Draw(img).text((80, 120), "ДОГОВОР\nс АЛФА ТЕСТ, ЕИК 206111111\nпредставлявано от ИВАН ТЕСТОВ", fill="black", font=font, spacing=30)
    buf = io.BytesIO()
    img.save(buf, "PDF", resolution=150)
    text, note = ocr.extract("scan.pdf", buf.getvalue())
    assert "206111111" in text and "OCR" in note
    monkeypatch.setenv("BGOSINT_DB", conn.execute("PRAGMA database_list").fetchone()["file"])
    from bgosint.app import app
    r = TestClient(app).post("/docs", files={"file": ("scan.pdf", buf.getvalue(), "application/pdf")})
    assert "АЛФА ТЕСТ" in r.text and "ИВАН ТЕСТОВ" in r.text and "OCR" in r.text


def test_backup_keeps_last_three(conn, tmp_path):
    folder = tmp_path / "backup"
    folder.mkdir()
    for i in range(3):
        (folder / f"bgosint-2020010{i + 1}-000000.db").write_bytes(b"")
    conn.commit()
    dest = db.backup(conn.execute("PRAGMA database_list").fetchone()["file"], str(folder))
    assert sorted(f.name for f in folder.iterdir())[0] == "bgosint-20200102-000000.db"
    assert len(list(folder.iterdir())) == 3
    import sqlite3
    assert sqlite3.connect(dest).execute("SELECT count(*) FROM entities").fetchone()[0] > 0


def test_schemes(conn):
    from bgosint import schemes
    ins = lambda sql, *rows: [conn.execute(sql, r) for r in rows]  # noqa: E731
    contract = "INSERT INTO contracts(id, notice, buyer_id, buyer_name, winner_id, winner_name, value, date, bids) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)"
    # 1) длъжностно лице с дял във фирма, която печели от неговата институция
    db.upsert_entity(conn, "kpk:тест чиновник", "person", "Тест Иванов Чиновник", "КПК")
    conn.execute("INSERT INTO tags VALUES('kpk:тест чиновник', 'ПЕП', 'Директор на дирекция, Агенция за тестови пътища (2025)', 'КПК')")
    conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES('kpk:тест чиновник', 'c:206111111', 'декларирани дялове (КПК)', '2025-12-31', 'КПК')")
    ins(contract, ("t1", "n1", "b:at", "АГЕНЦИЯ ЗА ТЕСТОВИ ПЪТИЩА", "c:206111111", "АЛФА", 50000, "2025-03-01", 1))
    # 2) дял, паркиран при човек със същата фамилия и върнат; поръчка междувременно
    ins("INSERT INTO events VALUES(?, ?, 'add', ?, 'ТР')",
        ("c:222222222", "2021-05-31", "прехвърлен дял: СТЕФАН ПЕТРОВ ТЕСТЕВ → ПЕТЪР СТЕФАНОВ ТЕСТЕВ (дял 100)"),
        ("c:222222222", "2025-01-13", "прехвърлен дял: ПЕТЪР СТЕФАНОВ ТЕСТЕВ → СТЕФАН ПЕТРОВ ТЕСТЕВ (дял 100)"))
    ins(contract, ("t2", "n2", "b:x", "ОБЩИНА ТЕСТОВО", "c:222222222", "БЕТА", 90000, "2022-06-01", 1))
    # 3) три отделни поръчки за година, всяка малко под прага от 70 000 лв.
    ins(contract, *[(f"t3{i}", f"s{i}", "b:split", "БОЛНИЦА ТЕСТ", "c:333333333", "ГАМА", 34500, f"2024-0{i + 1}-10", 1) for i in range(3)])
    # 4) дарение за партията на кмета, после поръчка от общината
    conn.execute("INSERT INTO mayors VALUES('9999', 'Тестово', 'ПП ТЕСТОВА ПАРТИЯ', 'КМЕТ ТЕСТОВ', 1)")
    conn.execute("INSERT INTO donations VALUES('d1', 1, 'Избори', 'don:фирма', 'ДЕЛТА', 'party:т', 'ТЕСТОВА ПАРТИЯ', '2023-06-01', 1000, 0, 'Парично')")
    conn.execute("INSERT INTO links(src, dst, role, since, confidence, source) VALUES('don:фирма', 'c:444444444', '≈ възможно същото лице', '', 90, 'тест')")
    ins(contract, ("t4", "n4", "b:x", "ОБЩИНА ТЕСТОВО", "c:444444444", "ДЕЛТА", 80000, "2024-02-01", 2))
    found = []
    schemes.run(conn, lambda eid, code, detail, w: found.append((eid, code, detail)))
    codes = {(e, c) for e, c, _ in found}
    assert ("c:206111111", "own_institution") in codes
    assert ("c:222222222", "parked_ownership") in codes
    assert ("c:333333333", "split_threshold") in codes
    assert ("c:444444444", "donation_to_ruling") in codes
    assert not any(c == "split_threshold" and e != "c:333333333" for e, c, _ in found)
    assert schemes.municipality_of("СТОЛИЧНА ОБЩИНА") == "столична" and schemes.surname("Мария Тестева") == schemes.surname("Иван Тестев")


def test_cais_links(conn, monkeypatch):
    from bgosint import eop
    pages = {"https://storage.eop.bg/open-data-2024-01-02/": b"<Key>x \xd0\xb4\xd0\xbe\xd0\xb3\xd0\xbe\xd0\xb2\xd0\xbe\xd1\x80\xd0\xb8.json</Key>"}
    def get(url, timeout=0):
        if url in pages:
            return pages[url], {}
        if url.startswith("https://storage.eop.bg/open-data-2024-01-02/x"):
            return b'[{"uniqueProcurementNumber": "00001-2024-0001", "tenderId": 4242}]', {}
        raise __import__("urllib.error").error.HTTPError(url, 404, "Not Found", {}, None)
    monkeypatch.setattr(eop.net, "get", get)
    monkeypatch.setattr(eop, "CAIS_START", __import__("datetime").date(2024, 1, 1))
    monkeypatch.setattr(eop, "date", type("D", (), {"today": staticmethod(lambda: __import__("datetime").date(2024, 1, 3)),
                                                   "fromisoformat": staticmethod(__import__("datetime").date.fromisoformat)}))
    conn.execute("INSERT INTO contracts(id, notice, url) VALUES('eop:t:1', '00001-2024-0001', NULL)")
    eop.cais_links(conn, workers=1)
    assert conn.execute("SELECT url FROM contracts WHERE id='eop:t:1'").fetchone()[0] == "https://app.eop.bg/today/4242"


def test_kpk_changes_year_over_year(conn):
    """2025: дял в Бета (лично) и в Делта (съпругата). 2026: Бета е прехвърлена, нов дял в Гама; в ТР сега Бета е
    на човек със същата фамилия -> флаг и следа, но само като ≈ по име."""
    declarations.import_year(conn, "2026", FIX / "kpk")
    oid = "kpk:георги новов новов"
    assert {r[0] for r in conn.execute("SELECT year FROM kpk_filings WHERE official_id=?", (oid,))} == {"2025", "2026"}
    db.upsert_entity(conn, "p:novov2", "person", "Петър Георгиев Новов", "ТР")
    conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES('p:novov2', 'c:222222222', 'съдружник', '2025-06-01', 'ТР')")
    ch = declarations.changes(conn, oid)
    kinds = {(c["kind"], c["company"]) for c in ch}
    assert (declarations.MOVED, "БЕТА ХОЛДИНГ ГРУП АД") in kinds
    assert (declarations.NEW, "ГАМА ТЕСТ ООД") in kinds
    assert not any(c["company"] == "ДЕЛТА ТЕСТ ЕООД" for c in ch)  # непроменен дял
    assert not any(c["kind"] == declarations.GONE and c["company"].startswith("БЕТА") for c in ch)  # вече е „прехвърлен“
    beta = next(c for c in ch if c["kind"] == declarations.MOVED)
    assert [o["name"] for o in beta["relative"]] == ["Петър Георгиев Новов"]
    from bgosint import schemes
    found = []
    schemes.kpk_stake_relative(conn, lambda eid, code, detail, w: found.append((eid, code, detail)))
    assert found and found[0][:2] == ("c:222222222", "kpk_stake_relative") and "≈" in found[0][2]
    assert declarations.changes(conn, company="c:222222222")


def test_kpk_changes_page(conn, monkeypatch):
    declarations.import_year(conn, "2026", FIX / "kpk")
    db.upsert_entity(conn, "p:novov2", "person", "Петър Георгиев Новов", "ТР")
    conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES('p:novov2', 'c:222222222', 'съдружник', '2025-06-01', 'ТР')")
    conn.commit()
    monkeypatch.setenv("BGOSINT_DB", conn.execute("PRAGMA database_list").fetchone()["file"])
    from bgosint.app import app
    w = TestClient(app)
    html = w.get("/e/kpk:георги новов новов").text
    assert "Промени по години" in html and "ГАМА ТЕСТ ООД" in html and "Петър Георгиев Новов" in html
    assert "kpk-orbit" in html and "\"2026\"" in html
    company = w.get("/e/c:222222222").text
    assert "Собственици и управа по години" in company and "kpk-orbit" in company and "Декларации пред КПК" in company


def test_financial_statement_on_demand(conn, monkeypatch):
    """Годишният отчет: списъкът идва от портала на АВ, документът се сваля при поискване, стойностите са с доказателство."""
    from bgosint import financials, schemes
    blk = ("<div><p class='field-text'>Годишен финансов отчет<br/>Година: {y}г.<br /><a href='DocumentAccess/TOK{y}' "
           "target='_blank'><i class='x'></i>Годишен финансов отчет</a><br/>Дата на обявяване: 01.07.{a} г. 10:00:00</p></div>")
    deeds = {"sections": [{"subDeeds": [{"groups": [{"fields": [{"fieldIdent": "10019B", "htmlData":
             blk.format(y=2023, a=2024) + blk.format(y=2024, a=2025) + blk.replace("Годишен финансов отчет</a>",
             "Одиторски доклад</a>").format(y=2024, a=2025)}]}]}]}]}
    docs = financials.latest(financials.statements(deeds))
    assert [(d["year"], d["token"]) for d in docs] == [("2024", "TOK2024")]
    text = ("ОТЧЕТ ЗА ПРИХОДИТЕ И РАЗХОДИТЕ (хил. лв.)\n4. Разходи за персо-\nнала 0\n"
            "Общо разходи: Общо приходи:\n3+4 + 5 +6 814 1+2 1516\n")
    r = financials.parse(text)
    assert r["revenue"] == 1516 and r["staff_costs"] == 0 and r["unit"] == "хил. лв." and round(r["revenue_eur"]) == 775118
    assert financials.parse("Средносписъчен брой на персонала: 2 души")["employees"] == 2
    assert financials.parse("Декларация по чл. 38, ал. 9, т. 2 от Закона за счетоводството")["no_activity"]
    monkeypatch.setattr(financials.tr_portal, "fetch", lambda uic: deeds)
    monkeypatch.setattr(financials, "download", lambda tok: ("otchet.txt", text.encode()))
    monkeypatch.setenv("BGOSINT_DB", conn.execute("PRAGMA database_list").fetchone()["file"])
    from bgosint.app import app
    w = TestClient(app)
    conn.execute("INSERT INTO contracts(id, notice, buyer_id, buyer_name, winner_id, winner_name, value, date, bids, title) "
                 "VALUES('fs1', 'fsn', 'b:x', 'ОБЩИНА ТЕСТ', 'c:333333333', 'ГАМА', 250000, '2025-03-01', 1, 'Ремонт')")
    conn.commit()
    w.post("/e/c:333333333/financials")
    row = conn.execute("SELECT * FROM financials WHERE company_id='c:333333333'").fetchone()
    assert row["year"] == "2024" and row["revenue"] == 1516
    assert True and "TOK2024" in row["docs"]
    flag = conn.execute("SELECT detail FROM flags WHERE entity_id='c:333333333' AND code='small_staff'").fetchone()
    assert flag and "нула разходи за персонал" in flag[0]
    found = []
    schemes.small_staff(conn, lambda *a: found.append(a))
    assert found
    html = w.get("/e/c:333333333").text
    assert "Годишен отчет 2024" in html and "api/Documents/TOK2024" in html


def test_tr_timeline(conn):
    """Фирмата по години според ТР: кой е вътре в края на всяка година, кой влиза и кой излиза."""
    conn.execute("INSERT INTO links(src, dst, role, since, until, source) VALUES('p:hashA', 'c:333333333', 'управител', '2022-03-01', '2024-05-01', 'ТР')")
    conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES('p:hashB', 'c:333333333', 'едноличен собственик', '2023-01-10', 'ТР')")
    years, changes = graph.timeline(conn, "c:333333333", today="2025-06-01")
    ids = {y: {p["id"] for p in ps if p["id"] in ("p:hashA", "p:hashB")} for y, ps in years.items()}
    assert ids["2022"] == {"p:hashA"} and ids["2023"] == {"p:hashA", "p:hashB"} and ids["2025"] == {"p:hashB"}
    assert next(p for p in years["2025"] if p["id"] == "p:hashB")["group"] == "own"
    assert {(c["year"], c["kind"]) for c in changes if c["holder_id"] == "p:hashA"} == {("2024", "излиза")}  # 2022 е първата година: няма с какво да се сравни


def test_pep_risk_and_private_buyers(conn):
    """Кмет с деклариран дял печели пряко възлагане от своята община -> висок риск; съветник с открита процедура с 4
    оферти -> без риск; частен бенефициент по ИСУН не е обществен възложител; неизбран кандидат тежи 1."""
    from bgosint import analysis, risk
    contract = """INSERT INTO contracts(id, notice, buyer_id, buyer_name, winner_id, winner_name, value, date, procedure, bids)
                  VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"""
    for oid, name, post, cid in (("kpk:кмет тестов", "Кмет Тестов Тестов", "Кмет, Тестово (2024)", "c:555555555"),
                                 ("kpk:съветник тестов", "Съветник Тестов Тестов", "Общински съветник, Тестово (2024)", "c:666666666")):
        db.upsert_entity(conn, oid, "person", name, "КПК")
        conn.execute("INSERT INTO tags VALUES(?, 'ПЕП', ?, 'КПК')", (oid, post))
        conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES(?, ?, 'декларирани дялове (КПК)', '2024-12-31', 'КПК')", (oid, cid))
    conn.execute(contract, ("r1", "u1", "c:000111222", "ОБЩИНА ТЕСТОВО", "c:555555555", "А", 500000, "2024-05-01",
                            "Договаряне без предварително обявление", 1))
    conn.execute(contract, ("r2", "u2", "c:000111222", "ОБЩИНА ТЕСТОВО", "c:666666666", "Б", 100000, "2024-05-01", "Открита процедура", 4))
    db.upsert_entity(conn, "c:777777777", "company", "ЧАСТЕН БЕНЕФИЦИЕНТ", "ТР")
    conn.execute("UPDATE entities SET legal_form = 'ООД' WHERE id = 'c:777777777'")
    conn.execute(contract, ("isun:1", None, "c:777777777", "ЧАСТЕН БЕНЕФИЦИЕНТ", "c:555555555", "А", 90000, "2024-06-01", "", 1))
    analysis.private_buyers(conn)
    assert conn.execute("SELECT count(*) FROM public_contracts WHERE id = 'isun:1'").fetchone()[0] == 0
    found = []
    risk.run(conn, lambda eid, code, detail, w: found.append((eid, code, detail, w)))
    assert [(e, w) for e, c, _, w in found] == [("c:555555555", 6)], found
    assert "без обявление" in found[0][2] and "една оферта" in found[0][2]
    assert conn.execute("SELECT count(*) FROM pep_risk WHERE company = 'c:666666666'").fetchone()[0] == 0
    # кандидат на местни избори: избран (има декларация в КПК) срещу неизбран
    for cid, name, firm in (("cik:1:кмет тестов тестов", "КМЕТ ТЕСТОВ ТЕСТОВ", "c:888888888"),
                            ("cik:1:губещ тестов тестов", "ГУБЕЩ ТЕСТОВ ТЕСТОВ", "c:999999999")):
        db.upsert_entity(conn, cid, "person", name, "ЦИК")
        conn.execute("UPDATE entities SET address = 'община Тестово' WHERE id = ?", (cid,))
        conn.execute("INSERT INTO tags VALUES(?, 'кандидат (местни избори)', 'кандидат за общински съветник', 'ЦИК')", (cid,))
        p = "p:" + cid
        conn.execute("INSERT INTO links(src, dst, role, since, confidence, source) VALUES(?, ?, '≈ възможно същото лице', '', 95, 'т')", (cid, p))
        conn.execute("INSERT INTO match_decisions VALUES(?, ?, 'confirmed', '2024-01-01', 'тест')", (cid, p))
        conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES(?, ?, 'управител', '2020-01-01', 'ТР')", (p, firm))
    analysis.compute_flags(conn)
    w = dict(conn.execute("SELECT entity_id, weight FROM flags WHERE code = 'local_politician'").fetchall())
    assert w.get("c:888888888") == 2 and w.get("c:999999999") == 1, w


def test_registered_and_vacated(conn):
    """„Нова регистрация“ за стар ЕИК не е учредяване; длъжностно лице, напуснало преди поръчката, не дава риск."""
    from bgosint import ingest_tr, risk
    for cid, day in (("c:202495819", "2026-01-23"), ("c:208000001", "2025-06-01"), ("c:209000001", "2026-07-01")):
        db.upsert_entity(conn, cid, "company", cid, "ТР")
        conn.execute("UPDATE entities SET registered = ? WHERE id = ?", (day, cid))
    ingest_tr.fix_registered(conn)
    reg = dict(conn.execute("SELECT id, registered FROM entities WHERE id IN ('c:202495819', 'c:208000001', 'c:209000001')").fetchall())
    assert reg == {"c:202495819": None, "c:208000001": "2025-06-01", "c:209000001": "2026-07-01"}, reg
    db.upsert_entity(conn, "kpk:бивш кмет", "person", "Бивш Кмет Тестов", "КПК")
    conn.execute("INSERT INTO tags VALUES('kpk:бивш кмет', 'ПЕП', 'Кмет, Тестово (2024)', 'КПК')")
    conn.execute("INSERT INTO positions VALUES('kpk:бивш кмет', 'Кмет, Тестово', '', '2024-03-01', 'КПК')")
    conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES('kpk:бивш кмет', 'c:208000001', 'декларирани дялове (КПК)', '', 'КПК')")
    conn.execute("""INSERT INTO contracts(id, notice, buyer_id, buyer_name, winner_id, winner_name, value, date, procedure, bids)
                    VALUES('v1', 'u9', 'c:000111222', 'ОБЩИНА ТЕСТОВО', 'c:208000001', 'В', 500000, '2024-09-01',
                    'Договаряне без предварително обявление', 1)""")
    found = []
    risk.run(conn, lambda *a: found.append(a))
    assert not found, found


def test_term_and_exchange(conn):
    """Поръчка преди мандата не се брои; покупка през стокова борса (чл. 79, ал. 1, т. 7) не носи точки за риск."""
    from bgosint import risk, schemes
    db.upsert_entity(conn, "kpk:борсов съветник", "person", "Борсов Съветник Тестов", "КПК")
    conn.execute("INSERT INTO tags VALUES('kpk:борсов съветник', 'ПЕП', 'Общински съветник, Борово (2025)', 'КПК')")
    conn.execute("INSERT INTO links(src, dst, role, since, source) VALUES('kpk:борсов съветник', 'c:207302430', 'декларирани дялове (КПК)', '', 'КПК')")
    for i, (d, unp) in enumerate((("2023-07-07", "00111-2023-0010"), ("2025-09-24", "00111-2025-0012"))):
        conn.execute("""INSERT INTO contracts(id, notice, buyer_id, buyer_name, winner_id, winner_name, value, date, procedure, bids)
                        VALUES(?, ?, 'c:000590540', 'ОБЩИНА БОРОВО', 'c:207302430', 'Д', 150000, ?, 'Договаряне без предварително обявление', 1)""",
                     (f"x{i}", unp, d))
        conn.execute("""INSERT INTO cais_contracts(unp, lot, contract_no, supplier_eik, buyer_eik, procedure, legal_basis, estimated,
                        value, offers, date) VALUES(?, '', ?, '207302430', '000590540', 'Договаряне без предварително обявление',
                        'Чл. 79, ал. 1, т.7 от ЗОП', 150000, 150000, 1, ?)""", (unp, str(i), d))
    found = []
    schemes.own_institution(conn, lambda *a: found.append(a))
    assert len(found) == 1 and "1 поръчки" in found[0][2] and "още 1 преди мандата" in found[0][2], found
    risk_found = []
    risk.run(conn, lambda *a: risk_found.append(a))
    assert not risk_found and not conn.execute("SELECT count(*) FROM pep_risk").fetchone()[0]
