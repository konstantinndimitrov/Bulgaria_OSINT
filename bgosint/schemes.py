"""Сигнали за задкулисни схеми: власт или влияние, насочено към пари за свои хора.

Всеки сигнал е повод за проверка, не доказателство:
1. own_institution  – длъжностно лице е декларирало пред КПК дял във фирма, която печели поръчки от неговата институция;
2. parked_ownership – дял, прехвърлен на човек със същата фамилия и върнат обратно; поръчки през този период;
3. split_threshold  – поредица отделни поръчки от един възложител към една фирма, всяка малко под праг по ЗОП;
4. donation_to_ruling – дарение (от фирмата или от неин човек, ≈ по име) за партията на кмета на общината-възложител;
5. kpk_stake_relative – длъжностно лице вече не декларира дял (или го е прехвърлило), а сега в ТР собственик е човек
   със същата фамилия;
6. small_staff – по годишния отчет (свален при поискване) фирмата няма разходи за персонал, декларира липса на дейност
   или до 2 служители, а печели големи поръчки в същата или следващата година.
"""
import re
from collections import defaultdict
from datetime import date as Date, timedelta

from . import db
from .match import MATCH_ROLE, STRONG
from .declarations import OFFICIAL_ROLE, ROLES as KPK_ROLES

BGN = 1.95583
# shortcut: праговете на ЗОП (чл. 20) в лева, превърнати в евро; при нови прагове след еврото – да се обновят
THRESHOLDS_BGN = [30_000, 50_000, 70_000, 140_000, 270_000, 1_000_000, 5_000_000]
NEAR = 0.85          # „малко под прага“: от 85% до прага
SPLIT_MIN = 3        # отделни процедури в рамките на 365 дни
SPLIT_SHARE = 0.5    # и поне половината от всички процедури между двамата за това време (иначе е просто голям доставчик)
PARKED_YEARS = 6     # най-дълъг срок между прехвърлянето и връщането
TERM_START = "2023-11-01"  # мандатът на кметовете от изборите през 2023 г.
DONATION_DAYS = 3 * 365    # дарение до 3 години преди поръчката
MUNICIPAL_POSTS = ("общински съветник", "кмет", "секретар на община", "председател на общински съвет")
PARTY_STOP = {"пп", "кп", "мк", "коалиция", "партия", "политическа", "за", "на", "и", "в", "от", "българия",
              "български", "българска", "движение", "местна", "инициативен", "комитет", "издигане", "сдружение"}


def money(v):
    return f"{v or 0:,.0f} €".replace(",", " ")


def municipality_of(buyer):
    """„ОБЩИНА СМОЛЯН“ -> „смолян“, „СТОЛИЧНА ОБЩИНА“ -> „столична“; иначе None."""
    n = db.core_name(buyer or "")
    if n.startswith("община "):
        return n[len("община "):]
    if n.endswith(" община"):
        return n[:-len(" община")]
    return None


def party_key(name):
    return {w for w in db.norm(name).split() if len(w) >= 3 and w not in PARTY_STOP}


def surname(name):
    """Фамилия без женското окончание: „Сабрутева“ и „Сабрутев“ съвпадат."""
    parts = db.norm(name).split()
    return parts[-1].rstrip("а") if len(parts) >= 2 else ""


def run(conn, add):
    own_institution(conn, add)
    parked_ownership(conn, add)
    split_threshold(conn, add)
    donation_to_ruling(conn, add)
    kpk_stake_relative(conn, add)
    small_staff(conn, add)


def term(conn, oid, municipal):
    """(начало, край) на длъжността. Начало: встъпителната декларация (до 60 дни преди нея), а за общинските
    длъжности без такава – началото на мандата от изборите през 2023 г. Край: декларацията при напускане."""
    start, end = conn.execute("""SELECT date(min(nullif(start, '')), '-60 days'), max(end) FROM positions
                                 WHERE entity_id = ? AND source = 'КПК'""", (oid,)).fetchone()
    return start or (TERM_START if municipal else None), end


