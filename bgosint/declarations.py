"""Декларации на лица, заемащи висши публични длъжности (КПК, register.cacbg.bg).

Публикуваните декларации са с заличени ЕГН, адрес и телефон. Ползваме само таблиците с участия във фирми:
  9  ценни книжа (акции),  10  дялове в ООД и КД,  11  прехвърлени дялове.
Тук е проверката на самоличността: ако длъжностното лице декларира дял във фирма X, а в Търговския регистър
във фирма X има лице със същото име, това е същото лице, потвърдено от собствената му декларация.

Сертификатът на сайта е без междинен сертификат; проверяваме го през хранилището на Windows (truststore),
не изключваме проверката.
"""
import re
import sys
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from datetime import date
from pathlib import Path

from . import db, match

BASE = "https://register.cacbg.bg/"
ROLES = {"10": "декларирани дялове (КПК)", "9": "декларирани акции (КПК)", "11": "прехвърлени дялове (КПК)"}
OFFICIAL_ROLE = "декларира участие на"           # свързано лице (съпруг, дете) -> длъжностното лице
VERIFIED = "потвърдено от декларация пред КПК"


def _ssl():
    import truststore
    truststore.inject_into_ssl()


def get(url, timeout=60):
    import urllib.request
    from .net import UA
    with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=timeout) as r:
        return r.read()


def years():
    html = get(BASE).decode("utf-8", "replace")
    return sorted({m for m in re.findall(r'href="(\d{4}[a-z0-9_]*)/index\.html"', html)}, reverse=True)


def fetch_year(year, dest, workers=4):
    """Сваля list.xml и декларациите (кеш: вече свалените не се свалят отново)."""
    _ssl()
    d = Path(dest) / year
    d.mkdir(parents=True, exist_ok=True)
    (d / "list.xml").write_bytes(get(f"{BASE}{year}/list.xml"))
    files = [f.text for f in ET.parse(d / "list.xml").iter("xmlFile") if f.text]
    todo = [f for f in files if not (d / f).exists()]

    def one(f):
        try:
            (d / f).write_bytes(get(f"{BASE}{year}/{f}"))
            return True
        except Exception as ex:  # една липсваща декларация не спира останалите
            print(f"КПК {year}/{f}: {ex}", file=sys.stderr)
            return False

    done = 0
    with ThreadPoolExecutor(workers) as pool:
        for ok in pool.map(one, todo):
            done += ok
            if done and done % 500 == 0:
                print(f"КПК {year}: {done}/{len(todo)}", file=sys.stderr)
    print(f"КПК {year}: {len(files)} декларации, свалени нови {done}", file=sys.stderr)


def officials(list_xml):
    """(файл -> категория, институция, име, длъжност)"""
    out = {}
    root = ET.parse(list_xml).getroot()
    for cat in root.iter("Category"):
        for inst in cat.iter("Institution"):
            for p in inst.iter("Person"):
                for pos in p.iter("Position"):
                    for dec in pos.iter("Declaration"):
                        f = dec.findtext("xmlFile")
                        if f:
                            out[f] = (cat.get("Name"), inst.get("Name"), (p.findtext("Name") or "").strip(),
                                      (pos.findtext("Name") or "").strip())
    return out


GUID = re.compile(r"[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}", re.I)


def person_key(xml_file):
    """Идентификатор на лицето в регистъра на КПК: GUID-ът в началото на името на файла с декларацията.
    Еднакъв за лицето във всички години и институции; никога за две различни имена. None, ако го няма."""
    m = GUID.match(xml_file)
    return m.group(0).upper() if m else None


def namesakes(dest):
    """Нормализирани имена, зад които в регистъра на КПК стоят различни лица (различен GUID), по всички свалени години."""
    keys = {}
    for lst in Path(dest).glob("*/list.xml"):
        for f, (_, _, name, _) in officials(lst).items():
            if person_key(f):
                keys.setdefault(db.norm(name), set()).add(person_key(f))
    return {n for n, k in keys.items() if len(k) > 1}


