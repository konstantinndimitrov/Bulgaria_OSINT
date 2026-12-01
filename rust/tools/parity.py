"""Сравнява Python (8001) и Rust (8002) версията на едни и същи адреси.

Употреба: python rust/tools/parity.py [--db D:\\osint\\bgosint.db] [--n 40]
HTML се сравнява след нормализиране на празните места; JSON – като данни (графът – като множество елементи,
защото редът на възлите в Python зависи от хеша на низовете). Без вход: сравнява публичния изглед.
"""
import argparse
import json
import re
import sqlite3
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

A, B = "http://127.0.0.1:8001", "http://127.0.0.1:8002"  # --ports ги сменя


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def fetch(base, path):
    t = time.perf_counter()
    try:
        with OPENER.open(base + path, timeout=120) as r:
            status, body, ctype = r.status, r.read(), r.headers.get("content-type", "")
    except urllib.error.HTTPError as e:
        status, body, ctype = e.code, e.read(), e.headers.get("content-type", "")
    return status, body.decode("utf-8", "replace"), ctype, time.perf_counter() - t


def canon(v):
    if isinstance(v, list):
        return "[" + ",".join(sorted(canon(x) for x in v)) + "]"
    if isinstance(v, dict):
        return "{" + ",".join(f"{json.dumps(k, ensure_ascii=False)}:{canon(x)}" for k, x in sorted(v.items())) + "}"
    return json.dumps(v, ensure_ascii=False)


def norm_graphml(s):
    """Възлите и връзките като множества (редът в networkx зависи от set)."""
    import xml.etree.ElementTree as ET
    root = ET.fromstring(s.encode())
    return sorted(ET.tostring(e, encoding="unicode").strip() for e in root.iter() if e.tag.endswith(("}node", "}edge", "}key")))


def norm_html(s):
    s = re.sub(r"http://127\.0\.0\.1:80\d\d", "http://HOST", s)
    # вграденият JSON (графът, графиката по години): като данни; списъците без ред (възлите в Python са от set)
    s = re.sub(r'(<script type="application/json" id="[\w-]+">)(.*?)(</script>)',
               lambda m: m[1] + canon(json.loads(m[2])) + m[3], s, flags=re.S)
    return re.sub(r"\s+", " ", s).strip()


def norm_json(s):
    v = json.loads(s)
    if isinstance(v, dict) and "elements" in v:
        v["elements"] = sorted(json.dumps(e, sort_keys=True, ensure_ascii=False) for e in v["elements"])
    return v


def urls(db, n):
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    q = lambda sql: [r[0] for r in c.execute(sql)]  # noqa: E731
    ids = (q(f"SELECT id FROM entities WHERE id LIKE 'c:%' AND id IN (SELECT winner_id FROM contracts) LIMIT {n}")
           + q(f"SELECT DISTINCT entity_id FROM flags LIMIT {n // 2}")
           + q(f"SELECT DISTINCT official_id FROM kpk_filings LIMIT {n // 4}")
           + q(f"SELECT id FROM entities WHERE id LIKE 'p:%' AND id IN (SELECT src FROM links) LIMIT {n // 2}")
           + q(f"SELECT DISTINCT buyer_id FROM contracts WHERE buyer_id IS NOT NULL LIMIT {n // 4}")
           + q(f"SELECT DISTINCT beneficiary_id FROM eu_projects LIMIT {n // 4}"))
    out = []
    for i in dict.fromkeys(ids):
        e = urllib.parse.quote(i, safe=":")
        out += [f"/e/{e}", f"/life/{e}", f"/api/entity/{e}", f"/api/graph/{e}", f"/api/graph/{e}?depth=2&date=2023-06-30"]
    out += ["/search?q=%D0%B4%D0%B0%D1%80%D0%BA", "/search?q=ivan+petrov", "/search?q=831641791&kind=company",
            "/api/search?q=sofarma", "/contracts", "/contracts?page=3", "/contracts?single=1&q=%D0%BE%D0%B1%D1%89%D0%B8%D0%BD%D0%B0",
            "/contracts?min_value=1000000", "/buyers", "/buyers?q=%D0%BE%D0%B1%D1%89%D0%B8%D0%BD%D0%B0", "/eufunds",
            "/eufunds?period=2021-2027&page=2", "/sources", "/life/c:831641791?page=2", "/e/nope", "/tr/12",
            "/api/graph/c:831641791?depth=9", "/flags", "/"]
    return out


