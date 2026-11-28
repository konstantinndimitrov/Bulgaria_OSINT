"""Общи HTTP помощници: учтив клиент без лични данни в заявките."""
import json
import shutil
import time
import urllib.error
import urllib.request
from pathlib import Path

UA = {"User-Agent": "bulgaria_osint/1.0 (journalism research tool)"}


def get(url, timeout=120):
    with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=timeout) as r:
        return r.read(), r.headers


def get_json(url, body=None, timeout=120):
    data = json.dumps(body).encode() if body is not None else None
    headers = dict(UA, **({"Content-Type": "application/json"} if data else {}))
    with urllib.request.urlopen(urllib.request.Request(url, data, headers), timeout=timeout) as r:
        return json.load(r)


def download(url, dest, timeout=600, tries=4):
    """Сваля във временен файл и го преименува само при успех, за да не остават полусвалени файлове.
    При мрежова грешка опитва отново с нарастваща пауза."""
    dest = Path(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_suffix(dest.suffix + ".part")
    for attempt in range(tries):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=timeout) as r, open(part, "wb") as f:
                shutil.copyfileobj(r, f, 1 << 20)
                headers = r.headers
            part.replace(dest)
            return headers
        except (OSError, urllib.error.URLError):
            if attempt == tries - 1:
                raise
            time.sleep(10 * (attempt + 1))


def pause(seconds=0.5):
    time.sleep(seconds)
