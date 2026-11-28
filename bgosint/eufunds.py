"""Еврофондове: проекти и бенефициенти в България от Kohesio (Европейска комисия, ГД „Регионална политика“).

Файловете BG-pp14-20-latest.csv и BG-pp21-27-latest.csv съдържат ЕИК на бенефициента (Beneficiary_Local_Identifier).
"""
import csv
import sys
from datetime import date, datetime
from pathlib import Path

from . import db, net

FILES = {"2014-2020": "data/projects-2014-2020/latest/BG-pp14-20-latest.csv",
         "2021-2027": "data/projects-2021-2027/latest/BG-pp21-27-latest.csv"}
URL = "https://kohesio.ec.europa.eu/api/data/object?id={}"


def download(dest="data/kohesio"):
    for period, obj in FILES.items():
        net.download(URL.format(obj), Path(dest) / Path(obj).name)
        print("Kohesio", period, file=sys.stderr)


def iso(s):
    try:
        return datetime.strptime((s or "").strip(), "%d/%m/%Y").date().isoformat()
    except ValueError:
        return None


def money(s):
    try:
        return float(s)
    except (TypeError, ValueError):
        return None


def beneficiary_id(ident, name):
    ident = (ident or "").strip().replace("BG", "")
    if ident.isdigit() and len(ident) in (9, 13):
        return "c:" + ident
    return f"f:{db.norm(name)}" if name else None


def import_csv(conn, path):
    n = 0
    with open(path, encoding="utf-8-sig", newline="") as f:
        for row in csv.DictReader(f):
            name = (row.get("Beneficiary_Name") or "").strip()
            bid = beneficiary_id(row.get("Beneficiary_Local_Identifier"), name)
            if not bid:
                continue
            pid = row.get("Operation_Unique_Identifier", "").rsplit("/", 1)[-1] or row.get("Operation_Local_Identifier")
            # един проект може да има няколко бенефициенти: ключът е проект + бенефициент
            conn.execute("INSERT OR REPLACE INTO eu_projects VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)", (
                f"{pid}#{bid}", row.get("Operation_Local_Identifier"),
                row.get("Operation_Name_Programme_Language") or row.get("Operation_Name_English"),
                bid, name, iso(row.get("Operation_Start_Date")), iso(row.get("Operation_End_Date")),
                money(row.get("Total_Eligible_Expenditure_amount")), money(row.get("Project_EU_Budget")),
                row.get("Total_Eligible_Expenditure_Currency") or "EUR", row.get("Fund_Code"), row.get("Programme_Name"),
                row.get("Programming_Period"), row.get("ManagingAuthority"),
                f"https://kohesio.ec.europa.eu/en/projects/{pid}" if pid.startswith("Q") else None))
            db.upsert_entity(conn, bid, "company", name, f"Kohesio {row.get('Programming_Period', '')}")
            n += 1
    conn.commit()
    return n


def run(conn, dest="data/kohesio"):
    for obj in FILES.values():
        p = Path(dest) / Path(obj).name
        if p.exists():
            print(f"Kohesio {p.name}: {import_csv(conn, p)} проекта", file=sys.stderr)
    db.set_meta(conn, "eufunds_last", date.today().isoformat())
    conn.commit()
