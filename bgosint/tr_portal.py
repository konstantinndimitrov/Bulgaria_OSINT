"""Актуално състояние на ЕДНА фирма от портала на Агенцията по вписванията.

Ползва се само при поискване от журналиста за конкретна фирма (като отваряне на страницата ѝ),
не за масово сваляне. Портала показва имена без идентификатори, затова лицата се свързват
с вече известно лице със същото име в същата фирма, ако има такова.
"""
import html as htmlmod
import json
import re
from datetime import date

from . import db, net

URL = "https://portal.registryagency.bg/CR/api/Deeds/{}"
# shortcut: 00070, 00190, 00230, 00050, 00310 са сверени с реални данни; останалите кодове са по номерацията на полетата в ТР.
FIELD_ROLES = {
    "00070": "управител", "00071": "член на управителен орган", "00090": "член на съвета на директорите",
    "00100": "член на управителния съвет", "00110": "член на надзорния съвет", "00120": "прокурист",
    "00190": "съдружник", "00200": "неограничено отговорен съдружник", "00230": "едноличен собственик",
    "00530": "действителен собственик", "05020": "ликвидатор", "04020": "синдик",
}


def records(html):
    for p in re.findall(r"<p class='field-text'>(.*?)</p>", html or "", re.S):
        yield htmlmod.unescape(re.sub(r"<br\s*/?>", "\n", p)).strip()


def fetch(uic):
    """None, ако ЕИК не е вписан в ТР (общини, болници, училища са само в БУЛСТАТ: порталът връща празен отговор)."""
    body = net.get(URL.format(uic), timeout=30)[0]
    return json.loads(body) if body.strip() else None


def apply(conn, uic, data):
    """Записва актуалното състояние. Връща броя нови връзки."""
    cid, today = "c:" + uic, date.today().isoformat()
    source = f"ТР портал, актуално към {today}"
    fields = [f for s in data.get("sections", []) for sd in s.get("subDeeds", []) for g in sd.get("groups", [])
              for f in g.get("fields", [])]
    by_ident = {}
    for f in fields:
        by_ident.setdefault(f.get("fieldIdent"), []).append(f)
    first = lambda ident: next(iter(records(by_ident.get(ident, [{}])[0].get("htmlData"))), None)  # noqa: E731
    seat = first("00050")
    registered = (by_ident.get("00010", [{}])[0].get("fieldEntryDate") or "")[:10] or None
    db.upsert_entity(conn, cid, "company", data.get("companyName") or uic, source,
                     legal_form=first("00030"), address=seat.replace("\n", ", ") if seat else None,
                     capital=first("00310"), registered=registered)
    conn.execute("UPDATE entities SET kind='company', registered=coalesce(registered, ?), updated=? WHERE id=?",
                 (registered, today, cid))
    added = 0
    for ident, role in FIELD_ROLES.items():
        for f in by_ident.get(ident, []):
            since = (f.get("fieldEntryDate") or "")[:10]
            for rec in records(f.get("htmlData")):
                name = rec.split(",")[0].split("\n")[0].strip()
                if not name:
                    continue
                m = re.search(r"ЕИК/ПИК\s*(\d{9,13})", rec)
                if m:
                    pid, kind = "c:" + m.group(1), "company"
                else:
                    known = conn.execute("SELECT l.src FROM links l JOIN entities e ON e.id=l.src "
                                         "WHERE l.dst=? AND e.name_norm=? LIMIT 1", (cid, db.norm(name))).fetchone()
                    pid, kind = (known["src"], "person") if known else (f"p:{db.norm(name)}@{uic}", "person")
                db.upsert_entity(conn, pid, kind, name, source)
                exists = conn.execute("SELECT 1 FROM links WHERE src=? AND dst=? AND role=? AND until IS NULL",
                                      (pid, cid, role)).fetchone()
                if not exists:
                    added += conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) VALUES(?, ?, ?, ?, NULL, ?, ?, NULL)",
                                          (pid, cid, role, since, source, ident)).rowcount
    conn.execute("DELETE FROM search WHERE id IN (SELECT id FROM entities WHERE id=? OR id IN "
                 "(SELECT src FROM links WHERE dst=?))", (cid, cid))
    conn.execute("INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities WHERE id=? OR id IN "
                 "(SELECT src FROM links WHERE dst=?)", (cid, cid))
    conn.commit()
    return added
