"""Чернова на материал от казус: текст по шаблон, само от проверена информация.

Три нива (същите като в казуса):
1. документални факти от регистрите (ТР, поръчки, еврофондове, КПК, дарения) – влизат в текста с бележка за източника;
2. ≈ съвпадения по име – влизат само ако журналист ги е потвърдил; роднини по име – никога сами по себе си;
3. флагове и непотвърдени твърдения – не са факти: отиват в „Непроверено“ като въпроси за проверка и за правото на отговор.
Преди текста стои списък какво още пречи материалът да е готов (същите правила като статус „Публикувано“).
"""
import re
from datetime import date as Date

from . import casework, graph, report
from .analysis import FLAG_NAMES
from .leads import public_money
from .match import MATCH_ROLE, level_name
from .report import money
from .ted import ROLE as CONTRACT_ROLE

TOP = 5  # поръчки/проекти на фирма в раздела „Обществени пари“


class Notes:
    """Бележки под линия: един номер на източник (име + адрес)."""

    def __init__(self):
        self.items = []

    def ref(self, source, url=None):
        """Един и същ адрес е един източник, каквото и да е името му."""
        if not source:
            return None
        for i, (s, u) in enumerate(self.items, 1):
            if (url and u == url) or (not url and not u and s == source):
                return i
        self.items.append((source, url or ""))
        return len(self.items)


def build(conn, cid, today=None):
    case = conn.execute("SELECT * FROM cases WHERE id=?", (cid,)).fetchone()
    if not case:
        return None
    today = today or Date.today().isoformat()
    notes = Notes()
    ids = [r[0] for r in conn.execute("SELECT entity_id FROM case_items WHERE case_id=? ORDER BY added", (cid,))]
    ents, links, _ = graph.connect_all(conn, ids) if len(ids) > 1 else (graph.entities(conn, ids), [], [])
    names = {i: e["name"] for i, e in ents.items()}
    decided = {(r["ext_id"], r["tr_id"]): dict(r) for r in conn.execute("SELECT * FROM match_decisions")}
    body, unverified, checked = [], [], []

    def say(section, text, source, url=None, date=""):
        body.append({"section": section, "text": text.rstrip("."), "date": date or "", "ref": notes.ref(source, url)})

    # водещ абзац: обектът с най-много обществени пари
    money_of = {i: public_money(conn, i) for i in ids if i.startswith("c:")}
    lead_id = max(money_of, key=lambda i: money_of[i][0], default=None)
    if lead_id and money_of[lead_id][0]:
        amount, kind = money_of[lead_id]
        years = conn.execute("""SELECT min(y), max(y) FROM (
                                  SELECT substr(date, 1, 4) y FROM contracts WHERE winner_id = ? AND date != ''
                                  UNION ALL SELECT substr(start, 1, 4) FROM eu_projects WHERE beneficiary_id = ? AND start != '')""",
                             (lead_id, lead_id)).fetchone()
        span = f" между {years[0]} и {years[1]} г." if years[0] and years[0] != years[1] else (f" през {years[0]} г." if years[0] else "")
        n, single = conn.execute("SELECT count(*), coalesce(sum(bids = 1), 0) FROM contracts WHERE winner_id=?",
                                 (lead_id,)).fetchone()
        count = f" ({n} {'поръчка' if n == 1 else 'поръчки'}{f', от тях {single} с една оферта' if single else ''})" if n else ""
        say("lede", f"„{names[lead_id]}“ (ЕИК {lead_id[2:]}) е получила {money(amount)} от {kind}{span}{count}",
            "Обществени поръчки (ЦАИС ЕОП, TED, ИСУН) и еврофондове (Kohesio, ДФЗ)", None)

    # кой стои зад фирмите: действащи собственици и управители по ТР
    for cid_ in [i for i in ids if i.startswith("c:")]:
        for r in conn.execute("""SELECT l.*, e.name FROM links l JOIN entities e ON e.id = l.src
                                 WHERE l.dst = ? AND l.until IS NULL AND l.role NOT LIKE '≈%' AND l.role NOT IN (?, 'дарител')
                                 ORDER BY l.since LIMIT 12""", (cid_, CONTRACT_ROLE)):
            since = f" от {r['since']}" if r["since"] else ""
            say("people", f"{r['name']} е вписан(а) като {r['role']} на „{names.get(cid_, cid_)}“{since}",
                r["source"] or "Търговски регистър", None, r["since"])

    # обществени пари
    for cid_ in [i for i in ids if i.startswith("c:")]:
        for c in conn.execute("SELECT * FROM contracts WHERE winner_id=? ORDER BY value DESC LIMIT ?", (cid_, TOP)):
            bids = {1: "с една оферта", None: ""}.get(c["bids"], f"с {c['bids']} оферти")
            say("money", f"През {c['date'][:4] or '?'} г. {c['buyer_name']} възлага на „{names.get(cid_, cid_)}“ поръчка за "
                         f"{money(c['value'])}{', ' + bids if bids else ''}: „{c['title']}“",
                f"{'ИСУН' if c['id'].startswith('isun:') else 'TED/ЦАИС'} {c['notice'] or c['id']}", c["url"], c["date"])
        for p in conn.execute("SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY eu_budget DESC LIMIT ?", (cid_, TOP)):
            say("money", f"„{names.get(cid_, cid_)}“ получава {money(p['eu_budget'])} от ЕС по проект „{p['name']}“ ({p['programme']})",
                f"{p['authority'] if p['id'].startswith('dfz:') else 'Kohesio'} {p['code'] or ''}".strip(), p["url"], p["start"])

    # връзките между участниците: само документални; ≈ – само потвърдени
    for f in report.build(conn, ids + [i for i in ents if i not in ids], links)["facts"]:
        if f["kind"] == "fact" and f["source"] and "печели поръчка" not in f["text"] and "от ЕС по проект" not in f["text"]:
            say("timeline", f["text"].rstrip("."), f["source"], f["url"], f["date"])
    for r in links:
        if r["role"] == MATCH_ROLE:
            d = decided.get((r["src"], r["dst"]))
            who = f"{names.get(r['src'], r['src'])} ({r['source']}) и {names.get(r['dst'], r['dst'])} от ТР"
            if d and d["status"] == "confirmed":
                checked.append({"text": f"{who} са едно и също лице", "how": d["note"] or "потвърдено от редакцията",
                                "when": d["decided"], "ref": notes.ref(f"Проверка на редакцията: {d['note'] or 'самоличност'}")})
            elif not d:
                unverified.append(f"{who} може да са едно лице (съвпадение по име, {level_name(r['confidence'])}): не е потвърдено.")
        elif graph.group(r["role"]) == "family":
            unverified.append(f"{names.get(r['src'], r['src'])} и {names.get(r['dst'], r['dst'])}: {r['role'].lstrip('≈ ')} "
                              "(извод по фамилия и бащино име, не е доказана роднинска връзка).")

    # твърдения от казуса
    for c in casework.claims(conn, cid):
        if c["state"] == "confirmed" and not c["ext_id"]:
            url = c["url"] if c["url"] and not c["url"].startswith("/") else None  # вътрешна страница не е източник
            checked.append({"text": c["text"], "how": c["how"] or "", "when": c["checked"],
                            "ref": notes.ref(f"Проверка на редакцията: {c['how']}", url)})
        elif c["state"] == "open":
            unverified.append(f"{c['text']} (твърдение за проверка)")

    # сигнали: въпроси, не факти
    qm = ",".join("?" * len(ids)) or "''"
    asked = " ".join(unverified + [c["text"] for c in checked])
    questions = [f"{r['name']}: {FLAG_NAMES.get(r['code'], r['code']).lower()}. {r['detail']}"
                 for r in conn.execute(f"""SELECT f.*, e.name FROM flags f JOIN entities e ON e.id = f.entity_id
                                           WHERE f.entity_id IN ({qm}) ORDER BY f.weight DESC LIMIT 15""", ids)
                 if FLAG_NAMES.get(r["code"], r["code"]) not in asked]  # вече е твърдение в казуса

    # право на отговор
    answers = []
    for r in casework.replies(conn, cid, today):
        if r["state"] == "answered":
            answers.append(f"{r['party']} отговаря ({r['answered']}): „{r['response']}“")
        elif r["state"] == "expired":
            answers.append(f"Редакцията потърси {r['party']} на {r['asked']}{' (' + r['channel'] + ')' if r['channel'] else ''}. "
                           f"До {r['deadline']} отговор не беше получен.")
    for s in casework.sources(conn, cid):
        if not s["confidential"]:
            notes.ref(f"{s['title']} ({s['kind']}, {s['accessed']})", s["url"])

    problems = casework.blockers(conn, cid, "published", today) if (case["status"] or "lead") != "published" else []
    checks = verify(body, notes)
    return {"case": case, "body": body, "checked": checked, "answers": answers, "unverified": unverified,
            "questions": questions, "notes": notes.items, "problems": problems + checks}


