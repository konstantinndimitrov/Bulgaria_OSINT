"""Договори с изпълнители и подизпълнители по проекти с еврофондове от ИСУН 2020 (Open Data API, 2020.eufunds.bg).

Kohesio дава бенефициента; ИСУН дава и на кого той плаща: изпълнители (с ЕИК) и техните подизпълнители.
Договорите влизат в `contracts` (възложител = бенефициентът), за да ги виждат флаговете и следите.
shortcut: публичен бенефициент може да има същия договор и в ЦАИС ЕОП, тогава сумата се брои два пъти; при нужда — сверка по ЕИК, дата и стойност.
"""
import json
import sys
from datetime import date
from pathlib import Path

from . import db, net
from .ted import BGN_PER_EUR, ROLE

BASE = "https://2020.eufunds.bg/api/v1.0/opendata"
SUB_ROLE = "подизпълнител"


def is_json(path):
    with open(path, "rb") as f:
        return f.read(1) == b"{"


def download(dest="data/isun", tries=3):
    """При бързи заявки сайтът връща HTML „Request Rejected“: проверяваме и опитваме отново по-бавно."""
    for p in net.get_json(BASE + "/criteria")["programmes"]:
        f = Path(dest) / f"{p['id']}.json"
        for attempt in range(tries):
            if f.exists() and is_json(f):
                break
            net.download(f"{BASE}?ProgrammeId={p['id']}", f, timeout=900)
            net.pause(5 + 30 * attempt * (not is_json(f)))
        print("ИСУН", p["name"], "" if is_json(f) else "ОТКАЗАНО", file=sys.stderr)


def company_id(uin):
    uin = (uin or "").strip()
    return "c:" + uin if uin.isdigit() and len(uin) in (9, 13) else None  # без ЕГН (10 цифри) и чужди номера


def store(conn, data, source="ИСУН 2020"):
    ent = {e["entityId"]: e for e in data.get("entities") or []}
    beneficiary = {p["id"]: (p.get("projectBeneficiary") or {}).get("entityId") for p in data.get("projects") or []}
    for e in ent.values():
        e["cid"] = company_id(e.get("entityUin"))
    n = 0
    for c in data.get("contracts") or []:
        project = c["contractId"].split("(")[0]
        buyer, winner = ent.get(beneficiary.get(project)) or {}, ent.get(c.get("entityId")) or {}
        if not winner.get("cid"):
            continue
        d = (c.get("signatureDate") or "")[:10]
        value = (c.get("amount") or 0) / BGN_PER_EUR or None  # ИСУН дава сумите в лева
        for e in (buyer, winner):
            if e.get("cid"):
                db.upsert_entity(conn, e["cid"], "company", e["entityName"], source)
        conn.execute("INSERT OR REPLACE INTO contracts VALUES(?, ?, ?, ?, ?, ?, ?, 'EUR', ?, ?, NULL, NULL, ?, NULL)",
                     (f"isun:{c['contractId']}", project, buyer.get("cid"), buyer.get("entityName"), winner["cid"],
                      winner["entityName"], value, d, "договор с изпълнител (ИСУН)", (c.get("description") or "")[:300]))
        if buyer.get("cid"):
            conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) "
                         "VALUES(?, ?, ?, ?, NULL, ?, NULL, ?)",
                         (winner["cid"], buyer["cid"], ROLE, d, f"{source} {project}", f"{value or 0:,.0f} EUR"))
        for s in c.get("subcontractEntities") or []:
            sub = ent.get(s.get("entityId")) or {}
            if sub.get("cid") and sub["cid"] != winner["cid"]:
                db.upsert_entity(conn, sub["cid"], "company", sub["entityName"], source)
                conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) "
                             "VALUES(?, ?, ?, ?, NULL, ?, NULL, ?)",
                             (sub["cid"], winner["cid"], SUB_ROLE, d, f"{source} {project}", c["contractId"]))
        n += 1
    conn.commit()
    return n


def run(conn, dest="data/isun"):
    for p in sorted(Path(dest).glob("*.json")):
        if not is_json(p):  # отказана заявка: следващото сваляне ще я опита отново
            print(f"ИСУН {p.stem}: не е JSON, пропуснат", file=sys.stderr)
            continue
        print(f"ИСУН {p.stem}: {store(conn, json.loads(p.read_text('utf-8')))} договора", file=sys.stderr)
    db.set_meta(conn, "isun_last", date.today().isoformat())
    conn.commit()
