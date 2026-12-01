"""Риск при поръчки на фирми, свързани с длъжностно лице: две оси, а не едно правило „всичко наведнъж“.

A. Сила на връзката L (кой с кого): възложителят е същата институция (1.0), подведомствена или дружество с принципал
   институцията (0.6); общинският съветник гласува, но не възлага (×0.5); роднина/свързано лице (×0.7).
B. Точки за процедурата (колко е нетипична поръчката), таван 10: пряко възлагане, една оферта (по-малко, ако е обичайно
   за сектора), отстранени всички останали, анекс с увеличение, кратък срок, цена до прогнозната, плюс сигналите за
   фирмата (разбиване, фиктивни участници, дарение, нова фирма, без служители, доминиране).
R = L × min(B, 10) × V, където V = 1 + log10(стойност / 70 000 €) в граници 0.5–2.
Висок: R ≥ 6. За проверка: R ≥ 2.5. Без точки за процедурата няма флаг: само връзката вече е флаг „pep“/„own_institution“.
shortcut: праговете не са калибрирани на известни случаи; при набор от решения на КПК/АДФИ – да се изчислят наново.
Губещите участници ги няма в отворените данни на ЦАИС, затова фиктивната конкуренция идва от TED (tenders).
"""
import math
import re
from collections import defaultdict

from . import db
from .declarations import OFFICIAL_ROLE, ROLES as KPK_ROLES
from .ingest_tr import OWNER_ROLES
from .match import MATCH_ROLE, STRONG
from .schemes import MUNICIPAL_POSTS, municipality_of, term

HIGH, CHECK = 6, 2.5
HEADS = ("кмет", "председател", "секретар", "министър", "изпълнителен директор", "директор", "управител", "заместник")
COMPANY_POINTS = {"split_threshold": 2, "cover_bidder": 3, "collusion": 3, "bid_rotation": 3, "donation_then_contract": 2,
                  "donation_to_ruling": 2, "new_winner": 1, "small_staff": 1, "concentration": 1}


def link_level(pos, inst, buyer_id, buyer_name, mun_eik, owners):
    """(L, описание) или None, ако възложителят няма връзка с институцията на лицето."""
    pos_l = pos.lower()
    municipal = any(p in pos_l for p in MUNICIPAL_POSTS)
    weight = 0.5 if "съветник" in pos_l else 1.0  # съветът гласува бюджета, кметът възлага
    if municipal:
        mun = municipality_of(inst) or db.core_name(inst)
        eik = mun_eik.get(mun)
        if municipality_of(buyer_name or "") == mun or (eik and buyer_id.startswith(eik) and len(buyer_id) > len(eik)):
            return weight, f"възложителят е общината, в която е {pos.lower()}"  # вкл. районите (БУЛСТАТ с 13 знака)
        if eik and eik in owners.get(buyer_id, ()):
            return round(0.6 * weight, 2), "възложителят е общинско дружество на същата община"
        return None
    inst_n = db.norm(inst)
    if len(inst_n) >= 12 and inst_n in db.norm(buyer_name or ""):
        return (1.0 if any(h in pos_l for h in HEADS) else 0.6), "възложителят е институцията, в която работи"
    return None


