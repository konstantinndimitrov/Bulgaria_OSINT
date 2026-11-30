"""Национални обществени поръчки от ЦАИС ЕОП и РОП (Агенция по обществени поръчки, data.egov.bg, CC0).

Наборите „Договори и изменения на договори - ГГГГ“ съдържат всички сключени договори, включително под европейските
прагове (TED има само над праговете). Колони: ЕИК на възложителя и изпълнителя, стойност, валута, брой оферти.
Договорите, които вече са от TED, се пропускат, за да не се броят два пъти.
"""
import csv
import re
import sys
from datetime import date, datetime
from pathlib import Path

from . import db, net
from .ted import BGN_PER_EUR, ROLE

ORG_LIST = ("https://data.egov.bg/data?q=%D0%B4%D0%BE%D0%B3%D0%BE%D0%B2%D0%BE%D1%80%D0%B8&org%5B0%5D=502&page={}")
DATASET = "https://data.egov.bg/data/view/{}"
DOWNLOAD = "https://data.egov.bg/resource/download/{}/csv"
# ЦАИС отваря поръчка само по вътрешния си номер (app.eop.bg/today/507883), а отворените данни дават само УНП:
# за тях линк няма, УНП се показва за търсене. РОП дава номера на преписката в регистъра на АОП.
AOP_CASE = "https://www.aop.bg/case2.php?mode=show_case&case_id={}"
TITLE = re.compile(r"Договори и изменения на договори\s*-\s*(\d{4})\s*\(информация от ([^)]+)\)")


def datasets():
    """[(година, източник, id на набора)] от списъка на Агенцията по обществени поръчки."""
    seen, out, page = set(), [], 1
    while True:
        html = net.get(ORG_LIST.format(page))[0].decode("utf-8", "replace")
        ids = [i for i in dict.fromkeys(re.findall(r"data/view/([0-9a-f-]{36})", html)) if i not in seen]
        if not ids:
            break
        for i in ids:
            seen.add(i)
            title = re.search(r"<h2[^>]*>([^<]+)", net.get(DATASET.format(i))[0].decode("utf-8", "replace"))
            m = TITLE.search(title.group(1) if title else "")
            if m:
                out.append((m.group(1), m.group(2).strip(), i))
        page += 1
    return out


def contracts_resource(dataset_id):
    """Ресурсът с договорите (не измененията и не договорите извън закона)."""
    html = net.get(DATASET.format(dataset_id))[0].decode("utf-8", "replace")
    for rid in dict.fromkeys(re.findall(r"resourceView/([0-9a-f-]{36})", html)):
        import urllib.request
        req = urllib.request.Request(DOWNLOAD.format(rid), method="HEAD", headers=net.UA)
        name = urllib.request.urlopen(req, timeout=60).headers.get("Content-Disposition", "")
        if "contracts" in name and "annexes" not in name and "excl" not in name:
            return rid
    return None


def download(dest="data/eop"):
    for year, src, ds in datasets():
        rid = contracts_resource(ds)
        if not rid:
            continue
        f = Path(dest) / f"contracts{year}-{'eop' if 'ЦАИС' in src else 'rop'}.csv"
        if not f.exists() or year >= str(date.today().year - 1):  # текущата и миналата година се обновяват
            net.download(DOWNLOAD.format(rid), f)
            print("ЦАИС/РОП", year, src, f.name, file=sys.stderr)


def clean(v):
    return (v or "").strip().strip('"').strip()


def eik(v):
    v = clean(v)
    return "c:" + v if v.isdigit() and len(v) in (9, 13) else None


def iso(s):
    try:
        return datetime.strptime(clean(s), "%d/%m/%Y").date().isoformat()
    except ValueError:
        return None


def ted_index(conn):
    """(възложител, изпълнител) -> [(дата, стойност)] от TED, за пропускане на дублираните договори."""
    idx = {}
    for r in conn.execute("SELECT buyer_id, winner_id, date, value FROM contracts WHERE id NOT LIKE 'eop:%'"):
        idx.setdefault((r[0], r[1]), []).append((r[2] or "", r[3] or 0))
    return idx


