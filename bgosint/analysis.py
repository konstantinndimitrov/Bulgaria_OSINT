"""Червени флагове и откриване на обръчи. Флаговете са сигнал за проверка, не доказателство."""
import sys
from collections import defaultdict

import networkx as nx

from .ingest_tr import OWNER_ROLES
from .match import MATCH_ROLE
from .ted import ROLE as CONTRACT_ROLE

MASS_ADDRESS = 25        # фирми на един адрес
MANY_ROLES = 20          # действащи роли на едно лице
HUB_LIMIT = 60           # лица с повече връзки (регистрационни агенти) не свързват обръчи
OFFSHORE_COUNTRIES = {"БРИТАНСКИ ВИРДЖИНСКИ ОСТРОВИ", "СЕЙШЕЛСКИ ОСТРОВИ", "БЕЛИЗ", "ПАНАМА", "МАРШАЛОВИ ОСТРОВИ",
                      "КАЙМАНОВИ ОСТРОВИ", "БАХАМСКИ ОСТРОВИ", "НЕВИС", "СЕНТ КИТС И НЕВИС", "ГИБРАЛТАР",
                      "ОСТРОВ МАН", "ДЖЪРСИ", "ГЪРНЗИ", "ЛИХТЕНЩАЙН", "МОНАКО", "АНДОРА", "БЕРМУДСКИ ОСТРОВИ",
                      "ВАНУАТУ", "САМОА", "ОАЕ", "ОБЕДИНЕНИ АРАБСКИ ЕМИРСТВА"}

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
}


def compute_flags(conn):
    conn.execute("DELETE FROM flags")
    add = lambda eid, code, detail, w: conn.execute("INSERT INTO flags VALUES(?, ?, ?, ?)", (eid, code, detail, w))  # noqa: E731

    # ПЕП и списъци: фирми, в които възможно съвпадащо лице има действаща роля
    for r in conn.execute(f"""
        SELECT DISTINCT l2.dst cid, t.tag, t.detail, e.name FROM tags t
        JOIN links m ON m.src = t.entity_id AND m.role = '{MATCH_ROLE}'
        JOIN links l2 ON l2.src = m.dst AND l2.until IS NULL AND l2.role != '{CONTRACT_ROLE}'
        JOIN entities e ON e.id = t.entity_id
        WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма')""").fetchall():
        if r["tag"] == "ПЕП":
            add(r["cid"], "pep", f"{r['name']} ({r['detail']}), съвпадение по име", 4)
        else:
            add(r["cid"], "terror", f"{r['name']}, съвпадение по име", 6)
    for r in conn.execute(f"""SELECT DISTINCT m.dst, t.tag, t.detail FROM tags t JOIN links m ON m.src = t.entity_id
                               AND m.role = '{MATCH_ROLE}' WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма')""").fetchall():
        add(r["dst"], "pep" if r["tag"] == "ПЕП" else "terror", f"{r['detail']}, съвпадение по име", 4 if r["tag"] == "ПЕП" else 6)
    for r in conn.execute(f"""SELECT DISTINCT m.dst, e.name FROM links m JOIN entities e ON e.id = m.src
                               WHERE m.role = '{MATCH_ROLE}' AND m.src LIKE 'icij:%'""").fetchall():
        add(r["dst"], "offshore_leaks", f"{r['name']}, съвпадение по име", 3)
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
    for r in conn.execute("""SELECT winner_id, count(*) n, sum(value) v FROM contracts WHERE bids = 1
                             GROUP BY winner_id""").fetchall():
        add(r["winner_id"], "single_bid", f"{r['n']} поръчки с една оферта, {r['v'] or 0:,.0f} EUR", 2 + (r["n"] >= 3))
    for r in conn.execute("""SELECT c.winner_id, min(c.date) d, e.registered FROM contracts c
                             JOIN entities e ON e.id = c.winner_id
                             WHERE e.registered IS NOT NULL AND c.date BETWEEN e.registered AND date(e.registered, '+180 days')
                             GROUP BY c.winner_id""").fetchall():
        add(r["winner_id"], "new_winner", f"вписана {r['registered']}, поръчка {r['d']}", 3)
    for r in conn.execute(f"""SELECT DISTINCT c.winner_id, l.since, c.date FROM contracts c
                              JOIN links l ON l.dst = c.winner_id AND l.role IN ({roles})
                              WHERE l.since != '' AND c.date BETWEEN l.since AND date(l.since, '+90 days')""").fetchall():
        add(r["winner_id"], "owner_before_win", f"нов собственик {r['since']}, поръчка {r['date']}", 3)
    for r in conn.execute("SELECT entity_id, tag FROM tags WHERE tag IN ('ликвидация', 'заличен търговец')").fetchall():
        add(r["entity_id"], "liquidation", r["tag"], 1)
    # дарители: фирмата сама е дарител или неин собственик/управител е (≈ по име)
    donor_firms = conn.execute(f"""
        SELECT DISTINCT m.dst cid, d.donor_name, d.party, sum(d.amount + d.value) total FROM donations d
        JOIN links m ON m.src = d.donor_id AND m.role = '{MATCH_ROLE}' AND m.dst LIKE 'c:%' GROUP BY m.dst, d.party
        UNION
        SELECT DISTINCT l.dst cid, d.donor_name, d.party, sum(d.amount + d.value) total FROM donations d
        JOIN links m ON m.src = d.donor_id AND m.role = '{MATCH_ROLE}'
        JOIN links l ON l.src = m.dst AND l.until IS NULL AND l.dst LIKE 'c:%' AND l.role IN ({roles}, 'управител')
        GROUP BY l.dst, d.party""").fetchall()  # само собственик или управител, не всеки член на съвет
    money = {}
    for r in conn.execute("""SELECT winner_id id, sum(value) v FROM contracts GROUP BY winner_id"""):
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
    # един ред на флаг за обект: подробностите се събират, теглото се брои веднъж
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
                              AND role NOT IN ('{CONTRACT_ROLE}', 'дарител') AND src NOT LIKE 'icij:%'"""):
        g.add_edge(r["src"], r["dst"])
    hubs = [n for n, d in g.degree() if d > HUB_LIMIT]
    g.remove_nodes_from(hubs)
    score = defaultdict(int)
    for r in conn.execute("SELECT entity_id, sum(weight) s FROM flags GROUP BY entity_id"):
        score[r["entity_id"]] = r["s"]
    value = defaultdict(float)
    for r in conn.execute("SELECT winner_id, sum(value) v FROM contracts GROUP BY winner_id"):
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


def run(conn):
    compute_flags(conn)
    compute_rings(conn)
