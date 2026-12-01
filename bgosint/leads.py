"""Следи: кандидат-истории от червените флагове. Всяка следа е изречение, сума и доказателства с източник.

Следата е хипотеза за проверка, не история: ≈ съвпаденията в нея стават задължителни твърдения в казуса.
"""
from datetime import datetime

from .analysis import FLAG_NAMES
from .family import PARENT_ROLE, SIBLING_ROLE
from .match import MATCH_ROLE, STRONG
from .report import money

# (ключ, заглавие, флагове – поне един, трябват ли обществени пари, изречение)
STORIES = [
    ("conflict", "Длъжностно лице и поръчки от собствената му институция", {"own_institution"}, True,
     "{subj} получава {amount} от {kind}, а длъжностно лице с деклариран дял в нея работи във възложителя: {why}."),
    ("parking", "Собственост, „паркирана“ при роднина", {"parked_ownership"}, True,
     "{subj} получава {amount} от {kind}, докато дялът е временно у човек със същата фамилия: {why}."),
    ("kickback", "Дарение за партията на кмета, после поръчки от общината", {"donation_to_ruling"}, True,
     "{subj} получава {amount} от {kind}, а свързан дарител е финансирал партията на кмета на общината-възложител: {why}."),
    ("stake_relative", "Дял на длъжностно лице, преминал към човек със същата фамилия", {"kpk_stake_relative"}, False,
     "{subj}{got}: длъжностно лице вече не декларира дяла си, а собственик е човек със същата фамилия: {why}."),
    ("small_staff", "Фирма почти без персонал печели големи поръчки", {"small_staff"}, True,
     "{subj} получава {amount} от {kind}, а по годишния си отчет е почти без персонал: {why}."),
    ("splitting", "Поръчки, разбити под прага по ЗОП", {"split_threshold"}, True,
     "{subj} получава {amount} от {kind} чрез поредица поръчки малко под законовия праг: {why}."),
    ("politics_money", "Политика и обществени пари",
     {"pep", "declared", "revolving_door", "pep_family", "donor", "donor_money", "pep_money", "local_politician"}, True,
     "{subj} получава {amount} от {kind} и има връзка с политиката: {why}."),
    ("mp_interest", "Депутат и законите за собствения му бизнес", {"mp_interest"}, True,
     "{subj} получава {amount} от {kind}, а свързан депутат работи по същия сектор: {why}."),
    ("local_money", "Местен политик и поръчки от собствената община", {"local_contract"}, True,
     "{subj} получава {amount} от {kind}, а свързан кандидат на местните избори е от същата община: {why}."),
    ("rigging", "Възможно нагласени поръчки",
     {"collusion", "bid_rotation", "cover_bidder", "single_bid_pair", "concentration"}, False,
     "{subj}{got} участва в поръчки със сигнали за нагласяване: {why}."),
    ("donation_contract", "Поръчка след дарение", {"donation_then_contract"}, True,
     "{subj} получава {amount} от {kind} до година след дарение за партия: {why}."),
    ("phoenix", "Фирма „феникс“", {"phoenix"}, False,
     "{subj}{got} показва признаци на {why}."),
    ("sanctions", "Връзка със санкции", {"sanctioned", "terror"}, False,
     "{subj}{got} има връзка със санкционен списък: {why}."),
    ("offshore_money", "Офшорка с обществени пари", {"offshore", "offshore_leaks"}, True,
     "{subj} получава {amount} от {kind} и има офшорна връзка: {why}."),
    ("fast_money", "Нова фирма, бързи пари", {"new_winner", "eu_new", "owner_before_win"}, True,
     "{subj} получава {amount} от {kind} скоро след създаването си или след смяна на собственика: {why}."),
]
BY_KEY = {s[0]: s for s in STORIES}
TOP_CONTRACTS = 3
TOP_PROJECTS = 2
MAX_MATCHES = 10


def short(detail, n=90):
    """Първата подробност от сбития флаг, до n знака: пълните подробности са в доказателствата."""
    d = detail.split(",")[0] if len(detail) > n else detail
    return d if len(d) <= n else d[:n].rsplit(" ", 1)[0] + "…"


