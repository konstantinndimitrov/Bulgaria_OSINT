"""SQLite база: обекти, връзки с период и източник, поръчки, етикети, флагове, обръчи, наблюдение, казуси."""
import os
import re
import sqlite3
import time

SCHEMA = """
CREATE TABLE IF NOT EXISTS entities(
  id TEXT PRIMARY KEY,           -- c:<ЕИК> фирма, p:<хеш> лице, f:<име> чужда фирма, os:/icij: външни източници
  kind TEXT NOT NULL,            -- company | person | offshore
  name TEXT NOT NULL,
  name_norm TEXT,
  legal_form TEXT,
  address TEXT,
  address_key TEXT,
  country TEXT,
  capital TEXT,
  registered TEXT,               -- дата на вписване (ако е известна)
  source TEXT,
  updated TEXT
);
CREATE INDEX IF NOT EXISTS entities_norm ON entities(name_norm);
CREATE INDEX IF NOT EXISTS entities_addr ON entities(address_key);
CREATE TABLE IF NOT EXISTS links(
  src TEXT NOT NULL,             -- кой
  dst TEXT NOT NULL,             -- къде (фирмата / възложителя / съвпадението)
  role TEXT NOT NULL,
  since TEXT NOT NULL,           -- ISO дата ('' ако е неизвестна)
  until TEXT,                    -- ISO дата на заличаване, NULL = действаща
  source TEXT NOT NULL,
  field TEXT,                    -- FieldIdent от ТР (за заличаване на цяло поле)
  note TEXT,
  confidence INTEGER,            -- само за ≈ връзки: 0-100
  PRIMARY KEY(src, dst, role, since)
);
CREATE INDEX IF NOT EXISTS links_dst ON links(dst);
CREATE INDEX IF NOT EXISTS links_role ON links(role);  -- анализът търси по вид връзка (роднини, ликвидатори, ≈)
CREATE TABLE IF NOT EXISTS tags(
  entity_id TEXT NOT NULL, tag TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '', source TEXT,
  PRIMARY KEY(entity_id, tag, detail)
);
CREATE INDEX IF NOT EXISTS tags_tag ON tags(tag);
CREATE TABLE IF NOT EXISTS contracts(
  id TEXT PRIMARY KEY, notice TEXT, buyer_id TEXT, buyer_name TEXT, winner_id TEXT, winner_name TEXT,
  value REAL, currency TEXT, date TEXT, procedure TEXT, bids INTEGER, cpv TEXT, title TEXT, url TEXT
);
CREATE INDEX IF NOT EXISTS contracts_winner ON contracts(winner_id);
CREATE INDEX IF NOT EXISTS contracts_buyer ON contracts(buyer_id);
CREATE INDEX IF NOT EXISTS contracts_notice ON contracts(notice);
CREATE TABLE IF NOT EXISTS donations(
  id TEXT PRIMARY KEY, election_id INTEGER, election TEXT, donor_id TEXT, donor_name TEXT, party_id TEXT, party TEXT,
  date TEXT, amount REAL, value REAL, type TEXT
);
CREATE INDEX IF NOT EXISTS donations_donor ON donations(donor_id);
CREATE TABLE IF NOT EXISTS eu_projects(
  id TEXT PRIMARY KEY, code TEXT, name TEXT, beneficiary_id TEXT, beneficiary_name TEXT, start TEXT, end TEXT,
  eligible REAL, eu_budget REAL, currency TEXT, fund TEXT, programme TEXT, period TEXT, authority TEXT, url TEXT
);
CREATE INDEX IF NOT EXISTS eu_beneficiary ON eu_projects(beneficiary_id);
CREATE TABLE IF NOT EXISTS tenders(
  notice TEXT, bidder_id TEXT, bidder_name TEXT, won INTEGER, PRIMARY KEY(notice, bidder_id)
);
CREATE INDEX IF NOT EXISTS tenders_bidder ON tenders(bidder_id);
CREATE TABLE IF NOT EXISTS match_decisions(
  ext_id TEXT, tr_id TEXT, status TEXT NOT NULL, decided TEXT, note TEXT, PRIMARY KEY(ext_id, tr_id)
);
CREATE INDEX IF NOT EXISTS entities_country ON entities(country);  -- офшорни държави
CREATE TABLE IF NOT EXISTS cais_tenders(unp TEXT PRIMARY KEY, tender_id INTEGER);
-- подробности от отворените данни на ЦАИС ЕОП: договор (по позиция и изпълнител), анекси, обявления
CREATE TABLE IF NOT EXISTS cais_contracts(unp TEXT, lot TEXT, contract_no TEXT, supplier_eik TEXT, buyer_eik TEXT,
  buyer_type TEXT, procedure TEXT, legal_basis TEXT, estimated REAL, value REAL, offers INTEGER, disqualified INTEGER,
  subcontractor_eik TEXT, eu_funded INTEGER, direct_award TEXT, date TEXT, PRIMARY KEY(unp, lot, contract_no, supplier_eik));
CREATE TABLE IF NOT EXISTS cais_annexes(unp TEXT, contract_no TEXT, before REAL, after REAL, published TEXT,
  PRIMARY KEY(unp, contract_no, published));
-- частни бенефициенти по еврофондове: изборът им на доставчик (ИСУН) не е обществена поръчка по ЗОП
CREATE TABLE IF NOT EXISTS private_buyers(id TEXT PRIMARY KEY);
CREATE VIEW IF NOT EXISTS public_contracts AS SELECT * FROM contracts
  WHERE NOT (id LIKE 'isun:%' AND buyer_id IN (SELECT id FROM private_buyers));
CREATE TABLE IF NOT EXISTS pep_risk(contract TEXT, company TEXT, official TEXT, who TEXT, L REAL, B INTEGER, V REAL,
  R REAL, reasons TEXT, PRIMARY KEY(contract, official));
CREATE INDEX IF NOT EXISTS pep_risk_company ON pep_risk(company);
CREATE TABLE IF NOT EXISTS cais_notices(unp TEXT PRIMARY KEY, published TEXT, deadline TEXT, cancelled INTEGER, changes INTEGER);
CREATE TABLE IF NOT EXISTS mayors(oik TEXT PRIMARY KEY, municipality TEXT, party TEXT, name TEXT, round INTEGER);
CREATE TABLE IF NOT EXISTS positions(entity_id TEXT, post TEXT, start TEXT, end TEXT, source TEXT,
  PRIMARY KEY(entity_id, post, start));
CREATE TABLE IF NOT EXISTS audit(at TEXT, user TEXT, action TEXT, target TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS places(name_norm TEXT PRIMARY KEY, name TEXT, lat REAL, lon REAL);
CREATE TABLE IF NOT EXISTS company_place(entity_id TEXT PRIMARY KEY, place TEXT);
CREATE INDEX IF NOT EXISTS company_place_place ON company_place(place);
CREATE TABLE IF NOT EXISTS brokers(entity_id TEXT, ring_id INTEGER, score REAL, articulation INTEGER);
CREATE INDEX IF NOT EXISTS brokers_entity ON brokers(entity_id);
CREATE INDEX IF NOT EXISTS brokers_ring ON brokers(ring_id);
CREATE TABLE IF NOT EXISTS events(entity_id TEXT, date TEXT, kind TEXT, text TEXT, source TEXT);
CREATE INDEX IF NOT EXISTS events_entity ON events(entity_id, date);
CREATE INDEX IF NOT EXISTS events_date ON events(date);  -- „последни промени“ на таблото
CREATE TABLE IF NOT EXISTS flags(entity_id TEXT, code TEXT, detail TEXT, weight INTEGER);
CREATE INDEX IF NOT EXISTS flags_entity ON flags(entity_id);
CREATE TABLE IF NOT EXISTS rings(ring_id INTEGER, entity_id TEXT);
CREATE INDEX IF NOT EXISTS rings_ring ON rings(ring_id);
CREATE INDEX IF NOT EXISTS rings_entity ON rings(entity_id);
CREATE TABLE IF NOT EXISTS ring_info(ring_id INTEGER PRIMARY KEY, label TEXT, companies INTEGER, persons INTEGER,
  score INTEGER, contracts_value REAL);
CREATE TABLE IF NOT EXISTS watch(entity_id TEXT PRIMARY KEY, added TEXT, seen TEXT);
CREATE TABLE IF NOT EXISTS cases(id INTEGER PRIMARY KEY, title TEXT NOT NULL, description TEXT, created TEXT);
CREATE TABLE IF NOT EXISTS case_items(case_id INTEGER, entity_id TEXT, note TEXT, added TEXT, PRIMARY KEY(case_id, entity_id));
CREATE TABLE IF NOT EXISTS case_notes(id INTEGER PRIMARY KEY, case_id INTEGER, created TEXT, text TEXT);
CREATE TABLE IF NOT EXISTS case_claims(id INTEGER PRIMARY KEY, case_id INTEGER, text TEXT NOT NULL, evidence TEXT,
  url TEXT, ext_id TEXT, tr_id TEXT,      -- ext_id/tr_id: ≈ съвпадение, което трябва да се потвърди
  status TEXT NOT NULL DEFAULT 'open',    -- open | confirmed | refuted
  how TEXT, checked TEXT, user TEXT);
CREATE TABLE IF NOT EXISTS case_replies(id INTEGER PRIMARY KEY, case_id INTEGER, party TEXT NOT NULL, channel TEXT,
  asked TEXT, deadline TEXT, answered TEXT, response TEXT);
CREATE TABLE IF NOT EXISTS case_sources(id INTEGER PRIMARY KEY, case_id INTEGER, kind TEXT, title TEXT NOT NULL, url TEXT,
  accessed TEXT, note TEXT, confidential INTEGER DEFAULT 0, added TEXT);
CREATE TABLE IF NOT EXISTS docs(id INTEGER PRIMARY KEY, case_id INTEGER, filename TEXT, uploaded TEXT, text TEXT, note TEXT);
CREATE TABLE IF NOT EXISTS doc_hits(doc_id INTEGER, entity_id TEXT, match TEXT);
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
-- декларации пред КПК по години: кой е подал за годината и какви дялове е декларирал (за промените година към година)
CREATE TABLE IF NOT EXISTS kpk_filings(official_id TEXT, year TEXT, post TEXT, PRIMARY KEY(official_id, year, post));
CREATE TABLE IF NOT EXISTS kpk_holdings(official_id TEXT, year TEXT, holder_id TEXT, holder TEXT, company_id TEXT,
  company TEXT, role TEXT, share TEXT, value TEXT);
CREATE INDEX IF NOT EXISTS kpk_holdings_official ON kpk_holdings(official_id, year);
CREATE INDEX IF NOT EXISTS kpk_holdings_company ON kpk_holdings(company_id);
-- годишни финансови отчети, извлечени при поискване за една фирма (стойностите са автоматично извлечени, с доказателство)
CREATE TABLE IF NOT EXISTS financials(company_id TEXT, year TEXT, revenue REAL, unit TEXT, revenue_eur REAL,
  staff_costs REAL, employees INTEGER, no_activity INTEGER,
  evidence TEXT, docs TEXT, note TEXT, fetched TEXT, PRIMARY KEY(company_id, year));
CREATE TABLE IF NOT EXISTS lead_dismissals(lead_key TEXT PRIMARY KEY, reason TEXT NOT NULL, user TEXT, at TEXT);
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(id UNINDEXED, text, tokenize='trigram');
"""