def run(conn, add):
    conn.execute("DELETE FROM pep_risk")
    mun_eik = {}
    for r in conn.execute("SELECT DISTINCT buyer_id, buyer_name FROM public_contracts WHERE buyer_name LIKE '%ОБЩИНА%'"):
        m = municipality_of(r["buyer_name"])
        if m and r["buyer_id"] and len(r["buyer_id"]) == 11:  # „c:“ + 9 цифри: самата община, не район
            mun_eik[m] = r["buyer_id"]
    owners = defaultdict(set)  # дружество -> собственици (община, министерство)
    owner_roles = ",".join(f"'{x}'" for x in OWNER_ROLES)
    for r in conn.execute(f"SELECT src, dst FROM links WHERE role IN ({owner_roles}) AND until IS NULL AND src LIKE 'c:%' "
                          "AND dst IN (SELECT buyer_id FROM public_contracts)"):
        owners[r["dst"]].add(r["src"])
    # базова честота на „една оферта“ по сектор (първите 2 цифри на CPV): където е обичайно, тежи по-малко
    single = {r[0]: r[1] for r in conn.execute("""SELECT substr(cpv, 1, 2), avg(bids = 1) FROM public_contracts
                                                  WHERE bids IS NOT NULL AND cpv IS NOT NULL GROUP BY 1 HAVING count(*) >= 50""")}
    company_flags = defaultdict(set)
    for r in conn.execute(f"SELECT entity_id, code FROM flags WHERE code IN ({','.join(repr(k) for k in COMPANY_POINTS)})"):
        company_flags[r[0]].add(r[1])

    for o, pairs in officials(conn).items():
        name, posts = pairs["name"], pairs["posts"]
        years = sorted(int(y) for _, _, y in posts if y)
        lo, hi = (f"{years[0] - 1}-01-01", f"{years[-1]}-12-31") if years else ("0000", "9999")
        start, end = term(conn, o, any(any(m in p[0].lower() for m in MUNICIPAL_POSTS) for p in posts))
        lo, hi = start or lo, min(hi, end or hi)  # поръчка преди мандата не е конфликт
        for cid, via, relative in pairs["companies"]:
            for c in conn.execute("""SELECT * FROM public_contracts WHERE winner_id = ? AND date BETWEEN ? AND ?""", (cid, lo, hi)):
                if via and not active(conn, via, cid, c["date"]):
                    continue
                for pos, inst, _ in posts:
                    lv = link_level(pos, inst, c["buyer_id"] or "", c["buyer_name"], mun_eik, owners)
                    if not lv:
                        continue
                    L, why = lv
                    if relative:
                        L, why = round(L * 0.7, 2), why + "; дялът е на свързано лице"
                    B, reasons = points(conn, c, single, company_flags[cid])
                    if not B:
                        continue
                    k = cais_row(conn, c)
                    V = min(2.0, max(0.5, 1 + math.log10(max((k and k["value"]) or c["value"] or 0, 1) / 70_000)))
                    R = round(L * min(B, 10) * V, 2)
                    conn.execute("INSERT OR REPLACE INTO pep_risk VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
                                 (c["id"], cid, o, f"{name} ({pos}, {inst})", L, B, round(V, 2), R, "; ".join([why] + reasons)))
                    break  # една длъжност е достатъчна за договора
    for r in conn.execute("""SELECT company, official, max(R) r, count(*) n, sum(c.value) v, group_concat(DISTINCT c.buyer_name) b,
                                    (SELECT reasons FROM pep_risk x WHERE x.company = p.company AND x.official = p.official
                                     ORDER BY R DESC LIMIT 1) reasons
                             FROM pep_risk p JOIN contracts c ON c.id = p.contract GROUP BY company, official HAVING max(R) >= ?""",
                          (CHECK,)):
        level = "висок риск" if r["r"] >= HIGH else "за проверка"
        add(r["company"], "pep_risk", f"{level} (R={r['r']}): {r['official']}; {r['n']} поръчки за {r['v'] or 0:,.0f} € "
                                      f"от {(r['b'] or '')[:120]}; {r['reasons'][:300]}", 6 if r["r"] >= HIGH else 3)


def officials(conn):
    """{КПК лице: name, posts [(длъжност, институция, година)], companies [(фирма, лице в ТР или None, чрез роднина)]}."""
    out = {}
    for t in conn.execute("SELECT t.entity_id, e.name, t.detail FROM tags t JOIN entities e ON e.id = t.entity_id "
                          "WHERE t.tag = 'ПЕП' AND t.source = 'КПК'"):
        m = re.match(r"(.+?), (.+?)(?: \((\d{4})\))?$", t["detail"])
        if m:
            o = out.setdefault(t["entity_id"], {"name": t["name"], "posts": set(), "companies": set()})
            o["posts"].add((m[1], m[2], m[3]))
    roles = ",".join(f"'{r}'" for k, r in KPK_ROLES.items() if k != "11")  # без прехвърлените
    owner_roles = ",".join(f"'{x}'" for x in OWNER_ROLES)
    for oid, o in out.items():
        # декларирани пред КПК дялове: лично и на свързаните лица (сигурна връзка)
        for r in conn.execute(f"SELECT dst FROM links WHERE src = ? AND role IN ({roles}) AND dst LIKE 'c:%'", (oid,)):
            o["companies"].add((r[0], None, False))
        for r in conn.execute(f"""SELECT l.dst FROM links f JOIN links l ON l.src = f.src AND l.role IN ({roles}) AND l.dst LIKE 'c:%'
                                  WHERE f.dst = ? AND f.role = '{OFFICIAL_ROLE}'""", (oid,)):
            o["companies"].add((r[0], None, True))
        # роли в ТР на съвпадащото лице (само „потвърдено“ и „много вероятно“); активни към датата на договора
        for r in conn.execute(f"""SELECT DISTINCT m.dst p, l.dst FROM links m JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%'
                                  AND (l.role IN ({owner_roles}) OR l.role = 'управител')
                                  WHERE m.src = ? AND m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}""", (oid,)):
            o["companies"].add((r[1], r[0], False))
        o["posts"] = sorted(o["posts"], key=lambda p: p[2] or "")
    return out