def official_id(name, xml_file, same_name):
    """kpk:<име>; при съименници и GUID-а, за да не се слеят двама души в едно."""
    n = db.norm(name)
    return f"kpk:{n}|{person_key(xml_file)}" if n in same_name else f"kpk:{n}"


def split_merged(conn, same_name):
    """Премахва старите слети записи на съименници (длъжностни лица с име без GUID); вносът ги създава отделно."""
    for n in same_name:
        old = f"kpk:{n}"
        if conn.execute("SELECT 1 FROM tags WHERE entity_id = ? AND tag = 'ПЕП' AND source = 'КПК'", (old,)).fetchone():
            conn.execute("DELETE FROM tags WHERE entity_id = ?", (old,))
            conn.execute("DELETE FROM links WHERE src = ? OR dst = ?", (old, old))
            conn.execute("DELETE FROM kpk_filings WHERE official_id = ?", (old,))
            conn.execute("DELETE FROM kpk_holdings WHERE official_id = ?", (old,))
            conn.execute("DELETE FROM entities WHERE id = ?", (old,))


def holdings(path):
    """Редове от таблици 9, 10, 11: {table, company, seat, share, value, holder}."""
    x = ET.parse(path).getroot()
    out = []
    for t in x.iter("Table"):
        num = t.get("Num")
        if num not in ROLES or t.get("Declared") != "True":
            continue
        header = None
        for row in t.iter("Row"):
            cells = [(c.get("Description"), (c.text or "").strip()) for c in row.iter("Cell")]
            if header is None:
                header = [d for d, _ in cells]  # описанията са само на първия ред
            vals = {header[i] if i < len(header) else str(i): v for i, (_, v) in enumerate(cells)}
            company = vals.get("Наименование на дружеството") or vals.get("Емитент")
            if company:
                out.append({"table": num, "company": company, "seat": vals.get("Седалище", ""),
                            "share": vals.get("Размер на дяловото участие") or vals.get("Брой на ценните книги", ""),
                            "value": vals.get("Стойност на дяловото участие") or vals.get("Цена на придобиването /лв./")
                            or vals.get("Цена на отчуждаването /лв./", ""),
                            "holder": vals.get("Име: собствено, бащино, фамилно", "")})
    return out


def company_candidates(conn):
    idx = {}
    for r in conn.execute("SELECT id, name, address FROM entities WHERE id LIKE 'c:%'"):
        idx.setdefault(db.core_name(r["name"]), []).append((r["id"], (r["address"] or "").lower()))
    return idx


def resolve_company(idx, name, seat):
    """Фирма от ТР по име без правната форма; при няколко еднакви имена решава седалището."""
    cands = idx.get(db.core_name(name), [])
    town = db.norm(re.sub(r"\(.*?\)|гр\.|с\.", "", seat or "")).split(" ")[0] if seat else ""
    if town:
        local = [c for c in cands if town in c[1]]
        if len(local) == 1:
            return local[0][0], 95
    if len(cands) == 1:
        return cands[0][0], 80
    return None, 0


def decl_meta(path):
    """(вид, дата): Entry – встъпителна, Annualy – годишна, Vacate – при напускане."""
    s = Path(path).read_text("utf-8", errors="replace")
    t = re.search(r"<DeclarationType>(\w+)<", s)
    d = re.search(r"<DeclarationDate>(\d\d)\.(\d\d)\.(\d{4})<", s)
    return (t[1] if t else None), (f"{d[3]}-{d[2]}-{d[1]}" if d else None)