def lower_first(s):
    return s[:1].lower() + s[1:]


def public_money(conn, eid):
    """(сума, откъде): поръчки и еврофондове на обекта."""
    c = conn.execute("SELECT coalesce(sum(value), 0) v, count(*) n FROM contracts WHERE winner_id=?", (eid,)).fetchone()
    p = conn.execute("SELECT coalesce(sum(eu_budget), 0) v, count(*) n FROM eu_projects WHERE beneficiary_id=?",
                     (eid,)).fetchone()
    kind = " и ".join(k for k, n in (("обществени поръчки", c["n"]), ("еврофондове", p["n"])) if n)
    return c["v"] + p["v"], kind


def matches(conn, eid):
    """≈ съвпадения, на които стъпва следата: самият обект и лицата с роля в него."""
    return conn.execute(f"""
        SELECT m.src ext_id, m.dst tr_id, m.confidence, m.source, s.name ext_name, t.name tr_name FROM links m
        JOIN entities s ON s.id = m.src JOIN entities t ON t.id = m.dst
        WHERE m.role = ? AND m.confidence >= {STRONG} AND (m.dst = ? OR m.dst IN (SELECT src FROM links WHERE dst = ? AND role NOT LIKE '≈%'))
        ORDER BY m.confidence LIMIT {MAX_MATCHES}""", (MATCH_ROLE, eid, eid)).fetchall()


def family_links(conn, eid):
    """≈ роднини сред лицата на фирмата: също се проверяват, преди да се твърдят."""
    people = "SELECT src FROM links WHERE dst = ? AND src LIKE 'p:%'"
    return conn.execute(f"""
        SELECT a.name an, b.name bn, f.role FROM (
            SELECT src, dst, role FROM links WHERE src IN ({people}) AND role IN (?, ?)
            UNION SELECT src, dst, role FROM links WHERE dst IN ({people}) AND role IN (?, ?)) f
        JOIN entities a ON a.id = f.src JOIN entities b ON b.id = f.dst LIMIT 5""",
                        (eid, PARENT_ROLE, SIBLING_ROLE, eid, PARENT_ROLE, SIBLING_ROLE)).fetchall()


def evidence(conn, eid, flags):
    out = [{"text": f"{FLAG_NAMES.get(code, code)}: {detail}", "source": "анализ на bulgaria_osint",
            "url": f"/e/{eid}", "kind": "flag"} for code, detail, _ in flags]
    for c in conn.execute(f"SELECT * FROM contracts WHERE winner_id=? ORDER BY value DESC LIMIT {TOP_CONTRACTS}", (eid,)):
        out.append({"text": f"Поръчка от {c['buyer_name']} за {money(c['value'])} ({c['bids'] or '?'} оферти, {c['date']}): "
                            f"„{c['title']}“", "source": f"{'ИСУН' if c['id'].startswith('isun:') else 'TED/ЦАИС'} {c['notice'] or c['id']}", "url": c["url"], "kind": "fact"})
    for p in conn.execute(f"SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY eu_budget DESC LIMIT {TOP_PROJECTS}",
                          (eid,)):
        out.append({"text": f"Проект „{p['name']}“: {money(p['eu_budget'])} от ЕС ({p['programme']})",
                    "source": f"{p['authority'] if p['id'].startswith('dfz:') else 'Kohesio'} {p['code'] or ''}".strip(),
                    "url": p["url"], "kind": "fact"})
    return out


