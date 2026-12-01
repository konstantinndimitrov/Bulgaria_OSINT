"""Съпоставяне по име между източници, с оценка на увереността и решения на журналиста.

Резултатът е „възможно съвпадение“ (≈), не доказана самоличност. Оценката (0-100) идва от:
- рядкост на името в ТР: един човек с това име е много по-силно от десет;
- пълнота на името: три имена или име на фирма е по-силно от име и фамилия;
- решение на журналиста: „потвърдено“ = 100, „отхвърлено“ = връзката не се създава, и при следващи импорти.
После reassess() заменя оценката по име с извод от независими признаци (evidence) – вж. LEVELS.
"""
import math
import re
from collections import Counter, defaultdict
from datetime import datetime

from . import db

MATCH_ROLE = "≈ възможно същото лице"
MIN_SCORE = 40       # под това не свързваме автоматично

# Извод за самоличността: links.confidence = нивото, links.note = нивото и причините.
# 100 само с документ или решение на журналист; без документ най-високото е „много вероятно“.
LEVELS = [(100, "потвърдено"), (90, "много вероятно"), (60, "възможно"), (30, "съмнително"), (0, "различни лица")]
STRONG = 90          # флаговете и следите ползват само „потвърдено“ и „много вероятно“
WEAK, HARD, DECISIVE = 1, 2, 3   # тегло на признак: слаб, силен, решаващ


