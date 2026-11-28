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
from .ingest_tr import day_from_digits

DATASET = "https://data.egov.bg/organisation/dataset/2df0c2af-e769-4397-be33-fcbe269806f3"
DOWNLOAD = "https://data.egov.bg/resource/download/{}/xml"
ITEM = re.compile(r"resourceView/([0-9a-f-]{36})[^\"]*\">.*?class=\"version\">([^<]*)<", re.S)


def title_day(title):
    """„Търговски регистър 23.08.2023г.“ или „20210105“ -> ISO дата."""
    m = re.search(r"(\d{2})\.(\d{2})\.(\d{4})", title)
    if m:
        return f"{m.group(3)}-{m.group(2)}-{m.group(1)}"
    m = re.search(r"\d{8}", title)
    return day_from_digits(m.group(0)) if m else ""


def listing(page):
    """[(id, ISO дата), ...] за една страница от списъка."""
    html = net.get(f"{DATASET}?rpage={page}")[0].decode("utf-8", "replace")
    out = []
    for rid, title in ITEM.findall(html):
        day = title_day(title)
        if day and rid not in (r for r, _ in out):
            out.append((rid, day))
    return out


def plan(since):
    """Всички ресурси с дата >= since, от най-новия към най-стария."""
    items, page = [], 1
    while True:
        rows = listing(page)
        if not rows:
            break
        items += [r for r in rows if r[1] >= since]
        if min(d for _, d in rows) < since:
            break
        page += 1
    return items


def run(dest="data/tr", days=30, since=None, workers=4):
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    index_path = dest / "index.json"
    index = json.loads(index_path.read_text("utf-8")) if index_path.exists() else {}
    since = since or (date.today() - timedelta(days=days)).isoformat()
    todo = [(rid, day) for rid, day in plan(since) if not (dest / f"{day.replace('-', '')}.xml").exists()]
    print(f"ТР: {len(todo)} файла за сваляне от {since}, {workers} паралелни връзки", file=sys.stderr)
    lock, done, failed = threading.Lock(), 0, []

    def fetch(rid, day):
        net.download(DOWNLOAD.format(rid), dest / f"{day.replace('-', '')}.xml")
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
    print(f"ТР: свалени {done} файла в {dest}" + (f"; неуспешни {len(failed)}: пуснете командата отново" if failed else ""),
          file=sys.stderr)
    if failed:
        raise SystemExit("Някои файлове не се свалиха; импортът е спрян, за да не се внесе история с дупки.")
