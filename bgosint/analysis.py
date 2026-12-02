"""Червени флагове и откриване на обръчи. Флаговете са сигнал за проверка, не доказателство."""
import re
import sys
from collections import defaultdict

import networkx as nx

from . import db, family, procurement, risk, schemes
from .family import PARENT_ROLE, SIBLING_ROLE
from .ingest_tr import OWNER_ROLES
from .match import MATCH_ROLE, STRONG, level_name, reassess
from .ted import ROLE as CONTRACT_ROLE

MASS_ADDRESS = 25        # фирми на един адрес
MANY_ROLES = 20          # действащи роли на едно лице
HUB_LIMIT = 60           # лица с повече връзки (регистрационни агенти) не свързват обръчи
OFFSHORE_COUNTRIES = {"БРИТАНСКИ ВИРДЖИНСКИ ОСТРОВИ", "СЕЙШЕЛСКИ ОСТРОВИ", "БЕЛИЗ", "ПАНАМА", "МАРШАЛОВИ ОСТРОВИ",
                      "КАЙМАНОВИ ОСТРОВИ", "БАХАМСКИ ОСТРОВИ", "НЕВИС", "СЕНТ КИТС И НЕВИС", "ГИБРАЛТАР",
                      "ОСТРОВ МАН", "ДЖЪРСИ", "ГЪРНЗИ", "ЛИХТЕНЩАЙН", "МОНАКО", "АНДОРА", "БЕРМУДСКИ ОСТРОВИ",
                      "ВАНУАТУ", "САМОА", "ОАЕ", "ОБЕДИНЕНИ АРАБСКИ ЕМИРСТВА"}

# (думи в комисия/законопроект, колко получава фирмата от този сектор, вид пари)
# shortcut: секторите са по ключови думи; надграждане, ако дават много фалшиви сигнали
MP_SECTORS = [
    (r"земедел|храни|селските|горите|рибарство",
     "SELECT sum(eu_budget) FROM eu_projects WHERE beneficiary_id=? AND id LIKE 'dfz:%'", "земеделски субсидии"),
    (r"европейските фондове|еврофонд|кохезион",
     "SELECT sum(eu_budget) FROM eu_projects WHERE beneficiary_id=? AND id NOT LIKE 'dfz:%'", "от еврофондове"),
    (r"обществените поръчки|регионалн|благоустройство|устройство на територията|пътищата|строителството",
     "SELECT sum(value) FROM public_contracts WHERE winner_id=?", "от обществени поръчки"),
]

FLAG_NAMES = {
    "pep": "Свързана с политически експонирано лице",
    "terror": "Лице от списък за финансиране на тероризма",
    "offshore": "Офшорна връзка",
    "offshore_leaks": "Съвпадение в Offshore Leaks",
    "mass_address": "Адрес за масова регистрация",
    "many_roles": "Лице с необичайно много фирми",
    "owner_churn": "Чести смени на собствеността",
    "single_bid": "Поръчки с една оферта",
    "new_winner": "Нова фирма печели поръчка",
    "owner_before_win": "Смяна на собственик преди поръчка",
    "liquidation": "Ликвидация / заличаване",
    "donor": "Дарител на партия",
    "donor_money": "Дарител получава обществени пари",
    "pep_money": "ПЕП-свързана фирма получава обществени пари",
    "eu_new": "Нова фирма получава еврофондове",
    "family_transfer": "Собственост, прехвърлена на роднина",
    "pep_family": "Роднина на ПЕП е собственик или управител",
    "collusion": "Свързани фирми участват една срещу друга",
    "bid_rotation": "Редуване на победите в поръчки",
    "cover_bidder": "Фиктивен участник в поръчки",
    "concentration": "Доминира поръчките на възложител",
    "single_bid_pair": "Повтарящи се поръчки с една оферта от един възложител",
    "donation_then_contract": "Поръчка до година след дарение",
    "own_institution": "Длъжностно лице с дял във фирма, която печели от неговата институция",
    "parked_ownership": "Дял, „паркиран“ при човек със същата фамилия и върнат",
    "split_threshold": "Поръчки, разбити малко под прага по ЗОП",
    "donation_to_ruling": "Дарение за партията на кмета на общината-възложител",
    "small_staff": "Фирма с малко или никакви служители печели големи поръчки",
    "kpk_stake_relative": "Дял на длъжностно лице, преминал към човек със същата фамилия",
    "sanctioned": "Санкционен списък (ЕС, САЩ, Великобритания, ООН)",
    "declared": "Декларирано участие на длъжностно лице (КПК)",
    "revolving_door": "Въртяща се врата: политик и бизнес",
    "phoenix": "Фирма „феникс“",
    "media_political": "Медия, свързана с политик или дарител",
    "local_politician": "Свързана с кандидат или избран на местни избори",
    "local_contract": "Поръчки от общината на свързан местен политик",
    "pep_risk": "Поръчка от институцията на свързано длъжностно лице с нетипична процедура",
    "mp_interest": "Депутат работи по сектора, от който фирмата му получава пари",
}