def build(conn, story, eid, flags):
    """flags: [(код, подробности, тегло)] на обекта, само от кодовете на историята. None, ако не става история."""
    key, title, _, need_money, template = BY_KEY[story]
    amount, kind = public_money(conn, eid)
    if need_money and not amount:
        return None
    e = conn.execute("SELECT id, name, kind FROM entities WHERE id=?", (eid,)).fetchone()
    if not e:
        return None
    why = "; ".join(f"{lower_first(FLAG_NAMES.get(c, c))} ({short(d)})" for c, d, _ in flags[:2])
    got = f" (получава {money(amount)} от {kind})" if amount else ""
    subj = f"Фирмата „{e['name']}“" if e["kind"] == "company" else e["name"]
    case = conn.execute("SELECT id FROM cases WHERE lead_key=?", (f"{key}:{eid}",)).fetchone()
    return {"key": f"{key}:{eid}", "story": key, "title": title, "entity_id": eid, "name": e["name"], "kind": e["kind"],
            "sentence": template.format(subj=subj, amount=money(amount), kind=kind, why=why, got=got),
            "amount": amount, "score": sum(w for _, _, w in flags), "codes": [c for c, _, _ in flags],
            "evidence": evidence(conn, eid, flags), "matches": matches(conn, eid), "family": family_links(conn, eid),
            "case_id": case["id"] if case else None}


def _flags_by_entity(conn, codes, eid=None):
    qm = ",".join("?" * len(codes))
    sql = f"SELECT entity_id, code, detail, weight FROM flags WHERE code IN ({qm})"
    args = list(codes)
    if eid:
        sql += " AND entity_id = ?"
        args.append(eid)
    out = {}
    for r in conn.execute(sql + " ORDER BY weight DESC", args):
        out.setdefault(r["entity_id"], []).append((r["code"], r["detail"] or "", r["weight"] or 0))
    return out


def generate(conn, story="", limit=30, scan=400, distinct=False):
    """Най-силните следи. Обектите се подреждат по тегло на флаговете; парите се смятат само за първите `scan`.
    distinct: по една (най-силната) следа на обект, за таблото."""
    # първо само парите и подреждането (евтино); пълната следа с доказателства – само за показаните
    light = []
    gone = {r[0] for r in conn.execute("SELECT lead_key FROM lead_dismissals")}
    for key, _, codes, need_money, _ in STORIES:
        if story and key != story:
            continue
        cands = sorted(_flags_by_entity(conn, codes).items(), key=lambda kv: -sum(w for _, _, w in kv[1]))[:scan]
        found = 0
        for eid, flags in cands:
            if f"{key}:{eid}" in gone:
                continue
            amount = public_money(conn, eid)[0]
            if need_money and not amount:
                continue
            case = conn.execute("SELECT 1 FROM cases WHERE lead_key=?", (f"{key}:{eid}",)).fetchone()
            light.append((case is not None, -sum(w for _, _, w in flags), -amount, key, eid, flags))
            found += 1
            if found >= limit:
                break
    light.sort(key=lambda x: x[:3])
    if distinct:
        seen = set()
        light = [x for x in light if not (x[4] in seen or seen.add(x[4]))]
    leads = [build(conn, key, eid, flags) for *_, key, eid, flags in light[:limit]]
    return [l for l in leads if l]


def get(conn, lead_key):
    story, _, eid = lead_key.partition(":")
    if story not in BY_KEY or not eid:
        return None
    flags = _flags_by_entity(conn, BY_KEY[story][2], eid).get(eid)
    return build(conn, story, eid, flags) if flags else None


def dismiss(conn, lead_key, reason, user=""):
    """Журналистът е видял следата и я счита за безинтересна: не се връща в списъка."""
    reason = reason.strip()
    if not reason:
        raise ValueError("Нужна е причина")
    conn.execute("INSERT OR REPLACE INTO lead_dismissals VALUES(?, ?, ?, ?)",
                 (lead_key, reason[:300], user or "", datetime.now().isoformat(timespec="seconds")))
    conn.commit()


def restore(conn, lead_key):
    conn.execute("DELETE FROM lead_dismissals WHERE lead_key=?", (lead_key,))
    conn.commit()


def dismissed(conn, story=""):
    """Отхвърлените следи с причината; изчезналите след преизчисляване на флаговете се пропускат."""
    out = []
    for r in conn.execute("SELECT * FROM lead_dismissals ORDER BY at DESC"):
        lead = get(conn, r["lead_key"])
        if lead and (not story or lead["story"] == story):
            out.append(dict(lead, dismissed=dict(r)))
    return out
