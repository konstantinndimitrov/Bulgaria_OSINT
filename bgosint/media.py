"""Медии: регистърът на предприятията, разпространяващи програми, на Съвета за електронни медии (СЕМ).

Всяка фирма е с ЕИК и с декларирани собственици и органи на управление. Отбелязваме фирмите като „медия“,
за да личи в графа, когато политик, дарител или изпълнител на поръчки притежава медия.
"""
import html
import re
import sys
from datetime import date

from . import db, net

URL = "https://www.cem.bg/companies_reg.php?page={}&lang=bg"
TAG = "медия (СЕМ)"
LABELS = ("Органи на управление", "Едноличен собственик на капитала", "Съдружници", "Лица, упражняващи контрол",
          "Акционери", "Действителни собственици")


def lines(page_html):
    text = re.sub(r"<[^>]+>", "\n", page_html)
    return [s for s in (html.unescape(x).replace("\xa0", " ").strip() for x in text.split("\n")) if s]


def parse(page_html):
    """[{name, uic, owners}] от една страница на регистъра."""
    ls, out = lines(page_html), []
    for i, s in enumerate(ls):
        if s == "ЕИК" and i + 1 < len(ls) and re.fullmatch(r"\d{9}|\d{13}", ls[i + 1]):
            item = {"name": ls[i - 1], "uic": ls[i + 1], "owners": []}
            j, label = i + 2, None
            while j < len(ls) and ls[j] != "ЕИК" and not ls[j].startswith("Договори за разпространение"):
                if ls[j] in LABELS:
                    label = ls[j]
                elif label:
                    item["owners"].append(f"{label}: {ls[j]}")
                j += 1
            out.append(item)
    return out


def run(conn, max_pages=60):
    conn.execute("DELETE FROM tags WHERE tag=?", (TAG,))
    total = 0
    for page in range(1, max_pages + 1):
        items = parse(net.get(URL.format(page))[0].decode("utf-8", "replace"))
        if not items:
            break
        for it in items:
            cid = "c:" + it["uic"]
            db.upsert_entity(conn, cid, "company", it["name"], "СЕМ")
            conn.execute("INSERT OR IGNORE INTO tags VALUES(?, ?, ?, 'СЕМ')",
                         (cid, TAG, "; ".join(it["owners"])[:500]))
            total += 1
        net.pause()
    db.set_meta(conn, "media_last", date.today().isoformat())
    conn.commit()
    print(f"СЕМ: {total} медийни фирми", file=sys.stderr)