def verify(body, notes):
    """Автоматична проверка на текста: всяко изречение с източник, без дата в бъдещето, без празни суми."""
    out = []
    today = Date.today().isoformat()
    for b in body:
        if not b["ref"]:
            out.append(f"Изречение без източник: „{b['text'][:80]}“")
        if b["date"] and b["date"] > today:
            out.append(f"Дата в бъдещето ({b['date']}): „{b['text'][:80]}“")
        if re.search(r"(?:^|[^\d ]) ?0 €", b["text"]):
            out.append(f"Нулева сума: „{b['text'][:80]}“")
    return out


SECTIONS = {"lede": "", "people": "Кой стои зад фирмите", "money": "Обществени пари",
            "timeline": "Хронология на връзките"}


def markdown(d):
    sup = lambda n: f"[{n}]" if n else ""  # noqa: E731
    lines = [f"# {d['case']['title']}", ""]
    if d["problems"]:
        lines += ["> **Не е готово за публикуване:**"] + [f"> - {p}" for p in d["problems"]] + [""]
    for key, title in SECTIONS.items():
        part = [b for b in d["body"] if b["section"] == key]
        if not part:
            continue
        if title:
            lines += [f"## {title}", ""]
        if key == "lede":
            lines += [" ".join(f"{b['text']}.{sup(b['ref'])}" for b in part), ""]
        else:
            lines += [f"- {b['text']}.{sup(b['ref'])}" for b in part] + [""]
    if d["checked"]:
        lines += ["## Проверено от редакцията", ""] + [f"- {c['text']} (как: {c['how']}){sup(c['ref'])}" for c in d["checked"]] + [""]
    if d["answers"]:
        lines += ["## Позиция на засегнатите", ""] + [f"- {a}" for a in d["answers"]] + [""]
    if d["unverified"] or d["questions"]:
        lines += ["## Непроверено: не за публикуване", ""] + [f"- {u}" for u in d["unverified"]]
        lines += [f"- Въпрос за проверка и право на отговор: {q}" for q in d["questions"]] + [""]
    lines += ["## Източници", ""] + [f"{i}. {s}{' ' + u if u else ''}" for i, (s, u) in enumerate(d["notes"], 1)]
    return "\n".join(lines) + "\n"
