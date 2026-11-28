"""Сваляне на дневните файлове на Търговския регистър от data.egov.bg (набор 'Търговски регистър', CC0).

Ресурсите са подредени от най-новия към най-стария, по 10 на страница. Наборът започва от 01.01.2021.
"""
import json
import re
import sys
from datetime import date, timedelta
from pathlib import Path

from . import net
from .ingest_tr import day_from_digits

DATASET = "https://data.egov.bg/organisation/dataset/2df0c2af-e769-4397-be33-fcbe269806f3"
DOWNLOAD = "https://data.egov.bg/resource/download/{}/xml"


def resource_ids(page):
    html = net.get(f"{DATASET}?rpage={page}")[0].decode("utf-8", "replace")
    ids = []
    for m in re.finditer(r"resourceView/([0-9a-f-]{36})", html):
        if m.group(1) not in ids:
            ids.append(m.group(1))
    return ids


def run(dest="data/tr", days=30, since=None):
    dest = Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    index_path = dest / "index.json"
    index = json.loads(index_path.read_text("utf-8")) if index_path.exists() else {}
    since = since or (date.today() - timedelta(days=days)).isoformat()
    page, got = 1, 0
    while True:
        ids = resource_ids(page)
        if not ids:
            break
        oldest_on_page = None
        for rid in ids:
            if rid in index:
                oldest_on_page = index[rid]
                continue
            tmp = dest / f"{rid}.xml"
            headers = net.download(DOWNLOAD.format(rid), tmp)
            m = re.search(r"(\d{8})", headers.get("Content-Disposition", ""))
            day = day_from_digits(m.group(1)) if m else ""
            if not day:
                tmp.unlink()
                print("пропуснат ресурс без дата в името:", rid, file=sys.stderr)
                continue
            if day < since:
                tmp.unlink()
                oldest_on_page = day
                break
            tmp.replace(dest / f"{day.replace('-', '')}.xml")
            index[rid] = day
            index_path.write_text(json.dumps(index, indent=0), "utf-8")
            got += 1
            oldest_on_page = day
            print("свален", day, file=sys.stderr)
            net.pause()
        if oldest_on_page and oldest_on_page < since:
            break
        page += 1
    print(f"ТР: свалени {got} нови файла в {dest}", file=sys.stderr)