def conf_text(c):
    return level_name(c)


def conf_weight(base, c):
    """Слабо съвпадение тежи по-малко: под 60% теглото пада с 2."""
    return base if (c or 0) >= 60 else max(1, base - 2)


def private_buyers(conn):
    """Възложител по ИСУН, който е търговец или сдружение и никога не е възлагал по ЗОП, е частен бенефициент.
    shortcut: публичен орган, възлагал само през ИСУН и вписан с правна форма (напр. общинско ЕООД), ще мине за частен;
    при нужда – списъкът на възложителите по чл. 5 ЗОП от АОП."""
    conn.execute("DELETE FROM private_buyers")
    conn.execute("""INSERT INTO private_buyers
        SELECT DISTINCT c.buyer_id FROM contracts c JOIN entities e ON e.id = c.buyer_id
        WHERE c.id LIKE 'isun:%' AND e.legal_form IS NOT NULL
          AND c.buyer_id NOT IN (SELECT buyer_id FROM contracts WHERE id NOT LIKE 'isun:%' AND buyer_id IS NOT NULL)
          AND substr(c.buyer_id, 3) NOT IN (SELECT buyer_eik FROM cais_contracts WHERE buyer_eik IS NOT NULL)""")


def compute_flags(conn):
    reassess(conn)  # флаговете стъпват само на „потвърдено“ и „много вероятно“
    private_buyers(conn)
    conn.execute("DELETE FROM flags")
    add = lambda eid, code, detail, w: conn.execute("INSERT INTO flags VALUES(?, ?, ?, ?)", (eid, code, detail, w))  # noqa: E731

    # ПЕП и списъци: фирми, в които възможно съвпадащо лице има действаща роля
    for r in conn.execute(f"""
        SELECT DISTINCT l2.dst cid, t.tag, t.detail, e.name, m.confidence c FROM tags t
        JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
        JOIN links l2 ON l2.src = m.dst AND l2.until IS NULL AND l2.role != '{CONTRACT_ROLE}' AND l2.role NOT LIKE '≈%'
        JOIN entities e ON e.id = t.entity_id
        WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма')""").fetchall():
        if r["tag"] == "ПЕП":
            add(r["cid"], "pep", f"{r['name']} ({r['detail']}), съвпадение по име, {conf_text(r['c'])}", conf_weight(4, r["c"]))
        else:
            add(r["cid"], "terror", f"{r['name']}, съвпадение по име, {conf_text(r['c'])}", conf_weight(6, r["c"]))
    for r in conn.execute(f"""SELECT DISTINCT m.dst, t.tag, t.detail, m.confidence c FROM tags t JOIN links m ON m.src = t.entity_id
                               AND m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма')""").fetchall():
        pep = r["tag"] == "ПЕП"
        add(r["dst"], "pep" if pep else "terror", f"{r['detail']}, съвпадение по име, {conf_text(r['c'])}",
            conf_weight(4 if pep else 6, r["c"]))
    for r in conn.execute(f"""SELECT DISTINCT m.dst, e.name, m.confidence c FROM links m JOIN entities e ON e.id = m.src
                               WHERE m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} AND m.src LIKE 'icij:%'""").fetchall():
        add(r["dst"], "offshore_leaks", f"{r['name']}, съвпадение по име, {conf_text(r['c'])}", conf_weight(3, r["c"]))
    # санкции: самото лице/фирма в ТР и фирмите, в които съвпадащото лице има действаща роля
    for r in conn.execute(f"""SELECT DISTINCT m.dst tid, e.name, t.detail, m.confidence c FROM tags t
                               JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
                               JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'санкции'""").fetchall():
        detail = f"{r['name']}: {r['detail'][:160]}; съвпадение по име, {conf_text(r['c'])}"
        add(r["tid"], "sanctioned", detail, conf_weight(6, r["c"]))
        for l in conn.execute("""SELECT dst FROM links WHERE src=? AND until IS NULL AND dst LIKE 'c:%'
                                 AND role NOT LIKE '≈%'""", (r["tid"],)).fetchall():
            add(l[0], "sanctioned", detail, conf_weight(5, r["c"]))
    for r in conn.execute("SELECT entity_id, detail FROM tags WHERE tag = 'санкции' AND entity_id LIKE 'c:%'").fetchall():
        add(r[0], "sanctioned", r[1][:200], 6)
    # CROSS JOIN: от кандидатите към връзките; иначе SQLite обхожда всички връзки
    # кандидати на местните избори (ЦИК, ≈ по пълно име): фирми, в които имат действаща роля; поръчки от същата община.
    # Действащ е само избраният: в ЦИК няма списък на избраните (и на влезлите по-късно от листата), затова избран е
    # кандидатът, който е подал декларация пред КПК за общинска длъжност в същата община, или е избран кмет на община.
    elected = set()
    for t in conn.execute("SELECT e.name, t.detail FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'ПЕП' AND t.source = 'КПК'"):
        pos, _, place = re.sub(r"\s*\(\d{4}\)$", "", t["detail"]).partition(", ")
        if re.search(r"съветник|кмет|общински съвет", pos, re.I):
            elected.add((db.norm(t["name"]), db.norm(place)))
    left = {}  # подал декларация при напускане: вече не е на поста
    for t in conn.execute("SELECT e.name, p.post, p.end FROM positions p JOIN entities e ON e.id = p.entity_id "
                          "WHERE p.source = 'КПК' AND p.end IS NOT NULL"):
        left[(db.norm(t["name"]), db.norm(t["post"].partition(", ")[2]))] = t["end"]
    for t in conn.execute("SELECT name, municipality FROM mayors"):
        elected.add((db.norm(t["name"]), db.norm(t["municipality"] or "")))
    for r in conn.execute(f"""
        SELECT DISTINCT l.dst cid, e.name, e.address mun, t.detail, m.confidence c FROM tags t
        CROSS JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
        CROSS JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%'
             AND l.role != '{CONTRACT_ROLE}'
        JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'кандидат (местни избори)'""").fetchall():
        mun = db.core_name(r["mun"] or "")  # „община банско“
        key = (db.norm(r["name"]), db.norm(mun.split(" ", 1)[-1]))
        if key in left:  # бивш: само за сведение
            add(r["cid"], "local_politician", f"{r['name']} ({r['detail']}), бивш (напуснал {left[key]}), {conf_text(r['c'])}", 1)
            continue
        if key not in elected:  # неизбран: само за сведение
            add(r["cid"], "local_politician", f"{r['name']} ({r['detail']}), неизбран кандидат, {conf_text(r['c'])}", 1)
            continue
        who = f"{r['name']} ({r['detail']}), избран (декларация пред КПК), {conf_text(r['c'])}"
        add(r["cid"], "local_politician", who, conf_weight(2, r["c"]))
        own = {mun, f"{mun.split(' ', 1)[-1]} община"}  # „Столична община“
        for k in conn.execute("""SELECT buyer_name, count(*) n, sum(value) v FROM public_contracts WHERE winner_id = ? AND date >= ?
                                 GROUP BY buyer_name""", (r["cid"], schemes.TERM_START)).fetchall():  # преди мандата не е конфликт
            if db.core_name(k["buyer_name"] or "") in own:
                add(r["cid"], "local_contract", f"{k['n']} поръчки за {k['v'] or 0:,.0f} € от {k['buyer_name']}; {who}",
                    conf_weight(4, r["c"]))
    # депутат (≈) с комисия или внесени законопроекти в сектора, от който фирмата му получава пари
    for r in conn.execute(f"""
        SELECT DISTINCT l.dst cid, e.id mp, e.name, m.confidence c FROM entities e
        CROSS JOIN links m ON m.src = e.id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
        CROSS JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%'
             AND l.role != '{CONTRACT_ROLE}'
        WHERE e.id LIKE 'ns:%'""").fetchall():
        work = [t[0] for t in conn.execute("SELECT detail FROM tags WHERE entity_id=? AND tag='комисия (НС)'", (r["mp"],))]
        work += [t[0] for t in conn.execute("SELECT text FROM events WHERE entity_id=? AND kind='bill'", (r["mp"],))]
        for words, sql, kind in MP_SECTORS:
            hits = [w for w in work if re.search(words, w, re.I)]
            v = hits and conn.execute(sql, (r["cid"],)).fetchone()[0]
            if v:
                add(r["cid"], "mp_interest", f"{r['name']}: {hits[0][:150]}{f' и още {len(hits) - 1}' if len(hits) > 1 else ''}; "
                                              f"фирмата получава {v:,.0f} € {kind}; {conf_text(r['c'])}", conf_weight(4, r["c"]))
    # декларирани от самите длъжностни лица участия (КПК): сигурна връзка, не съвпадение по име
    for r in conn.execute("""
        SELECT DISTINCT l.dst cid, h.name holder, coalesce(o.name, h.name) official, l.role,
               (SELECT group_concat(DISTINCT detail) FROM tags t WHERE t.entity_id = coalesce(o.id, h.id) AND t.tag = 'ПЕП') pos
        FROM links l JOIN entities h ON h.id = l.src
        LEFT JOIN links r ON r.src = l.src AND r.role = 'декларира участие на'
        LEFT JOIN entities o ON o.id = r.dst
        WHERE l.role IN ('декларирани дялове (КПК)', 'декларирани акции (КПК)', 'прехвърлени дялове (КПК)') AND l.src LIKE 'kpk:%'""").fetchall():
        who = r["holder"] if r["holder"] == r["official"] else f"{r['holder']} (свързано лице на {r['official']})"
        add(r["cid"], "declared", f"{who}: {r['role']}; {(r['pos'] or '')[:120]}", 3)
        add(r["cid"], "pep", f"{r['official']} декларира участие (КПК), потвърдено", 4)
    # роднини: собственост, прехвърлена между роднини (единият излиза, другият влиза до 90 дни)
    owner_roles = ",".join(f"'{x}'" for x in OWNER_ROLES)
    for r in conn.execute(f"""
        SELECT DISTINCT a.dst cid, ea.name an, eb.name bn, a.until, b.since FROM links f
        JOIN links a ON a.src IN (f.src, f.dst) AND a.role IN ({owner_roles}) AND a.until IS NOT NULL
        JOIN links b ON b.dst = a.dst AND b.src IN (f.src, f.dst) AND b.src != a.src AND b.role IN ({owner_roles})
             AND b.since BETWEEN date(a.until, '-90 days') AND date(a.until, '+90 days')
        JOIN entities ea ON ea.id = a.src JOIN entities eb ON eb.id = b.src
        WHERE f.role IN ('{PARENT_ROLE}', '{SIBLING_ROLE}')""").fetchall():
        add(r["cid"], "family_transfer", f"{r['an']} излиза ({r['until']}), {r['bn']} влиза ({r['since']}); "
                                         "възможни роднини по имената", 2)
    # роднина на ПЕП с действаща роля на собственик или управител
    # роднините се търсят по индекс от двете страни (src/dst): `m.dst IN (f.src, f.dst)` обхождаше всички роднински връзки
    fam = f"f.role IN ('{PARENT_ROLE}', '{SIBLING_ROLE}')"
    for r in conn.execute(f"""
        WITH pm AS (SELECT DISTINCT t.entity_id pep, m.dst p FROM tags t
                    CROSS JOIN links m ON m.src = t.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} WHERE t.tag = 'ПЕП'),
             rel AS (SELECT pm.pep, f.dst r FROM pm CROSS JOIN links f ON f.src = pm.p AND {fam}
                     UNION SELECT pm.pep, f.src FROM pm CROSS JOIN links f ON f.dst = pm.p AND {fam})
        SELECT DISTINCT l.dst cid, pep.name pn, e.name rn FROM rel
        CROSS JOIN entities pep ON pep.id = rel.pep CROSS JOIN entities e ON e.id = rel.r
        CROSS JOIN links l ON l.src = rel.r AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role IN ({owner_roles}, 'управител')
        """).fetchall():
        add(r["cid"], "pep_family", f"{r['rn']} е възможен роднина на {r['pn']} (ПЕП); двойно съвпадение по имена", 2)
    # офшорен контрол или собственик от офшорна юрисдикция
    for r in conn.execute("SELECT entity_id FROM tags WHERE tag='офшорен контрол'").fetchall():
        add(r["entity_id"], "offshore", "вписана офшорна фирма с контрол", 4)
    qm = ",".join("?" * len(OFFSHORE_COUNTRIES))
    for r in conn.execute(f"""SELECT l.dst, l.until, e.name, e.country FROM links l JOIN entities e ON e.id = l.src
                              WHERE upper(e.country) IN ({qm})""", list(OFFSHORE_COUNTRIES)).fetchall():
        past = f" (връзката е заличена на {r['until']})" if r["until"] else ""
        add(r["dst"], "offshore", f"{r['name']} от {r['country']}{past}", 3 if past else 4)
    # адрес за масова регистрация
    for r in conn.execute(f"""SELECT address_key, count(*) n FROM entities WHERE kind='company' AND address_key IS NOT NULL
                              GROUP BY address_key HAVING n >= {MASS_ADDRESS}""").fetchall():
        conn.execute("""INSERT INTO flags SELECT id, 'mass_address', ?, 2 FROM entities
                        WHERE kind='company' AND address_key=?""", (f"{r['n']} фирми на същия адрес", r["address_key"]))
    # лице с много действащи роли
    for r in conn.execute(f"""SELECT src, count(DISTINCT dst) n FROM links WHERE until IS NULL AND src LIKE 'p:%'
                              AND role NOT LIKE '≈%' GROUP BY src HAVING n >= {MANY_ROLES}""").fetchall():
        add(r["src"], "many_roles", f"действащи роли в {r['n']} фирми", 2)
    # чести смени на собствеността: 3+ различни дати с нов собственик в рамките на 365 дни
    # (учредяване с трима съдружници в един ден не е смяна)
    roles = ",".join(f"'{x}'" for x in OWNER_ROLES)
    for r in conn.execute(f"""SELECT a.dst, count(DISTINCT b.since) n FROM links a JOIN links b ON b.dst = a.dst
                              AND b.role IN ({roles}) AND b.since BETWEEN a.since AND date(a.since, '+365 days')
                              WHERE a.role IN ({roles}) AND a.since != '' GROUP BY a.dst, a.since HAVING n >= 3""").fetchall():
        add(r["dst"], "owner_churn", f"нов собственик на {r['n']} различни дати в рамките на година", 2)
    # поръчки
    for r in conn.execute("""SELECT winner_id, count(*) n, sum(value) v FROM public_contracts WHERE bids = 1
                             GROUP BY winner_id""").fetchall():
        add(r["winner_id"], "single_bid", f"{r['n']} поръчки с една оферта, {r['v'] or 0:,.0f} EUR", 2 + (r["n"] >= 3))
    for r in conn.execute("""SELECT c.winner_id, min(c.date) d, e.registered FROM public_contracts c
                             JOIN entities e ON e.id = c.winner_id
                             WHERE e.registered IS NOT NULL AND c.date BETWEEN e.registered AND date(e.registered, '+180 days')
                             GROUP BY c.winner_id""").fetchall():
        add(r["winner_id"], "new_winner", f"вписана {r['registered']}, поръчка {r['d']}", 3)
    for r in conn.execute(f"""SELECT DISTINCT c.winner_id, l.since, c.date FROM public_contracts c
                              JOIN links l ON l.dst = c.winner_id AND l.role IN ({roles})
                              WHERE l.since != '' AND c.date BETWEEN l.since AND date(l.since, '+90 days')""").fetchall():
        add(r["winner_id"], "owner_before_win", f"нов собственик {r['since']}, поръчка {r['date']}", 3)
    for r in conn.execute("SELECT entity_id, tag FROM tags WHERE tag IN ('ликвидация', 'заличен търговец')").fetchall():
        add(r["entity_id"], "liquidation", r["tag"], 1)
    # дарители: фирмата сама е дарител или неин собственик/управител е (≈ по име)
    donor_firms = conn.execute(f"""
        SELECT DISTINCT m.dst cid, d.donor_name, d.party, sum(d.amount + d.value) total FROM donations d
        JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG} AND m.dst LIKE 'c:%' GROUP BY m.dst, d.party
        UNION
        SELECT DISTINCT l.dst cid, d.donor_name, d.party, sum(d.amount + d.value) total FROM donations d
        JOIN links m ON m.src = d.donor_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
        JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role IN ({roles}, 'управител')
        GROUP BY l.dst, d.party""").fetchall()  # само собственик или управител, не всеки член на съвет
    money = {}
    for r in conn.execute("""SELECT winner_id id, sum(value) v FROM public_contracts GROUP BY winner_id"""):
        money[r["id"]] = ["поръчки", r["v"] or 0]
    for r in conn.execute("""SELECT beneficiary_id id, sum(eu_budget) v FROM eu_projects GROUP BY beneficiary_id"""):
        money.setdefault(r["id"], ["", 0])
        money[r["id"]][0] = (money[r["id"]][0] + " и еврофондове").strip(" и")
        money[r["id"]][1] += r["v"] or 0
    for r in donor_firms:
        detail = f"{r['donor_name']} → {r['party']} ({r['total'] or 0:,.0f} €), съвпадение по име"
        add(r["cid"], "donor", detail, 2)
        if r["cid"] in money:
            kind, v = money[r["cid"]]
            add(r["cid"], "donor_money", f"{detail}; {kind}: {v:,.0f} €", 3)
    for r in conn.execute("SELECT DISTINCT entity_id FROM flags WHERE code='pep'").fetchall():
        if r["entity_id"] in money:
            kind, v = money[r["entity_id"]]
            add(r["entity_id"], "pep_money", f"{kind}: {v:,.0f} €", 3)
    for r in conn.execute("""SELECT p.beneficiary_id, min(p.start) s, e.registered FROM eu_projects p
                             JOIN entities e ON e.id = p.beneficiary_id
                             WHERE e.registered IS NOT NULL AND p.start BETWEEN e.registered AND date(e.registered, '+180 days')
                             GROUP BY p.beneficiary_id""").fetchall():
        add(r["beneficiary_id"], "eu_new", f"вписана {r['registered']}, проект от {r['s']}", 3)
    # въртяща се врата: депутат (≈ лице от ТР) поема собственост/управление по време на мандата или до 2 г. след него
    for r in conn.execute(f"""
        SELECT DISTINCT l.dst cid, pep.name, p.start, p.end, l.since, l.role, m.confidence c FROM positions p
        JOIN entities pep ON pep.id = p.entity_id
        JOIN links m ON m.src = p.entity_id AND +m.role = '{MATCH_ROLE}' AND m.confidence >= {STRONG}
        JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND l.role IN ({owner_roles}, 'управител') AND l.since != ''
        WHERE l.since BETWEEN p.start AND date(coalesce(p.end, '9999-12-31'), '+730 days')""").fetchall():
        when = "по време на мандата" if not r["end"] or r["since"] <= r["end"] else f"след мандата (до {r['end']})"
        add(r["cid"], "revolving_door", f"{r['name']} става {r['role']} на {r['since']}, {when}; {conf_text(r['c'])}",
            conf_weight(3, r["c"]))
    # фирма „феникс“: фирма с поръчки/еврофондове влиза в ликвидация, а същите хора до година откриват/поемат друга
    for r in conn.execute(f"""
        WITH liq AS (SELECT dst cid, min(since) d FROM links WHERE role IN ('ликвидатор', 'синдик') AND since != ''
                     GROUP BY dst),
             paid AS (SELECT winner_id cid FROM public_contracts UNION SELECT beneficiary_id FROM eu_projects)
        SELECT DISTINCT liq.cid old, n.dst new, e.name person, liq.d, n.since FROM liq
        JOIN paid ON paid.cid = liq.cid
        JOIN links o ON o.dst = liq.cid AND o.src LIKE 'p:%' AND o.role IN ({owner_roles}, 'управител')
        JOIN links n ON n.src = o.src AND n.dst != liq.cid AND n.dst LIKE 'c:%' AND n.role IN ({owner_roles}, 'управител')
             AND n.since BETWEEN date(liq.d, '-90 days') AND date(liq.d, '+365 days')
        JOIN entities e ON e.id = o.src""").fetchall():
        add(r["old"], "phoenix", f"в ликвидация от {r['d']}; {r['person']} поема друга фирма на {r['since']}", 3)
        add(r["new"], "phoenix", f"{r['person']} идва от фирма в ликвидация (от {r['d']})", 3)
    collapse_flags(conn)
    # медия, чийто собственик/управител е политик, роднина на политик или дарител
    for r in conn.execute("""SELECT DISTINCT t.entity_id, group_concat(DISTINCT f.code) codes FROM tags t
                             JOIN flags f ON f.entity_id = t.entity_id AND f.code IN ('pep', 'pep_family', 'donor', 'declared')
                             WHERE t.tag = 'медия (СЕМ)' GROUP BY t.entity_id""").fetchall():
        add(r[0], "media_political", "медия в регистъра на СЕМ; " + ", ".join(FLAG_NAMES[c] for c in r["codes"].split(",")), 2)
    collapse_flags(conn)