def duplicate(idx, buyer, winner, d, value):
    for td, tv in idx.get((buyer, winner), []):
        if d and td and abs((date.fromisoformat(d) - date.fromisoformat(td)).days) <= 90 \
                and (not value or not tv or abs(value - tv) <= 0.05 * max(value, tv)):
            return True
    return False


def field(row, *names):
    """ЦАИС и РОП именуват колоните различно („Дата на договор“ / „ДОГОВОР ДАТА“, „Уникален номер“ / „УНП“)."""
    for n in names:
        v = row.get(n.lower())
        if v not in (None, ""):
            return clean(v)
    return ""


def import_csv(conn, path, source):
    idx, n, dup = ted_index(conn), 0, 0
    with open(path, encoding="utf-8-sig", newline="") as f:
        for i, raw in enumerate(csv.DictReader(f)):
            row = {(k or "").strip().lower(): v for k, v in raw.items()}
            buyer, winner = eik(field(row, "ЕИК на възложителя")), eik(field(row, "ЕИК на изпълнителя"))
            wname = field(row, "Изпълнител")
            if not winner and not wname:
                continue
            winner = winner or f"f:{db.norm(wname)}"
            try:
                value = float(field(row, "Стойност при сключване").replace(",", "."))
            except ValueError:
                value = None
            if value and field(row, "Валута") == "BGN":
                value /= BGN_PER_EUR
            d = iso(field(row, "Дата на договор", "Договор дата")) or iso(field(row, "Публикуван на"))
            if duplicate(idx, buyer, winner, d, value):
                dup += 1
                continue
            bids = field(row, "Брой оферти")
            unique = field(row, "Уникален номер на поръчката", "УНП")
            case = field(row, "ID на поръчката")  # само в РОП: номер на преписката в регистъра на АОП
            # един документ може да съдържа договори по няколко обособени позиции: ключът е файл + ред
            c = dict(id=f"eop:{Path(path).stem}:{i}", notice=unique, buyer_id=buyer, buyer_name=field(row, "Възложител"),
                     winner_id=winner, winner_name=wname, value=value, currency="EUR", date=d,
                     procedure=field(row, "Обект на поръчката", "Обект"), bids=int(bids) if bids.isdigit() else None,
                     cpv=None, title=field(row, "Предмет на договора", "Предмет на поръчката"),
                     url=AOP_CASE.format(case) if case.isdigit() else None)
            conn.execute("INSERT OR REPLACE INTO contracts VALUES(:id, :notice, :buyer_id, :buyer_name, :winner_id, "
                         ":winner_name, :value, :currency, :date, :procedure, :bids, :cpv, :title, :url)", c)
            src = f"{source} {unique}"
            db.upsert_entity(conn, winner, "company", wname or winner, src)
            if buyer:
                db.upsert_entity(conn, buyer, "company", c["buyer_name"] or buyer, src)
                conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'възложител', '', ?)", (buyer, source))
                conn.execute("""INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note)
                                VALUES(?, ?, ?, ?, NULL, ?, NULL, ?)""",
                             (winner, buyer, ROLE, d or "", src, f"{value or 0:,.0f} EUR; оферти: {bids or '?'}"))
            n += 1
    conn.commit()
    return n, dup


def run(conn, dest="data/eop"):
    conn.execute("DELETE FROM contracts WHERE id LIKE 'eop:%'")
    for f in sorted(Path(dest).glob("contracts*.csv")):
        source = "ЦАИС ЕОП" if f.stem.endswith("eop") else "РОП"
        n, dup = import_csv(conn, f, source)
        print(f"{f.name}: {n} договора, {dup} пропуснати като дубликати на TED", file=sys.stderr)
    db.set_meta(conn, "eop_last", date.today().isoformat())
    conn.commit()