def own_institution(conn, add):
    roles = ",".join(f"'{r}'" for k, r in KPK_ROLES.items() if k != "11")  # без прехвърлените (вече не са негови)
    # дяловете на лицето и на свързаните с него (съпруг, деца), отделно: OR в JOIN обхожда всички връзки
    for r in conn.execute(f"""
        SELECT t.entity_id oid, e.name, t.detail, l.dst cid, l.role FROM tags t JOIN entities e ON e.id = t.entity_id
          CROSS JOIN links l ON l.src = t.entity_id AND l.role IN ({roles}) AND l.dst LIKE 'c:%'
          WHERE t.tag = 'ПЕП' AND t.source = 'КПК'
        UNION
        SELECT t.entity_id, e.name, t.detail, l.dst, l.role FROM tags t JOIN entities e ON e.id = t.entity_id
          CROSS JOIN links f ON f.dst = t.entity_id AND f.role = '{OFFICIAL_ROLE}'
          CROSS JOIN links l ON l.src = f.src AND l.role IN ({roles}) AND l.dst LIKE 'c:%'
          WHERE t.tag = 'ПЕП' AND t.source = 'КПК'""").fetchall():
        head = re.sub(r"\s*\(\d{4}\)$", "", r["detail"])
        pos, _, inst = head.partition(", ")
        if not inst:
            continue
        municipal = any(p in pos.lower() for p in MUNICIPAL_POSTS)
        inst_n = db.norm(inst)
        # броят се само поръчките, спечелени докато лицето е на поста; спечелените преди мандата – само се споменават
        start, end = term(conn, r["oid"], municipal)
        for k in conn.execute("""SELECT buyer_name, sum(date BETWEEN ?1 AND ?2) n, sum(CASE WHEN date BETWEEN ?1 AND ?2 THEN value END) v,
                                        min(CASE WHEN date BETWEEN ?1 AND ?2 THEN date END) a, max(CASE WHEN date BETWEEN ?1 AND ?2 THEN date END) b,
                                        sum(date < ?1) before FROM public_contracts
                                 WHERE winner_id = ?3 AND id NOT LIKE 'isun:%' GROUP BY buyer_name""",
                              (start or "0000", end or "9999", r["cid"])):
            if not k["n"]:
                continue
            if municipal:
                hit = municipality_of(k["buyer_name"]) == (municipality_of(inst) or db.core_name(inst))
            else:  # конкретна институция (не категория като „Училища“): името ѝ се съдържа в името на възложителя
                hit = len(inst_n) >= 12 and inst_n in db.norm(k["buyer_name"])
            if hit:
                add(r["cid"], "own_institution",
                    f"{r['name']} ({head}) е декларирал(а) пред КПК {r['role'].replace(' (КПК)', '')} във фирмата; "
                    f"{k['n']} поръчки за {money(k['v'])} от {k['buyer_name']} по време на мандата ({k['a'][:4]}–{k['b'][:4]})"
                    + (f"; още {k['before']} преди мандата (не се броят)" if k["before"] else ""), 5)


TRANSFER = re.compile(r"прехвърлен дял: (.+?) → (.+?) \(")


def parked_ownership(conn, add):
    transfers = defaultdict(list)
    for r in conn.execute("SELECT entity_id, date, text FROM events WHERE kind = 'add' AND text LIKE 'прехвърлен дял:%'"):
        m = TRANSFER.match(r["text"])
        if m and r["date"]:
            transfers[r["entity_id"]].append((r["date"], m.group(1).strip(), m.group(2).strip()))
    political = {db.norm(r[0]) for r in conn.execute(f"""
        SELECT DISTINCT p.name FROM tags t JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
        JOIN entities p ON p.id = m.dst WHERE t.tag IN ('ПЕП', 'кандидат (местни избори)')""")}
    for cid, ts in transfers.items():
        ts.sort()
        for i, (d1, a, b) in enumerate(ts):
            if db.norm(a) == db.norm(b) or not surname(a) or surname(a) != surname(b):
                continue
            back = next((d2 for d2, a2, b2 in ts[i + 1:] if db.norm(a2) == db.norm(b) and db.norm(b2) == db.norm(a)), None)
            if not back or Date.fromisoformat(back) - Date.fromisoformat(d1) > timedelta(days=365 * PARKED_YEARS):
                continue
            k = conn.execute("""SELECT count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND date >= ? AND date < ?
                                AND id NOT LIKE 'isun:%'""", (cid, d1, back)).fetchone()
            if not k["n"]:
                continue
            pol = db.norm(a) in political
            add(cid, "parked_ownership",
                f"{a} прехвърля дяла на {b} ({d1}) и го получава обратно ({back}); междувременно {k['n']} поръчки за "
                f"{money(k['v'])}" + ("; " + a + " е политически ангажиран(а) (≈ по име)" if pol else ""), 4 if pol else 3)


