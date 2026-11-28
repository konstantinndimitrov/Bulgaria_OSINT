"""Съпоставяне по име между източници. Резултатът е 'възможно съвпадение', не доказана самоличност."""
from collections import defaultdict

from . import db

MATCH_ROLE = "≈ възможно същото лице"
MAX_CANDIDATES = 3  # при повече съименници не свързваме: шумът е по-вреден от пропуска


def tr_index(conn, kind="person"):
    """нормализирано име (кирилица и латиница) -> id-та на обекти от ТР."""
    idx = defaultdict(set)
    for r in conn.execute("SELECT id, name_norm FROM entities WHERE kind=? AND (id LIKE 'p:%' OR id LIKE 'c:%')", (kind,)):
        n = r["name_norm"] or ""
        idx[n].add(r["id"])
        idx[db.translit(n)].add(r["id"])
    return idx


def link_matches(conn, ext_id, names, idx, source, method):
    found = set()
    for n in names:
        found |= idx.get(db.norm(n), set())
    if not found or len(found) > MAX_CANDIDATES:
        return 0
    for tid in found:
        conn.execute("INSERT OR IGNORE INTO links VALUES(?, ?, ?, '', NULL, ?, NULL, ?)",
                     (ext_id, tid, MATCH_ROLE, source, f"съвпадение по {method}; проверете самоличността"))
    return len(found)
