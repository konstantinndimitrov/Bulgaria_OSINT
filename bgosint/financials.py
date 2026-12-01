"""Годишен финансов отчет на ЕДНА фирма от портала на Агенцията по вписванията, само при поискване.

Няма масови отворени данни за отчетите: в ТР те са отделни документи по фирма (често сканирани PDF).
Порталът ги показва публично в „Обявени актове“ (поле 10019B) с връзка за изтегляне без вход.
Приходите и броят служители се извличат автоматично от текста (или OCR) и са ориентир, не факт:
до всяка стойност пазим реда от документа и връзката към него, за да се провери на място.
"""
import re
from datetime import date

from . import net, ocr, tr_portal

DOC = "https://portal.registryagency.bg/CR/api/Documents/{}"
FIELD = "10019B"                 # „Годишен финансов отчет“ в обявените актове
BGN = 1.95583
MAX_DOCS = 3                     # документи от последната година (баланс, ОПР, приложение…)
MAX_OCR_PAGES = 12               # сканиран отчет: само първите страници (баланс и ОПР са в началото)
SKIP = ("одитор", "консолид", "декларация по чл. 100н")

NUM = r"\d{1,3}(?:[  .]\d{3})+(?:,\d+)?(?!\d)|\d+(?:,\d+)?"
TOTAL_INCOME = re.compile(r"общо\s+приходи\b", re.I)
NET_SALES = re.compile(r"нетни\s+приходи\s+от\s+продажби", re.I)
STAFF_COSTS = re.compile(r"разходи\s+за\s+персо-?\s*нала|разходи\s+за\s+възнаграждения", re.I)
STAFF = [re.compile(p, re.I) for p in (
    r"(?:средно)?списъч\w*\s+(?:брой|численост)[^\n\d]{0,80}?(\d{1,5})\b",
    r"(?:брой|численост)\s+(?:на\s+)?(?:наетия\s+|заетия\s+)?(?:персонала?|служителите|работниците|наетите\s+лица|заетите)[^\n\d]{0,60}?(\d{1,5})\b",
    r"(\d{1,5})\s+(?:души|служители|работници|наети\s+лица)\b",
)]
NO_ACTIVITY = re.compile(r"чл\.?\s*38,?\s*ал\.?\s*9|не\s+(?:е\s+)?(?:осъществявал|извършвал|развивал)\w*\s+(?:търговска\s+)?дейност", re.I)


def statements(data):
    """Документите на годишните отчети: [{year, title, token, announced}], най-новите първи."""
    out = []
    for s in (data or {}).get("sections", []):
        for sd in s.get("subDeeds", []):
            for g in sd.get("groups", []):
                for f in g.get("fields", []):
                    if f.get("fieldIdent") != FIELD:
                        continue
                    for blk in re.findall(r"<p class='field-text'>(.*?)</p>", f.get("htmlData") or "", re.S):
                        m = re.search(r"href='DocumentAccess/([^']+)'.*?</i>(.*?)</a>", blk, re.S)
                        if not m:
                            continue
                        title = re.sub(r"\s+", " ", re.sub(r"<[^>]+>", " ", m.group(2))).strip()
                        ann = re.search(r"обявяване:\s*(\d\d)\.(\d\d)\.(\d{4})", blk)
                        announced = f"{ann.group(3)}-{ann.group(2)}-{ann.group(1)}" if ann else ""
                        y = re.search(r"Година:\s*(\d{4})", blk) or re.search(r"(20\d\d)\s*г", title)
                        year = y.group(1) if y else (str(int(announced[:4]) - 1) if announced else "")
                        out.append(dict(year=year, title=title, token=m.group(1), announced=announced))
    return sorted(out, key=lambda d: (d["year"], d["announced"]), reverse=True)


def latest(docs):
    """Документите от последната година, без одиторски доклади и консолидирани отчети."""
    docs = [d for d in docs if d["year"] and not any(w in d["title"].lower() for w in SKIP)]
    return [d for d in docs if d["year"] == docs[0]["year"]][:MAX_DOCS] if docs else []


def number(s):
    s = s.replace(" ", " ").strip()
    if re.fullmatch(r"\d{1,3}(?:\.\d{3})+", s):          # 1.234.567
        s = s.replace(".", "")
    return float(s.replace(" ", "").replace(",", "."))


