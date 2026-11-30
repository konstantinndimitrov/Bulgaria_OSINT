"""Кандидати на местните избори 2023 от отворените данни на ЦИК (results.cik.bg/mi2023, export.zip).

Кандидатите са без идентификатор: връзката с ТР е съвпадение по пълно име (≈), като при даренията.
shortcut: това са регистрираните кандидати, не избраните; за избраните трябва разпределение на мандатите по гласовете.
"""
import sys
import zipfile
from datetime import date
from pathlib import Path

from . import db, match, net

URL = "https://results.cik.bg/mi2023/tur1/opendata/export.zip"
SOURCE = "ЦИК, местни избори 29.10.2023"
TAG = "кандидат (местни избори)"
POSTS = {"ОС": "общински съветник", "КО": "кмет на община", "КК": "кмет на кметство", "КР": "кмет на район"}


def download(dest="data/cik"):
    p = Path(dest) / "mi2023.zip"
    if not p.exists():  # архивът на приключили избори не се променя
        net.download(URL, p)
    return p


def name_of(info):
    """Имената в архива са в cp866 без флаг за UTF-8; Python ги чете като cp437."""
    try:
        return info.filename.encode("cp437").decode("cp866")
    except UnicodeEncodeError:
        return info.filename


def place(s):
    return s.split(". ", 1)[-1].strip()  # „0101. Банско“ -> „Банско“


def rows(z):
    """(вид, код на ОИК, място, партия, име) за всеки кандидат."""
    files = {name_of(i): i for i in z.infolist()}
    for key, info in sorted(files.items()):
        kind, _, fname = key.partition("/")
        if kind not in POSTS or not fname.startswith("local_candidates_"):
            continue
        for line in z.read(info).decode("utf-8-sig").splitlines():
            f = line.rstrip(";").split(";")
            if len(f) >= 5:  # ОС има и номер в листата: 6 полета
                yield kind, f[0], place(f[1]), f[3].strip(), " ".join(f[-1].split())


def run(conn, path):
    z = zipfile.ZipFile(path)
    data = list(rows(z))
    municipality = {oik: pl for kind, oik, pl, _, _ in data if kind in ("ОС", "КО")}
    conn.execute(f"DELETE FROM tags WHERE tag='{TAG}'")
    idx, dec, n, linked = match.tr_index(conn, "person"), match.decisions(conn), 0, 0
    for kind, oik, pl, party, name in data:
        mun = municipality.get(oik, pl)
        post = POSTS[kind] + (f" {pl}" if kind in ("КК", "КР") else "")
        eid = f"cik:{oik}:{db.norm(name)}"
        # адресът е общината, където се кандидатира: по него се търсят поръчките от „собствената“ община
        db.upsert_entity(conn, eid, "person", name.upper(), SOURCE, address=f"община {mun}")
        conn.execute("INSERT OR IGNORE INTO tags VALUES(?, ?, ?, ?)",
                     (eid, TAG, f"кандидат за {post}, община {mun}, {party}", SOURCE))
        if len(name.split()) >= 3:  # само пълни имена, както при даренията
            linked += bool(match.link_matches(conn, eid, [name], idx, SOURCE, "пълно име (ЦИК)", dec=dec))
        n += 1
    db.set_meta(conn, "cik_last", date.today().isoformat())
    conn.commit()
    print(f"ЦИК: {n} кандидатури, {linked} с възможно съвпадение в ТР", file=sys.stderr)