def split_threshold(conn, add):
    limits = [round(t / BGN, 2) for t in THRESHOLDS_BGN]
    pairs, every = defaultdict(list), defaultdict(list)
    for r in conn.execute("""SELECT buyer_id, buyer_name, winner_id, date, notice, value FROM public_contracts
                             WHERE buyer_id IS NOT NULL AND winner_id IS NOT NULL AND value > 0 AND date != ''
                             AND id NOT LIKE 'isun:%'"""):
        every[(r["buyer_id"], r["winner_id"])].append((r["date"], r["notice"] or r["date"]))
        for t in limits:
            if NEAR * t <= r["value"] <= t * 1.001:
                pairs[(r["buyer_id"], r["winner_id"], t)].append((r["date"], r["notice"] or r["date"], r["value"], r["buyer_name"]))
    for (buyer, winner, t), rows in pairs.items():
        rows.sort()
        best = []
        for i, (d, *_rest) in enumerate(rows):
            end = (Date.fromisoformat(d[:10]) + timedelta(days=365)).isoformat()
            window = [x for x in rows[i:] if x[0] <= end]
            if len({x[1] for x in window}) > len({x[1] for x in best}):
                best = window
        notices = {x[1] for x in best}
        if len(notices) < SPLIT_MIN:
            continue
        a, b = best[0][0], (Date.fromisoformat(best[0][0][:10]) + timedelta(days=365)).isoformat()
        total = {n for d, n in every[(buyer, winner)] if a <= d <= b}
        if len(notices) >= SPLIT_SHARE * len(total):
            add(winner, "split_threshold",
                f"{len(notices)} отделни поръчки от {best[0][3]} за една година ({best[0][0][:10]} – {best[-1][0][:10]}), "
                f"всяка малко под прага {money(t)} ({t * BGN:,.0f} лв.); общо {money(sum(x[2] for x in best))}", 3)


def donation_to_ruling(conn, add):
    mayors = {db.norm(r["municipality"]): r for r in conn.execute("SELECT * FROM mayors")}
    if not mayors:
        return
    donors = conn.execute(f"""
        SELECT m.dst cid, d.date, d.party, d.donor_name, d.amount + d.value amt FROM donations d
          JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} AND m.dst LIKE 'c:%'
        UNION
        SELECT l.dst, d.date, d.party, d.donor_name, d.amount + d.value FROM donations d
          JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
          JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%' AND l.role != 'изпълнител по поръчка'
          AND l.until IS NULL""").fetchall()
    seen = set()
    for r in donors:
        if not r["date"]:
            continue
        key = party_key(r["party"])
        for k in conn.execute("""SELECT buyer_name, count(*) n, sum(value) v, min(date) a FROM public_contracts
                                 WHERE winner_id = ? AND date >= ? AND date >= ? AND date <= date(?, '+' || ? || ' days')
                                 GROUP BY buyer_name""", (r["cid"], TERM_START, r["date"], r["date"], DONATION_DAYS)):
            mun = municipality_of(k["buyer_name"])
            mayor = mayors.get(mun) if mun else None
            if mayor and key & party_key(mayor["party"]) and (r["cid"], k["buyer_name"], r["party"]) not in seen:
                seen.add((r["cid"], k["buyer_name"], r["party"]))
                add(r["cid"], "donation_to_ruling",
                    f"{r['donor_name']} дарява {money(r['amt'])} на {r['party']} ({r['date'][:10]}); после {k['n']} поръчки "
                    f"за {money(k['v'])} от {k['buyer_name']}, чийто кмет ({mayor['name']}) е от {mayor['party']}; "
                    "дарителят е свързан с фирмата по име (≈)", 4)


def kpk_stake_relative(conn, add):
    from .declarations import changes
    for ch in changes(conn):
        for o in ch["relative"]:
            when = f"{ch['year_from']} → {ch['year']}" if ch["year_from"] else ch["year"]
            add(ch["company_id"], "kpk_stake_relative",
                f"{ch['official']} ({ch['kind']} в декларацията пред КПК, {when}; деклариран притежател {ch['holder']}); "
                f"сега в ТР {o['role']} е {o['name']}" + (f" (от {o['since'][:10]})" if o["since"] else "") +
                " – същата фамилия, възможен роднина (≈ само по име)", 3)


SMALL_STAFF_MAX = 2
SMALL_STAFF_MONEY = 100_000  # € поръчки в годината на отчета или в следващата


def small_staff(conn, add):
    for f in conn.execute("""SELECT * FROM financials WHERE no_activity = 1 OR staff_costs = 0 OR employees <= ?""",
                          (SMALL_STAFF_MAX,)):
        y = int(f["year"])
        k = conn.execute("""SELECT count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND id NOT LIKE 'isun:%'
                            AND date >= ? AND date < ?""", (f["company_id"], f"{y}", f"{y + 2}")).fetchone()
        if not k["n"] or (k["v"] or 0) < SMALL_STAFF_MONEY:
            continue
        why = ("декларация, че фирмата не е извършвала дейност" if f["no_activity"] else
               f"{f['employees']} служители" if f["employees"] is not None and f["employees"] <= SMALL_STAFF_MAX else
               "нула разходи за персонал")
        add(f["company_id"], "small_staff",
            f"годишен отчет за {y}: {why} (извлечено автоматично, проверете документа); "
            f"{k['n']} поръчки за {money(k['v'])} през {y}–{y + 1}", 3)
