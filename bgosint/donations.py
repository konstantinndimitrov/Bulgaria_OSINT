"""Дарения за партии и коалиции от ЕРИК (Единен регистър по Изборния кодекс, Сметна палата).

Записват се само дарител, получател, дата и сума. Данните за контакт на партиите не се пазят.
Дарителите са без идентификатор: връзката с ТР е съвпадение по име (≈).
"""
import html
import json
import re
import sys
import urllib.parse
import urllib.request
from datetime import date

from . import db, match, net

BASE = "https://erik.bulnao.government.bg"
ROLE = "дарител"
COMPANY_WORDS = re.compile(r"\b(еоод|оод|ад|еад|ет|дззд|кд|сд|ltd|llc|gmbh)\b", re.I)


def elections():
    home = net.get(BASE + "/")[0].decode("utf-8", "replace")
    return sorted({int(x) for x in re.findall(r"electionId=(\d+)", home)})


def election_info(eid):
    page = net.get(f"{BASE}/Reports/Donation?electionId={eid}")[0].decode("utf-8", "replace")
    old = re.search(r"isOldSystemElection\s*=\s*(\w+)", page)
    titles = [html.unescape(t).strip() for t in re.findall(r"<h[1-4][^>]*>\s*([^<]+?)\s*</h", page)]
    title = next((t for t in titles if re.search(r"\bизбори\b", t.lower())), f"избори #{eid}")  # не „Изборния кодекс“
    return title, (old.group(1) if old else "true")


def fetch(eid, old):
    body = urllib.parse.urlencode({"electionId": eid, "isOldSystemElection": old, "draw": 1, "start": 0, "length": -1}).encode()
    req = urllib.request.Request(BASE + "/Reports/GetDonorsByElectionId", body,
                                 dict(net.UA, **{"Content-Type": "application/x-www-form-urlencoded; charset=UTF-8",
                                                 "X-Requested-With": "XMLHttpRequest"}))
    with urllib.request.urlopen(req, timeout=120) as r:
        return json.load(r).get("data", [])


def party_name(row):
    to = (row.get("donateTo") or "").strip()
    return re.sub(r"\s*-\s*(Коалиция|Партия|Инициативен комитет)\s*$", "", to) or "?"


def store(conn, eid, title, rows, idx_p=None, idx_c=None):
    idx_p = idx_p if idx_p is not None else match.tr_index(conn, "person")
    idx_c = idx_c if idx_c is not None else match.tr_index(conn, "company")
    source = f"ЕРИК, {title}"
    n = 0
    for i, row in enumerate(rows):
        donor = " ".join((row.get("fullName") or "").split())
        if not donor:
            continue
        party = party_name(row)
        is_company = bool(COMPANY_WORDS.search(donor))
        did = f"don:{db.norm(donor)}"
        pid = f"party:{db.core_name(party)}"
        d = (row.get("donationDate") or "")[:10]
        amount = float(row.get("donationPrice") or 0)
        value = float(row.get("donationValue") or 0)
        conn.execute("INSERT OR REPLACE INTO donations VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                     (f"{eid}#{i}", eid, title, did, donor, pid, party, d, amount, value, row.get("donationType")))
        db.upsert_entity(conn, did, "company" if is_company else "person", donor.upper() if donor.islower() else donor, source)
        db.upsert_entity(conn, pid, "party", party, source)
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'партия', '', 'ЕРИК')", (pid,))
        total = f"{amount + value:,.2f} €".replace(",", " ")
        if conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) VALUES(?, ?, ?, ?, NULL, ?, NULL, ?)",
                        (did, pid, ROLE, d, source, f"{total} ({row.get('donationType') or ''}), {title}")).rowcount:
            conn.execute("INSERT INTO events VALUES(?, ?, 'donation', ?, ?)", (did, d, f"дарение {total} за {party}", source))
        # само пълно име от 3 части или фирма: „Георги Иванов“ съвпада с твърде много хора, за да е полезно
        if is_company or len(donor.split()) >= 3:
            match.link_matches(conn, did, [donor], idx_c if is_company else idx_p, source, "пълно име (ЕРИК)",
                               company=is_company)
        n += 1
    conn.commit()
    return n


def reset(conn):
    """Даренията се внасят наново изцяло: малко данни, а така не остават остарели записи."""
    conn.execute("DELETE FROM donations")
    conn.execute(f"DELETE FROM links WHERE role='{ROLE}' OR src LIKE 'don:%'")
    conn.execute("DELETE FROM events WHERE kind='donation'")
    conn.commit()


def run(conn):
    reset(conn)
    idx_p, idx_c = match.tr_index(conn, "person"), match.tr_index(conn, "company")
    for eid in elections():
        title, old = election_info(eid)
        try:
            rows = fetch(eid, old)
        except Exception as ex:  # една изборна кампания с грешка не спира останалите
            print(f"ЕРИК {eid}: грешка {ex}", file=sys.stderr)
            continue
        n = store(conn, eid, title, rows, idx_p, idx_c)
        print(f"ЕРИК {eid} {title}: {n} дарения", file=sys.stderr)
        net.pause()
    db.set_meta(conn, "donations_last", date.today().isoformat())
    conn.commit()
