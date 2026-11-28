"""Уеб интерфейс: търсене, профил с граф, път между двама. Старт: uvicorn bgosint.app:app"""
import os
from contextlib import closing
from datetime import date as Date
from pathlib import Path

from fastapi import FastAPI, HTTPException, Query, Request
from fastapi.responses import HTMLResponse
from fastapi.staticfiles import StaticFiles
from fastapi.templating import Jinja2Templates

from . import db, graph

HERE = Path(__file__).parent
app = FastAPI(title="bulgaria_osint")
app.mount("/static", StaticFiles(directory=HERE / "static"), name="static")
tpl = Jinja2Templates(directory=HERE / "templates")


def conn():
    return closing(db.connect(os.environ.get("BGOSINT_DB", "bgosint.db")))


def parse_date(s):
    if not s:
        return None
    try:
        return Date.fromisoformat(s).isoformat()
    except ValueError:
        raise HTTPException(400, "Датата трябва да е във формат ГГГГ-ММ-ДД")


def resolve(s):
    s = s.strip()
    return "c:" + s if s.isdigit() else s


def to_cy(ents, edges, highlight=()):
    nodes = [{"data": {"id": i, "label": e["name"], "kind": e["kind"], "hl": i in highlight}} for i, e in ents.items()]
    links = [{"data": {"id": f'{r["src"]}|{r["dst"]}|{r["role"]}|{r["since"]}', "source": r["src"], "target": r["dst"],
                       "label": r["role"], "since": r["since"], "until": r["until"], "doc": r["source"]}}
             for r in edges if r["src"] in ents and r["dst"] in ents]
    return nodes + links


@app.get("/", response_class=HTMLResponse)
def index(request: Request, q: str = ""):
    with conn() as c:
        results = db.search(c, q) if q else []
        stats = c.execute("SELECT (SELECT count(*) FROM entities) e, (SELECT count(*) FROM links) l").fetchone()
    return tpl.TemplateResponse(request, "index.html", {"q": q, "results": results, "stats": stats})


@app.get("/e/{eid:path}", response_class=HTMLResponse)
def entity(request: Request, eid: str, date: str = ""):
    d = parse_date(date)
    with conn() as c:
        e = c.execute("SELECT * FROM entities WHERE id = ?", (eid,)).fetchone()
        if not e:
            raise HTTPException(404, "Няма такъв обект")
        rows = c.execute(
            """SELECT l.*, s.name src_name, t.name dst_name FROM links l
               JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
               WHERE l.src = ? OR l.dst = ? ORDER BY l.since""", (eid, eid)).fetchall()
    return tpl.TemplateResponse(request, "entity.html", {"e": e, "rows": rows, "date": d or ""})


@app.get("/path", response_class=HTMLResponse)
def path_page(request: Request, a: str = "", b: str = "", date: str = ""):
    d, steps, elements, searched = parse_date(date), None, [], bool(a and b)
    if searched:
        with conn() as c:
            res = graph.shortest_path(c, resolve(a), resolve(b), d)
            if res:
                nodes, links = res
                ents = graph.entities(c, nodes)
                steps = [(ents[n], links[i] if i < len(links) else None) for i, n in enumerate(nodes)]
                elements = to_cy(ents, links, highlight={nodes[0], nodes[-1]})
    return tpl.TemplateResponse(request, "path.html", {"a": a, "b": b, "date": d or "", "steps": steps,
                                                       "elements": elements, "searched": searched})


@app.get("/api/search")
def api_search(q: str = ""):
    with conn() as c:
        return [{"id": r["id"], "name": r["name"], "kind": r["kind"]} for r in db.search(c, q, 15)]


@app.get("/api/graph/{eid:path}")
def api_graph(eid: str, depth: int = Query(1, ge=1, le=3), date: str = ""):
    with conn() as c:
        ents, edges = graph.subgraph(c, eid, depth, parse_date(date))
    return {"elements": to_cy(ents, edges, highlight={eid})}
