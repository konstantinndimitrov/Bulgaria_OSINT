"""Кандидати на местните избори 2023 от отворените данни на ЦИК (results.cik.bg/mi2023, export.zip).

Кандидатите са без идентификатор: връзката с ТР е съвпадение по пълно име (≈), като при даренията.
shortcut: това са регистрираните кандидати, не избраните; за избраните трябва разпределение на мандатите по гласовете.
Избраните кметове на общини се смятат от гласовете (първи тур над 50% или балотаж): по тях се търси
партията, която управлява общината-възложител.
"""
import sys
import zipfile
from collections import Counter
from datetime import date
from pathlib import Path

from . import db, match, net

URL = "https://results.cik.bg/mi2023/tur1/opendata/export.zip"
URL2 = "https://results.cik.bg/mi2023/tur2/opendata/export.zip"  # балотажите
DAY = "29.10.2023"  # в архива на първия тур има и частични избори от 2024 г.
SOURCE = "ЦИК, местни избори 29.10.2023"
TAG = "кандидат (местни избори)"
POSTS = {"ОС": "общински съветник", "КО": "кмет на община", "КК": "кмет на кметство", "КР": "кмет на район"}


def download(dest="data/cik"):
    p = Path(dest) / "mi2023.zip"
    for url, f in ((URL, p), (URL2, Path(dest) / "mi2023-tur2.zip")):
        if not f.exists():  # архивът на приключили избори не се променя
            net.download(url, f)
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


def mayor_votes(z):
    """Кмет на община: ({ОИК: община}, {(ОИК, № партия): (партия, кандидат)}, {ОИК: Counter(№ партия: гласове)})."""
    places, cands, votes = {}, {}, {}
    for info in z.infolist():
        parts = name_of(info).split("/")
        if len(parts) < 2 or parts[-2] != "КО" or not parts[-1].endswith(f"{DAY}.txt"):
            continue
        lines = z.read(info).decode("utf-8-sig").splitlines()
        if parts[-1].startswith("local_candidates_"):
            for line in lines:
                f = line.rstrip(";").split(";")
                if len(f) >= 5:
                    places[f[0]] = place(f[1])
                    cands[(f[0], f[2])] = (f[3].strip(), " ".join(f[-1].split()))
        elif parts[-1].startswith("votes_"):
            for line in lines:
                f = line.split(";")
                c = votes.setdefault(f[2], Counter())
                for i in range(3, len(f) - 1, 4):  # група: № партия, общо, хартия, машина
                    if f[i] and f[i + 1].isdigit():
                        c[f[i]] += int(f[i + 1])
    return places, cands, votes


def mayors(conn, path1, path2):
    """Избран кмет на всяка община: над 50% на първия тур, иначе победителят на балотажа."""
    places, cands, r1 = mayor_votes(zipfile.ZipFile(path1))
    _, cands2, r2 = mayor_votes(zipfile.ZipFile(path2)) if Path(path2).exists() else ({}, {}, {})
    cands.update(cands2)
    conn.execute("DELETE FROM mayors")
    n = 0
    for oik, c in r1.items():
        if not c:
            continue
        party, votes = c.most_common(1)[0]
        rnd = 1
        if votes * 2 <= sum(c.values()) and r2.get(oik):
            party, rnd = r2[oik].most_common(1)[0][0], 2
        name = cands.get((oik, party))
        if name and oik in places:
            conn.execute("INSERT OR REPLACE INTO mayors VALUES(?, ?, ?, ?, ?)", (oik, places[oik], name[0], name[1], rnd))
            n += 1
    conn.commit()
    print(f"ЦИК: {n} избрани кметове на общини", file=sys.stderr)
