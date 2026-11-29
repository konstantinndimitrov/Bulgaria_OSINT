"""Политически експонирани лица и списъци от OpenSanctions (CC BY-NC 4.0, некомерсиална употреба)."""
import csv
import json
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
        if name == "bg_parliament":  # мандатите с начална и крайна дата
            url = next(r["url"] for r in idx["resources"] if r["name"] == "entities.ftm.json")
            net.download(url, Path(dest) / "bg_parliament.ftm.json")
        print("OpenSanctions", name, file=sys.stderr)
    download_sanctions(dest)


def import_positions(conn, path):
    """Мандати на народните представители (Occupancy: holder, startDate, endDate)."""
    n = 0
    with open(path, encoding="utf-8") as f:
        for line in f:
            e = json.loads(line)
            if e.get("schema") != "Occupancy":
                continue
            p = e.get("properties", {})
            for holder in p.get("holder", []):
                conn.execute("INSERT OR IGNORE INTO positions VALUES(?, ?, ?, ?, ?)",
                             (f"os:{holder}", "народен представител", (p.get("startDate") or [""])[0],
                              (p.get("endDate") or [None])[0], "OpenSanctions bg_parliament"))
                n += 1
    conn.commit()
    print(f"мандати: {n}", file=sys.stderr)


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


SANCTIONS_TAG = "санкции"


def download_sanctions(dest="data/opensanctions"):
    """Обединен списък на санкциите (ЕС, САЩ OFAC, Великобритания, ООН и др.), ~80 MB."""
    idx = net.get_json("https://data.opensanctions.org/datasets/latest/sanctions/index.json")
    url = next(r["url"] for r in idx["resources"] if r["name"] == "targets.simple.csv")
    net.download(url, Path(dest) / "sanctions.csv")


def import_sanctions(conn, path):
    """Внася само обектите, свързани с България или съвпадащи по име с фирма/лице от ТР."""
    csv.field_size_limit(10_000_000)
    persons, companies = match.tr_index(conn, "person"), match.tr_index(conn, "company")
    source, n, linked = "OpenSanctions: санкции", 0, 0
    with open(path, encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f):
            names = [row["name"]] + [a for a in (row.get("aliases") or "").split(";") if a.strip()]
            is_person = row.get("schema") == "Person"
            idx = persons if is_person else companies
            hits = match.lookup(idx, names, company=not is_person)
            if is_person:  # само пълни имена: санкционирани лица с две имена съвпадат с твърде много хора
                hits = {h for h in hits if any(len(db.norm(n).split()) >= 3 for n in names)}
            bg = "bg" in (row.get("countries") or "").split(";")
            if not (bg or hits):
                continue
            eid = f"os:{row['id']}"
            cyr = next((x for x in names if any("а" <= ch <= "я" for ch in x.lower())), row["name"])
            db.upsert_entity(conn, eid, "person" if is_person else "company", cyr, source, country=row.get("countries"))
            conn.execute("INSERT OR IGNORE INTO tags VALUES(?, ?, ?, ?)",
                         (eid, SANCTIONS_TAG, (row.get("sanctions") or row.get("dataset") or "")[:300], source))
            linked += bool(match.link_matches(conn, eid, names, idx, source, "име (санкционен списък)",
                                              company=not is_person))
            n += 1
    conn.commit()
    print(f"санкции: {n} обекта, свързани с България; {linked} с възможно съвпадение в ТР", file=sys.stderr)


def run(conn, dest="data/opensanctions"):
    idx = match.tr_index(conn)
    for name in DATASETS:
        p = Path(dest) / f"{name}.csv"
        if p.exists():
            n = import_csv(conn, p, name, idx)
            print(f"OpenSanctions {name}: {n} лица с възможно съвпадение в ТР", file=sys.stderr)
    if (Path(dest) / "sanctions.csv").exists():
        import_sanctions(conn, Path(dest) / "sanctions.csv")
    if (Path(dest) / "bg_parliament.ftm.json").exists():
        import_positions(conn, Path(dest) / "bg_parliament.ftm.json")
    db.set_meta(conn, "opensanctions_last", __import__("datetime").date.today().isoformat())
    conn.commit()