_LAT = dict(zip("абвгдежзийклмнопрстуфхцчшщъьюя",
                "a b v g d e zh z i y k l m n o p r s t u f h ts ch sh sht a y yu ya".split()))
_PUNCT = re.compile(r"[\"'„“”«»`.,;:()\-–—/\\]+")


def translit(s):
    """Официална транслитерация (Закон за транслитерацията), малки букви."""
    return "".join(_LAT.get(ch, ch) for ch in (s or "").lower())


def norm(s):
    """Нормализирано име за сравнение: малки букви, без кавички и пунктуация, единични интервали."""
    return " ".join(_PUNCT.sub(" ", (s or "").lower()).split())


LEGAL_SUFFIXES = {"еоод", "оод", "ад", "еад", "ет", "дззд", "кд", "сд", "кда", "ltd", "llc", "gmbh", "sa", "srl", "spa"}


def core_name(s):
    """Име без правната форма: „СОФАРМА ТРЕЙДИНГ АД“ и „СОФАРМА ТРЕЙДИНГ“ съвпадат."""
    return " ".join(w for w in norm(s).split() if w not in LEGAL_SUFFIXES)


def search_text(name):
    return f"{norm(name)} {translit(norm(name))}"


def connect(path):
    conn = sqlite3.connect(path, timeout=30)
    conn.row_factory = sqlite3.Row
    conn.create_function("search_text", 1, search_text, deterministic=True)
    conn.create_function("lower_bg", 1, lambda s: s.lower() if s else s, deterministic=True)  # lower() на SQLite е само за латиница
    conn.execute("PRAGMA journal_mode=WAL")
    # голяма база (GB): повече кеш и mmap, временните таблици в паметта, по-малко fsync (WAL го позволява)
    for p in ("cache_size=-262144", "mmap_size=1073741824", "temp_store=MEMORY", "synchronous=NORMAL"):
        conn.execute(f"PRAGMA {p}")
    # CREATE … IF NOT EXISTS иска заключване за запис дори когато всичко съществува: докато анализът пише,
    # всяка страница би чакала. Затова схемата се пуска само ако липсва таблица или индекс (четенето не чака).
    if not set(re.findall(r"IF NOT EXISTS (\w+)", SCHEMA)) <= {r[0] for r in conn.execute("SELECT name FROM sqlite_master")}:
        conn.executescript(SCHEMA)
    # бази от по-стара версия
    if "note" not in {r[1] for r in conn.execute("PRAGMA table_info(docs)")}:
        conn.execute("ALTER TABLE docs ADD COLUMN note TEXT")
    if "confidence" not in {r[1] for r in conn.execute("PRAGMA table_info(links)")}:
        conn.execute("ALTER TABLE links ADD COLUMN confidence INTEGER")  # само за ≈ връзки: 0-100
    cols = {r[1] for r in conn.execute("PRAGMA table_info(cases)")}
    for col, decl in (("hypothesis", "TEXT"), ("status", "TEXT DEFAULT 'lead'"), ("lead_key", "TEXT")):
        if col not in cols:
            conn.execute(f"ALTER TABLE cases ADD COLUMN {col} {decl}")
    return conn


