"""Импорт на отворените данни на Търговския регистър.

Вход: дневни XML файлове <корен>/<година>/<месец>/<yyyyMMdd>.xml (или един файл).
Употреба: python -m bgosint.ingest_tr <папка|файл> [--db bgosint.db]
"""
import argparse
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

from . import db

# shortcut: имената на елементите са по brra-opendata (2017) и не са сверени с актуален XSD; при нова схема се допълва тук.
ROLES = {
    "Manager": "управител",
    "Partner": "съдружник",
    "LimitedLiabilityPartner": "съдружник",
    "UnlimitedLiabilityPartner": "неограничено отговорен съдружник",
    "SoleCapitalOwner": "едноличен собственик",
    "ActualOwner": "действителен собственик",
    "Procurator": "прокурист",
    "BranchManager": "управител на клон",
    "BoardOfDirectorsMember": "член на СД",
    "BoardOfManagersMember": "член на УС",
    "SupervisionBodyMember": "член на НС",
    "Representative": "представител",
    "Liquidator": "ликвидатор",
    "Trustee": "синдик",
}
PERSON_ID_TYPES = {"EGN", "LNCH", "BirthDate"}
ERASE = {"Erase", "Delete", "Remove"}  # shortcut: стойностите за заличаване не са потвърдени


def local(tag):
    return tag.rsplit("}", 1)[-1]


def first_text(el, name):
    for x in el.iter():
        if local(x.tag) == name and (x.text or "").strip():
            return x.text.strip()
    return None


def party_id(name, indent, itype, uic):
    if indent and itype in PERSON_ID_TYPES:
        return "p:" + indent, "person"  # в отворените данни ЕГН е хеширан, но стабилен
    if indent and re.fullmatch(r"\d{9}|\d{13}", indent):
        return "c:" + indent, "company"
    # shortcut: без идентификатор съименниците в различни фирми остават отделни лица; сливане само при доказана връзка.
    return f"p:{name.lower()}@{uic}", "person"


def walk(el, date, erased, out):
    date = (el.get("FieldEntryDate") or date)[:10]
    erased = erased or el.get("FieldOperation") in ERASE
    tag = local(el.tag)
    if tag in ROLES:
        erased = erased or any(x.get("FieldOperation") in ERASE for x in el.iter())
        out.append((ROLES[tag], el, date, erased))
        return
    for ch in el:
        walk(ch, date, erased, out)


def import_deed(conn, deed, day, source):
    uic = deed.get("UIC")
    if not uic:
        return
    cid, src = "c:" + uic, f"ТР {source}"
    seat = next((x for x in deed.iter() if local(x.tag) == "Seat"), None)
    address = None
    if seat is not None:
        address = " ".join(x.text.strip() for x in seat.iter() if len(x) == 0 and (x.text or "").strip()) or None
    conn.execute(
        """INSERT INTO entities(id, kind, name, legal_form, address, source) VALUES(?, 'company', ?, ?, ?, ?)
           ON CONFLICT(id) DO UPDATE SET kind='company', name=coalesce(?, name),
             legal_form=coalesce(excluded.legal_form, legal_form), address=coalesce(excluded.address, address),
             source=excluded.source""",
        (cid, deed.get("CompanyName") or uic, deed.get("LegalForm"), address, src, deed.get("CompanyName")))

    out = []
    walk(deed, day, False, out)
    for role, el, date, erased in out:
        name = first_text(el, "Name")
        if not name:
            continue
        pid, kind = party_id(name, first_text(el, "Indent"), first_text(el, "IndentType"), uic)
        conn.execute("INSERT OR IGNORE INTO entities(id, kind, name, source) VALUES(?, ?, ?, ?)", (pid, kind, name, src))
        if erased:
            conn.execute("UPDATE links SET until=? WHERE src=? AND dst=? AND role=? AND until IS NULL",
                         (date, pid, cid, role))
        else:
            conn.execute("INSERT OR IGNORE INTO links VALUES(?, ?, ?, ?, NULL, ?)", (pid, cid, role, date, src))


def import_file(conn, path):
    path = Path(path)
    stem = path.stem
    day = f"{stem[:4]}-{stem[4:6]}-{stem[6:8]}" if re.fullmatch(r"\d{8}", stem) else ""
    for _, el in ET.iterparse(path):
        if local(el.tag) == "Deed":
            import_deed(conn, el, day, path.name)
            el.clear()
    conn.commit()


def main(argv=None):
    p = argparse.ArgumentParser(description="Импорт на XML от Търговския регистър")
    p.add_argument("path")
    p.add_argument("--db", default="bgosint.db")
    a = p.parse_args(argv)
    conn = db.connect(a.db)
    root = Path(a.path)
    files = sorted(root.rglob("*.xml"), key=lambda f: f.name) if root.is_dir() else [root]
    for f in files:  # по дата, за да се прилагат заличаванията след вписванията
        import_file(conn, f)
        print(f.name, file=sys.stderr)
    db.reindex(conn)
    n = conn.execute("SELECT (SELECT count(*) FROM entities), (SELECT count(*) FROM links)").fetchone()
    print(f"обекти: {n[0]}, връзки: {n[1]}", file=sys.stderr)


if __name__ == "__main__":
    main()
