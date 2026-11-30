"""Потребители (по желание) и дневник на действията.

Докато няма добавени потребители, приложението е отворено (за работа на собствения компютър).
След първия `python -m bgosint adduser ИМЕ` всяка страница изисква вход (HTTP Basic).
Паролите се пазят само като scrypt хеш със сол.
"""
import base64
import hashlib
import hmac
import os
from datetime import datetime

SCHEMA = "CREATE TABLE IF NOT EXISTS users(name TEXT PRIMARY KEY, salt BLOB, hash BLOB, created TEXT)"


def _hash(password, salt):
    return hashlib.scrypt(password.encode(), salt=salt, n=2 ** 14, r=8, p=1)


def add(conn, name, password):
    if len(password) < 10:
        raise ValueError("Паролата трябва да е поне 10 знака")
    conn.execute(SCHEMA)
    salt = os.urandom(16)
    conn.execute("INSERT OR REPLACE INTO users VALUES(?, ?, ?, ?)",
                 (name, salt, _hash(password, salt), datetime.now().isoformat(timespec="seconds")))
    conn.commit()


def enabled(conn):
    # само четене: CREATE TABLE IF NOT EXISTS би чакал, докато анализът пише в базата
    if not conn.execute("SELECT 1 FROM sqlite_master WHERE name = 'users'").fetchone():
        return False
    return conn.execute("SELECT count(*) FROM users").fetchone()[0] > 0


def check(conn, header):
    """Име на потребителя от заглавката Authorization: Basic, или None."""
    if not header or not header.startswith("Basic "):
        return None
    try:
        name, _, password = base64.b64decode(header[6:]).decode("utf-8").partition(":")
    except ValueError:
        return None
    r = conn.execute("SELECT salt, hash FROM users WHERE name=?", (name,)).fetchone()
    return name if r and hmac.compare_digest(_hash(password, r[0]), r[1]) else None


def audit(conn, user, action, target, detail=""):
    conn.execute("INSERT INTO audit VALUES(?, ?, ?, ?, ?)",
                 (datetime.now().isoformat(timespec="seconds"), user or "", action, target, detail[:500]))
    conn.commit()
