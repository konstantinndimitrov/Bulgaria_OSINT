"""Земеделски субсидии от ДФ „Земеделие“: публичната справка „Данни за изплатени субсидии за финансова година“
(seu.dfz.bg, публикуване на бенефициентите по чл. 98 от Регламент (ЕС) 2021/2116).

Справката е без ЕИК: фирма се свързва с ТР само при еднозначно име (като при TED). Физическите лица не се внасят.
Сумите (ЕФГЗ + ЕЗФРСР + национално доплащане) влизат в `eu_projects` като обществени пари за бенефициента.
"""
import csv
import http.cookiejar
import io
import json
import re
import sys
import urllib.parse
import urllib.request
from datetime import date
from pathlib import Path

from . import db, net
from .ted import BGN_PER_EUR, company_index

BASE = "https://seu.dfz.bg/seu/"
PAGE = "8110"
URL = BASE + f"f?p=727:{PAGE}"


def _field(page, name):
    m = re.search(rf'id="{name}"[^>]*value="([^"]*)"|value="([^"]*)"[^>]*id="{name}"', page)
    return next(x for x in m.groups() if x is not None)


def fetch_csv(year, oblast):
    """Справката е Oracle APEX: попълва се формата (година, област), после се сваля CSV от същата сесия."""
    op = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
    op.addheaders = list(net.UA.items())
    page = op.open(URL + ":::NO:::", timeout=120).read().decode("utf-8")
    items = {"P8110_FORYEAR": str(year), "P8110_BENEFICIENT_NAME": "", "P8110_OBLAST": oblast, "P8110_OBSHTINA": "",
             "P8110_PCODE": "", "P8110_AMOUNT_FTYPE": "", "P8110_AMOUNT_FILTER": "", "P8110_AMOUNT_FUND": ""}
    submit = [{"n": k, "v": v} for k, v in items.items()]
    submit.append({"n": "P8110_ADRES_DETAILS", "v": "",
                   "ck": re.search(r'data-for="P8110_ADRES_DETAILS" value="([^"]*)"', page).group(1)})
    instance = _field(page, "pInstance")
    body = {"p_flow_id": "727", "p_flow_step_id": PAGE, "p_instance": instance,
            "p_page_submission_id": _field(page, "pPageSubmissionId"), "p_request": "GO", "p_reload_on_submit": "S",
            "p_json": json.dumps({"salt": _field(page, "pSalt"), "pageItems": {
                "itemsToSubmit": submit, "protected": _field(page, "pPageItemsProtected"), "rowVersion": ""}})}
    op.open(BASE + "wwv_flow.accept", urllib.parse.urlencode(body).encode(), timeout=120).read()
    return op.open(URL + f":{instance}:CSV::::", timeout=600).read()


def oblasts():
    page = urllib.request.urlopen(urllib.request.Request(URL + ":::NO:::", headers=net.UA), timeout=120).read().decode()
    sel = re.search(r'<select[^>]*id="P8110_OBLAST".*?</select>', page, re.S).group(0)
    years = re.search(r'<select[^>]*id="P8110_FORYEAR".*?</select>', page, re.S).group(0)
    unesc = lambda s: re.sub(r"&#x([0-9A-Fa-f]+);", lambda m: chr(int(m.group(1), 16)), s)  # noqa: E731
    return ([unesc(v) for v in re.findall(r'<option value="([^"]+)"', sel)],
            [int(v) for v in re.findall(r'<option value="(\d{4})"', years)])


def download(dest="data/dfz"):
    regions, years = oblasts()
    for year in years:
        for oblast in regions:
            p = Path(dest) / f"{year}-{oblast}.csv"
            if p.exists() and year < max(years):  # приключилите години не се променят
                continue
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(fetch_csv(year, oblast))
            print("ДФЗ", year, oblast, file=sys.stderr)
            net.pause(1)


def money(s):
    try:
        return float(s)
    except (TypeError, ValueError):
        return None


def import_csv(conn, path, year, idx=None):
    """Внася само общите редове (по един на бенефициент; „Код“ е „-“)."""
    idx = company_index(conn) if idx is None else idx
    raw = Path(path).read_bytes()
    text = raw.decode("utf-8-sig") if raw[:3] == b"\xef\xbb\xbf" else raw.decode("cp1251")
    r = csv.reader(io.StringIO(text), delimiter=";")
    head = next(r, None)
    n = 0
    for row in r:
        if len(row) < len(head or []) or row[5] != "-" or row[1] not in ("-", ""):
            continue  # ред по интервенция или физическо лице (има фамилия)
        name, total = row[0].strip(), money(row[-1])
        if not name or not total:
            continue
        bid = idx.get(db.core_name(name)) or f"f:{db.norm(name)}"
        conn.execute("INSERT OR REPLACE INTO eu_projects VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)", (
            f"dfz:{year}:{db.norm(name)}:{db.norm(row[4])}", None, f"Земеделски субсидии за {year} г. ({row[4]})",
            bid, name, f"{year - 1}-10-16", f"{year}-10-15", None, total / BGN_PER_EUR, "EUR", "ЕФГЗ/ЕЗФРСР",
            "Земеделски субсидии (ДФ „Земеделие“)", str(year), "ДФ „Земеделие“", URL))
        db.upsert_entity(conn, bid, "company", name, f"ДФ „Земеделие“ {year}")
        n += 1
    conn.commit()
    return n


def run(conn, dest="data/dfz"):
    idx = company_index(conn)
    for p in sorted(Path(dest).glob("*.csv")):
        year = int(p.stem.split("-")[0])
        print(f"ДФЗ {p.stem}: {import_csv(conn, p, year, idx)} бенефициента", file=sys.stderr)
    db.set_meta(conn, "subsidies_last", date.today().isoformat())
    conn.commit()