def collapse_flags(conn):
    """Един ред на флаг за обект: подробностите се събират, теглото се брои веднъж."""
    conn.execute("""CREATE TEMP TABLE f2 AS SELECT entity_id, code, group_concat(DISTINCT detail) detail, max(weight) weight
                    FROM flags GROUP BY entity_id, code""")
    conn.execute("DELETE FROM flags")
    conn.execute("INSERT INTO flags SELECT * FROM f2")
    conn.execute("DROP TABLE f2")
    conn.commit()


def compute_rings(conn, min_companies=3):
    """Обръчи: общности от фирми, свързани чрез общи лица (управление/собственост), без хъбове."""
    conn.execute("DELETE FROM rings")
    conn.execute("DELETE FROM ring_info")
    g = nx.Graph()
    for r in conn.execute(f"""SELECT src, dst FROM links WHERE until IS NULL AND role NOT LIKE '≈%'
                              AND role NOT IN ('{CONTRACT_ROLE}', 'дарител', 'декларирани акции (КПК)')
                              AND src NOT LIKE 'icij:%'"""):  # акции (напр. от борсата) не са контрол върху фирмата
        g.add_edge(r["src"], r["dst"])
    hubs = [n for n, d in g.degree() if d > HUB_LIMIT]
    g.remove_nodes_from(hubs)
    score = defaultdict(int)
    for r in conn.execute("SELECT entity_id, sum(weight) s FROM flags GROUP BY entity_id"):
        score[r["entity_id"]] = r["s"]
    value = defaultdict(float)
    for r in conn.execute("SELECT winner_id, sum(value) v FROM public_contracts GROUP BY winner_id"):
        value[r["winner_id"]] = r["v"] or 0
    for r in conn.execute("SELECT beneficiary_id, sum(eu_budget) v FROM eu_projects GROUP BY beneficiary_id"):
        value[r["beneficiary_id"]] += r["v"] or 0
    groups = []
    for comp in nx.connected_components(g):
        if sum(1 for n in comp if n.startswith("c:")) < min_companies:
            continue
        if len(comp) > 300:  # голям компонент: разделяме на общности (Louvain)
            groups += [c for c in nx.community.louvain_communities(g.subgraph(comp), seed=1)
                       if sum(1 for n in c if n.startswith("c:")) >= min_companies]
        else:
            groups.append(comp)
    names = {r["id"]: r["name"] for r in conn.execute("SELECT id, name FROM entities")}
    ranked = sorted(groups, key=lambda c: (sum(score[n] for n in c), sum(value[n] for n in c), len(c)), reverse=True)
    for i, comp in enumerate(ranked, 1):
        companies = [n for n in comp if n.startswith("c:")]
        top = max(companies, key=lambda n: (score[n], value[n], g.degree(n)))
        conn.executemany("INSERT INTO rings VALUES(?, ?)", [(i, n) for n in comp])
        conn.execute("INSERT INTO ring_info VALUES(?, ?, ?, ?, ?, ?)",
                     (i, names.get(top, top), len(companies), len(comp) - len(companies),
                      sum(score[n] for n in comp), sum(value[n] for n in comp)))
    conn.commit()
    print(f"обръчи: {len(ranked)}; изключени хъбове: {len(hubs)}", file=sys.stderr)
    return g, ranked


