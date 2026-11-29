"""Казусът като работно място: хипотеза, статус, твърдения за проверка, право на отговор, дневник на източниците.

Правилата за статуса пазят от публикуване на непроверено:
- „Готово“ иска поне едно потвърдено твърдение и нито едно отворено; ≈ съвпадение се решава само като самоличност
  (потвърдено/отхвърлено), както на страница „Съвпадения за проверка“;
- „Публикувано“ иска и всяко искане за право на отговор да е с отговор или с изтекъл срок.
"""
from datetime import date as Date, datetime, timedelta

from . import match

STATUSES = {"lead": "Следа", "checking": "Проверка", "ready": "Готово", "published": "Публикувано"}
ORDER = list(STATUSES)
CLAIM_STATUSES = {"open": "за проверка", "confirmed": "потвърдено", "refuted": "опровергано / отпада"}
SOURCE_KINDS = ["регистър", "документ", "човек", "ЗДОИ", "медия", "друго"]
REPLY_DAYS = 7


def now():
    return datetime.now().isoformat(timespec="seconds")


def claims(conn, cid):
    """Твърденията; статусът на ≈ твърдение идва от решението за самоличност (където и да е взето)."""
    return conn.execute("""
        SELECT c.*, CASE WHEN c.ext_id IS NULL THEN c.status
                         WHEN d.status = 'confirmed' THEN 'confirmed' WHEN d.status = 'rejected' THEN 'refuted'
                         ELSE 'open' END state, d.decided
        FROM case_claims c LEFT JOIN match_decisions d ON d.ext_id = c.ext_id AND d.tr_id = c.tr_id
        WHERE c.case_id = ? ORDER BY c.ext_id IS NULL, c.id""", (cid,)).fetchall()


def replies(conn, cid, today=None):
    today = today or Date.today().isoformat()
    out = []
    for r in conn.execute("SELECT * FROM case_replies WHERE case_id=? ORDER BY id", (cid,)):
        r = dict(r)
        r["state"] = "answered" if r["answered"] else ("expired" if (r["deadline"] or "9999") < today else "pending")
        out.append(r)
    return out


def sources(conn, cid):
    return conn.execute("SELECT * FROM case_sources WHERE case_id=? ORDER BY coalesce(accessed, added) DESC, id DESC",
                        (cid,)).fetchall()


def blockers(conn, cid, status, today=None):
    """Защо казусът още не може да мине в този статус (празно = може). Назад винаги може."""
    case = conn.execute("SELECT status FROM cases WHERE id=?", (cid,)).fetchone()
    if status not in STATUSES:
        return ["Невалиден статус"]
    if ORDER.index(status) <= ORDER.index(case["status"] or "lead"):
        return []
    out = []
    if ORDER.index(status) >= ORDER.index("ready"):
        cl = claims(conn, cid)
        open_match = sum(1 for c in cl if c["state"] == "open" and c["ext_id"])
        open_other = sum(1 for c in cl if c["state"] == "open" and not c["ext_id"])
        if open_match:
            out.append(f"{open_match} ≈ съвпадения не са потвърдени или отхвърлени като самоличност")
        if open_other:
            out.append(f"{open_other} твърдения не са проверени")
        if not any(c["state"] == "confirmed" for c in cl):
            out.append("няма нито едно потвърдено твърдение")
    if status == "published":
        rs = replies(conn, cid, today)
        if not rs:
            out.append("никой не е потърсен за право на отговор")
        pending = [r["party"] for r in rs if r["state"] == "pending"]
        if pending:
            out.append("чака се отговор (срокът не е изтекъл): " + ", ".join(pending))
    return out


def set_status(conn, cid, status, today=None):
    b = blockers(conn, cid, status, today)
    if b:
        return b
    conn.execute("UPDATE cases SET status=? WHERE id=?", (status, cid))
    conn.execute("INSERT INTO case_notes(case_id, created, text) VALUES(?, ?, ?)",
                 (cid, now(), f"Статус: {STATUSES[status]}"))
    conn.commit()
    return []


