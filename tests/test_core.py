from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from bgosint import db, graph, ingest_tr

FIX = Path(__file__).parent / "fixtures"


@pytest.fixture
def dbpath(tmp_path):
    p = tmp_path / "t.db"
    ingest_tr.main([str(FIX), "--db", str(p)])
    return p


def test_import_and_search(dbpath):
    c = db.connect(dbpath)
    alfa = c.execute("SELECT * FROM entities WHERE id='c:111111111'").fetchone()
    assert alfa["legal_form"] == "ЕООД" and "София" in alfa["address"]
    assert c.execute("SELECT kind FROM entities WHERE id='c:222222222'").fetchone()["kind"] == "company"
    assert [r["id"] for r in db.search(c, "иван тест")] == ["p:hashA"]
    assert [r["id"] for r in db.search(c, "ivan testov")] == ["p:hashA"]  # латиница
    assert [r["id"] for r in db.search(c, "222222222")] == ["c:222222222"]
    assert c.execute("SELECT id FROM entities WHERE name LIKE 'МАРИЯ%'").fetchone()["id"].endswith("@222222222")


def test_erase_closes_link(dbpath):
    c = db.connect(dbpath)
    r = c.execute("SELECT since, until FROM links WHERE src='p:hashA' AND role='управител'").fetchone()
    assert (r["since"], r["until"]) == ("2024-01-15", "2024-03-01")


def test_path_respects_date(dbpath):
    c = db.connect(dbpath)
    nodes, links = graph.shortest_path(c, "p:hashB", "p:hashA", "2024-02-01")
    assert nodes == ["p:hashB", "c:222222222", "c:111111111", "p:hashA"] and len(links) == 3
    assert graph.shortest_path(c, "p:hashB", "p:hashA", "2024-04-01") is None
    assert graph.shortest_path(c, "p:hashB", "p:hashA") is not None  # цялата история


def test_web(dbpath, monkeypatch):
    monkeypatch.setenv("BGOSINT_DB", str(dbpath))
    from bgosint.app import app
    w = TestClient(app)
    assert "ИВАН ТЕСТОВ" in w.get("/", params={"q": "ivan"}).text
    assert "БЕТА ХОЛДИНГ" in w.get("/e/c:111111111").text
    g = w.get("/api/graph/c:111111111", params={"depth": 2, "date": "2024-02-01"}).json()["elements"]
    assert {"p:hashA", "p:hashB"} <= {e["data"]["id"] for e in g}
    assert "ПЕТЪР ПРИМЕРОВ" in w.get("/path", params={"a": "p:hashA", "b": "p:hashB"}).text
    assert w.get("/e/c:111111111", params={"date": "не-дата"}).status_code == 400
    assert w.get("/e/c:000").status_code == 404