def level_name(c):
    c = c or 0
    if c >= 100:
        return "потвърдено"
    if c >= STRONG:
        return "много вероятно"
    return "възможно" if c >= 40 else "съмнително" if c > 0 else "различни лица"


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
                            VALUES(?, ?, ?, '', NULL, 'журналист', NULL, ?, 100)
                            ON CONFLICT(src, dst, role, since) DO UPDATE SET confidence=100, note=excluded.note""",
                         (ext_id, tr_id, MATCH_ROLE, f"потвърдено от журналист: {note}" if note else "потвърдено от журналист"))
    conn.commit()


# Потвърждение само с доказателство: в черновата на материал влиза само потвърдено с такова
EVIDENCE = ["декларация пред КПК", "документ от регистър", "отговор по ЗДОИ", "потвърждение от лицето", "друго (описано)"]


def _companies(conn, eid):
    return {r[0] for r in conn.execute(
        "SELECT dst FROM links WHERE src = ? AND dst LIKE 'c:%' AND role NOT LIKE '≈%' AND role != 'изпълнител по поръчка'", (eid,))}


BORN = re.compile(r"роден\(а\) (\d{4}-\d\d-\d\d)")


def birth(conn, eid):
    """Публикувана рождена дата на външния обект (OpenSanctions, parliament.bg). От ЕГН – никога."""
    for (d,) in conn.execute("SELECT detail FROM tags WHERE entity_id = ? AND detail LIKE '%роден(а)%'", (eid,)):
        m = BORN.search(d)
        if m:
            return m.group(1)
    return None


def place(conn, e):
    """Община от кандидатурата (ЦИК) или от длъжността (КПК)."""
    if e["id"].startswith("cik:"):
        return (e["address"] or "").replace("община ", "").strip()
    if e["id"].startswith("kpk:"):
        d = conn.execute("SELECT detail FROM tags WHERE entity_id = ? AND tag = 'ПЕП' AND source = 'КПК'", (e["id"],)).fetchone()
        m = re.search(r"(?:съветник|кмет)[^,]*, ([^,(]+)", d[0], re.I) if d else None
        return re.sub(r"(?i)община", "", m.group(1)).strip() if m else ""
    return ""


def coords(conn, name):
    n = db.norm(name)
    n = "софия" if n in ("столична", "софия град", "софия столица") else n
    r = conn.execute("SELECT lat, lon FROM places WHERE name_norm = ?", (n,)).fetchone()
    return (r[0], r[1]) if r else None


def km(a, b):
    la1, lo1, la2, lo2 = map(math.radians, (*a, *b))
    h = math.sin((la2 - la1) / 2) ** 2 + math.cos(la1) * math.cos(la2) * math.sin((lo2 - lo1) / 2) ** 2
    return 6371 * 2 * math.asin(math.sqrt(h))


def parties(conn, eid):
    """Партии на външния обект: кандидатура (ЦИК), коалиция (НС), дарение (ЕРИК)."""
    out = [r[0] for r in conn.execute("SELECT party FROM donations WHERE donor_id = ?", (eid,))]
    for tag, d in conn.execute("SELECT tag, detail FROM tags WHERE entity_id = ?", (eid,)):
        m = re.search(r"община [^,]+, (.+)$", d) if tag == "кандидат (местни избори)" else \
            re.match(r"народен представител, (.+)", d) if tag == "ПЕП" else None
        if m:
            out.append(m.group(1))
    return [p for p in out if p]


def _seats(conn, cids):
    qm = ",".join("?" * len(cids))
    return conn.execute(f"""SELECT cp.place, p.lat, p.lon FROM company_place cp LEFT JOIN places p ON p.name_norm = cp.place
                            WHERE cp.entity_id IN ({qm})""", list(cids)).fetchall()


def _mun_signal(conn, mun, seats):
    """(текст, ok, тегло): общината от ЦИК/КПК срещу седалищата на фирмите на лицето в ТР."""
    here = coords(conn, mun)
    near = [s["place"] for s in seats if s["place"] == db.norm(mun)
            or (here and s["lat"] is not None and km(here, (s["lat"], s["lon"])) <= 20)]
    if near:
        if near[0] == "софия":
            return (f"фирма в София ({mun}); там са много фирми – слабо", True, WEAK)
        return (f"фирма в {near[0]} (общината е {mun})", True, HARD)
    if here and all(s["lat"] is not None and km(here, (s["lat"], s["lon"])) > 100 for s in seats):
        return (f"фирмите са далеч от {mun}: {', '.join(sorted({s['place'] for s in seats})[:3])}", False, WEAK)
    return (f"няма фирма в {mun}", False, WEAK)


# Оценка за „често име в голям град“ (измерено на 2026-12-01 срещу потвърдените с декларация пред КПК):
IN_TR = 0.31         # дял на кандидатите (ЦИК), които изобщо имат запис в ТР
NAME_CORR = 3.0      # реалните съименници в ТР са ~3× повече от модела с независими име/презиме/фамилия
MUN_SAME = 0.68      # при същото лице: фирма в общината на кандидатурата/длъжността
MIN_LIKELY = 0.9     # „много вероятно“ само при оценка поне толкова
_names = {}


def _name_model(conn):
    """Честоти на име, презиме и фамилия по пол (по окончанието на фамилията) сред лицата с три имена в ТР.
    Само имената; ЕГН не участва. Пази се за процеса (сменя се само при внос в ТР)."""
    key = conn.execute("PRAGMA database_list").fetchone()[2]
    if key not in _names:
        n, f = Counter(), {"f": [Counter(), Counter(), Counter()], "m": [Counter(), Counter(), Counter()]}
        for (nm,) in conn.execute("SELECT name_norm FROM entities WHERE id LIKE 'p:%'"):
            p = (nm or "").split()
            if len(p) == 3:
                g = "f" if p[2].endswith("а") else "m"
                n[g] += 1
                for i in range(3):
                    f[g][i][p[i]] += 1
        _names[key] = n, f
    return _names[key]


def expected_namesakes(conn, name):
    """Очакван брой хора с това име в ТР (от честотите), без самото лице. None при име, различно от три думи."""
    p = db.norm(name).split()
    if len(p) != 3:
        return None
    n, f = _name_model(conn)
    g = "f" if p[2].endswith("а") else "m"
    if not n[g]:
        return None
    return NAME_CORR * n[g] * (f[g][0][p[0]] / n[g]) * (f[g][1][p[1]] / n[g]) * (f[g][2][p[2]] / n[g])


def likelihood(conn, name, place_norm, companies):
    """Оценена вероятност, че единственият съименник в ТР с фирма в общината е същото лице:
    шанс = IN_TR / ((1 - IN_TR) · λ) · P(фирма там | същото) / P(поне една от фирмите му там | случаен човек)."""
    lam = expected_namesakes(conn, name)
    if lam is None:
        return None
    odds = IN_TR / ((1 - IN_TR) * max(lam, 1e-4))
    total = conn.execute("SELECT count(*) FROM company_place").fetchone()[0]
    here = conn.execute("SELECT count(*) FROM company_place WHERE place = ?", (place_norm,)).fetchone()[0]
    if total and here:
        odds *= MUN_SAME / (1 - (1 - here / total) ** max(companies, 1))
    return odds / (1 + odds)


def evidence(conn, ext_id, tr_id):
    """Независими признаци за самоличност: [(текст, ok, тегло)]; ok: True – за, False – против, None – няма с какво
    да се сравни; тегло: 1 слаб, 2 силен, 3 решаващ. Нито един не е 100%: ЕГН не е публично и не се ползва."""
    e = conn.execute("SELECT * FROM entities WHERE id = ?", (ext_id,)).fetchone()
    t = conn.execute("SELECT * FROM entities WHERE id = ?", (tr_id,)).fetchone()
    if not e or not t:
        return []
    out = []
    en, tn = db.norm(e["name"]), db.norm(t["name"])
    country = (e["country"] or "").lower()
    foreign = country and not any(k in country for k in ("bg", "bulgaria", "българия"))
    if t["kind"] == "company":
        same = db.core_name(en) in (db.core_name(tn), db.translit(db.core_name(tn)))
        out.append(("същото име на фирма" if same else f"различно име: {e['name']}", same, WEAK))
        n = conn.execute("SELECT count(*) FROM entities WHERE name_norm = ? AND id LIKE 'c:%'", (t["name_norm"],)).fetchone()[0]
        if n > 1:
            out.append((f"фирми със същото име в ТР: {n}", False, WEAK))
        if foreign:
            out.append((f"регистрирана в чужбина ({country}), а в ТР е българска фирма", False, HARD))
    else:
        same = en in (tn, db.translit(tn))
        three = len(en.split()) >= 3
        if not same:
            out.append(("името не е напълно същото", False, WEAK))
        elif three:
            out.append(("три имена, напълно еднакви", True, WEAK))
        else:
            out.append(("само две имена: слабо", None, WEAK))
        n = conn.execute("SELECT count(*) FROM entities WHERE name_norm = ? AND id LIKE 'p:%'", (t["name_norm"],)).fetchone()[0]
        if n <= 1:
            out.append(("единствен с това име в ТР", True, HARD if three and same else WEAK))
        else:
            out.append((f"съименници в ТР: {n - 1}", False, HARD if n >= 4 else WEAK))
        if foreign and not t["country"]:
            out.append((f"чуждо гражданство ({country}), в ТР без такова", False, WEAK))
    ext_c, tr_c = _companies(conn, ext_id), _companies(conn, tr_id)
    common = ext_c & tr_c
    if common:
        name = conn.execute("SELECT name FROM entities WHERE id = ?", (next(iter(common)),)).fetchone()
        doc = " (декларирана пред КПК)" if ext_id.startswith("kpk:") else ""
        out.append((f"обща фирма: {name[0] if name else next(iter(common))}{doc}", True, HARD))
    elif ext_c:
        out.append(("няма обща фирма", False, WEAK))
    seats = _seats(conn, tr_c) if tr_c else []
    mun, mun_ok = place(conn, e), False
    if mun and seats:
        sig = _mun_signal(conn, mun, seats)
        mun_ok = sig[1] is True and sig[2] == HARD
        out.append(sig)
        # често име в голям град: името и общината заедно не стигат за „много вероятно“
        uniq = next((i for i, s in enumerate(out) if s[0] == "единствен с това име в ТР" and s[2] == HARD), None)
        p = likelihood(conn, e["name"], sig[0].split(" (")[0].removeprefix("фирма в "), len(tr_c)) \
            if mun_ok and uniq is not None else None
        if p is not None and p < MIN_LIKELY:
            out[uniq] = ("единствен с това име в ТР", True, WEAK)
            out.append((f"често име в голям град: очаквани ~{expected_namesakes(conn, e['name']):.1f} съименника в ТР, "
                        f"оценка {p:.0%}", False, WEAK))
        elif p is not None:
            out.append((f"рядко име за общината: оценка {min(p, 0.99):.0%}", None, WEAK))
    elif ext_id.startswith("icij:") and e["address"] and seats:
        addr = f" {db.norm(e['address'])} "
        hit = next((s["place"] for s in seats if f" {s['place']} " in addr or f" {db.translit(s['place'])} " in addr), None)
        out.append((f"адресът в ICIJ е в {hit}, където е фирмата" if hit else "адресът в ICIJ не е при фирмите",
                    bool(hit), HARD if hit else WEAK))
    # рождена дата: само публикувана; в ТР няма (при чужденците е хеширана и не се пипа)
    others = [r[0] for r in conn.execute("SELECT src FROM links WHERE dst = ? AND role = ? AND src != ?",
                                         (tr_id, MATCH_ROLE, ext_id))]
    born = birth(conn, ext_id) if t["kind"] == "person" else None
    if born:
        first = conn.execute("SELECT min(since) FROM links WHERE src = ? AND since != '' AND role NOT LIKE '≈%'",
                             (tr_id,)).fetchone()[0]
        if first and first[:10] < f"{int(born[:4]) + 18}{born[4:]}":
            out.append((f"роля в ТР от {first[:10]}, преди пълнолетие (роден(а) {born})", False, HARD))
        else:
            out.append((f"роден(а) {born}; в ТР няма дата за сравнение", None, WEAK))
        other = next((b for b in map(lambda o: birth(conn, o), others) if b and b != born), None)
        if other:
            out.append((f"друго лице със същото име, родено {other}, също сочи към него", False, HARD))
    # друга кандидатура със същото име в далечна община: и двете не могат да са това лице
    if ext_id.startswith("cik:") and mun:
        here = coords(conn, mun)
        for o in (o for o in others if o.startswith("cik:")):
            oe = conn.execute("SELECT * FROM entities WHERE id = ?", (o,)).fetchone()
            om = place(conn, oe) if oe else ""
            there = coords(conn, om) if om else None
            if here and there and km(here, there) > 50:
                out.append((f"друга кандидатура със същото име в община {om}", False, WEAK if mun_ok else HARD))
                break
    # партия: същата партия и в друг източник, свързан с лицето или (дарител) с фирмите му
    mine = parties(conn, ext_id)
    if mine:
        from .schemes import party_key
        keys = set().union(*(party_key(p) for p in mine))
        srcs = others + [r[0] for c in tr_c for r in conn.execute(
            "SELECT src FROM links WHERE dst = ? AND role = ? AND src LIKE 'don:%'", (c, MATCH_ROLE))]
        hit = next((p for o in srcs for p in parties(conn, o) if party_key(p) & keys), None)
        if hit:
            out.append((f"същата партия и в друг източник: {hit}", True, WEAK))
    # семейство: кандидат от същата ОИК със същата фамилия, чието съвпадение е в същата фирма
    if ext_id.startswith("cik:") and tr_c and t["kind"] == "person":
        from .schemes import surname
        oik, sn = ext_id.split(":")[1], surname(e["name"])
        for o, od in conn.execute("SELECT src, dst FROM links WHERE src >= ? AND src < ? AND role = ? AND src != ?",
                                  (f"cik:{oik}:", f"cik:{oik};", MATCH_ROLE, ext_id)).fetchall():
            oname = o.split(":", 2)[2]
            if sn and od != tr_id and surname(oname) == sn and _companies(conn, od) & tr_c:
                out.append((f"кандидат със същата фамилия ({oname}) е в същата фирма", True, WEAK))
                break
    return out


def classify(signals, decision=None, documented=False):
    """(confidence, ниво, причини) от признаците. 100 само с документ или решение на журналист."""
    reasons = [("✓ " if ok else "✕ " if ok is False else "– ") + text
               for text, ok, w in sorted(signals, key=lambda s: (-s[2], s[1] is None))]
    if decision == "rejected" or any(ok is False and w >= DECISIVE for _, ok, w in signals):
        return 0, "различни лица", reasons
    if decision == "confirmed" or documented:
        return 100, "потвърдено", reasons
    if any(ok is False and w >= HARD for _, ok, w in signals):
        return 30, "съмнително", reasons
    if sum(1 for _, ok, w in signals if ok and w >= HARD) >= 2:
        return 90, "много вероятно", reasons
    return 60, "възможно", reasons


def assess(conn, ext_id, tr_id, decision=None):
    sig = evidence(conn, ext_id, tr_id)
    documented = ext_id.startswith("kpk:") and any(ok and "КПК" in text for text, ok, _ in sig)
    return classify(sig, decision, documented)


def reassess(conn, log=None):
    """Изводът за всяко ≈ съвпадение наново: confidence = нивото, note = нивото и причините. Counter по ниво."""
    dec = decisions(conn)
    rows = conn.execute("SELECT src, dst FROM links WHERE role = ?", (MATCH_ROLE,)).fetchall()
    count = Counter()
    for i, r in enumerate(rows):
        key = (r["src"], r["dst"], MATCH_ROLE)
        status = dec.get(key[:2])
        c, name, reasons = assess(conn, *key[:2], status)
        count[name] += 1
        if c == 0:
            conn.execute("DELETE FROM links WHERE src = ? AND dst = ? AND role = ?", key)
        elif status == "confirmed":
            conn.execute("UPDATE links SET confidence = 100 WHERE src = ? AND dst = ? AND role = ?", key)
        else:
            word = "най-вероятно същото лице" if c == 90 else name
            conn.execute("UPDATE links SET confidence = ?, note = ? WHERE src = ? AND dst = ? AND role = ?",
                         (c, f"{word}: " + "; ".join(reasons), *key))
        if log and i % 2000 == 0:
            log(f"извод {i}/{len(rows)}")
    conn.commit()
    return count