def active(conn, person, cid, day):
    owner_roles = ",".join(f"'{x}'" for x in OWNER_ROLES)
    return conn.execute(f"""SELECT 1 FROM links WHERE src = ? AND dst = ? AND (role IN ({owner_roles}) OR role = 'управител')
                            AND (since = '' OR since IS NULL OR since <= ?) AND (until IS NULL OR until >= ?)""",
                        (person, cid, day, day)).fetchone() is not None


def cais_row(conn, c):
    """Редът от ЦАИС за договора: по УНП, а за TED (друг номер) – по възложител, изпълнител и дата ±10 дни;
    при няколко обособени позиции – най-близката по стойност."""
    eik, buyer = (c["winner_id"] or "")[2:], (c["buyer_id"] or "")[2:]
    if not eik:
        return None
    k = conn.execute("SELECT * FROM cais_contracts WHERE unp = ? AND supplier_eik LIKE ? ORDER BY value DESC LIMIT 1",
                     (c["notice"] or "", f"%{eik}%")).fetchone()
    if k or not (buyer and c["date"]):
        return k
    return conn.execute("""SELECT * FROM cais_contracts WHERE buyer_eik = ? AND supplier_eik LIKE ?
                           AND date BETWEEN date(?, '-10 days') AND date(?, '+10 days')
                           ORDER BY abs(coalesce(value, 0) - ?) LIMIT 1""",
                        (buyer, f"%{eik}%", c["date"], c["date"], c["value"] or 0)).fetchone()


def points(conn, c, single, flags):
    """(точки, [причини]) за един договор."""
    B, why = 0, []
    eik = (c["winner_id"] or "")[2:]
    k = cais_row(conn, c)
    proc = " ".join(filter(None, [c["procedure"], k and k["procedure"]])).lower()
    exchange = bool(k and re.search(r"79,\s*ал\.\s*1,\s*т\.\s*7\b", k["legal_basis"] or ""))
    if exchange:
        # покупка на стокова борса (чл. 79, ал. 1, т. 7 ЗОП): конкуренцията е на борсата, не в ЦАИС
        why.append("покупка през стокова борса (без обявление и с един изпълнител по закон)")
    elif "без предварително обявление" in proc or "пряко" in proc or (k and k["direct_award"]):
        B += 3
        why.append("без обявление / пряко възлагане")
    offers = (k and k["offers"]) or c["bids"]
    if offers == 1 and not exchange:
        usual = single.get((c["cpv"] or "")[:2], 0) >= 0.5
        B += 1 if usual else 2
        why.append("една оферта" + (" (обичайно за сектора)" if usual else ""))
    elif k and offers and k["disqualified"] and offers - k["disqualified"] == 1:
        B += 2
        why.append(f"отстранени {k['disqualified']} от {offers} оферти, остава само победителят")
    if k and not exchange and k["estimated"] and k["value"] and k["value"] >= 0.98 * k["estimated"]:
        B += 1
        why.append(f"цена {k['value'] / k['estimated']:.0%} от прогнозната")
    unp = k["unp"] if k else c["notice"]
    if unp:
        # анексите на същия договор (при няколко позиции всяка има свой договор)
        a = conn.execute("SELECT min(before), max(after) FROM cais_annexes WHERE unp = ? AND (? IS NULL OR contract_no = ?)",
                         (unp, k and k["contract_no"], k and k["contract_no"])).fetchone()
        if a[0] and a[1] and a[1] > 1.1 * a[0]:
            B += 2
            why.append(f"анекси: +{a[1] / a[0] - 1:.0%}")
        n = conn.execute("SELECT julianday(deadline) - julianday(published) FROM cais_notices WHERE unp = ?", (unp,)).fetchone()
        if n and n[0] is not None and 0 <= n[0] < 20:
            B += 1
            why.append(f"срок за оферти {n[0]:.0f} дни")
    for f in sorted(flags):
        B += COMPANY_POINTS[f]
        why.append(f"фирмата: {f}")
    return B, why
