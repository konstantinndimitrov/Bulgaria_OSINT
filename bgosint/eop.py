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
# ЦАИС отваря поръчка само по вътрешния си номер (app.eop.bg/today/507883), а наборите в data.egov.bg дават само УНП.
# Вътрешният номер (tenderId) е в дневните отворени данни на ЦАИС (storage.eop.bg, CC BY 4.0): от тях се пази
# таблицата УНП -> номер. РОП дава номера на преписката в регистъра на АОП.
AOP_CASE = "https://www.aop.bg/case2.php?mode=show_case&case_id={}"
CAIS_TENDER = "https://app.eop.bg/today/{}"
CAIS_DAY = "https://storage.eop.bg/open-data-{}/"
CAIS_START = date(2020, 6, 14)  # от тази дата ЦАИС е задължителна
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
                     procedure=None, bids=int(bids) if bids.isdigit() else None,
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


def cais_day(day, tries=3):
    """{таблица: редове} за един ден; [] ако денят не е публикуван; None, ако сървърът не отговаря и след опитите."""
    import time
    for attempt in range(tries):
        try:
            return _cais_day(day)
        except Exception as ex:  # таймаут или прекъсната връзка: нов опит след пауза
            err = ex
            time.sleep(5 + 20 * attempt)
    print(f"ЦАИС {day}: {err}", file=sys.stderr)
    return None


def _cais_day(day):
    import json
    import urllib.parse
    import urllib.error
    try:
        listing = net.get(CAIS_DAY.format(day), timeout=60)[0].decode("utf-8", "replace")
    except urllib.error.HTTPError:  # 403/404: за този ден няма данни
        return []
    out = {"tenders": [], "contracts": [], "annexes": [], "notices": []}
    for key in re.findall(r"<Key>([^<]+)</Key>", listing):
        kind = next((k for w, k in (("анекси", "annexes"), ("договори", "contracts"), ("поръчки", "notices")) if w in key), None)
        if not kind:  # обявленията по OCDS повтарят същото
            continue
        body = net.get(CAIS_DAY.format(day) + urllib.parse.quote(key), timeout=120)[0]
        for r in json.loads(body.decode("utf-8-sig") or "[]"):
            unp = r.get("uniqueProcurementNumber")
            if not unp:
                continue
            if r.get("tenderId") and kind != "annexes":
                out["tenders"].append((unp, int(r["tenderId"])))
            if kind == "contracts" and r.get("contractNumber"):
                out["contracts"].append((unp, r.get("lotIdentifier") or "", r["contractNumber"], r.get("supplierRegisterNumber") or "",
                                         r.get("buyerRegistryNumber"), r.get("buyerType"), r.get("procedureType"), r.get("legalBasis"),
                                         _eur(r.get("estimatedValue"), r.get("currency")),
                                         _eur(r.get("contractValue"), r.get("contractCurrency") or r.get("currency")), r.get("offersCount"),
                                         r.get("disqualifiedOffersCount"), r.get("subcontractorRegistryNumber"),
                                         int(r.get("isEuFunded") == "Да"), r.get("directAwardJustification") or None,
                                         _day(r.get("contractDate"))))
            elif kind == "annexes":
                cur = r.get("contractCurrency")
                out["annexes"].append((unp, r.get("contractNumber") or "", _eur(r.get("lastContractValue"), cur),
                                       _eur(r.get("currentContractValue"), cur), (r.get("publicationDate") or "")[:10]))
            elif kind == "notices":
                out["notices"].append((unp, (r.get("publicationDate") or "")[:10], (r.get("submissionDeadline") or "")[:10] or None,
                                       int(r.get("isCancelled") == "Да"), r.get("changeNoticeCount")))
    return out


def _num(s):
    """„127000,00“ -> 127000.0"""
    try:
        return float(str(s).replace(" ", "").replace(",", ".")) if s not in (None, "") else None
    except ValueError:
        return None


def _eur(s, currency):
    v = _num(s)
    return v / BGN_PER_EUR if v is not None and currency == "BGN" else v


def _day(s):
    """„02.11.2026“ -> „2026-11-02“"""
    m = re.fullmatch(r"(\d\d)\.(\d\d)\.(\d{4})", s or "")
    return f"{m[3]}-{m[2]}-{m[1]}" if m else None


def _store(conn, data):
    if not data:  # [] – денят не е публикуван
        return
    conn.executemany("INSERT OR REPLACE INTO cais_tenders VALUES(?, ?)", data["tenders"])
    conn.executemany("INSERT OR REPLACE INTO cais_contracts VALUES(" + ",".join("?" * 16) + ")", data["contracts"])
    conn.executemany("INSERT OR REPLACE INTO cais_annexes VALUES(?, ?, ?, ?, ?)", data["annexes"])
    # обявлението за поръчка идва преди договора; по-късни промени не трябва да изтрият срока
    conn.executemany("""INSERT INTO cais_notices VALUES(?, ?, ?, ?, ?) ON CONFLICT(unp) DO UPDATE SET
                        deadline = coalesce(excluded.deadline, deadline), cancelled = max(cancelled, excluded.cancelled),
                        changes = coalesce(excluded.changes, changes)""", data["notices"])


def set_procedures(conn):
    """Видът процедура (открита, пряко договаряне...) от отворените данни на ЦАИС по УНП."""
    return conn.execute("""UPDATE contracts SET procedure = (SELECT procedure FROM cais_contracts k WHERE k.unp = contracts.notice
                           AND k.procedure IS NOT NULL LIMIT 1)
                           WHERE id LIKE 'eop:%' AND notice IN (SELECT unp FROM cais_contracts)""").rowcount


def cais_links(conn, workers=4):
    """Попълва УНП -> номер от последния обработен ден до днес и слага линковете към ЦАИС на договорите."""
    from concurrent.futures import ThreadPoolExecutor
    from datetime import timedelta
    last = db.get_meta(conn).get("cais_day")
    start = date.fromisoformat(last) + timedelta(days=1) if last else CAIS_START
    days = [(start + timedelta(days=i)).isoformat() for i in range((date.today() - start).days + 1)]
    failed = []
    with ThreadPoolExecutor(workers) as pool:
        for i, (day, pairs) in enumerate(zip(days, pool.map(cais_day, days))):
            if pairs is None:
                failed.append(day)
                continue
            _store(conn, pairs)
            if i % 100 == 0:
                db.set_meta(conn, "cais_day", day)
                conn.commit()
                print(f"ЦАИС номера: {day}", file=sys.stderr)
    missing = []
    for day in failed:  # още един опит накрая; пропуснатите се изброяват
        pairs = cais_day(day)
        if pairs is None:
            missing.append(day)
        else:
            _store(conn, pairs)
    if missing:
        print(f"ЦАИС: пропуснати дни (сървърът не отговаря): {', '.join(missing)}", file=sys.stderr)
    if days:
        db.set_meta(conn, "cais_day", days[-1])
    n = conn.execute(f"""UPDATE contracts SET url = '{CAIS_TENDER.format("")}' || (SELECT tender_id FROM cais_tenders t WHERE t.unp = contracts.notice)
                         WHERE id LIKE 'eop:%' AND url IS NULL AND notice IN (SELECT unp FROM cais_tenders)""").rowcount
    set_procedures(conn)
    conn.commit()
    print(f"ЦАИС: {conn.execute('SELECT count(*) FROM cais_tenders').fetchone()[0]} номера, {n} нови линка", file=sys.stderr)