def compute_brokers(conn, g, rings, max_size=400):
    """Посредници: лица, през които минават пътищата в обръча (betweenness) или чието премахване го разделя."""
    conn.execute("DELETE FROM brokers")
    for i, comp in enumerate(rings, 1):
        if len(comp) > max_size:
            continue  # shortcut: за много големи групи betweenness е бавен; там посредниците не се изчисляват
        sub = g.subgraph(comp)
        cut = set(nx.articulation_points(sub))
        bc = nx.betweenness_centrality(sub, normalized=True)
        for n, s in bc.items():
            if n.startswith("p:") and (s >= 0.1 or n in cut):
                conn.execute("INSERT INTO brokers VALUES(?, ?, ?, ?)", (n, i, round(s, 3), int(n in cut)))
    conn.commit()


def procurement_flags(conn):
    procurement.run(conn, lambda eid, code, detail, w: conn.execute("INSERT INTO flags VALUES(?, ?, ?, ?)",
                                                                   (eid, code, detail, w)))
    collapse_flags(conn)


def scheme_flags(conn):
    """Сигнали за схеми (schemes.py): след поръчките, защото ползват същите данни."""
    add = lambda eid, code, detail, w: conn.execute("INSERT INTO flags VALUES(?, ?, ?, ?)", (eid, code, detail, w))  # noqa: E731
    schemes.run(conn, add)
    risk.run(conn, add)  # последен: ползва флаговете за фирмата от поръчките и схемите
    collapse_flags(conn)


def refresh_flags(conn):
    """След решение на журналист: само флаговете, без обръчите (по-бързо)."""
    compute_flags(conn)
    procurement_flags(conn)
    scheme_flags(conn)


def run(conn):
    family.run(conn)
    compute_flags(conn)
    g, rings = compute_rings(conn)
    procurement_flags(conn)
    scheme_flags(conn)
    compute_brokers(conn, g, rings)
