"""Политически експонирани лица и списъци от OpenSanctions (CC BY-NC 4.0, некомерсиална употреба)."""
import csv
import sys
from pathlib import Path

from . import db, match, net

DATASETS = {
    "bg_parliament": ("ПЕП", "народен представител"),
    "bg_jud_declarations": ("ПЕП", "магистрат (декларации пред ИВСС)"),
    "bg_mft_national": ("списък за финансиране на тероризма", "ДАНС, национален списък"),
}


def download(dest="data/opensanctions"):
    for name in DATASETS:
        idx = net.get_json(f"https://data.opensanctions.org/datasets/latest/{name}/index.json")
        url = next(r["url"] for r in idx["resources"] if r["name"] == "targets.simple.csv")
        net.download(url, Path(dest) / f"{name}.csv")
        print("OpenSanctions", name, file=sys.stderr)


def import_csv(conn, path, dataset, idx=None):
    tag, detail = DATASETS[dataset]
    idx = idx if idx is not None else match.tr_index(conn)
    source = f"OpenSanctions {dataset}"
    linked = 0
    with open(path, encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f):
            names = [row["name"]] + [a for a in (row.get("aliases") or "").split(";") if a.strip()]
            cyr = next((n for n in names if any("а" <= ch <= "я" for ch in n.lower())), row["name"])
            eid = f"os:{row['id']}"
            kind = "person" if row.get("schema") == "Person" else "company"
            db.upsert_entity(conn, eid, kind, cyr, source, country=row.get("countries"))
            extra = f"роден(а) {row['birth_date']}" if row.get("birth_date") else ""
            conn.execute("INSERT OR IGNORE INTO tags VALUES(?, ?, ?, ?)", (eid, tag, f"{detail} {extra}".strip(), source))
            linked += bool(match.link_matches(conn, eid, names, idx, source, "име"))
    conn.commit()
    return linked


def run(conn, dest="data/opensanctions"):
    idx = match.tr_index(conn)
    for name in DATASETS:
        p = Path(dest) / f"{name}.csv"
        if p.exists():
            n = import_csv(conn, p, name, idx)
            print(f"OpenSanctions {name}: {n} лица с възможно съвпадение в ТР", file=sys.stderr)
    db.set_meta(conn, "opensanctions_last", __import__("datetime").date.today().isoformat())
    conn.commit()
