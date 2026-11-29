"""Известия за нови промени при наблюдаваните обекти: Telegram и/или имейл.

Настройки в data/alerts.json (не се качва в git):
  {"telegram": {"token": "<токен на бота>", "chat_id": "<чат>"},
   "email": {"host": "smtp.example.com", "port": 465, "user": "...", "password": "...", "to": "..."},
   "base_url": "http://127.0.0.1:8000"}
Без файл няма изпращане.
"""
import json
import smtplib
import sys
import urllib.parse
import urllib.request
from datetime import datetime
from email.message import EmailMessage
from pathlib import Path

from . import db

CONFIG = Path("data/alerts.json")


def pending(conn):
    last = db.get_meta(conn).get("alerts_last", "")
    return conn.execute("""SELECT ev.*, e.name FROM events ev JOIN watch w ON w.entity_id = ev.entity_id
                           JOIN entities e ON e.id = ev.entity_id WHERE ev.date > ? ORDER BY ev.date, e.name""",
                        (last[:10],)).fetchall()


def compose(rows, base_url):
    lines = [f"bulgaria_osint: {len(rows)} нови промени при наблюдаваните обекти", ""]
    for r in rows[:60]:
        lines.append(f"{r['date']} {r['name']}: {r['text']}  {base_url}/e/{urllib.parse.quote(r['entity_id'])}")
    if len(rows) > 60:
        lines.append(f"… и още {len(rows) - 60}: {base_url}/watch")
    return "\n".join(lines)


def send(conn, config=CONFIG):
    if not Path(config).exists():
        print("известия: няма data/alerts.json, нищо не е изпратено", file=sys.stderr)
        return 0
    cfg = json.loads(Path(config).read_text("utf-8"))
    rows = pending(conn)
    if not rows:
        return 0
    text = compose(rows, cfg.get("base_url", "http://127.0.0.1:8000"))
    if cfg.get("telegram"):
        t = cfg["telegram"]
        body = urllib.parse.urlencode({"chat_id": t["chat_id"], "text": text[:4000], "disable_web_page_preview": "true"})
        urllib.request.urlopen(f"https://api.telegram.org/bot{t['token']}/sendMessage", body.encode(), timeout=30)
    if cfg.get("email"):
        e = cfg["email"]
        msg = EmailMessage()
        msg["Subject"], msg["From"], msg["To"] = f"bulgaria_osint: {len(rows)} нови промени", e["user"], e["to"]
        msg.set_content(text)
        with smtplib.SMTP_SSL(e["host"], int(e.get("port", 465)), timeout=30) as s:
            s.login(e["user"], e["password"])
            s.send_message(msg)
    db.set_meta(conn, "alerts_last", datetime.now().isoformat(timespec="seconds"))
    conn.commit()
    print(f"известия: изпратени {len(rows)} промени", file=sys.stderr)
    return len(rows)
