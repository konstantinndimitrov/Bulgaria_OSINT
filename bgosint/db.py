"""SQLite база: обекти (фирми, лица), връзки с период на валидност и източник, търсене."""
import sqlite3

SCHEMA = """
CREATE TABLE IF NOT EXISTS entities(
  id TEXT PRIMARY KEY,           -- c:<ЕИК> за фирма, p:<идентификатор> за лице
  kind TEXT NOT NULL,            -- company | person
  name TEXT NOT NULL,
  legal_form TEXT,
  address TEXT,
  source TEXT
);
CREATE TABLE IF NOT EXISTS links(
  src TEXT NOT NULL,             -- лице/фирма с роля
  dst TEXT NOT NULL,             -- фирмата
  role TEXT NOT NULL,
  since TEXT NOT NULL,           -- ISO дата на вписване ('' ако е неизвестна)
  until TEXT,                    -- ISO дата на заличаване, NULL = действаща
  source TEXT NOT NULL,          -- откъде е фактът
  PRIMARY KEY(src, dst, role, since)
);
CREATE INDEX IF NOT EXISTS links_dst ON links(dst);
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(id UNINDEXED, text, tokenize='trigram');
"""

_LAT = dict(zip("абвгдежзийклмнопрстуфхцчшщъьюя",
                "a b v g d e zh z i y k l m n o p r s t u f h ts ch sh sht a y yu ya".split()))


def translit(s):
    """Официална транслитерация (Закон за транслитерацията), малки букви."""
    return "".join(_LAT.get(ch, ch) for ch in (s or "").lower())


def search_text(name):
    return f"{(name or '').lower()} {translit(name)}"


def connect(path):
    conn = sqlite3.connect(path)
    conn.row_factory = sqlite3.Row
    conn.create_function("search_text", 1, search_text, deterministic=True)
    conn.executescript(SCHEMA)
    return conn


def reindex(conn):
    conn.execute("DELETE FROM search")
    conn.execute("INSERT INTO search(id, text) SELECT id, search_text(name) FROM entities")
    conn.commit()


def search(conn, q, limit=50):
    q = q.strip().lower()
    if q.isdigit():
        return conn.execute("SELECT * FROM entities WHERE id = ?", ("c:" + q,)).fetchall()
    if len(q) < 3:  # trigram индексът не търси по-къси низове
        return []
    phrase = '"' + q.replace('"', '""') + '"'
    return conn.execute(
        "SELECT e.* FROM search s JOIN entities e ON e.id = s.id WHERE s.text MATCH ? LIMIT ?",
        (phrase, limit)).fetchall()
