"""Народни представители от parliament.bg (API на сайта): пълно име, мандати, комисии и внесени законопроекти.

Профилите дават историята назад до 2017 г., но списъци с депутати API дава само за 50-о Народно събрание и следващите.
Депутатите се свързват с ТР по пълно име (≈). Законопроектите влизат в хронологията на депутата.
shortcut: поименните гласувания не са внесени (не са в API-то като данни); надграждане, ако се намерят машинночетими.
"""
import json
import sys
from datetime import date
from pathlib import Path

from . import db, match, net

API = "https://www.parliament.bg/api/v1"
SOURCE = "parliament.bg"
COMMITTEE_TAG = "комисия (НС)"
FIRST_NS = 50


def download(dest="data/parliament"):
    ids, ns = set(), FIRST_NS
    while True:
        mps = net.get_json(f"{API}/fn-mps/bg/{ns}")
        if not mps:
            break
        ids |= {m["A_ns_MP_id"] for m in mps}
        ns += 1
    for i in sorted(ids):
        net.download(f"{API}/mp-profile/bg/{i}", Path(dest) / f"{i}.json")
        net.pause(0.3)
    print(f"parliament.bg: {len(ids)} профила (Народни събрания {FIRST_NS}–{ns - 1})", file=sys.stderr)


def until(d):
    return None if not d or d.startswith("9999") else d


def store(conn, profiles):
    idx, dec, linked = match.tr_index(conn, "person"), match.decisions(conn), 0
    conn.execute(f"DELETE FROM tags WHERE source='{SOURCE}'")
    conn.execute(f"DELETE FROM positions WHERE source='{SOURCE}'")
    conn.execute(f"DELETE FROM events WHERE source='{SOURCE}'")
    for p in profiles:
        name = " ".join(x for x in (p.get("A_ns_MPL_Name1"), p.get("A_ns_MPL_Name2"), p.get("A_ns_MPL_Name3")) if x)
        if not name:
            continue
        eid = f"ns:{p['A_ns_MP_id']}"
        db.upsert_entity(conn, eid, "person", name.upper(), SOURCE)
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'ПЕП', ?, ?)",
                     (eid, f"народен представител, {p.get('A_ns_CoalL_value') or ''}".strip(", "), SOURCE))
        if p.get("A_ns_MP_BDate"):  # публикувана на parliament.bg; за проверка на самоличността (match.birth)
            conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'рождена дата', ?, ?)", (eid, f"роден(а) {p['A_ns_MP_BDate'][:10]}", SOURCE))
        for m in p.get("mshipList") or []:
            span = f"{m['A_ns_MSP_date_F']} – {until(m['A_ns_MSP_date_T']) or 'досега'}"
            if m["A_ns_CT_id"] == 1:  # мандат в Народно събрание
                conn.execute("INSERT OR IGNORE INTO positions VALUES(?, ?, ?, ?, ?)",
                             (eid, f"народен представител, {m['A_ns_CL_value']}", m["A_ns_MSP_date_F"],
                              until(m["A_ns_MSP_date_T"]), SOURCE))
            elif m["A_ns_CT_id"] == 3:  # постоянна комисия
                conn.execute("INSERT OR IGNORE INTO tags VALUES(?, ?, ?, ?)",
                             (eid, COMMITTEE_TAG, f"{m['A_ns_MP_PosL_value']}, {m['A_ns_CL_value']} ({span})", SOURCE))
        for b in p.get("legImportList") or []:
            conn.execute("INSERT INTO events VALUES(?, ?, 'bill', ?, ?)",
                         (eid, b.get("DAT_DOC"), f"вносител: {b.get('ANOT')} ({b.get('RN_DOC')})", SOURCE))
        linked += bool(match.link_matches(conn, eid, [name], idx, SOURCE, "пълно име (parliament.bg)", dec=dec))
    db.set_meta(conn, "parliament_last", date.today().isoformat())
    conn.commit()
    return linked


def run(conn, dest="data/parliament"):
    profiles = [json.loads(p.read_text("utf-8")) for p in sorted(Path(dest).glob("*.json"))]
    print(f"parliament.bg: {len(profiles)} депутати, {store(conn, profiles)} с възможно съвпадение в ТР", file=sys.stderr)