def backup(path, folder, keep=3):
    """Копие на базата през SQLite backup API (при WAL простото копиране на файла не е безопасно); пази последните keep."""
    os.makedirs(folder, exist_ok=True)
    dest = os.path.join(folder, f"bgosint-{time.strftime('%Y%m%d-%H%M%S')}.db")
    src, dst = sqlite3.connect(path), sqlite3.connect(dest)
    with src, dst:
        src.backup(dst)
    src.close()
    dst.close()
    old = sorted(f for f in os.listdir(folder) if f.startswith("bgosint-") and f.endswith(".db"))
    for f in old[:-keep]:
        os.remove(os.path.join(folder, f))
    return dest


def set_meta(conn, key, value):
    conn.execute("INSERT INTO meta VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", (key, value))


def get_meta(conn):
    return {r["key"]: r["value"] for r in conn.execute("SELECT * FROM meta")}


def reindex(conn):
    conn.execute("DELETE FROM search")
    conn.execute("INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities")
    conn.commit()


def upsert_entity(conn, eid, kind, name, source, **extra):
    """Създава обект или допълва липсващите полета, без да презаписва известни стойности с празни."""
    cols = ["legal_form", "address", "address_key", "country", "capital", "registered"]
    vals = [extra.get(c) for c in cols]
    conn.execute(
        f"""INSERT INTO entities(id, kind, name, name_norm, source, {', '.join(cols)}) VALUES(?, ?, ?, ?, ?, {', '.join('?' * len(cols))})
            ON CONFLICT(id) DO UPDATE SET {', '.join(f'{c}=coalesce(excluded.{c}, {c})' for c in cols)}""",
        [eid, kind, name, norm(name), source, *vals])


def search(conn, q, limit=50, kind=None):
    q = q.strip()
    if q.isdigit():
        return conn.execute("SELECT * FROM entities WHERE id = ?", ("c:" + q,)).fetchall()
    # „ДИМИТРОВ ШОП ООД“: в ТР името е без правната форма, затова тя не се търси
    q = " ".join(w for w in norm(q).split() if w not in LEGAL_SUFFIXES) or norm(q)
    if len(q) < 3:  # trigram индексът не търси по-къси низове
        return []
    phrase = '"' + q.replace('"', '""') + '"'
    sql = """SELECT e.*, (SELECT coalesce(sum(weight), 0) FROM flags f WHERE f.entity_id = e.id) score
             FROM search s JOIN entities e ON e.id = s.id WHERE s.text MATCH ?"""
    args = [phrase]
    if kind:
        sql += " AND e.kind = ?"
        args.append(kind)
    # първо точното име, после името, което започва така, после фирмите; рискът подрежда останалото
    order = " ORDER BY e.name_norm = ? DESC, e.name_norm LIKE ? || '%' DESC, e.kind = 'company' DESC, score DESC LIMIT ?"
    return conn.execute(sql + order, args + [q, q, limit]).fetchall()
