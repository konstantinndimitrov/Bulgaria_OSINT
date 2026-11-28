"""Обществени поръчки на български възложители от TED (Официален вестник на ЕС), API v3, без ключ.

Взимат се обявленията за възложени поръчки (can-standard) с изпълнител и неговия ЕИК.
"""
import sys
from datetime import date, timedelta

from . import db, net

API = "https://api.ted.europa.eu/v3/notices/search"
FIELDS = ["publication-number", "publication-date", "contract-conclusion-date", "buyer-name", "buyer-identifier",
          "winner-name", "winner-identifier", "result-value-notice", "tender-value", "tender-value-cur",
          "received-submissions-type-val", "procedure-type", "classification-cpv", "notice-title",
          "organisation-name-tenderer", "organisation-identifier-tenderer"]
ROLE = "изпълнител по поръчка"
BGN_PER_EUR = 1.95583


def lang(v, prefer=("bul", "eng")):
    if isinstance(v, dict):
        for k in prefer:
            if v.get(k):
                return v[k]
        return next(iter(v.values()), None)
    return v


def first(v):
    return v[0] if isinstance(v, list) and v else v


def entity_id(ident, name):
    ident = (ident or "").strip().replace("BG", "")
    if ident.isdigit() and len(ident) in (9, 13):
        return "c:" + ident
    return f"f:{db.norm(name)}" if name else None


def parse(n):
    """Едно обявление -> списък от договори (по един на изпълнител)."""
    pub = n["publication-number"]
    buyer_names = lang(n.get("buyer-name")) or []
    buyer_name = first(buyer_names) or "?"
    buyer_id = entity_id(first(n.get("buyer-identifier")), buyer_name)
    winners = lang(n.get("winner-name")) or []
    idents = n.get("winner-identifier") or []
    if len(winners) != len(idents):
        idents = idents if len(idents) == 1 and len(winners) <= 1 else [None] * len(winners)
        winners = winners or [None] * len(idents)
    title = lang(n.get("notice-title")) or ""
    title = title.split(" – ", 2)[-1] if title.count(" – ") >= 2 else title
    value = n.get("result-value-notice") or first(n.get("tender-value"))
    currency = first(n.get("tender-value-cur")) or "EUR"
    value = float(value) if value else None
    if value and currency == "BGN":  # фиксиран курс на лева към еврото
        value, currency = value / BGN_PER_EUR, "EUR"
    bids = first(n.get("received-submissions-type-val"))
    d = (first(n.get("contract-conclusion-date")) or n.get("publication-date") or "")[:10]
    unique = {}
    for wname, wid in zip(winners, idents):  # една фирма може да спечели няколко обособени позиции
        eid = entity_id(wid, wname)
        if eid and eid not in unique:
            unique[eid] = wname or wid
    # всички участници (не само победителите): за откриване на фирми от един обръч, които „се състезават“
    t_names = lang(n.get("organisation-name-tenderer")) or []
    t_ids = n.get("organisation-identifier-tenderer") or []
    if len(t_names) != len(t_ids):
        t_ids = t_ids if len(t_names) == 0 else [None] * len(t_names)
        t_names = t_names or [None] * len(t_ids)
    bidders = dict(unique)
    for tname, tid in zip(t_names, t_ids):
        eid = entity_id(tid, tname)
        if eid and eid not in bidders:
            bidders[eid] = tname or tid
    out = []
    for i, (eid, wname) in enumerate(unique.items()):
        out.append(dict(
            id=f"{pub}#{i}", notice=pub, buyer_id=buyer_id, buyer_name=buyer_name, winner_id=eid, winner_name=wname,
            # shortcut: TED дава обща стойност за обявлението; при няколко изпълнители я делим поравно.
            value=value / len(unique) if value else None,
            currency=currency, date=d, procedure=n.get("procedure-type"),
            bids=int(bids) if str(bids or "").isdigit() else None, cpv=first(n.get("classification-cpv")),
            title=title, url=f"https://ted.europa.eu/bg/notice/-/detail/{pub}",
            bidders=bidders, winners=set(unique)))
    return out


def company_index(conn):
    """име без правна форма -> c:ЕИК, само за еднозначни имена."""
    idx = {}
    for r in conn.execute("SELECT id, name FROM entities WHERE id LIKE 'c:%'"):
        k = db.core_name(r["name"])
        idx[k] = None if k in idx and idx[k] != r["id"] else r["id"]
    return idx


