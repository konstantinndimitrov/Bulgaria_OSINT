"""Карта: населено място от адреса на фирмата + координати от GeoNames (CC BY 4.0, geonames.org)."""
import io
import re
import sys
import zipfile
from pathlib import Path

from . import db, net

URL = "https://download.geonames.org/export/dump/BG.zip"
SETTLEMENT = re.compile(r"(?:гр\.|с\.|град|село|Населено място:\s*(?:гр\.|с\.)?)\s*([А-Яа-яЁё][А-Яа-яЁё\- ]{1,40}?)(?=\s*(?:,|$|п\.к|\d|ул\.|бул\.|ж\.к|кв\.|област|община))",
                        re.I)


def settlement(address):
    if not address:
        return None
    address = re.sub(r"\(.*?\)", "", address)  # „София (столица)“
    m = SETTLEMENT.search(address)
    if m:
        return db.norm(m.group(1))
    first = db.norm(address.split(",")[0])  # адрес от ТР без „гр.“: „София, ул. …“
    return first if first and len(first.split()) <= 3 and not any(ch.isdigit() for ch in first) else None


def download(dest="data/geo"):
    net.download(URL, Path(dest) / "BG.zip")


def load(conn, path="data/geo/BG.zip"):
    """Населените места (клас P) с кирилско име; при еднакви имена печели по-голямото по население."""
    best = {}
    with zipfile.ZipFile(path) as z, z.open("BG.txt") as f:
        for line in io.TextIOWrapper(f, encoding="utf-8"):
            c = line.rstrip("\n").split("\t")
            if len(c) < 15 or c[6] != "P":
                continue
            names = [n for n in c[3].split(",") if any("а" <= ch <= "я" for ch in n.lower())] + [c[1]]
            pop = int(c[14] or 0)
            for n in names:
                k = db.norm(re.sub(r"^(гр\.|с\.)\s*", "", n))
                if k and (k not in best or pop > best[k][3]):
                    best[k] = (n, float(c[4]), float(c[5]), pop)
    conn.execute("DELETE FROM places")
    conn.executemany("INSERT INTO places VALUES(?, ?, ?, ?)", [(k, v[0], v[1], v[2]) for k, v in best.items()])
    conn.commit()
    print(f"населени места: {len(best)}", file=sys.stderr)


def assign(conn):
    """Населено място за всяка фирма с адрес (за картата)."""
    conn.execute("DELETE FROM company_place")
    known = {r[0] for r in conn.execute("SELECT name_norm FROM places")}
    rows = []
    for r in conn.execute("SELECT id, address FROM entities WHERE kind='company' AND address IS NOT NULL"):
        s = settlement(r[1])
        if s in known:
            rows.append((r[0], s))
    conn.executemany("INSERT INTO company_place VALUES(?, ?)", rows)
    conn.commit()