def journalist_urls(db, n):
    """Страниците за журналисти (сървърите трябва да са без вход: копие на базата без таблица users)."""
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    q = lambda sql: [r[0] for r in c.execute(sql)]  # noqa: E731
    out = ["/", "/leads", "/leads?page=2", "/leads?story=fast_money", "/leads?dismissed=1", "/flags", "/flags?page=2",
           "/flags?code=new_winner", "/rings", "/rings/connect", "/map", "/api/map", "/media", "/sanctions", "/declarations",
           "/declarations?q=%D0%B8%D0%B2%D0%B0%D0%BD&page=2", "/peps", "/peps?group=local", "/peps?firms=1&page=2",
           "/peps?q=%D0%BA%D0%BC%D0%B5%D1%82", "/offshore", "/offshore?money=1", "/donations", "/donations?linked=1&page=2",
           "/cases", "/docs", "/audit", "/path"]
    out += ["/matches", "/matches?status=open", "/matches?status=confirmed", "/matches?level=90", "/matches?level=60",
            "/matches?level=30&page=2", "/matches?q=%D0%B8%D0%B2%D0%B0%D0%BD"] + [f"/matches?page={i}" for i in range(2, 2 + n // 2)]
    out += [f"/rings/{r}" for r in q(f"SELECT ring_id FROM ring_info LIMIT {n // 4}")]
    rs = q("SELECT ring_id FROM ring_info LIMIT 4")
    if len(rs) >= 2:
        out += [f"/rings/connect?a={rs[0]}&b={rs[1]}", f"/rings/connect?a={rs[2]}&b={rs[3]}" if len(rs) > 3 else ""]
    out += [f"/api/map/place?name={urllib.parse.quote(x)}" for x in q("SELECT name FROM places LIMIT 3")]
    for cid in q("SELECT id FROM cases LIMIT 10"):
        out += [f"/cases/{cid}", f"/cases/{cid}/report", f"/cases/{cid}/report?format=md", f"/cases/{cid}/draft",
                f"/cases/{cid}/draft?format=md", f"/cases/{cid}/export.graphml"]
    out += ["/cases/999999", "/cases/abc"] + [f"/docs/{d}" for d in q("SELECT id FROM docs ORDER BY id DESC LIMIT 5")]
    ids = q(f"SELECT DISTINCT entity_id FROM flags LIMIT {n}")
    for a, b in zip(ids[::2], ids[1::2]):
        a, b = urllib.parse.quote(a, safe=":"), urllib.parse.quote(b, safe=":")
        out += [f"/path?a={a}&b={b}", f"/path/report?a={a}&b={b}", f"/path/report?a={a}&b={b}&format=md"]
    for i in ids[: n // 2]:
        e = urllib.parse.quote(i, safe=":")
        out += [f"/e/{e}", f"/export/{e}.graphml"]
    return [u for u in out if u]


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--db", default=r"D:\osint\bgosint.db")
    p.add_argument("--n", type=int, default=40)
    p.add_argument("--ports", default="8001,8002", help="Python,Rust")
    p.add_argument("--journalist", action="store_true", help="страниците за журналисти вместо публичните")
    a = p.parse_args()
    global A, B
    A, B = (f"http://127.0.0.1:{x}" for x in a.ports.split(","))
    diffs, ta, tb, paths = 0, 0.0, 0.0, (journalist_urls if a.journalist else urls)(a.db, a.n)
    for path in paths:
        sa, ba, ca, xa = fetch(A, path)
        sb, bb, cb, xb = fetch(B, path)
        ta, tb = ta + xa, tb + xb
        if "json" in ca and "json" in cb and sa < 300:
            same = norm_json(ba) == norm_json(bb)
        elif "graphml" in path and sa < 300:
            same = norm_graphml(ba) == norm_graphml(bb)
        elif "format=md" in path:
            same = ba.strip() == bb.strip()
        elif "json" in ca or sa >= 400:  # грешките: само статусът (текстът на 422 е опростен)
            same = True
        else:
            same = norm_html(ba) == norm_html(bb)
        if sa != sb or not same:
            diffs += 1
            print(f"DIFF {path}: {sa} vs {sb}")
            if sa == sb:
                x, y = norm_html(ba), norm_html(bb)
                i = next((k for k in range(min(len(x), len(y))) if x[k] != y[k]), min(len(x), len(y)))
                print(f"   python: …{x[max(0, i - 80):i + 120]}…\n   rust:   …{y[max(0, i - 80):i + 120]}…")
    print(f"{len(paths)} адреса, {diffs} разлики; общо време Python {ta:.1f} s, Rust {tb:.1f} s")
    sys.exit(1 if diffs else 0)


if __name__ == "__main__":
    main()