def store(conn, contracts, idx=None):
    idx = company_index(conn) if idx is None else idx
    for c in contracts:
        if not c["winner_id"]:
            continue
        for key in ("winner", "buyer"):  # без ЕИК в обявлението: свързваме с известна фирма със същото име
            if (c[f"{key}_id"] or "").startswith("f:") and idx.get(db.core_name(c[f"{key}_name"])):
                c[f"{key}_id"] = idx[db.core_name(c[f"{key}_name"])]
        for key in ("winner", "buyer"):
            if (c[f"{key}_id"] or "").startswith("c:"):
                idx.setdefault(db.core_name(c[f"{key}_name"]), c[f"{key}_id"])
        src = f"TED {c['notice']}"
        conn.execute("INSERT OR REPLACE INTO contracts VALUES(:id, :notice, :buyer_id, :buyer_name, :winner_id, "
                     ":winner_name, :value, :currency, :date, :procedure, :bids, :cpv, :title, :url)", c)
        for bid, bname in c.get("bidders", {}).items():
            if bid.startswith("f:") and idx.get(db.core_name(bname or "")):
                bid = idx[db.core_name(bname)]
            # обявление с няколко изпълнители се записва по веднъж за всеки: „спечелил“ остава, ако е спечелил поне веднъж
            conn.execute("""INSERT INTO tenders VALUES(?, ?, ?, ?)
                            ON CONFLICT(notice, bidder_id) DO UPDATE SET won = max(won, excluded.won)""",
                         (c["notice"], bid, bname, int(bid == c["winner_id"] or bid in c.get("winners", ()))))
            if bid.startswith(("c:", "f:")):
                db.upsert_entity(conn, bid, "company", bname or bid, src)
        db.upsert_entity(conn, c["winner_id"], "company", c["winner_name"], src)
        if c["buyer_id"]:
            db.upsert_entity(conn, c["buyer_id"], "company", c["buyer_name"], src)
            conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'възложител', '', 'TED')", (c["buyer_id"],))
            new = conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) VALUES(?, ?, ?, ?, NULL, ?, NULL, ?)",
                               (c["winner_id"], c["buyer_id"], ROLE, c["date"], src,
                                f"{c['value'] or 0:,.0f} {c['currency']}; оферти: {c['bids'] or '?'}")).rowcount
            if new:
                conn.execute("INSERT INTO events VALUES(?, ?, 'contract', ?, ?)",
                             (c["winner_id"], c["date"], f"спечелена поръчка от {c['buyer_name']}: "
                              f"{c['value'] or 0:,.0f} {c['currency']} ({c['bids'] or '?'} оферти)", src))


def reset(conn):
    """Изтрива внесените поръчки, за да се внесат наново (напр. след промяна в обработката)."""
    conn.execute("DELETE FROM contracts")
    conn.execute("DELETE FROM tenders")
    conn.execute("DELETE FROM links WHERE role=?", (ROLE,))
    conn.execute("DELETE FROM events WHERE kind='contract'")
    conn.execute("""DELETE FROM entities WHERE id LIKE 'f:%' AND source LIKE 'TED %'
                    AND id NOT IN (SELECT src FROM links UNION SELECT dst FROM links)""")
    conn.commit()


def run(conn, months=12):
    end = date.today() + timedelta(days=1)
    start = end - timedelta(days=30 * months)
    total, idx = 0, company_index(conn)
    while start < end:
        stop = min(start + timedelta(days=15), end)
        q = (f"buyer-country=BGR AND notice-type=can-standard AND publication-date>={start:%Y%m%d} "
             f"AND publication-date<{stop:%Y%m%d}")
        page = 1
        while True:
            d = net.get_json(API, {"query": q, "fields": FIELDS, "limit": 250, "page": page})
            notices = d.get("notices", [])
            for n in notices:
                store(conn, parse(n), idx)
            total += len(notices)
            conn.commit()
            if len(notices) < 250:
                break
            page += 1
            net.pause()
        print(f"TED {start} – {stop}: общо {total} обявления", file=sys.stderr)
        start = stop
    db.set_meta(conn, "ted_last", date.today().isoformat())
    conn.commit()
