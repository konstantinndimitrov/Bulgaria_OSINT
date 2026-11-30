"""Министри от всички български правителства (Wikidata, CC0): длъжност, кабинет, начало и край.

API-то на parliament.bg (fn-min) дава само „Име Фамилия, длъжност“ без период, затова ползваме Wikidata:
изявления „заемана длъжност“ (P39) с квалификатор „кабинет“ (P5054) на правителство на България.
Пълно име (три имена) има там, където Wikidata го пази (P1559); иначе името е две имена и съвпадението с ТР е слабо.
shortcut: зам.-министрите не са в Wikidata систематично и не са внесени.
"""
import json
import sys
import urllib.parse
from datetime import date
from pathlib import Path

from . import db, match, net

SOURCE = "Wikidata (министри)"
QUERY = """SELECT ?p ?pLabel ?full ?posLabel ?cabLabel ?start ?end WHERE {
  ?p p:P39 ?st. ?st ps:P39 ?pos; pq:P5054 ?cab. ?cab wdt:P1001 wd:Q219.
  OPTIONAL{?st pq:P580 ?start} OPTIONAL{?st pq:P582 ?end} OPTIONAL{?p wdt:P1559 ?full}
  SERVICE wikibase:label { bd:serviceParam wikibase:language "bg,en". } }"""


def download(dest="data/parliament"):
    url = "https://query.wikidata.org/sparql?" + urllib.parse.urlencode({"query": QUERY, "format": "json"})
    net.download(url, Path(dest) / "ministers.json")


def store(conn, rows):
    val = lambda r, k: (r.get(k) or {}).get("value") or ""
    people = {}
    for r in rows:
        people.setdefault(val(r, "p").rsplit("/", 1)[-1], []).append(r)
    idx, dec, linked = match.tr_index(conn, "person"), match.decisions(conn), 0
    for t in ("tags", "positions"):
        conn.execute(f"DELETE FROM {t} WHERE source=?", (SOURCE,))
    for qid, rs in people.items():
        full = [val(r, "full") for r in rs if len(val(r, "full").split()) >= 3 and "(" not in val(r, "full")]
        name = (full or [val(rs[0], "pLabel")])[0]
        if not name or name == qid:
            continue
        eid = f"wd:{qid}"
        db.upsert_entity(conn, eid, "person", name.upper(), SOURCE)
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'ПЕП', 'министър', ?)", (eid, SOURCE))
        for r in rs:
            conn.execute("INSERT OR IGNORE INTO positions VALUES(?, ?, ?, ?, ?)",
                         (eid, f"{val(r, 'posLabel')}, {val(r, 'cabLabel')}", val(r, "start")[:10] or None,
                          val(r, "end")[:10] or None, SOURCE))
        linked += bool(match.link_matches(conn, eid, [name], idx, SOURCE, "име (Wikidata)", dec=dec))
    db.set_meta(conn, "ministers_last", date.today().isoformat())
    conn.commit()
    return len(people), linked


def run(conn, dest="data/parliament"):
    f = Path(dest) / "ministers.json"
    if f.exists():
        n, linked = store(conn, json.loads(f.read_text("utf-8"))["results"]["bindings"])
        print(f"Wikidata: {n} министри, {linked} с възможно съвпадение в ТР", file=sys.stderr)
