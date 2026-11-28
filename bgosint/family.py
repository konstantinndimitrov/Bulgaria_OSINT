"""Възможни роднини по българските имена: бащиното име се образува от личното име на родителя.

„ЙОРДАН ДИМИТРОВ УЗУНОВ“ и „ДИМИТЪР ЙОРДАНОВ УЗУНОВ“: същата фамилия, бащино Йорданов от Йордан.
Посоката не може да се определи без рождени дати: в България децата често носят името на дядото,
затова и обратното („Димитров“ от „Димитър“) пасва. Връзката е „родител или дете“.
За да няма шум, сравняваме само хора, свързани с една и съща фирма или с фирми на един и същ адрес.
Резултатът е хипотеза (≈), не доказана роднинска връзка.
"""
import sys
from collections import defaultdict
from itertools import combinations

from . import db

PARENT_ROLE = "≈ възможен родител или дете на"
SIBLING_ROLE = "≈ възможен брат/сестра на"
SOURCE = "анализ на имената"
MAX_GROUP = 60          # по-големи групи (банки, холдинги) дават твърде много случайни съвпадения
VOWELS = "аеиоуъюя"


def surname_key(s):
    """Узунов/Узунова, Петровски/Петровска -> обща основа."""
    if s.endswith("ска"):
        return s[:-3] + "ски"
    if s.endswith("цка"):
        return s[:-3] + "цки"
    return s[:-1] if s.endswith("а") else s


def patronymic_key(p):
    return p[:-1] if p.endswith("а") else p  # Йорданова -> Йорданов


def patronymics(first):
    """Възможни бащини имена (мъжка форма) от лично име."""
    f, out = first, set()
    if f.endswith("ър"):                 # Димитър -> Димитров, Петър -> Петров
        out |= {f[:-2] + "ров", f[:-2] + "рев"}
    elif f.endswith("й"):                # Николай -> Николаев, Андрей -> Андреев
        out.add(f[:-1] + "ев")
    elif f.endswith(("а", "о")):         # Никола -> Николов, Христо -> Христов
        out |= {f[:-1] + "ов", f[:-1] + "ев"}
    elif f.endswith("я"):                # Илия -> Илиев
        out.add(f[:-1] + "ев")
    elif f.endswith(("и", "е")):         # Георги -> Георгиев
        out |= {f + "ев", f + "ов"}
    elif f and f[-1] not in VOWELS:      # Йордан -> Йорданов, Васил -> Василев
        out |= {f + "ов", f + "ев"}
    return out


def split(name):
    parts = db.norm(name).split()
    if len(parts) != 3 or not all(any("а" <= ch <= "я" for ch in p) for p in parts):
        return None
    return parts


def relation(a, b):
    """'parent' (родител или дете, в която и да е посока), 'sibling', или None."""
    fa, pa, sa = a
    fb, pb, sb = b
    if surname_key(sa) != surname_key(sb):
        return None
    if patronymic_key(pb) in patronymics(fa) or patronymic_key(pa) in patronymics(fb):
        return "parent"
    if patronymic_key(pa) == patronymic_key(pb) and fa != fb:
        return "sibling"
    return None


def groups(conn):
    """Множества от лица, свързани с една фирма или с фирми на един адрес (без адреси за масова регистрация)."""
    by_company = defaultdict(set)
    for r in conn.execute("""SELECT src, dst FROM links WHERE src LIKE 'p:%' AND dst LIKE 'c:%'
                             AND role NOT LIKE '≈%' AND role != 'изпълнител по поръчка'"""):
        by_company[r["dst"]].add(r["src"])
    out = [people for people in by_company.values() if 1 < len(people) <= MAX_GROUP]
    by_addr = defaultdict(list)
    for r in conn.execute("SELECT id, address_key FROM entities WHERE kind='company' AND address_key IS NOT NULL"):
        by_addr[r["address_key"]].append(r["id"])
    for companies in by_addr.values():
        if 1 < len(companies) <= 10:
            people = set().union(*(by_company.get(c, set()) for c in companies))
            if 1 < len(people) <= MAX_GROUP:
                out.append(people)
    return out


def run(conn):
    conn.execute("DELETE FROM links WHERE source=?", (SOURCE,))
    names = {r["id"]: r["name"] for r in conn.execute("SELECT id, name FROM entities WHERE id LIKE 'p:%'")}
    seen, n = set(), 0
    for people in groups(conn):
        parsed = sorted((p, split(names.get(p, ""))) for p in people)
        parsed = [(p, s) for p, s in parsed if s]
        for (a, sa), (b, sb) in combinations(parsed, 2):  # a < b: една връзка на двойка
            if (a, b) in seen or sa == sb:
                continue
            seen.add((a, b))
            rel = relation(sa, sb)
            if not rel:
                continue
            role, conf = (PARENT_ROLE, 60) if rel == "parent" else (SIBLING_ROLE, 45)
            n += conn.execute("""INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note, confidence)
                                 VALUES(?, ?, ?, '', NULL, ?, NULL, ?, ?)""",
                              (a, b, role, SOURCE, "по фамилия и бащино име; свързани с обща фирма или адрес", conf)).rowcount
    conn.commit()
    print(f"роднини: {n} възможни връзки", file=sys.stderr)
