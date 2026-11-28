"""Автоматичен доклад: хронология с източник за всеки факт, за път или казус. Годен за чернова на статия."""
from .analysis import FLAG_NAMES
from .graph import group
from .ted import ROLE as CONTRACT_ROLE

TOP_CONTRACTS = 8     # на фирма; останалите се обобщават в един ред
TOP_PROJECTS = 5


def money(v):
    return f"{v or 0:,.0f} €".replace(",", " ")


def fact(date, text, source, url=None, kind="fact"):
    return {"date": date or "", "text": text, "source": source, "url": url, "kind": kind}


def link_fact(r, names):
    a, b, role = names.get(r["src"], r["src"]), names.get(r["dst"], r["dst"]), r["role"]
    g = group(role)
    if g == "match":
        return fact("", f"{a} и {b} вероятно са едно и също лице (съвпадение по име, {r['confidence'] or '?'}%). "
                        "Проверете самоличността преди публикуване.", r["source"], kind="warning")
    if g == "family":
        rel = "възможен родител или дете на" if "родител" in role else "възможен брат/сестра на"
        return fact("", f"{a} е {rel} {b} (по фамилия и бащино име). Не е доказана роднинска връзка.",
                    r["source"], kind="warning")
    if role == CONTRACT_ROLE:
        return None  # поръчките идват с подробностите си от таблицата contracts
    out = [fact(r["since"], f"{a} е вписан(а) като {role} на {b}." if g != "donation"
                else f"{a} дарява на {b}: {r['note'] or ''}.", r["source"])]
    if r["until"]:
        out.append(fact(r["until"], f"{a} е заличен(а) като {role} на {b}.", r["source"]))
    return out


def build(conn, ids, links):
    """ids: обектите в доклада; links: връзките между тях (от пътя или казуса)."""
    ids = list(dict.fromkeys(ids))
    qm = ",".join("?" * len(ids)) or "''"
    ents = {r["id"]: r for r in conn.execute(f"SELECT * FROM entities WHERE id IN ({qm})", ids)}
    names = {i: e["name"] for i, e in ents.items()}
    facts = []
    for r in links:
        f = link_fact(r, names)
        if f:
            facts += f if isinstance(f, list) else [f]
    for cid in ids:
        won = conn.execute("SELECT * FROM contracts WHERE winner_id=? ORDER BY value DESC", (cid,)).fetchall()
        for c in won[:TOP_CONTRACTS]:
            facts.append(fact(c["date"], f"{names.get(cid, cid)} печели поръчка от {c['buyer_name']} за {money(c['value'])} "
                                         f"({c['bids'] or '?'} оферти): „{c['title']}“.", f"TED {c['notice']}", c["url"]))
        if len(won) > TOP_CONTRACTS:
            rest = won[TOP_CONTRACTS:]
            facts.append(fact(rest[-1]["date"], f"{names.get(cid, cid)} има още {len(rest)} поръчки за "
                                                f"{money(sum(c['value'] or 0 for c in rest))}.", "TED"))
        eu = conn.execute("SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY eu_budget DESC", (cid,)).fetchall()
        for p in eu[:TOP_PROJECTS]:
            facts.append(fact(p["start"], f"{names.get(cid, cid)} получава {money(p['eu_budget'])} от ЕС по проект "
                                          f"„{p['name']}“ ({p['programme']}).", f"Kohesio {p['code']}", p["url"]))
        if len(eu) > TOP_PROJECTS:
            facts.append(fact("", f"{names.get(cid, cid)} има общо {len(eu)} проекта с еврофондове за "
                                  f"{money(sum(p['eu_budget'] or 0 for p in eu))}.", "Kohesio"))
        for d in conn.execute("SELECT * FROM donations WHERE donor_id=?", (cid,)):
            facts.append(fact(d["date"], f"{d['donor_name']} дарява {money(d['amount'] + d['value'])} на {d['party']} "
                                         f"({d['election']}).", "ЕРИК, Сметна палата"))
    facts.sort(key=lambda f: (f["kind"] != "fact", f["date"] or "9999"))
    flags = conn.execute(f"""SELECT f.*, e.name FROM flags f JOIN entities e ON e.id = f.entity_id
                             WHERE f.entity_id IN ({qm}) ORDER BY f.weight DESC""", ids).fetchall()
    signals = [{"name": r["name"], "flag": FLAG_NAMES.get(r["code"], r["code"]), "detail": r["detail"]} for r in flags]
    return {"entities": [ents[i] for i in ids if i in ents], "facts": facts, "signals": signals}


def markdown(title, rep):
    lines = [f"# {title}", "", "Автоматично генерирана чернова от bulgaria_osint. Всеки факт е с източник; "
             "съвпаденията по име (≈) и роднинските връзки са хипотези за проверка.", "", "## Участници", ""]
    for e in rep["entities"]:
        uic = f", ЕИК {e['id'][2:]}" if e["id"].startswith("c:") else ""
        lines.append(f"- **{e['name']}**{uic}{', ' + e['address'] if e['address'] else ''}")
    lines += ["", "## Хронология", ""]
    for f in rep["facts"]:
        if f["kind"] != "fact":
            continue
        src = f"[{f['source']}]({f['url']})" if f["url"] else f["source"]
        lines.append(f"- **{f['date'] or 'без дата'}**: {f['text']} *({src})*")
    warnings = [f for f in rep["facts"] if f["kind"] == "warning"]
    if warnings:
        lines += ["", "## За проверка", ""] + [f"- {f['text']} *({f['source']})*" for f in warnings]
    if rep["signals"]:
        lines += ["", "## Сигнали", ""] + [f"- {s['name']}: **{s['flag']}**: {s['detail']}" for s in rep["signals"]]
    return "\n".join(lines) + "\n"
