"""ICIJ Offshore Leaks (Panama, Paradise, Pandora Papers и др.; ODbL / CC BY-SA, цитирайте ICIJ).

Внася само възлите, свързани с България (country_codes съдържа BGR), и техните преки връзки.
"""
import csv
import io
import sys
import zipfile
from datetime import date, datetime

from . import db, match, net

URL = "https://offshoreleaks-data.icij.org/offshoreleaks/csv/full-oldb.LATEST.zip"
NODE_FILES = {"nodes-entities.csv": "offshore", "nodes-officers.csv": "person",
              "nodes-intermediaries.csv": "company", "nodes-others.csv": "offshore", "nodes-addresses.csv": None}
LINKS = {"officer_of": "длъжностно лице/акционер (ICIJ)", "intermediary_of": "посредник (ICIJ)",
         "shareholder of": "акционер (ICIJ)", "director of": "директор (ICIJ)", "beneficiary of": "бенефициент (ICIJ)",
         "registered address": "регистриран адрес (ICIJ)", "similar name and address as": "сходно име и адрес (ICIJ)"}


def iso(s):
    """ICIJ пише датите като 23-MAR-2006."""
    try:
        return datetime.strptime((s or "").strip().title(), "%d-%b-%Y").date().isoformat()
    except ValueError:
        return ""


def rows(z, name):
    with z.open(name) as f:
        yield from csv.DictReader(io.TextIOWrapper(f, encoding="utf-8", newline=""))


def download(dest="data/icij/full-oldb.zip"):
    net.download(URL, dest)


def run(conn, path="data/icij/full-oldb.zip"):
    z = zipfile.ZipFile(path)
    bg = set()
    for fname in NODE_FILES:
        for r in rows(z, fname):
            if "BGR" in (r.get("country_codes") or ""):
                bg.add(r["node_id"])
    rels, need = [], set(bg)
    for r in rows(z, "relationships.csv"):
        if r["node_id_start"] in bg or r["node_id_end"] in bg:
            rels.append(r)
            need.update((r["node_id_start"], r["node_id_end"]))
    nodes = {}
    for fname, kind in NODE_FILES.items():
        for r in rows(z, fname):
            if r["node_id"] in need:
                nodes[r["node_id"]] = (kind, r)
    idx = match.tr_index(conn, "person")
    for k, v in match.tr_index(conn, "company").items():
        idx[k] |= v
    linked = 0
    for nid, (kind, r) in nodes.items():
        if kind is None:
            continue  # адресите не са самостоятелни възли в графа
        name = r.get("name") or r.get("address") or nid
        eid = f"icij:{nid}"
        src = f"ICIJ Offshore Leaks ({r.get('sourceID', '')})"
        db.upsert_entity(conn, eid, kind, name, src, country=r.get("countries"),
                         address=r.get("address") or None, registered=iso(r.get("incorporation_date")) or None)
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'Offshore Leaks', ?, 'ICIJ')",
                     (eid, f"{r.get('sourceID', '')} {r.get('jurisdiction_description') or ''}".strip()))
        if nid in bg:
            linked += bool(match.link_matches(conn, eid, [name], idx, src, "име (ICIJ, латиница)"))
    for r in rels:
        a, b = r["node_id_start"], r["node_id_end"]
        if nodes.get(a, (None,))[0] is None or nodes.get(b, (None,))[0] is None:
            continue
        role = LINKS.get(r.get("link") or "", None) or LINKS.get(r["rel_type"], r.get("link") or r["rel_type"])
        conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) VALUES(?, ?, ?, ?, ?, ?, NULL, NULL)",
                     (f"icij:{a}", f"icij:{b}", role, iso(r.get("start_date")), iso(r.get("end_date")) or None,
                      f"ICIJ Offshore Leaks ({r.get('sourceID', '')})"))
    db.set_meta(conn, "icij_last", date.today().isoformat())
    conn.commit()
    print(f"ICIJ: {len(bg)} български възела, {len(nodes)} внесени, {linked} с възможно съвпадение в ТР", file=sys.stderr)