def after(t, m, skip_sum=False):
    """Първото число след етикета: на същия ред, или на следващия (табличните формуляри след OCR).
    В съкратените формуляри сумата е след „1+2“ (номерата на редовете, не стойности)."""
    rest = t[m.end():m.end() + 160]
    if skip_sum:
        k = re.search(r"(?<!\d)1\s*\+\s*2(?!\d)", rest)
        if k and k.start() < 80:
            rest = rest[k.end():]
    lines = rest.split("\n")
    for ln in lines[:2]:
        n = re.search(NUM, ln)
        if n and not re.fullmatch(r"(19|20)\d\d", n.group(0)):
            return number(n.group(0))
    return None


def units(text):
    """(множител, валута): „хил.“ се посочва в заглавката на формуляра; без нея мерната единица е неизвестна."""
    low = text.lower()
    euro = bool(re.search(r"\b(?:в|във)\s+(?:хил\.?\s*)?(?:евро|eur)\b|\(евро\)|хил\.?\s*(?:евро|eur)", low))
    if re.search(r"хил\.?\s*(?:лв|лева|евро|eur|bgn)", low):
        return 1000, euro
    if re.search(r"\(\s*(?:лв|лева|евро)\.?\s*\)|\bв\s+(?:лв|лева|евро)\b", low):
        return 1, euro
    return None, euro


def parse(text):
    """{revenue, revenue_eur, staff_costs, employees, no_activity, evidence} от текста на отчета.

    revenue и staff_costs са числата, както са в документа; revenue_eur е само когато мерната единица е ясна.
    """
    t = text.replace(" ", " ")
    mult, euro = units(t)
    out = dict(revenue=None, revenue_eur=None, staff_costs=None, employees=None,
               no_activity=bool(NO_ACTIVITY.search(t)), unit=("хил. " if mult == 1000 else "" if mult else "? ")
               + ("евро" if euro else "лв."), evidence=[])
    for rx, skip in ((TOTAL_INCOME, True), (NET_SALES, False)):
        m = next((m for m in rx.finditer(t) if after(t, m, skip) is not None), None)
        if m:
            out["revenue"] = after(t, m, skip)
            out["evidence"].append(line_of(t, m.start()))
            if mult:
                v = out["revenue"] * mult
                out["revenue_eur"] = round(v if euro else v / BGN, 2)
            break
    m = STAFF_COSTS.search(t)
    if m:
        out["staff_costs"] = after(t, m)
        out["evidence"].append(line_of(t, m.start()))
    for p in STAFF:
        m = p.search(t)
        if m and not re.fullmatch(r"(19|20)\d\d", m.group(1)):
            out["employees"] = int(m.group(1))
            out["evidence"].append(line_of(t, m.start()))
            break
    if out["no_activity"]:
        out["evidence"].append(line_of(t, NO_ACTIVITY.search(t).start()))
    return out


def line_of(t, i):
    a, b = t.rfind("\n", 0, i) + 1, t.find("\n", i)
    return re.sub(r"\s+", " ", t[a:b if b > 0 else None]).strip()[:200]


def download(token):
    body, headers = net.get(DOC.format(token), timeout=120)
    m = re.search(r'filename="?([^";]+)', headers.get("Content-Disposition") or "")
    return (m.group(1) if m else "doc.pdf"), body


def fetch(conn, uic):
    """Сваля последния годишен отчет на фирмата и записва извлечените стойности. None, ако няма отчет."""
    data = tr_portal.fetch(uic)
    docs = latest(statements(data))
    if not docs:
        return None
    texts, notes = [], []
    for d in docs:
        name, body = download(d["token"])
        text, note = ocr.extract(name, body, max_ocr=MAX_OCR_PAGES, psm="6")  # 6: таблица като един блок
        texts.append(text)
        if note:
            notes.append(f"{d['title']}: {note}")
    r = parse("\n".join(texts))
    store(conn, "c:" + uic, docs[0]["year"], r, docs, "; ".join(notes))
    return r


def store(conn, cid, year, r, docs, note=""):
    conn.execute("""INSERT OR REPLACE INTO financials(company_id, year, revenue, unit, revenue_eur, staff_costs, employees,
                    no_activity, evidence, docs, note, fetched) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
                 (cid, year, r["revenue"], r["unit"], r["revenue_eur"], r["staff_costs"], r["employees"],
                  int(r["no_activity"]), "\n".join(r["evidence"]),
                  "\n".join(f"{d['title']}\t{d['token']}" for d in docs), note, date.today().isoformat()))
    conn.commit()


def rows(conn, cid):
    out = []
    for r in conn.execute("SELECT * FROM financials WHERE company_id = ? ORDER BY year DESC", (cid,)):
        d = dict(r)
        d["links"] = [dict(title=t, url=DOC.format(k)) for t, _, k in
                      (line.partition("\t") for line in (r["docs"] or "").splitlines())]
        out.append(d)
    return out