def import_year(conn, year, dest):
    d = Path(dest) / year
    if not (d / "list.xml").exists():
        return 0
    who = officials(d / "list.xml")
    same_name = namesakes(dest)
    split_merged(conn, same_name)
    idx = company_candidates(conn)
    source = f"КПК декларация {year}"
    conn.execute("DELETE FROM kpk_filings WHERE year=?", (year,))
    conn.execute("DELETE FROM kpk_holdings WHERE year=?", (year,))
    n = 0
    for f, (cat, inst, name, pos) in who.items():
        p = d / f
        if not p.exists() or not name:
            continue
        try:
            rows = holdings(p)
        except ET.ParseError:
            continue
        oid = official_id(name, f, same_name)
        db.upsert_entity(conn, oid, "person", name, "КПК")
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'ПЕП', ?, 'КПК')", (oid, f"{pos}, {inst} ({year})"))
        conn.execute("INSERT OR IGNORE INTO kpk_filings VALUES(?, ?, ?)", (oid, year, f"{pos}, {inst}"))
        kind, day = decl_meta(p)
        if kind == "Entry" and day:
            conn.execute("INSERT OR REPLACE INTO positions VALUES(?, ?, ?, NULL, 'КПК')", (oid, f"{pos}, {inst}", day))
        elif kind == "Vacate" and day:  # началото е неизвестно (''), краят е датата на декларацията при напускане
            conn.execute("INSERT OR REPLACE INTO positions VALUES(?, ?, '', ?, 'КПК')", (oid, f"{pos}, {inst}", day))
        for h in rows:
            cid, conf = resolve_company(idx, h["company"], h["seat"])
            if not cid:
                cid = f"decl:{db.core_name(h['company'])}"
                db.upsert_entity(conn, cid, "company", h["company"], source, address=h["seat"] or None)
            holder = (h["holder"] or name).strip()
            hid = oid if db.norm(holder) == db.norm(name) else f"kpk:{db.norm(holder)}"
            if hid != oid:  # съпруг/дете: декларирано от длъжностното лице
                db.upsert_entity(conn, hid, "person", holder, source)
                conn.execute("""INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note, confidence)
                                VALUES(?, ?, ?, '', NULL, ?, NULL, ?, 100)""",
                             (hid, oid, OFFICIAL_ROLE, source, "свързано лице, посочено в декларацията"))
            conn.execute("INSERT INTO kpk_holdings VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
                         (oid, year, hid, holder, cid, h["company"], ROLES[h["table"]], h["share"], h["value"]))
            note = f"{h['share']} / {h['value']} лв.; седалище {h['seat']}" + (f"; фирмата е разпозната с {conf}%" if conf else "")
            n += conn.execute("""INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note)
                                 VALUES(?, ?, ?, ?, NULL, ?, NULL, ?)""",
                              (hid, cid, ROLES[h["table"]], year[:4] + "-12-31", source, note)).rowcount
            # потвърждение на самоличността: същото име като собственик/съдружник на същата фирма в ТР
            if cid.startswith("c:"):
                for t in conn.execute("""SELECT l.src FROM links l JOIN entities e ON e.id = l.src
                                         WHERE l.dst=? AND l.src LIKE 'p:%' AND e.name_norm=?""", (cid, db.norm(holder))):
                    conn.execute("""INSERT INTO links(src, dst, role, since, until, source, field, note, confidence)
                                    VALUES(?, ?, ?, '', NULL, ?, NULL, ?, 100)
                                    ON CONFLICT(src, dst, role, since) DO UPDATE SET confidence=100, note=excluded.note""",
                                 (hid, t["src"], match.MATCH_ROLE, source,
                                  f"{VERIFIED}: декларира участие в {h['company']}"))
    conn.commit()
    return n


OWNER_ROLES = ("съдружник", "едноличен собственик", "придобил дял", "действителен собственик")
NEW, GONE, MOVED = "нов дял", "дялът изчезва", "прехвърлен дял"