def add_claim(conn, cid, text, evidence="", url="", ext_id=None, tr_id=None):
    if ext_id and conn.execute("SELECT 1 FROM case_claims WHERE case_id=? AND ext_id=? AND tr_id=?",
                               (cid, ext_id, tr_id)).fetchone():
        return
    conn.execute("INSERT INTO case_claims(case_id, text, evidence, url, ext_id, tr_id) VALUES(?, ?, ?, ?, ?, ?)",
                 (cid, text, evidence, url or None, ext_id, tr_id))


def check_claim(conn, cid, claim_id, status, how="", user=""):
    """Проверка на твърдение. За ≈ твърдение решението е за самоличността и важи за цялата база."""
    c = conn.execute("SELECT * FROM case_claims WHERE id=? AND case_id=?", (claim_id, cid)).fetchone()
    if not c or status not in CLAIM_STATUSES:
        raise ValueError("Няма такова твърдение или статус")
    if status == "confirmed" and not c["ext_id"] and not how.strip():
        raise ValueError("Запишете как е потвърдено (документ, регистър, човек)")
    if c["ext_id"]:
        match.decide(conn, c["ext_id"], c["tr_id"],
                     {"confirmed": "confirmed", "refuted": "rejected", "open": "reset"}[status], how)
    conn.execute("UPDATE case_claims SET status=?, how=?, checked=?, user=? WHERE id=?",
                 (status, how, now(), user, claim_id))
    conn.commit()


def add_reply(conn, cid, party, channel="", asked="", deadline=""):
    asked = asked or Date.today().isoformat()
    deadline = deadline or (Date.fromisoformat(asked) + timedelta(days=REPLY_DAYS)).isoformat()
    conn.execute("INSERT INTO case_replies(case_id, party, channel, asked, deadline) VALUES(?, ?, ?, ?, ?)",
                 (cid, party, channel, asked, deadline))
    conn.commit()


def answer_reply(conn, cid, reply_id, response, answered=""):
    conn.execute("UPDATE case_replies SET response=?, answered=? WHERE id=? AND case_id=?",
                 (response, answered or Date.today().isoformat(), reply_id, cid))
    conn.commit()


def add_source(conn, cid, kind, title, url="", accessed="", note="", confidential=False):
    conn.execute("""INSERT INTO case_sources(case_id, kind, title, url, accessed, note, confidential, added)
                    VALUES(?, ?, ?, ?, ?, ?, ?, ?)""",
                 (cid, kind, title, url or None, accessed or Date.today().isoformat(), note, int(confidential), now()))
    conn.commit()


def start_from_lead(conn, lead):
    """Нов казус от следа: хипотеза = изречението; обектите; твърденията – доказателствата и ≈ съвпаденията."""
    found = conn.execute("SELECT id FROM cases WHERE lead_key=?", (lead["key"],)).fetchone()
    if found:
        return found["id"]
    cid = conn.execute("""INSERT INTO cases(title, description, created, hypothesis, status, lead_key)
                          VALUES(?, ?, ?, ?, 'lead', ?)""",
                       (f"{lead['title']}: {lead['name']}", "Създаден от следа на таблото.", now(), lead["sentence"],
                        lead["key"])).lastrowid
    ids = [lead["entity_id"]] + [m["tr_id"] for m in lead["matches"]]
    for eid in dict.fromkeys(ids):
        conn.execute("INSERT OR IGNORE INTO case_items VALUES(?, ?, '', ?)", (cid, eid, now()))
    for m in lead["matches"]:
        add_claim(conn, cid, f"{m['ext_name']} ({m['source']}) е същото лице като {m['tr_name']} от ТР",
                  f"съвпадение по име, увереност {m['confidence'] or '?'}%", f"/e/{m['tr_id']}", m["ext_id"], m["tr_id"])
    for f in lead["family"]:
        add_claim(conn, cid, f"{f['an']} и {f['bn']} са роднини ({f['role']})",
                  "извод по фамилия и бащино име; трябва документ или потвърждение")
    for ev in lead["evidence"]:
        add_claim(conn, cid, ev["text"], ev["source"], ev["url"])
    for ev in lead["evidence"]:
        if ev["kind"] == "fact" and ev["url"]:
            add_source(conn, cid, "регистър", ev["source"], ev["url"], note="от следата")
    conn.execute("INSERT INTO case_notes(case_id, created, text) VALUES(?, ?, ?)",
                 (cid, now(), f"Разследването започва от следа: {lead['sentence']}"))
    conn.commit()
    return cid
