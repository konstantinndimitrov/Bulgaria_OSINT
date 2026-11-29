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


def import_year(conn, year, dest):
    d = Path(dest) / year
    if not (d / "list.xml").exists():
        return 0
    who = officials(d / "list.xml")
    idx = company_candidates(conn)
    source = f"КПК декларация {year}"
    n = 0
    for f, (cat, inst, name, pos) in who.items():
        p = d / f
        if not p.exists() or not name:
            continue
        try:
            rows = holdings(p)
        except ET.ParseError:
            continue
        oid = f"kpk:{db.norm(name)}"
        db.upsert_entity(conn, oid, "person", name, "КПК")
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'ПЕП', ?, 'КПК')", (oid, f"{pos}, {inst} ({year})"))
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


def run(conn, dest="data/kpk", year_list=None):
    _ssl()
    ys = year_list or [y for y in years() if re.fullmatch(r"\d{4}", y)][:2]  # по подразбиране: последните две години
    for y in ys:
        fetch_year(y, dest)
        print(f"КПК {y}: {import_year(conn, y, dest)} декларирани участия", file=sys.stderr)
    db.set_meta(conn, "kpk_last", date.today().isoformat())
    conn.commit()