def changes(conn, official=None, company=None):
    """Промени в декларираните дялове между две поредни години, за които лицето е подало декларация.

    Нов дял, изчезнал дял и прехвърлен дял (таблица 11). За изчезналите и прехвърлените: кой е собственик
    на фирмата сега според ТР и дали има същата фамилия като декларатора (възможен роднина, само по име ≈).
    """
    from .schemes import surname
    where, args = ("official_id = ?", (official,)) if official else         (("official_id IN (SELECT official_id FROM kpk_holdings WHERE company_id = ?)", (company,)) if company else ("1", ()))
    filed, held = {}, {}
    for r in conn.execute(f"SELECT official_id, year FROM kpk_filings WHERE {where}", args):
        filed.setdefault(r["official_id"], set()).add(r["year"])
    for r in conn.execute(f"SELECT * FROM kpk_holdings WHERE {where}", args):
        held.setdefault((r["official_id"], r["year"]), []).append(r)
    names = {}
    owners_cache = {}

    def owners(cid, holder, official):
        if cid not in owners_cache:
            owners_cache[cid] = conn.execute(f"""SELECT l.src, e.name, l.role, l.since FROM links l JOIN entities e ON e.id = l.src
                WHERE l.dst = ? AND l.until IS NULL AND l.role IN ({",".join("?" * len(OWNER_ROLES))})""",
                                             (cid, *OWNER_ROLES)).fetchall() if cid.startswith("c:") else []
        return [dict(id=o["src"], name=o["name"], role=o["role"], since=o["since"],
                     relative=bool(surname(holder)) and surname(o["name"]) == surname(holder))
                for o in {o["src"]: o for o in owners_cache[cid]}.values()  # едно лице с няколко роли: веднъж
                if db.norm(o["name"]) not in (db.norm(holder), db.norm(official))]

    out = []
    for oid, ys in filed.items():
        ys = sorted(ys)
        for i, y2 in enumerate(ys):
            rows2 = held.get((oid, y2), [])
            stakes2 = {(r["company_id"], db.norm(r["holder"])): r for r in rows2 if r["role"] != ROLES["11"]}
            found = [(MOVED, r) for r in rows2 if r["role"] == ROLES["11"]]
            if i:
                stakes1 = {(r["company_id"], db.norm(r["holder"])): r for r in held.get((oid, ys[i - 1]), [])
                           if r["role"] != ROLES["11"]}
                found += [(NEW, r) for k, r in stakes2.items() if k not in stakes1]
                moved = {(r["company_id"], db.norm(r["holder"])) for _, r in found}
                found += [(GONE, r) for k, r in stakes1.items() if k not in stakes2 and k not in moved]
            for kind, r in found:
                if company and r["company_id"] != company:
                    continue
                if oid not in names:
                    names[oid] = (conn.execute("SELECT name FROM entities WHERE id = ?", (oid,)).fetchone() or [oid])[0]
                now = owners(r["company_id"], r["holder"], names[oid]) if kind != NEW else []
                out.append(dict(official_id=oid, official=names[oid], year_from=ys[i - 1] if i else None, year=y2,
                                kind=kind, company_id=r["company_id"], company=r["company"], holder=r["holder"],
                                holder_id=r["holder_id"], share=r["share"], value=r["value"], owners=now,
                                relative=[o for o in now if o["relative"]]))
    out.sort(key=lambda c: (c["year"], c["kind"]), reverse=True)
    return out


def timeline(conn, official):
    """Дяловете на длъжностното лице по години за графиката, без прехвърлените: {година: [{id, name}]}."""
    out = {r[0]: [] for r in conn.execute("SELECT DISTINCT year FROM kpk_filings WHERE official_id = ? ORDER BY year",
                                          (official,))}
    for r in conn.execute("SELECT * FROM kpk_holdings WHERE official_id = ? AND role != ?", (official, ROLES["11"])):
        out[r["year"]].append(dict(id=r["company_id"], name=r["company"]))
    return out


def run(conn, dest="data/kpk", year_list=None):
    _ssl()
    ys = year_list or [y for y in years() if re.fullmatch(r"\d{4}", y)][:2]  # по подразбиране: последните две години
    for y in ys:
        fetch_year(y, dest)
        print(f"КПК {y}: {import_year(conn, y, dest)} декларирани участия", file=sys.stderr)
    db.set_meta(conn, "kpk_last", date.today().isoformat())
    conn.commit()
