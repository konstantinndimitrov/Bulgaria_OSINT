"""Разпознаване на имена в документи: ЕИК, лица (три имена по българския модел) и фирми (с правна форма)."""
import re

from . import db

UP = "А-ЯЁЪЬЮЯ"
LOW = "а-яёъьюя"
# Име Бащино Фамилия: бащиното и фамилията завършват като български фамилни имена
PERSON = re.compile(rf"\b([{UP}][{LOW}]+)\s+([{UP}][{LOW}]+(?:ов|ев|ова|ева|ин|ина))\s+([{UP}][{LOW}]+(?:ов|ев|ова|ева|ски|ска|ин|ина|ян|янова))\b"
                    rf"|\b([{UP}]{{2,}})\s+([{UP}]{{2,}}(?:ОВ|ЕВ|ОВА|ЕВА|ИН|ИНА))\s+([{UP}]{{2,}}(?:ОВ|ЕВ|ОВА|ЕВА|СКИ|СКА|ИН|ИНА))\b")
COMPANY = re.compile(r"[„\"«]?([A-ZА-ЯЁЪЬЮЯ0-9][^,;\n„“\"«»()]{1,60}?)[“\"»]?\s+(ЕООД|ООД|ЕАД|АД|ЕТ|ДЗЗД|КДА|КД|СД)(?![А-Яа-я])")
UIC = re.compile(r"(?:ЕИК|БУЛСТАТ|ЕИК/ПИК)[\s:№]*(\d{9}|\d{13})\b|\b(\d{9}|\d{13})\b")


def people(text):
    out = set()
    for m in PERSON.finditer(text):
        parts = [g for g in m.groups() if g]
        out.add(" ".join(parts))
    return out


def companies(text):
    return {f"{m.group(1).strip()} {m.group(2)}" for m in COMPANY.finditer(text) if len(m.group(1).strip()) > 1}


def uics(text):
    return {a or b for a, b in UIC.findall(text)}


def analyse(conn, text):
    """(известни: {id: съвпадение}, непознати: [(вид, текст)])."""
    known, unknown = {}, []
    for u in sorted(uics(text)):
        r = conn.execute("SELECT id FROM entities WHERE id=?", ("c:" + u,)).fetchone()
        if r:
            known[r[0]] = f"ЕИК {u}"
        elif re.search(rf"(?:ЕИК|БУЛСТАТ)[\s:№/ПИК]*{u}", text):
            unknown.append(("ЕИК", u))
    for name in sorted(people(text)):
        rows = conn.execute("SELECT id FROM entities WHERE name_norm=? AND kind='person' LIMIT 5", (db.norm(name),)).fetchall()
        if rows:
            for r in rows:
                known.setdefault(r[0], name)
        else:
            unknown.append(("лице", name))
    for name in sorted(companies(text)):
        core = db.core_name(name)
        rows = conn.execute("SELECT id FROM entities WHERE kind='company' AND (name_norm=? OR name_norm=?) LIMIT 5",
                            (db.norm(name), core)).fetchall()
        if rows:
            for r in rows:
                known.setdefault(r[0], name)
        else:
            unknown.append(("фирма", name))
    return known, unknown
