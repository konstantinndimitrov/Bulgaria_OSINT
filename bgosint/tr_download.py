"""Сваляне на дневните файлове на Търговския регистър от data.egov.bg (набор 'Търговски регистър', CC0).

Ресурсите са подредени от най-новия към най-стария, по 10 на страница; датата е в заглавието
(„Търговски регистър 14.11.2026“). Наборът започва от 01.01.2021.
Първо се съставя списъкът, после файловете се свалят паралелно (по подразбиране 4 връзки).
"""
import json
import re
import sys
import threading
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import date, timedelta
from pathlib import Path

from . import net
from .ingest_tr import day_from_digits, is_xml

DATASET = "https://data.egov.bg/organisation/dataset/2df0c2af-e769-4397-be33-fcbe269806f3"
DOWNLOAD = "https://data.egov.bg/resource/download/{}/xml"
ITEM = re.compile(r"resourceView/([0-9a-f-]{36})[^\"]*\">.*?class=\"version\">([^<]*)<", re.S)


def is_quarter_archive(title):
    """„Търговски регистър 2020-10-12 г.“ = архив за тримесечие (10-12.2020). Архивите 2008-2020 на портала
    връщат HTML вместо ZIP (има подаден сигнал на data.egov.bg), затова не ги сваляме."""
    return bool(re.search(r"\d{4}-\d{2}-\d{2}", title))


def title_day(title):
    """„Търговски регистър 23.08.2023г.“ или „20210105“ -> ISO дата."""
    if is_quarter_archive(title):
        return ""
    m = re.search(r"(\d{2})\.(\d{2})\.(\d{4})", title)
    if m:
        return f"{m.group(3)}-{m.group(2)}-{m.group(1)}"
    m = re.search(r"\d{8}", title)
    return day_from_digits(m.group(0)) if m else ""


def listing(page):
    """([(id, ISO дата), ...], брой ресурси на страницата). Архивите по тримесечия се пропускат."""
    html = net.get(f"{DATASET}?rpage={page}")[0].decode("utf-8", "replace")
    found, out = ITEM.findall(html), []
    for rid, title in found:
        day = title_day(title)
        if day and rid not in (r for r, _ in out):
            out.append((rid, day))
    return out, len(found)


def plan(since):
    """Всички дневни ресурси с дата >= since. Минава през всички страници: списъкът не е строго подреден
    (между дневните файлове има архиви по тримесечия)."""
    items, page = {}, 1
    while True:
        rows, n = listing(page)
        if not n:
            break
        for rid, day in rows:
            if day >= since:
                items.setdefault(day, rid)  # при повтаряща се дата пазим първия (най-новия) ресурс
        page += 1
    return sorted(((rid, day) for day, rid in items.items()), key=lambda x: x[1], reverse=True)


def run(dest="data/tr", days=30, since=None, workers=4):
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    index_path = dest / "index.json"
    index = json.loads(index_path.read_text("utf-8")) if index_path.exists() else {}
    since = since or (date.today() - timedelta(days=days)).isoformat()
    for f in dest.glob("*.xml"):  # повредени от предишно сваляне (HTML вместо XML): изтриваме, за да се свалят наново
        if not is_xml(f):
            print("повреден файл, ще се свали отново:", f.name, file=sys.stderr)
            f.unlink()
    todo = [(rid, day) for rid, day in plan(since) if not (dest / f"{day.replace('-', '')}.xml").exists()]
    print(f"ТР: {len(todo)} файла за сваляне от {since}, {workers} паралелни връзки", file=sys.stderr)
    lock, done, failed = threading.Lock(), 0, []

    def fetch(rid, day):
        f = dest / f"{day.replace('-', '')}.xml"
        net.download(DOWNLOAD.format(rid), f)
        if not is_xml(f):
            f.unlink()
            raise ValueError("сървърът върна HTML вместо XML")
        return rid, day

    with ThreadPoolExecutor(workers) as pool:
        futures = {pool.submit(fetch, rid, day): (rid, day) for rid, day in todo}
        for f in as_completed(futures):
            rid, day = futures[f]
            try:
                f.result()
            except Exception as ex:  # един неуспешен файл не спира останалите; ще се опита при следващо пускане
                failed.append(day)
                print(f"НЕУСПЕШНО {day}: {ex}", file=sys.stderr)
                continue
            with lock:
                index[rid] = day
                index_path.write_text(json.dumps(index, indent=0), "utf-8")
                done += 1
            print(f"свален {day}  ({done}/{len(todo)})", file=sys.stderr)
    # дни, които порталът не дава: импортът продължава без тях, а пропуските се показват на страница „Източници“
    (dest / "missing.json").write_text(json.dumps(sorted(failed)), "utf-8")
    print(f"ТР: свалени {done} файла в {dest}"
          + (f"; липсват {len(failed)} дни (порталът връща HTML): {', '.join(sorted(failed))}" if failed else ""),
          file=sys.stderr)
