"""Съпоставяне по име между източници, с оценка на увереността и решения на журналиста.

Резултатът е „възможно съвпадение“ (≈), не доказана самоличност. Оценката (0-100) идва от:
- рядкост на името в ТР: един човек с това име е много по-силно от десет;
- пълнота на името: три имена или име на фирма е по-силно от име и фамилия;
- решение на журналиста: „потвърдено“ = 100, „отхвърлено“ = връзката не се създава, и при следващи импорти.
"""
from collections import defaultdict
from datetime import datetime

from . import db

MATCH_ROLE = "≈ възможно същото лице"
MIN_SCORE = 40       # под това не свързваме автоматично


def tr_index(conn, kind="person"):
    """нормализирано име (кирилица и латиница; за фирми и без правната форма) -> id-та на обекти от ТР."""
    idx = defaultdict(set)
    for r in conn.execute("SELECT id, name_norm FROM entities WHERE kind=? AND (id LIKE 'p:%' OR id LIKE 'c:%')", (kind,)):
        n = r["name_norm"] or ""
        keys = {n, db.translit(n)}
        if kind == "company":
            keys.add(db.core_name(n))
        for k in keys:
            idx[k].add(r["id"])
    return idx


def lookup(idx, names, company=False):
    found = set()
    for n in names:
        found |= idx.get(db.core_name(n) if company else db.norm(n), set())
    return found


def score(name, candidates, company=False):
    """Увереност 0-95 за автоматично съвпадение (100 остава за потвърдено от човек)."""
    s = {1: 70, 2: 55, 3: 45}.get(candidates, 35 if candidates <= 6 else 0)
    parts = db.norm(name).split()
    if company or len(parts) >= 3:
        s += 15
    elif len(parts) <= 2:
        s -= 25
    return max(0, min(95, s))


def decisions(conn):
    return {(r["ext_id"], r["tr_id"]): r["status"] for r in conn.execute("SELECT * FROM match_decisions")}


def link_matches(conn, ext_id, names, idx, source, method, company=False, dec=None):
    found = lookup(idx, names, company)
    dec = decisions(conn) if dec is None else dec
    linked = 0
    for tid in found:
        status = dec.get((ext_id, tid))
        if status == "rejected":
            continue
        sc = 100 if status == "confirmed" else score(names[0], len(found), company)
        if sc < MIN_SCORE:
            continue
        note = "потвърдено от журналист" if status == "confirmed" else f"съвпадение по {method}, увереност {sc}%; проверете"
        conn.execute("""INSERT INTO links(src, dst, role, since, until, source, field, note, confidence)
                        VALUES(?, ?, ?, '', NULL, ?, NULL, ?, ?)
                        ON CONFLICT(src, dst, role, since) DO UPDATE SET confidence=excluded.confidence, note=excluded.note""",
                     (ext_id, tid, MATCH_ROLE, source, note, sc))
        linked += 1
    return linked


def decide(conn, ext_id, tr_id, status, note=""):
    """Решение на журналиста; важи веднага и при всички следващи импорти."""
    if status == "reset":
        conn.execute("DELETE FROM match_decisions WHERE ext_id=? AND tr_id=?", (ext_id, tr_id))
        conn.execute("UPDATE links SET note='решението е отменено; ще се преизчисли при следващ импорт' "
                     "WHERE src=? AND dst=? AND role LIKE '≈%'", (ext_id, tr_id))
    else:
        conn.execute("INSERT OR REPLACE INTO match_decisions VALUES(?, ?, ?, ?, ?)",
                     (ext_id, tr_id, status, datetime.now().isoformat(timespec="seconds"), note))
        if status == "rejected":
            conn.execute("DELETE FROM links WHERE src=? AND dst=? AND role LIKE '≈%'", (ext_id, tr_id))
        else:
            conn.execute("""INSERT INTO links(src, dst, role, since, until, source, field, note, confidence)
                            VALUES(?, ?, ?, '', NULL, 'журналист', NULL, 'потвърдено от журналист', 100)
                            ON CONFLICT(src, dst, role, since) DO UPDATE SET confidence=100, note='потвърдено от журналист'""",
                         (ext_id, tr_id, MATCH_ROLE))
    conn.commit()
