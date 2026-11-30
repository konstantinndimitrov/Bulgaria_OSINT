"""Уеб интерфейс. Старт: uvicorn bgosint.app:app"""
import contextvars
import os
import re
import time
from contextlib import closing
from datetime import date as Date, datetime
from pathlib import Path

from fastapi import BackgroundTasks, FastAPI, File, Form, HTTPException, Query, Request, UploadFile
from fastapi.responses import HTMLResponse, JSONResponse, PlainTextResponse, RedirectResponse, Response
from fastapi.middleware.gzip import GZipMiddleware
from fastapi.staticfiles import StaticFiles
from fastapi.templating import Jinja2Templates
from starlette.concurrency import run_in_threadpool

from . import analysis, casework, db, declarations, graph, leads, match, nlp, ocr, report, tr_portal, users
from .analysis import FLAG_NAMES

HERE = Path(__file__).parent
app = FastAPI(title="bulgaria_osint")
app.add_middleware(GZipMiddleware, minimum_size=1000)  # HTML и JSON се свиват 5–10 пъти
app.mount("/static", StaticFiles(directory=HERE / "static"), name="static")
tpl = Jinja2Templates(directory=HERE / "templates")
tpl.env.globals.update(FLAG_NAMES=FLAG_NAMES, GROUPS=graph.GROUPS, group=graph.group, STATUSES=casework.STATUSES,
                       CLAIM_STATUSES=casework.CLAIM_STATUSES, SOURCE_KINDS=casework.SOURCE_KINDS, STORIES=leads.STORIES)
tpl.env.filters["money"] = lambda v: f"{v or 0:,.0f}".replace(",", " ")
MAX_UPLOAD = 20 * 1024 * 1024


def conn():
    return closing(db.connect(os.environ.get("BGOSINT_DB", "bgosint.db")))


@app.on_event("startup")
def warm_up():
    """Голяма база (GB): първото произволно четене от диска е бавно. Файлът се прочита последователно веднъж
    на заден фон при старт (секунди на SSD), за да е в кеша на ОС, преди някой да отвори страница."""
    def read():
        try:
            with open(os.environ.get("BGOSINT_DB", "bgosint.db"), "rb") as f:
                while f.read(1 << 24):
                    pass
        except OSError:
            pass
        # после таблото и следите се смятат предварително и се опресняват, преди кешът да изтече
        while True:
            try:
                with conn() as c:
                    CACHE["dashboard"] = (time.time(), dashboard_data(c))
                    CACHE[("leads", "")] = (time.time(), leads.generate(c, "", limit=60))
            except Exception:  # noqa: BLE001 – празна или заключена база: следващият опит след 9 минути
                pass
            time.sleep(CACHE_TTL - 60)
    __import__("threading").Thread(target=read, daemon=True).start()


# Публичен режим (BGOSINT_PUBLIC=1): без вход само тези страници, и без флагове, рискови оценки и ≈ съвпадения –
# те са хипотези за проверка, не факти, и не се публикуват за конкретни хора.
PUBLIC_PATHS = ("/search", "/e/", "/life/", "/contracts", "/buyers", "/eufunds", "/sources", "/static/",
                "/api/search", "/api/graph/", "/api/entity/")
HIDDEN_GROUPS = {"match", "family"}
ANON = contextvars.ContextVar("anon", default=False)
tpl.env.globals["anon"] = ANON.get
# shortcut: броячът е в паметта на процеса (нулира се при рестарт), стига за един сървър
FAILED = {}
MAX_FAILED, FAILED_WINDOW = 10, 15 * 60


def locked(ip):
    t = time.time()
    FAILED[ip] = [x for x in FAILED.get(ip, []) if t - x < FAILED_WINDOW]
    return len(FAILED[ip]) >= MAX_FAILED


# Тежките сметки (табло, следи) се менят само при нощния анализ или при действие на журналист:
# пазят се 10 минути и се изтриват при всяко записване (POST).
CACHE, CACHE_TTL = {}, 10 * 60


def cached(key, fn):
    hit = CACHE.get(key)
    if hit and time.time() - hit[0] < CACHE_TTL:
        return hit[1]
    value = fn()
    CACHE[key] = (time.time(), value)
    return value


PAGE = 100  # редове на страница в дългите списъци


def paged(c, sql, args, page, size=PAGE):
    """Една страница от заявката и дали има следваща (взима се един ред повече)."""
    rows = c.execute(f"{sql} LIMIT ? OFFSET ?", [*args, size + 1, (page - 1) * size]).fetchall()
    return rows[:size], len(rows) > size


def login_required():
    return Response("Нужен е вход", status_code=401, headers={"WWW-Authenticate": 'Basic realm="bulgaria_osint"'})


@app.middleware("http")
async def auth_and_audit(request: Request, call_next):
    """Вход, ако има добавени потребители (или в публичен режим извън публичните страници);
    най-много 10 грешни опита за 15 минути от един адрес; всяко действие (POST) се записва в дневника."""
    public = os.environ.get("BGOSINT_PUBLIC") == "1"
    path, user, anon = request.url.path, "", False
    with conn() as c:
        if (public or users.enabled(c)) and not path.startswith("/static/"):
            header = request.headers.get("authorization")
            ip = request.client.host if request.client else ""
            if header:
                if locked(ip):
                    return Response("Твърде много грешни опити за вход. Опитайте след 15 минути.", status_code=429)
                user = users.check(c, header)
                if not user:
                    FAILED[ip].append(time.time())
            if not user:
                if public and request.method == "GET" and path.startswith(PUBLIC_PATHS):
                    anon = True
                elif public and path == "/":
                    return RedirectResponse("/search", status_code=303)
                else:
                    return login_required()
    request.state.user = user
    request.state.anon = anon
    ANON.set(anon)
    response = await call_next(request)
    if request.method == "POST" and response.status_code < 400:
        CACHE.clear()
        with conn() as c:
            users.audit(c, user, "POST", request.url.path)
    return response


@app.get("/login")
def login():
    return RedirectResponse("/", status_code=303)  # до тук се стига само след успешен вход


def now():
    return datetime.now().isoformat(timespec="seconds")


def parse_date(s):
    if not s:
        return None
    try:
        return Date.fromisoformat(s).isoformat()
    except ValueError:
        raise HTTPException(400, "Датата трябва да е във формат ГГГГ-ММ-ДД")


def parse_groups(s):
    gs = tuple(g for g in (s or "").split(",") if g in graph.GROUPS)
    return gs or graph.DEFAULT_GROUPS


def resolve(c, s):
    s = s.strip()
    if s.isdigit():
        return "c:" + s
    if c.execute("SELECT 1 FROM entities WHERE id=?", (s,)).fetchone():
        return s
    hit = db.search(c, s, 1)
    return hit[0]["id"] if hit else s


def render(request, name, **ctx):
    return tpl.TemplateResponse(request, name, ctx)


def back(request, fallback="/"):
    ref = request.headers.get("referer") or fallback
    return RedirectResponse(ref if ref.startswith(str(request.base_url)) else fallback, status_code=303)


# ---------- табло и търсене ----------


@app.get("/", response_class=HTMLResponse)
def dashboard(request: Request):
    with conn() as c:
        ctx = dict(cached("dashboard", lambda: dashboard_data(c)))
        ctx["alerts"] = c.execute("""SELECT count(*) n FROM watch w CROSS JOIN events ev ON ev.entity_id = w.entity_id
                                     WHERE ev.date > substr(coalesce(w.seen, ''), 1, 10)""").fetchone()["n"]
    return render(request, "dashboard.html", **ctx)


def dashboard_data(c):
    q = lambda sql, *a: c.execute(sql, a).fetchall()  # noqa: E731
    stats = c.execute("""SELECT
        (SELECT count(*) FROM entities WHERE kind='company') companies,
        (SELECT count(*) FROM entities WHERE kind='person') persons,
        (SELECT count(*) FROM entities WHERE kind='offshore') offshore,
        (SELECT count(*) FROM links) links,
        (SELECT count(*) FROM contracts) contracts,
        (SELECT coalesce(sum(value), 0) FROM contracts) contracts_value,
        (SELECT count(DISTINCT entity_id) FROM tags WHERE tag='ПЕП') peps,
        (SELECT count(*) FROM donations) donations,
        (SELECT coalesce(sum(amount + value), 0) FROM donations) donations_value,
        (SELECT count(*) FROM eu_projects) eu,
        (SELECT coalesce(sum(eu_budget), 0) FROM eu_projects) eu_value,
        (SELECT count(DISTINCT entity_id) FROM flags) flagged,
        (SELECT count(*) FROM ring_info) rings""").fetchone()
    ctx = dict(
        stats=stats, meta=db.get_meta(c), leads=leads.generate(c, limit=6, distinct=True),
        risky=q("""SELECT e.id, e.name, e.kind, sum(f.weight) score, group_concat(DISTINCT f.code) codes
                   FROM flags f JOIN entities e ON e.id = f.entity_id GROUP BY e.id ORDER BY score DESC LIMIT 15"""),
        events=q("""SELECT ev.*, e.name FROM events ev JOIN entities e ON e.id = ev.entity_id
                    ORDER BY ev.date DESC, ev.rowid DESC LIMIT 25"""),
        rings=q("SELECT * FROM ring_info ORDER BY ring_id LIMIT 8"),
        single=q("SELECT * FROM contracts WHERE bids = 1 ORDER BY value DESC LIMIT 10"))
    return ctx


@app.get("/leads", response_class=HTMLResponse)
def leads_page(request: Request, story: str = "", dismissed: int = 0, page: int = Query(1, ge=1)):
    story = story if story in leads.BY_KEY else ""
    with conn() as c:
        items = leads.dismissed(c, story) if dismissed else cached(("leads", story), lambda: leads.generate(c, story, limit=60))
    size = 20
    return render(request, "leads.html", leads=items[(page - 1) * size:page * size], story=story, dismissed=dismissed,
                  page=page, more=len(items) > page * size)


@app.post("/leads/dismiss")
def lead_dismiss(request: Request, key: str = Form(...), reason: str = Form("")):
    with conn() as c:
        try:
            leads.dismiss(c, key, reason, request.state.user)
        except ValueError as e:
            raise HTTPException(400, str(e))
        users.audit(c, request.state.user, "отхвърлена следа", key, reason)
    return RedirectResponse(request.headers.get("referer") or "/leads", status_code=303)


@app.post("/leads/restore")
def lead_restore(request: Request, key: str = Form(...)):
    with conn() as c:
        leads.restore(c, key)
        users.audit(c, request.state.user, "върната следа", key)
    return RedirectResponse("/leads?dismissed=1", status_code=303)


@app.post("/leads/start")
def lead_start(key: str = Form(...)):
    with conn() as c:
        lead = leads.get(c, key)
        if not lead:
            raise HTTPException(404, "Следата вече не съществува (флаговете са преизчислени)")
        cid = casework.start_from_lead(c, lead)
    return RedirectResponse(f"/cases/{cid}", status_code=303)


@app.get("/search", response_class=HTMLResponse)
def search_page(request: Request, q: str = "", kind: str = ""):
    with conn() as c:
        results = db.search(c, q, 200, kind or None) if q else []
    return render(request, "search.html", q=q, kind=kind, results=results)


# ---------- профил ----------

@app.get("/e/{eid:path}", response_class=HTMLResponse)
def entity(request: Request, eid: str):
    with conn() as c:
        e = graph.entities(c, [eid]).get(eid)
        if not e:
            raise HTTPException(404, "Няма такъв обект")
        rows = c.execute("""SELECT l.*, s.name src_name, s.kind src_kind, t.name dst_name, t.kind dst_kind FROM links l
                            JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
                            WHERE l.src = ? OR l.dst = ? ORDER BY l.until IS NOT NULL, l.since DESC""", (eid, eid)).fetchall()
        ctx = dict(
            e=e, rows=rows,
            flags=c.execute("SELECT * FROM flags WHERE entity_id=? ORDER BY weight DESC", (eid,)).fetchall(),
            tags=c.execute("SELECT * FROM tags WHERE entity_id=?", (eid,)).fetchall(),
            events=c.execute("SELECT * FROM events WHERE entity_id=? ORDER BY date DESC, rowid DESC LIMIT 300", (eid,)).fetchall(),
            won=c.execute("SELECT * FROM contracts WHERE winner_id=? ORDER BY date DESC", (eid,)).fetchall(),
            bought=c.execute("SELECT * FROM contracts WHERE buyer_id=? ORDER BY date DESC LIMIT 300", (eid,)).fetchall(),
            eu=c.execute("SELECT * FROM eu_projects WHERE beneficiary_id=? ORDER BY start DESC", (eid,)).fetchall(),
            donated=c.execute("""SELECT d.* FROM donations d WHERE d.donor_id=? OR d.party_id=? OR d.donor_id IN
                                 (SELECT src FROM links WHERE dst=? AND role LIKE '≈%') ORDER BY date DESC LIMIT 500""",
                              (eid, eid, eid)).fetchall(),
            decisions=match.decisions(c),
            ring=c.execute("SELECT ri.* FROM rings r JOIN ring_info ri USING(ring_id) WHERE r.entity_id=?", (eid,)).fetchone(),
            broker=c.execute("SELECT * FROM brokers WHERE entity_id=? ORDER BY score DESC LIMIT 1", (eid,)).fetchone(),
            suppliers=c.execute("""SELECT winner_id, winner_name, count(*) n, sum(value) v, coalesce(sum(bids = 1), 0) single
                                   FROM contracts WHERE buyer_id=? GROUP BY winner_id ORDER BY v DESC LIMIT 15""",
                                (eid,)).fetchall(),
            bids=c.execute("""SELECT t.notice, t.won, c.date, c.buyer_name, c.title, c.url, c.winner_name,
                                (SELECT count(*) FROM tenders x WHERE x.notice = t.notice) n
                              FROM tenders t LEFT JOIN contracts c ON c.notice = t.notice AND c.id LIKE '%#0'
                              WHERE t.bidder_id=? ORDER BY c.date DESC LIMIT 300""", (eid,)).fetchall(),
            watched=bool(c.execute("SELECT 1 FROM watch WHERE entity_id=?", (eid,)).fetchone()),
            cases=c.execute("SELECT * FROM cases ORDER BY id DESC").fetchall(),
            in_cases=c.execute("SELECT c.* FROM case_items i JOIN cases c ON c.id=i.case_id WHERE i.entity_id=?", (eid,)).fetchall(),
            # плъзгачът започва от най-ранната връзка на самия обект (по индекс, не по всички връзки)
            years=c.execute("""SELECT min(y) FROM (SELECT min(substr(since,1,4)) y FROM links WHERE src=? AND since != ''
                               UNION ALL SELECT min(substr(since,1,4)) FROM links WHERE dst=? AND since != '')""",
                            (eid, eid)).fetchone()[0] or "2021",
            refreshed=request.query_params.get("refreshed"))
        ctx["positions"] = c.execute("""SELECT p.*, e.name FROM positions p JOIN entities e ON e.id = p.entity_id
                                        WHERE p.entity_id = ? OR p.entity_id IN (SELECT src FROM links WHERE dst = ?
                                        AND role LIKE '≈%' AND confidence >= 60) ORDER BY p.start""", (eid, eid)).fetchall()
    if request.state.anon:
        ctx.update(flags=[], ring=None, broker=None, cases=[], in_cases=[],
                   rows=[r for r in ctx["rows"] if not r["role"].startswith("≈")],
                   positions=[p for p in ctx["positions"] if p["entity_id"] == eid],
                   donated=[d for d in ctx["donated"] if eid in (d["donor_id"], d["party_id"])])
    ctx["won_total"] = sum(c["value"] or 0 for c in ctx["won"])
    ctx["eu_total"] = sum(p["eu_budget"] or 0 for p in ctx["eu"])
    ctx["bought_total"] = sum(s["v"] or 0 for s in ctx["suppliers"])
    return render(request, "entity.html", **ctx)


@app.get("/life/{eid:path}", response_class=HTMLResponse)
def life_page(request: Request, eid: str, page: int = Query(1, ge=1)):
    """„Живот на фирмата“: зарежда се чак при отваряне на таба, по 50 събития на страница."""
    anon = request.state.anon

    def build():
        with conn() as c:
            rows = c.execute("""SELECT l.*, s.name src_name, t.name dst_name FROM links l
                                JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
                                WHERE l.src = ? OR l.dst = ?""", (eid, eid)).fetchall()
            if anon:
                rows = [r for r in rows if not r["role"].startswith("≈")]
            others = sorted(({r["src"] for r in rows} | {r["dst"] for r in rows}) - {eid})
            return [f for f in report.build(c, [eid] + others, rows)["facts"] if f["kind"] == "fact"]
    facts = cached(("life", eid, anon), build)
    size = 50
    return render(request, "life.html", facts=facts[(page - 1) * size:page * size], page=page, total=len(facts),
                  more=len(facts) > page * size)


# ---------- карта, медии, санкции, декларации, експорт ----------

@app.get("/map", response_class=HTMLResponse)
def map_page(request: Request):
    return render(request, "map.html")


@app.get("/api/map")
def api_map(layer: str = "flagged"):
    """По населено място: брой фирми, фирми с флагове, стойност на поръчките и еврофондовете."""
    with conn() as c:
        rows = c.execute("""
            SELECT p.name, p.lat, p.lon, count(*) companies,
                   sum(cp.entity_id IN (SELECT entity_id FROM flags)) flagged,
                   coalesce(sum((SELECT sum(value) FROM contracts WHERE winner_id = cp.entity_id)), 0) contracts,
                   coalesce(sum((SELECT sum(eu_budget) FROM eu_projects WHERE beneficiary_id = cp.entity_id)), 0) eu
            FROM company_place cp JOIN places p ON p.name_norm = cp.place GROUP BY cp.place""").fetchall()
    return [dict(r) for r in rows]


@app.get("/api/map/place")
def api_map_place(name: str):
    with conn() as c:
        rows = c.execute("""SELECT e.id, e.name, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id = e.id) score
                            FROM company_place cp JOIN places p ON p.name_norm = cp.place JOIN entities e ON e.id = cp.entity_id
                            WHERE p.name = ? ORDER BY score DESC LIMIT 50""", (name,)).fetchall()
    return [dict(r) for r in rows]


@app.get("/media", response_class=HTMLResponse)
def media_page(request: Request):
    with conn() as c:
        rows = c.execute("""SELECT e.id, e.name, t.detail, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id = e.id) score,
                              (SELECT group_concat(code) FROM flags f WHERE f.entity_id = e.id) codes
                            FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'медия (СЕМ)'
                            ORDER BY score DESC, e.name""").fetchall()
    return render(request, "media.html", rows=rows)


@app.get("/sanctions", response_class=HTMLResponse)
def sanctions_page(request: Request):
    with conn() as c:
        rows = c.execute("""SELECT e.id, e.name, e.kind, e.country, t.detail,
                              (SELECT group_concat(m.dst || '|' || coalesce(m.confidence, '')) FROM links m
                               WHERE m.src = e.id AND m.role LIKE '≈%') matches
                            FROM tags t JOIN entities e ON e.id = t.entity_id WHERE t.tag = 'санкции'
                            ORDER BY matches IS NULL, e.name LIMIT 2000""").fetchall()
    return render(request, "sanctions.html", rows=rows)


@app.get("/declarations", response_class=HTMLResponse)
def declarations_page(request: Request, q: str = "", page: int = Query(1, ge=1)):
    with conn() as c:
        rows, more = paged(c, f"""SELECT l.src, h.name holder, l.dst, co.name company, co.kind, l.role, l.note, l.source,
                              (SELECT group_concat(DISTINCT detail) FROM tags t WHERE t.entity_id = l.src AND t.tag = 'ПЕП') pos,
                              (SELECT name FROM entities WHERE id = (SELECT dst FROM links r WHERE r.src = l.src
                               AND r.role = 'декларира участие на' LIMIT 1)) official,
                              (SELECT count(*) FROM contracts WHERE winner_id = l.dst) contracts
                            FROM links l JOIN entities h ON h.id = l.src JOIN entities co ON co.id = l.dst
                            WHERE l.role IN ({KPK_ROLES}) AND (h.name_norm LIKE ? OR co.name_norm LIKE ?)
                            ORDER BY contracts DESC, h.name""", [f"%{db.norm(q)}%"] * 2, page)
    return render(request, "declarations.html", rows=rows, q=q, page=page, more=more)


def graphml(ents, edges):
    import io
    import networkx as nx
    g = nx.MultiDiGraph()
    for i, e in ents.items():
        g.add_node(i, label=e["name"], kind=e["kind"], score=int(e["score"] or 0))
    for r in edges:
        if r["src"] in ents and r["dst"] in ents:
            g.add_edge(r["src"], r["dst"], label=r["role"], since=r["since"] or "", until=r["until"] or "",
                       source=r["source"] or "")
    buf = io.BytesIO()
    nx.write_graphml(g, buf)
    return buf.getvalue()


@app.get("/export/{eid:path}.graphml")
def export_entity(eid: str, depth: int = Query(2, ge=1, le=3), date: str = "", groups: str = ""):
    """Граф за Gephi, Neo4j (APOC), yEd: околността на обекта."""
    with conn() as c:
        ents, edges, _ = graph.subgraph(c, eid, depth, parse_date(date), parse_groups(groups), limit=2000)
    return PlainTextResponse(graphml(ents, edges), media_type="application/xml",
                             headers={"Content-Disposition": 'attachment; filename="graph.graphml"'})


@app.get("/cases/{cid}/export.graphml")
def export_case(cid: int):
    with conn() as c:
        _, items, _, _ = load_case(c, cid)
        ents, links, _ = graph.connect_all(c, [i["entity_id"] for i in items])
    return PlainTextResponse(graphml(ents, links), media_type="application/xml",
                             headers={"Content-Disposition": f'attachment; filename="case-{cid}.graphml"'})


# ---------- съвпадения: потвърждаване от журналист ----------

@app.post("/match/decide")
def match_decide(request: Request, background: BackgroundTasks, ext_id: str = Form(...), tr_id: str = Form(...),
                 status: str = Form(...)):
    if status not in ("confirmed", "rejected", "reset"):
        raise HTTPException(400, "Невалидно решение")
    with conn() as c:
        match.decide(c, ext_id, tr_id, status)
    background.add_task(recompute_flags)  # флаговете зависят от съвпаденията
    return back(request, f"/e/{tr_id}")


def recompute_flags():
    with conn() as c:
        analysis.refresh_flags(c)


@app.get("/matches", response_class=HTMLResponse)
def matches_page(request: Request, status: str = "", q: str = "", max_conf: int = 100, page: int = Query(1, ge=1)):
    sql = """SELECT l.src, l.dst, l.role, l.confidence, l.source, l.note, s.name sname, s.kind skind, t.name tname, t.kind tkind,
               d.status, (SELECT group_concat(DISTINCT tag) FROM tags g WHERE g.entity_id = l.src) tags,
               (SELECT count(*) FROM links x WHERE x.src = l.dst AND x.role NOT LIKE '≈%') roles
             FROM links l JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
             LEFT JOIN match_decisions d ON d.ext_id = l.src AND d.tr_id = l.dst
             WHERE l.role = ? AND coalesce(l.confidence, 0) <= ?"""
    args = [match.MATCH_ROLE, max_conf]
    if status == "open":
        sql += " AND d.status IS NULL"
    elif status:
        sql += " AND d.status = ?"
        args.append(status)
    if q:
        sql += " AND (s.name_norm LIKE ? OR t.name_norm LIKE ?)"
        args += [f"%{db.norm(q)}%"] * 2
    with conn() as c:
        rows, more = paged(c, sql + " ORDER BY tags IS NULL, roles DESC, l.confidence", args, page)
        rejected = c.execute("""SELECT d.*, s.name sname, t.name tname FROM match_decisions d
                                LEFT JOIN entities s ON s.id = d.ext_id LEFT JOIN entities t ON t.id = d.tr_id
                                WHERE d.status = 'rejected' ORDER BY d.decided DESC LIMIT 100""").fetchall()
    return render(request, "matches.html", rows=rows, rejected=rejected, status=status, q=q, max_conf=max_conf,
                  page=page, more=more)


# ---------- възложители ----------

@app.get("/buyers", response_class=HTMLResponse)
def buyers_page(request: Request, q: str = ""):
    sql = """SELECT buyer_id, buyer_name, count(*) n, sum(value) v, coalesce(avg(bids = 1), 0) single_rate,
               count(DISTINCT winner_id) suppliers,
               (SELECT max(s) FROM (SELECT sum(value) s FROM contracts c2 WHERE c2.buyer_id = c.buyer_id GROUP BY winner_id)) top
             FROM contracts c WHERE buyer_id IS NOT NULL"""
    args = []
    if q:
        sql += " AND buyer_name LIKE ?"
        args.append(f"%{q}%")
    with conn() as c:
        rows = c.execute(sql + " GROUP BY buyer_id HAVING n >= 3 ORDER BY v DESC LIMIT 300", args).fetchall()
    return render(request, "buyers.html", rows=rows, q=q)


# ---------- доклади ----------

def report_response(request, title, rep, fmt, back_url):
    if fmt == "md":
        return PlainTextResponse(report.markdown(title, rep), media_type="text/markdown; charset=utf-8",
                                 headers={"Content-Disposition": 'attachment; filename="report.md"'})
    return render(request, "report.html", title=title, rep=rep, back_url=back_url)


@app.get("/cases/{cid}/report")
def case_report(request: Request, cid: int, format: str = ""):
    with conn() as c:
        case, items, notes, docs = load_case(c, cid)
        ids = [i["entity_id"] for i in items]
        ents, links, _ = graph.connect_all(c, ids) if len(ids) > 1 else (graph.entities(c, ids), [], [])
        rep = report.build(c, ids + [i for i in ents if i not in ids], links)
    return report_response(request, f"Казус: {case['title']}", rep, format, f"/cases/{cid}")


@app.get("/path/report")
def path_report(request: Request, a: str, b: str, date: str = "", groups: str = "", format: str = ""):
    with conn() as c:
        res = graph.shortest_path(c, resolve(c, a), resolve(c, b), parse_date(date), parse_groups(groups))
        if not res:
            raise HTTPException(404, "Няма намерен път")
        nodes, links = res
        rep = report.build(c, nodes, links)
        names = graph.entities(c, [nodes[0], nodes[-1]])
    title = f"Връзка: {names[nodes[0]]['name']} → {names[nodes[-1]]['name']}"
    return report_response(request, title, rep, format, str(request.url).replace("/path/report", "/path"))


@app.post("/e/{eid:path}/refresh")
def refresh(eid: str):
    if not re.fullmatch(r"c:\d{9}|c:\d{13}", eid):
        raise HTTPException(400, "Актуализация от ТР е възможна само за фирма с ЕИК")
    try:
        data = tr_portal.fetch(eid[2:])
    except Exception as ex:  # мрежова грешка или непознат ЕИК: показваме я, не я крием
        raise HTTPException(502, f"Порталът на Агенцията по вписванията не отговори: {ex}")
    if data is None:
        return RedirectResponse(f"/e/{eid}?refreshed=none", status_code=303)
    with conn() as c:
        added = tr_portal.apply(c, eid[2:], data)
    return RedirectResponse(f"/e/{eid}?refreshed={added}", status_code=303)


# ---------- път, флагове, обръчи, поръчки, ПЕП, офшорни ----------

@app.get("/path", response_class=HTMLResponse)
def path_page(request: Request, a: str = "", b: str = "", date: str = "", groups: str = ""):
    d, gs = parse_date(date), parse_groups(groups)
    steps, elements, searched = None, [], bool(a and b)
    if searched:
        with conn() as c:
            res = graph.shortest_path(c, resolve(c, a), resolve(c, b), d, gs)
            if res:
                nodes, links = res
                ents = graph.entities(c, nodes)
                steps = [(ents[n], links[i] if i < len(links) else None) for i, n in enumerate(nodes)]
                elements = graph.to_cy(ents, links, highlight={nodes[0], nodes[-1]})
    via_match = any(link and link["role"].startswith("≈") for _, link in steps or [])
    return render(request, "path.html", a=a, b=b, date=d or "", groups=gs, steps=steps, elements=elements,
                  searched=searched, via_match=via_match)


@app.get("/flags", response_class=HTMLResponse)
def flags_page(request: Request, code: str = "", page: int = Query(1, ge=1)):
    with conn() as c:
        counts = c.execute("SELECT code, count(*) n FROM flags GROUP BY code ORDER BY n DESC").fetchall()
        sql = """SELECT e.id, e.name, e.kind, sum(f.weight) score, group_concat(f.code, ',') codes,
                        group_concat(f.detail, ' · ') details FROM flags f JOIN entities e ON e.id = f.entity_id"""
        args = []
        if code:
            sql += " WHERE f.entity_id IN (SELECT entity_id FROM flags WHERE code=?)"
            args.append(code)
        rows, more = cached(("flags", code, page), lambda: paged(c, sql + " GROUP BY e.id ORDER BY score DESC", args, page))
    return render(request, "flags.html", counts=counts, rows=rows, code=code, page=page, more=more)


@app.get("/rings", response_class=HTMLResponse)
def rings_page(request: Request):
    with conn() as c:
        rings = c.execute("SELECT * FROM ring_info ORDER BY ring_id LIMIT 300").fetchall()
    return render(request, "rings.html", rings=rings)


@app.get("/rings/connect", response_class=HTMLResponse)
def rings_connect(request: Request, a: int = 0, b: int = 0):
    """Кой свързва два обръча: най-кратък път между който и да е член на единия и на другия."""
    steps, elements = None, []
    with conn() as c:
        rings = c.execute("SELECT * FROM ring_info ORDER BY ring_id LIMIT 300").fetchall()
        if a and b:
            A = [r[0] for r in c.execute("SELECT entity_id FROM rings WHERE ring_id=?", (a,))]
            B = [r[0] for r in c.execute("SELECT entity_id FROM rings WHERE ring_id=?", (b,))]
            # обръчите са изчислени без хъбовете, затова търсим през всички видове връзки
            res = graph.shortest_path(c, A, B, groups=tuple(graph.GROUPS), max_depth=8) if A and B else None
            if res:
                nodes, links = res
                ents = graph.entities(c, nodes)
                steps = [(ents[n], links[i] if i < len(links) else None) for i, n in enumerate(nodes)]
                elements = graph.to_cy(ents, links, highlight={nodes[0], nodes[-1]})
    return render(request, "rings_connect.html", rings=rings, a=a, b=b, steps=steps, elements=elements,
                  searched=bool(a and b))


@app.get("/rings/{rid}", response_class=HTMLResponse)
def ring_page(request: Request, rid: int):
    with conn() as c:
        info = c.execute("SELECT * FROM ring_info WHERE ring_id=?", (rid,)).fetchone()
        if not info:
            raise HTTPException(404, "Няма такъв обръч")
        ids = [r[0] for r in c.execute("SELECT entity_id FROM rings WHERE ring_id=?", (rid,))]
        ents = graph.entities(c, ids)
        edges = [r for r in graph.links_of(c, ids, groups=("mgmt", "own", "contract", "family"))
                 if r["src"] in ents and r["dst"] in ents and r["until"] is None]
        members = sorted(ents.values(), key=lambda e: (-e["score"], e["kind"], e["name"]))
        brokers = c.execute("""SELECT b.*, e.name FROM brokers b JOIN entities e ON e.id = b.entity_id
                               WHERE b.ring_id=? ORDER BY b.score DESC LIMIT 15""", (rid,)).fetchall()
    return render(request, "ring.html", info=info, members=members, brokers=brokers, elements=graph.to_cy(ents, edges))


@app.get("/contracts", response_class=HTMLResponse)
def contracts_page(request: Request, q: str = "", single: bool = False, flagged: bool = False,
                   min_value: float = 0, page: int = Query(1, ge=1)):
    flagged = flagged and not request.state.anon
    sql, args = "SELECT c.*, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=c.winner_id) score FROM contracts c WHERE 1", []
    if q:
        sql += " AND (c.buyer_name LIKE ? OR c.winner_name LIKE ? OR c.title LIKE ? OR c.winner_id = ?)"
        args += [f"%{q}%"] * 3 + ["c:" + q.strip()]
    if single:
        sql += " AND c.bids = 1"
    if flagged:
        sql += " AND c.winner_id IN (SELECT entity_id FROM flags)"
    if min_value:
        sql += " AND c.value >= ?"
        args.append(min_value)
    with conn() as c:
        total = c.execute(f"SELECT count(*), coalesce(sum(value),0) FROM ({sql})", args).fetchone()
        rows = c.execute(sql + " ORDER BY c.value DESC LIMIT 100 OFFSET ?", args + [(page - 1) * 100]).fetchall()
    return render(request, "contracts.html", rows=rows, total=total, q=q, single=single, flagged=flagged,
                  min_value=min_value, page=page)


@app.get("/donations", response_class=HTMLResponse)
def donations_page(request: Request, q: str = "", election: int = 0, linked: bool = False, page: int = Query(1, ge=1)):
    sql = """SELECT d.*, (SELECT group_concat(m.dst) FROM links m WHERE m.src = d.donor_id AND m.role LIKE '≈%') matches
             FROM donations d WHERE 1"""
    args = []
    if q:
        sql += " AND (d.donor_name LIKE ? OR d.party LIKE ?)"
        args += [f"%{q}%"] * 2
    if election:
        sql += " AND d.election_id = ?"
        args.append(election)
    if linked:
        sql += " AND d.donor_id IN (SELECT src FROM links WHERE role LIKE '≈%')"
    with conn() as c:
        total = c.execute(f"SELECT count(*), coalesce(sum(amount + value), 0) FROM ({sql})", args).fetchone()
        rows = c.execute(sql + " ORDER BY d.amount + d.value DESC LIMIT 100 OFFSET ?", args + [(page - 1) * 100]).fetchall()
        elections = c.execute("SELECT election_id, election, count(*) n FROM donations GROUP BY election_id ORDER BY election_id DESC").fetchall()
        parties = c.execute("""SELECT party_id, party, count(*) n, sum(amount + value) total FROM donations
                               GROUP BY party_id ORDER BY total DESC LIMIT 15""").fetchall()
    return render(request, "donations.html", rows=rows, total=total, q=q, election=election, linked=linked,
                  elections=elections, parties=parties, page=page)


@app.get("/eufunds", response_class=HTMLResponse)
def eufunds_page(request: Request, q: str = "", flagged: bool = False, period: str = "", page: int = Query(1, ge=1)):
    flagged = flagged and not request.state.anon
    sql = """SELECT p.*, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=p.beneficiary_id) score
             FROM eu_projects p WHERE 1"""
    args = []
    if q:
        sql += " AND (p.beneficiary_name LIKE ? OR p.name LIKE ? OR p.programme LIKE ? OR p.beneficiary_id = ?)"
        args += [f"%{q}%"] * 3 + ["c:" + q.strip()]
    if flagged:
        sql += " AND p.beneficiary_id IN (SELECT entity_id FROM flags)"
    if period:
        sql += " AND p.period = ?"
        args.append(period)
    with conn() as c:
        total = c.execute(f"SELECT count(*), coalesce(sum(eu_budget), 0) FROM ({sql})", args).fetchone()
        rows = c.execute(sql + " ORDER BY p.eu_budget DESC LIMIT 100 OFFSET ?", args + [(page - 1) * 100]).fetchall()
        top = c.execute("""SELECT beneficiary_id, beneficiary_name, count(*) n, sum(eu_budget) total,
                             (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=beneficiary_id) score
                           FROM eu_projects WHERE beneficiary_id LIKE 'c:%' GROUP BY beneficiary_id ORDER BY total DESC LIMIT 15""").fetchall()
    return render(request, "eufunds.html", rows=rows, total=total, q=q, flagged=flagged, period=period, page=page, top=top)


# видове длъжности: части от текста на длъжността (малки букви); едно лице може да е в няколко вида
PEP_GROUPS = {
    "mp": ("Депутати", ["народен представител"]),
    "gov": ("Министри и политически кабинети", ["министър", "политически кабинет", "министерски съвет"]),
    "judge": ("Магистрати", ["магистрат", "съдия", "прокурор", "следовател"]),
    "local": ("Кметове и общински съветници", ["кмет", "общински съветник"]),
    "soe": ("Държавни и общински предприятия", ["предприят", "съвета на директорите", "управителен съвет", "надзорен съвет"]),
    "admin": ("Агенции и администрация", ["агенция", "дирекция", "главен секретар", "началник", "областен управител"]),
    "zop": ("Обществени поръчки и еврофондове", ["зоп", "от ес"]),
    "health": ("Болници и здравеопазване", ["дкц", "болниц", "здрав"]),
    "edu": ("Училища, градини, култура и социални", ["училищ", "детски градини", "култур", "музе", "социални"]),
    "diplo": ("Посланици и консули", ["посланик", "консул"]),
}
KPK_ROLES = ", ".join(f"'{r}'" for r in declarations.ROLES.values())


def pep_group_sql(key):
    pats = PEP_GROUPS[key][1]
    return "(" + " OR ".join(["lower_bg(t.detail) LIKE ?"] * len(pats)) + ")", [f"%{p}%" for p in pats]


@app.get("/peps", response_class=HTMLResponse)
def peps_page(request: Request, q: str = "", group: str = "", firms: bool = False, page: int = Query(1, ge=1)):
    group = group if group in PEP_GROUPS else ""
    where, args = "t.tag IN ('ПЕП', 'списък за финансиране на тероризма')", []
    if q:
        where += " AND (e.name_norm LIKE ? OR lower_bg(t.detail) LIKE ?)"
        args += [f"%{db.norm(q)}%", f"%{q.strip().lower()}%"]
    if group:
        g, a = pep_group_sql(group)
        where += " AND " + g
        args += a
    sql = f"""SELECT * FROM (SELECT e.id, e.name, t.tag, t.detail,
                (SELECT group_concat(m.dst) FROM links m WHERE m.src = e.id AND m.role LIKE '≈%') matches,
                (SELECT count(DISTINCT l.dst) FROM links m JOIN links l ON l.src = m.dst AND l.until IS NULL
                 WHERE m.src = e.id AND m.role LIKE '≈%') companies
              FROM tags t JOIN entities e ON e.id = t.entity_id WHERE {where})
              {"WHERE companies > 0" if firms else ""} ORDER BY companies DESC, name"""
    with conn() as c:
        rows, more = cached(("peps", q, group, firms, page), lambda: paged(c, sql, args, page))
        counts = cached("pep_groups", lambda: {
            k: c.execute(f"SELECT count(DISTINCT t.entity_id) FROM tags t WHERE t.tag = 'ПЕП' AND {g}", a).fetchone()[0]
            for k, (g, a) in ((k, pep_group_sql(k)) for k in PEP_GROUPS)})
    return render(request, "peps.html", rows=rows, q=q, group=group, firms=firms, page=page, more=more,
                  groups=PEP_GROUPS, counts=counts)


@app.get("/declarations", response_class=HTMLResponse)
def declarations_page(request: Request, q: str = "", page: int = Query(1, ge=1)):
    with conn() as c:
        rows, more = paged(c, f"""SELECT l.src, h.name holder, l.dst, co.name company, co.kind, l.role, l.note, l.source,
                              (SELECT group_concat(DISTINCT detail) FROM tags t WHERE t.entity_id = l.src AND t.tag = 'ПЕП') pos,
                              (SELECT name FROM entities WHERE id = (SELECT dst FROM links r WHERE r.src = l.src
                               AND r.role = 'декларира участие на' LIMIT 1)) official,
                              (SELECT count(*) FROM contracts WHERE winner_id = l.dst) contracts
                            FROM links l JOIN entities h ON h.id = l.src JOIN entities co ON co.id = l.dst
                            WHERE l.role IN ({KPK_ROLES}) AND (h.name_norm LIKE ? OR co.name_norm LIKE ?)
                            ORDER BY contracts DESC, h.name""", [f"%{db.norm(q)}%"] * 2, page)
    return render(request, "declarations.html", rows=rows, q=q, page=page, more=more)


def graphml(ents, edges):
    import io
    import networkx as nx
    g = nx.MultiDiGraph()
    for i, e in ents.items():
        g.add_node(i, label=e["name"], kind=e["kind"], score=int(e["score"] or 0))
    for r in edges:
        if r["src"] in ents and r["dst"] in ents:
            g.add_edge(r["src"], r["dst"], label=r["role"], since=r["since"] or "", until=r["until"] or "",
                       source=r["source"] or "")
    buf = io.BytesIO()
    nx.write_graphml(g, buf)
    return buf.getvalue()


@app.get("/export/{eid:path}.graphml")
def export_entity(eid: str, depth: int = Query(2, ge=1, le=3), date: str = "", groups: str = ""):
    """Граф за Gephi, Neo4j (APOC), yEd: околността на обекта."""
    with conn() as c:
        ents, edges, _ = graph.subgraph(c, eid, depth, parse_date(date), parse_groups(groups), limit=2000)
    return PlainTextResponse(graphml(ents, edges), media_type="application/xml",
                             headers={"Content-Disposition": 'attachment; filename="graph.graphml"'})


@app.get("/cases/{cid}/export.graphml")
def export_case(cid: int):
    with conn() as c:
        _, items, _, _ = load_case(c, cid)
        ents, links, _ = graph.connect_all(c, [i["entity_id"] for i in items])
    return PlainTextResponse(graphml(ents, links), media_type="application/xml",
                             headers={"Content-Disposition": f'attachment; filename="case-{cid}.graphml"'})


# ---------- съвпадения: потвърждаване от журналист ----------

@app.post("/match/decide")
def match_decide(request: Request, background: BackgroundTasks, ext_id: str = Form(...), tr_id: str = Form(...),
                 status: str = Form(...)):
    if status not in ("confirmed", "rejected", "reset"):
        raise HTTPException(400, "Невалидно решение")
    with conn() as c:
        match.decide(c, ext_id, tr_id, status)
    background.add_task(recompute_flags)  # флаговете зависят от съвпаденията
    return back(request, f"/e/{tr_id}")


def recompute_flags():
    with conn() as c:
        analysis.refresh_flags(c)


@app.get("/matches", response_class=HTMLResponse)
def matches_page(request: Request, status: str = "", q: str = "", max_conf: int = 100, page: int = Query(1, ge=1)):
    sql = """SELECT l.src, l.dst, l.role, l.confidence, l.source, l.note, s.name sname, s.kind skind, t.name tname, t.kind tkind,
               d.status, (SELECT group_concat(DISTINCT tag) FROM tags g WHERE g.entity_id = l.src) tags,
               (SELECT count(*) FROM links x WHERE x.src = l.dst AND x.role NOT LIKE '≈%') roles
             FROM links l JOIN entities s ON s.id = l.src JOIN entities t ON t.id = l.dst
             LEFT JOIN match_decisions d ON d.ext_id = l.src AND d.tr_id = l.dst
             WHERE l.role = ? AND coalesce(l.confidence, 0) <= ?"""
    args = [match.MATCH_ROLE, max_conf]
    if status == "open":
        sql += " AND d.status IS NULL"
    elif status:
        sql += " AND d.status = ?"
        args.append(status)
    if q:
        sql += " AND (s.name_norm LIKE ? OR t.name_norm LIKE ?)"
        args += [f"%{db.norm(q)}%"] * 2
    with conn() as c:
        rows, more = paged(c, sql + " ORDER BY tags IS NULL, roles DESC, l.confidence", args, page)
        rejected = c.execute("""SELECT d.*, s.name sname, t.name tname FROM match_decisions d
                                LEFT JOIN entities s ON s.id = d.ext_id LEFT JOIN entities t ON t.id = d.tr_id
                                WHERE d.status = 'rejected' ORDER BY d.decided DESC LIMIT 100""").fetchall()
    return render(request, "matches.html", rows=rows, rejected=rejected, status=status, q=q, max_conf=max_conf,
                  page=page, more=more)


# ---------- възложители ----------

@app.get("/buyers", response_class=HTMLResponse)
def buyers_page(request: Request, q: str = ""):
    sql = """SELECT buyer_id, buyer_name, count(*) n, sum(value) v, coalesce(avg(bids = 1), 0) single_rate,
               count(DISTINCT winner_id) suppliers,
               (SELECT max(s) FROM (SELECT sum(value) s FROM contracts c2 WHERE c2.buyer_id = c.buyer_id GROUP BY winner_id)) top
             FROM contracts c WHERE buyer_id IS NOT NULL"""
    args = []
    if q:
        sql += " AND buyer_name LIKE ?"
        args.append(f"%{q}%")
    with conn() as c:
        rows = c.execute(sql + " GROUP BY buyer_id HAVING n >= 3 ORDER BY v DESC LIMIT 300", args).fetchall()
    return render(request, "buyers.html", rows=rows, q=q)


# ---------- доклади ----------

def report_response(request, title, rep, fmt, back_url):
    if fmt == "md":
        return PlainTextResponse(report.markdown(title, rep), media_type="text/markdown; charset=utf-8",
                                 headers={"Content-Disposition": 'attachment; filename="report.md"'})
    return render(request, "report.html", title=title, rep=rep, back_url=back_url)


@app.get("/cases/{cid}/report")
def case_report(request: Request, cid: int, format: str = ""):
    with conn() as c:
        case, items, notes, docs = load_case(c, cid)
        ids = [i["entity_id"] for i in items]
        ents, links, _ = graph.connect_all(c, ids) if len(ids) > 1 else (graph.entities(c, ids), [], [])
        rep = report.build(c, ids + [i for i in ents if i not in ids], links)
    return report_response(request, f"Казус: {case['title']}", rep, format, f"/cases/{cid}")


@app.get("/path/report")
def path_report(request: Request, a: str, b: str, date: str = "", groups: str = "", format: str = ""):
    with conn() as c:
        res = graph.shortest_path(c, resolve(c, a), resolve(c, b), parse_date(date), parse_groups(groups))
        if not res:
            raise HTTPException(404, "Няма намерен път")
        nodes, links = res
        rep = report.build(c, nodes, links)
        names = graph.entities(c, [nodes[0], nodes[-1]])
    title = f"Връзка: {names[nodes[0]]['name']} → {names[nodes[-1]]['name']}"
    return report_response(request, title, rep, format, str(request.url).replace("/path/report", "/path"))


@app.post("/e/{eid:path}/refresh")
def refresh(eid: str):
    if not re.fullmatch(r"c:\d{9}|c:\d{13}", eid):
        raise HTTPException(400, "Актуализация от ТР е възможна само за фирма с ЕИК")
    try:
        data = tr_portal.fetch(eid[2:])
    except Exception as ex:  # мрежова грешка или непознат ЕИК: показваме я, не я крием
        raise HTTPException(502, f"Порталът на Агенцията по вписванията не отговори: {ex}")
    if data is None:
        return RedirectResponse(f"/e/{eid}?refreshed=none", status_code=303)
    with conn() as c:
        added = tr_portal.apply(c, eid[2:], data)
    return RedirectResponse(f"/e/{eid}?refreshed={added}", status_code=303)


# ---------- път, флагове, обръчи, поръчки, ПЕП, офшорни ----------

@app.get("/path", response_class=HTMLResponse)
def path_page(request: Request, a: str = "", b: str = "", date: str = "", groups: str = ""):
    d, gs = parse_date(date), parse_groups(groups)
    steps, elements, searched = None, [], bool(a and b)
    if searched:
        with conn() as c:
            res = graph.shortest_path(c, resolve(c, a), resolve(c, b), d, gs)
            if res:
                nodes, links = res
                ents = graph.entities(c, nodes)
                steps = [(ents[n], links[i] if i < len(links) else None) for i, n in enumerate(nodes)]
                elements = graph.to_cy(ents, links, highlight={nodes[0], nodes[-1]})
    via_match = any(link and link["role"].startswith("≈") for _, link in steps or [])
    return render(request, "path.html", a=a, b=b, date=d or "", groups=gs, steps=steps, elements=elements,
                  searched=searched, via_match=via_match)


@app.get("/flags", response_class=HTMLResponse)
def flags_page(request: Request, code: str = "", page: int = Query(1, ge=1)):
    with conn() as c:
        counts = c.execute("SELECT code, count(*) n FROM flags GROUP BY code ORDER BY n DESC").fetchall()
        sql = """SELECT e.id, e.name, e.kind, sum(f.weight) score, group_concat(f.code, ',') codes,
                        group_concat(f.detail, ' · ') details FROM flags f JOIN entities e ON e.id = f.entity_id"""
        args = []
        if code:
            sql += " WHERE f.entity_id IN (SELECT entity_id FROM flags WHERE code=?)"
            args.append(code)
        rows, more = cached(("flags", code, page), lambda: paged(c, sql + " GROUP BY e.id ORDER BY score DESC", args, page))
    return render(request, "flags.html", counts=counts, rows=rows, code=code, page=page, more=more)


@app.get("/rings", response_class=HTMLResponse)
def rings_page(request: Request):
    with conn() as c:
        rings = c.execute("SELECT * FROM ring_info ORDER BY ring_id LIMIT 300").fetchall()
    return render(request, "rings.html", rings=rings)


@app.get("/rings/connect", response_class=HTMLResponse)
def rings_connect(request: Request, a: int = 0, b: int = 0):
    """Кой свързва два обръча: най-кратък път между който и да е член на единия и на другия."""
    steps, elements = None, []
    with conn() as c:
        rings = c.execute("SELECT * FROM ring_info ORDER BY ring_id LIMIT 300").fetchall()
        if a and b:
            A = [r[0] for r in c.execute("SELECT entity_id FROM rings WHERE ring_id=?", (a,))]
            B = [r[0] for r in c.execute("SELECT entity_id FROM rings WHERE ring_id=?", (b,))]
            # обръчите са изчислени без хъбовете, затова търсим през всички видове връзки
            res = graph.shortest_path(c, A, B, groups=tuple(graph.GROUPS), max_depth=8) if A and B else None
            if res:
                nodes, links = res
                ents = graph.entities(c, nodes)
                steps = [(ents[n], links[i] if i < len(links) else None) for i, n in enumerate(nodes)]
                elements = graph.to_cy(ents, links, highlight={nodes[0], nodes[-1]})
    return render(request, "rings_connect.html", rings=rings, a=a, b=b, steps=steps, elements=elements,
                  searched=bool(a and b))


@app.get("/rings/{rid}", response_class=HTMLResponse)
def ring_page(request: Request, rid: int):
    with conn() as c:
        info = c.execute("SELECT * FROM ring_info WHERE ring_id=?", (rid,)).fetchone()
        if not info:
            raise HTTPException(404, "Няма такъв обръч")
        ids = [r[0] for r in c.execute("SELECT entity_id FROM rings WHERE ring_id=?", (rid,))]
        ents = graph.entities(c, ids)
        edges = [r for r in graph.links_of(c, ids, groups=("mgmt", "own", "contract", "family"))
                 if r["src"] in ents and r["dst"] in ents and r["until"] is None]
        members = sorted(ents.values(), key=lambda e: (-e["score"], e["kind"], e["name"]))
        brokers = c.execute("""SELECT b.*, e.name FROM brokers b JOIN entities e ON e.id = b.entity_id
                               WHERE b.ring_id=? ORDER BY b.score DESC LIMIT 15""", (rid,)).fetchall()
    return render(request, "ring.html", info=info, members=members, brokers=brokers, elements=graph.to_cy(ents, edges))


@app.get("/contracts", response_class=HTMLResponse)
def contracts_page(request: Request, q: str = "", single: bool = False, flagged: bool = False,
                   min_value: float = 0, page: int = Query(1, ge=1)):
    flagged = flagged and not request.state.anon
    sql, args = "SELECT c.*, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=c.winner_id) score FROM contracts c WHERE 1", []
    if q:
        sql += " AND (c.buyer_name LIKE ? OR c.winner_name LIKE ? OR c.title LIKE ? OR c.winner_id = ?)"
        args += [f"%{q}%"] * 3 + ["c:" + q.strip()]
    if single:
        sql += " AND c.bids = 1"
    if flagged:
        sql += " AND c.winner_id IN (SELECT entity_id FROM flags)"
    if min_value:
        sql += " AND c.value >= ?"
        args.append(min_value)
    with conn() as c:
        total = c.execute(f"SELECT count(*), coalesce(sum(value),0) FROM ({sql})", args).fetchone()
        rows = c.execute(sql + " ORDER BY c.value DESC LIMIT 100 OFFSET ?", args + [(page - 1) * 100]).fetchall()
    return render(request, "contracts.html", rows=rows, total=total, q=q, single=single, flagged=flagged,
                  min_value=min_value, page=page)


@app.get("/donations", response_class=HTMLResponse)
def donations_page(request: Request, q: str = "", election: int = 0, linked: bool = False, page: int = Query(1, ge=1)):
    sql = """SELECT d.*, (SELECT group_concat(m.dst) FROM links m WHERE m.src = d.donor_id AND m.role LIKE '≈%') matches
             FROM donations d WHERE 1"""
    args = []
    if q:
        sql += " AND (d.donor_name LIKE ? OR d.party LIKE ?)"
        args += [f"%{q}%"] * 2
    if election:
        sql += " AND d.election_id = ?"
        args.append(election)
    if linked:
        sql += " AND d.donor_id IN (SELECT src FROM links WHERE role LIKE '≈%')"
    with conn() as c:
        total = c.execute(f"SELECT count(*), coalesce(sum(amount + value), 0) FROM ({sql})", args).fetchone()
        rows = c.execute(sql + " ORDER BY d.amount + d.value DESC LIMIT 100 OFFSET ?", args + [(page - 1) * 100]).fetchall()
        elections = c.execute("SELECT election_id, election, count(*) n FROM donations GROUP BY election_id ORDER BY election_id DESC").fetchall()
        parties = c.execute("""SELECT party_id, party, count(*) n, sum(amount + value) total FROM donations
                               GROUP BY party_id ORDER BY total DESC LIMIT 15""").fetchall()
    return render(request, "donations.html", rows=rows, total=total, q=q, election=election, linked=linked,
                  elections=elections, parties=parties, page=page)


@app.get("/eufunds", response_class=HTMLResponse)
def eufunds_page(request: Request, q: str = "", flagged: bool = False, period: str = "", page: int = Query(1, ge=1)):
    flagged = flagged and not request.state.anon
    sql = """SELECT p.*, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=p.beneficiary_id) score
             FROM eu_projects p WHERE 1"""
    args = []
    if q:
        sql += " AND (p.beneficiary_name LIKE ? OR p.name LIKE ? OR p.programme LIKE ? OR p.beneficiary_id = ?)"
        args += [f"%{q}%"] * 3 + ["c:" + q.strip()]
    if flagged:
        sql += " AND p.beneficiary_id IN (SELECT entity_id FROM flags)"
    if period:
        sql += " AND p.period = ?"
        args.append(period)
    with conn() as c:
        total = c.execute(f"SELECT count(*), coalesce(sum(eu_budget), 0) FROM ({sql})", args).fetchone()
        rows = c.execute(sql + " ORDER BY p.eu_budget DESC LIMIT 100 OFFSET ?", args + [(page - 1) * 100]).fetchall()
        top = c.execute("""SELECT beneficiary_id, beneficiary_name, count(*) n, sum(eu_budget) total,
                             (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=beneficiary_id) score
                           FROM eu_projects WHERE beneficiary_id LIKE 'c:%' GROUP BY beneficiary_id ORDER BY total DESC LIMIT 15""").fetchall()
    return render(request, "eufunds.html", rows=rows, total=total, q=q, flagged=flagged, period=period, page=page, top=top)


@app.get("/peps", response_class=HTMLResponse)
def peps_page(request: Request, q: str = "", page: int = Query(1, ge=1)):
    with conn() as c:
        rows, more = paged(c, """SELECT e.id, e.name, t.tag, t.detail,
                              (SELECT group_concat(m.dst) FROM links m WHERE m.src = e.id AND m.role LIKE '≈%') matches,
                              (SELECT count(DISTINCT l.dst) FROM links m JOIN links l ON l.src = m.dst AND l.until IS NULL
                               WHERE m.src = e.id AND m.role LIKE '≈%') companies
                            FROM tags t JOIN entities e ON e.id = t.entity_id
                            WHERE t.tag IN ('ПЕП', 'списък за финансиране на тероризма') AND e.name_norm LIKE ?
                            ORDER BY companies DESC, e.name""", [f"%{db.norm(q)}%"], page)
    return render(request, "peps.html", rows=rows, q=q, page=page, more=more)


@app.get("/offshore", response_class=HTMLResponse)
def offshore_page(request: Request):
    with conn() as c:
        tr = c.execute("""SELECT e.id, e.name, group_concat(DISTINCT f.detail) detail FROM flags f
                          JOIN entities e ON e.id = f.entity_id WHERE f.code = 'offshore' GROUP BY e.id LIMIT 500""").fetchall()
        icij = c.execute("""SELECT e.id, e.name, e.kind, e.country, t.detail,
                              (SELECT group_concat(m.dst) FROM links m WHERE m.src = e.id AND m.role LIKE '≈%') matches
                            FROM entities e JOIN tags t ON t.entity_id = e.id AND t.tag = 'Offshore Leaks'
                            WHERE e.country LIKE '%Bulgaria%' ORDER BY matches IS NULL, e.name LIMIT 1000""").fetchall()
    return render(request, "offshore.html", tr=tr, icij=icij)


# ---------- наблюдение ----------

@app.post("/watch/{eid:path}")
def watch_toggle(request: Request, eid: str):
    with conn() as c:
        if c.execute("DELETE FROM watch WHERE entity_id=?", (eid,)).rowcount == 0:
            c.execute("INSERT INTO watch VALUES(?, ?, ?)", (eid, now(), now()))
        c.commit()
    return back(request, f"/e/{eid}")


@app.get("/watch", response_class=HTMLResponse)
def watch_page(request: Request):
    with conn() as c:
        items = c.execute("""SELECT w.*, e.name, e.kind, (SELECT count(*) FROM events ev WHERE ev.entity_id = w.entity_id
                               AND ev.date > substr(coalesce(w.seen,''),1,10)) new FROM watch w JOIN entities e ON e.id = w.entity_id
                             ORDER BY new DESC, e.name""").fetchall()
        events = c.execute("""SELECT ev.*, e.name, ev.date > substr(coalesce(w.seen,''),1,10) is_new FROM watch w
                              CROSS JOIN events ev ON ev.entity_id = w.entity_id JOIN entities e ON e.id = ev.entity_id
                              ORDER BY ev.date DESC LIMIT 300""").fetchall()
        c.execute("UPDATE watch SET seen=?", (now(),))
        c.commit()
    return render(request, "watch.html", items=items, events=events)


# ---------- казуси ----------

@app.get("/cases", response_class=HTMLResponse)
def cases_page(request: Request):
    with conn() as c:
        cases = c.execute("""SELECT c.*, (SELECT count(*) FROM case_items i WHERE i.case_id=c.id) n,
                             (SELECT count(*) FROM case_claims k WHERE k.case_id=c.id) claims
                             FROM cases c ORDER BY id DESC""").fetchall()
    return render(request, "cases.html", cases=cases)


@app.post("/cases")
def case_create(title: str = Form(..., min_length=1, max_length=200), description: str = Form("", max_length=5000),
                entity_id: str = Form("")):
    with conn() as c:
        cid = c.execute("INSERT INTO cases(title, description, created) VALUES(?, ?, ?)", (title, description, now())).lastrowid
        if entity_id:
            c.execute("INSERT OR IGNORE INTO case_items VALUES(?, ?, '', ?)", (cid, entity_id, now()))
        c.commit()
    return RedirectResponse(f"/cases/{cid}", status_code=303)


def load_case(c, cid):
    case = c.execute("SELECT * FROM cases WHERE id=?", (cid,)).fetchone()
    if not case:
        raise HTTPException(404, "Няма такъв казус")
    items = c.execute("""SELECT i.*, e.name, e.kind, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=e.id) score
                         FROM case_items i JOIN entities e ON e.id = i.entity_id WHERE case_id=? ORDER BY i.added""", (cid,)).fetchall()
    notes = c.execute("SELECT * FROM case_notes WHERE case_id=? ORDER BY id DESC", (cid,)).fetchall()
    docs = c.execute("SELECT id, filename, uploaded FROM docs WHERE case_id=? ORDER BY id DESC", (cid,)).fetchall()
    return case, items, notes, docs


@app.get("/cases/{cid}", response_class=HTMLResponse)
def case_page(request: Request, cid: int, date: str = ""):
    with conn() as c:
        case, items, notes, docs = load_case(c, cid)
        ids = [i["entity_id"] for i in items]
        ents, links, missing = graph.connect_all(c, ids, parse_date(date)) if len(ids) > 1 else (graph.entities(c, ids), [], [])
        names = {i: e["name"] for i, e in ents.items()}
        work = dict(claims=casework.claims(c, cid), replies=casework.replies(c, cid), sources=casework.sources(c, cid),
                    blockers={s: casework.blockers(c, cid, s) for s in casework.STATUSES})
    return render(request, "case.html", case=case, items=items, notes=notes, docs=docs, date=date or "", **work,
                  elements=graph.to_cy(ents, links, highlight=set(ids)), missing=[(names.get(a, a), names.get(b, b)) for a, b in missing])


@app.post("/cases/{cid}/add")
def case_add(request: Request, cid: int, entity_id: str = Form(...), note: str = Form("", max_length=2000)):
    with conn() as c:
        load_case(c, cid)
        eid = resolve(c, entity_id)
        if not c.execute("SELECT 1 FROM entities WHERE id=?", (eid,)).fetchone():
            raise HTTPException(404, "Няма такъв обект")
        c.execute("INSERT OR REPLACE INTO case_items VALUES(?, ?, ?, ?)", (cid, eid, note, now()))
        c.commit()
    return back(request, f"/cases/{cid}")


@app.post("/cases/{cid}/remove")
def case_remove(cid: int, entity_id: str = Form(...)):
    with conn() as c:
        c.execute("DELETE FROM case_items WHERE case_id=? AND entity_id=?", (cid, entity_id))
        c.commit()
    return RedirectResponse(f"/cases/{cid}", status_code=303)


@app.post("/cases/{cid}/note")
def case_note(cid: int, text: str = Form(..., min_length=1, max_length=20000)):
    with conn() as c:
        load_case(c, cid)
        c.execute("INSERT INTO case_notes(case_id, created, text) VALUES(?, ?, ?)", (cid, now(), text))
        c.commit()
    return RedirectResponse(f"/cases/{cid}", status_code=303)


@app.post("/cases/{cid}/hypothesis")
def case_hypothesis(cid: int, hypothesis: str = Form("", max_length=5000)):
    with conn() as c:
        load_case(c, cid)
        c.execute("UPDATE cases SET hypothesis=? WHERE id=?", (hypothesis, cid))
        c.commit()
    return RedirectResponse(f"/cases/{cid}#work", status_code=303)


@app.post("/cases/{cid}/status")
def case_status(cid: int, status: str = Form(...)):
    with conn() as c:
        load_case(c, cid)
        problems = casework.set_status(c, cid, status)
    if problems:
        raise HTTPException(409, "Още не може: " + "; ".join(problems))
    return RedirectResponse(f"/cases/{cid}#work", status_code=303)


@app.post("/cases/{cid}/claims")
def claim_add(cid: int, text: str = Form(..., min_length=1, max_length=2000), evidence: str = Form("", max_length=2000),
              url: str = Form("", max_length=2000)):
    with conn() as c:
        load_case(c, cid)
        casework.add_claim(c, cid, text, evidence, url)
        c.commit()
    return RedirectResponse(f"/cases/{cid}#claims", status_code=303)


@app.post("/cases/{cid}/claims/{claim_id}")
def claim_check(request: Request, background: BackgroundTasks, cid: int, claim_id: int, status: str = Form(...),
                how: str = Form("", max_length=2000)):
    with conn() as c:
        load_case(c, cid)
        is_match = c.execute("SELECT ext_id FROM case_claims WHERE id=?", (claim_id,)).fetchone()
        try:
            casework.check_claim(c, cid, claim_id, status, how, request.state.user)
        except ValueError as e:
            raise HTTPException(400, str(e))
    if is_match and is_match["ext_id"]:
        background.add_task(recompute_flags)  # решение за самоличност: флаговете зависят от него
    return RedirectResponse(f"/cases/{cid}#claims", status_code=303)


@app.post("/cases/{cid}/replies")
def reply_add(cid: int, party: str = Form(..., min_length=1, max_length=300), channel: str = Form("", max_length=300),
              asked: str = Form(""), deadline: str = Form("")):
    with conn() as c:
        load_case(c, cid)
        casework.add_reply(c, cid, party, channel, parse_date(asked) or "", parse_date(deadline) or "")
    return RedirectResponse(f"/cases/{cid}#replies", status_code=303)


@app.post("/cases/{cid}/replies/{reply_id}")
def reply_answer(cid: int, reply_id: int, response: str = Form(..., min_length=1, max_length=20000), answered: str = Form("")):
    with conn() as c:
        load_case(c, cid)
        casework.answer_reply(c, cid, reply_id, response, parse_date(answered) or "")
    return RedirectResponse(f"/cases/{cid}#replies", status_code=303)


@app.post("/cases/{cid}/sources")
def source_add(cid: int, title: str = Form(..., min_length=1, max_length=500), kind: str = Form("документ"),
               url: str = Form("", max_length=2000), accessed: str = Form(""), note: str = Form("", max_length=5000),
               confidential: bool = Form(False)):
    with conn() as c:
        load_case(c, cid)
        casework.add_source(c, cid, kind if kind in casework.SOURCE_KINDS else "друго", title, url,
                            parse_date(accessed) or "", note, confidential)
    return RedirectResponse(f"/cases/{cid}#sources", status_code=303)


@app.get("/cases/{cid}/export.json")
def case_export(cid: int):
    with conn() as c:
        case, items, notes, docs = load_case(c, cid)
        ids = [i["entity_id"] for i in items]
        ents, links, missing = graph.connect_all(c, ids)
        out = {"case": dict(case), "entities": [dict(e) for e in ents.values()], "items": [dict(i) for i in items],
               "links": [dict(r) for r in links], "notes": [dict(n) for n in notes],
               "claims": [dict(k) for k in casework.claims(c, cid)], "replies": casework.replies(c, cid),
               "sources": [dict(s) if not s["confidential"] else {"id": s["id"], "kind": s["kind"], "confidential": 1,
                           "title": "поверителен източник", "accessed": s["accessed"]} for s in casework.sources(c, cid)],
               "exported": now(), "disclaimer": "Съвпаденията по име (≈) не са доказана самоличност."}
    return JSONResponse(out, headers={"Content-Disposition": f'attachment; filename="case-{cid}.json"'})


# ---------- документи ----------

def find_entities(c, text):
    """ЕИК, лица и фирми от текста, които са в базата."""
    known, _ = nlp.analyse(c, text)
    words = r"[А-ЯЁЪЬЮЯA-Z][А-Яа-яЁёЪъЬьЮюЯяA-Za-z\-]+"
    for m in set(re.findall(rf"(?:{words}\s+){{1,3}}{words}", text)):  # и известни имена извън модела на nlp
        for r in c.execute("SELECT id FROM entities WHERE name_norm=? LIMIT 5", (db.norm(m),)):
            known.setdefault(r["id"], m)
    return known


@app.get("/docs", response_class=HTMLResponse)
def docs_page(request: Request):
    with conn() as c:
        docs = c.execute("""SELECT d.id, d.filename, d.uploaded, d.case_id, (SELECT count(*) FROM doc_hits h WHERE h.doc_id=d.id) n
                            FROM docs d ORDER BY id DESC""").fetchall()
        cases = c.execute("SELECT * FROM cases ORDER BY id DESC").fetchall()
    return render(request, "docs.html", docs=docs, cases=cases)


@app.post("/docs")
async def docs_upload(file: UploadFile = File(...), case_id: str = Form("")):
    data = await file.read(MAX_UPLOAD + 1)
    if len(data) > MAX_UPLOAD:
        raise HTTPException(413, "Файлът е над 20 MB")
    if not (file.filename or "").lower().endswith((".pdf", ".txt", ".csv", ".html", ".htm", ".md") + ocr.IMAGE_EXT):
        raise HTTPException(400, "Поддържат се PDF, снимки (PNG, JPG, TIFF) и текстови файлове")
    try:
        text, note = await run_in_threadpool(ocr.extract, file.filename, data)  # OCR е бавен: не блокираме сървъра
    except Exception as ex:
        raise HTTPException(400, f"Файлът не може да се прочете: {ex}")
    with conn() as c:
        cid = int(case_id) if case_id.isdigit() else None
        did = c.execute("INSERT INTO docs(case_id, filename, uploaded, text, note) VALUES(?, ?, ?, ?, ?)",
                        (cid, file.filename, now(), text, note)).lastrowid
        hits = find_entities(c, text)
        c.executemany("INSERT INTO doc_hits VALUES(?, ?, ?)", [(did, e, m) for e, m in hits.items()])
        if cid:
            c.executemany("INSERT OR IGNORE INTO case_items VALUES(?, ?, ?, ?)",
                          [(cid, e, f"от документ {file.filename}", now()) for e in hits])
        c.commit()
    return RedirectResponse(f"/docs/{did}", status_code=303)


@app.get("/docs/{did}", response_class=HTMLResponse)
def doc_page(request: Request, did: int):
    with conn() as c:
        doc = c.execute("SELECT * FROM docs WHERE id=?", (did,)).fetchone()
        if not doc:
            raise HTTPException(404, "Няма такъв документ")
        hits = c.execute("""SELECT h.*, e.name, e.kind, (SELECT coalesce(sum(weight),0) FROM flags f WHERE f.entity_id=e.id) score
                            FROM doc_hits h JOIN entities e ON e.id = h.entity_id WHERE doc_id=? ORDER BY score DESC""", (did,)).fetchall()
        _, unknown = nlp.analyse(c, doc["text"] or "")
    return render(request, "doc.html", doc=doc, hits=hits, unknown=unknown)


# ---------- източници ----------

@app.get("/audit", response_class=HTMLResponse)
def audit_page(request: Request):
    with conn() as c:
        rows = c.execute("SELECT * FROM audit ORDER BY at DESC LIMIT 500").fetchall()
        decisions = c.execute("""SELECT d.*, s.name sname, t.name tname FROM match_decisions d
                                 LEFT JOIN entities s ON s.id = d.ext_id LEFT JOIN entities t ON t.id = d.tr_id
                                 ORDER BY d.decided DESC LIMIT 200""").fetchall()
    return render(request, "audit.html", rows=rows, decisions=decisions)


@app.get("/sources", response_class=HTMLResponse)
def sources_page(request: Request):
    with conn() as c:
        meta = db.get_meta(c)
        counts = {r["s"]: r["n"] for r in c.execute(
            "SELECT substr(source, 1, instr(source || ' ', ' ') - 1) s, count(*) n FROM links GROUP BY s")}
    return render(request, "sources.html", meta=meta, counts=counts,
                  tr_files=len([x for x in (meta.get("tr_imported") or "").split(",") if x]))


# ---------- API ----------

@app.get("/api/search")
def api_search(request: Request, q: str = ""):
    with conn() as c:
        return [{"id": r["id"], "name": r["name"], "kind": r["kind"], "score": 0 if request.state.anon else r["score"]}
                for r in db.search(c, q, 15)]


@app.get("/api/graph/{eid:path}")
def api_graph(request: Request, eid: str, depth: int = Query(1, ge=1, le=3), date: str = "", groups: str = ""):
    gs = parse_groups(groups)
    if request.state.anon:
        gs = tuple(g for g in gs if g not in HIDDEN_GROUPS) or ("mgmt", "own")
    with conn() as c:
        ents, edges, truncated = graph.subgraph(c, eid, depth, parse_date(date), gs)
    elements = graph.to_cy(ents, edges, highlight={eid})
    if request.state.anon:
        for el in elements:
            el["data"]["score"] = 0
    return {"elements": elements, "truncated": truncated}


@app.get("/api/entity/{eid:path}")
def api_entity(request: Request, eid: str):
    with conn() as c:
        e = graph.entities(c, [eid]).get(eid)
        if not e:
            raise HTTPException(404, "Няма такъв обект")
        flags = [dict(r) for r in c.execute("SELECT code, detail, weight FROM flags WHERE entity_id=?", (eid,))]
        n = c.execute("SELECT count(*) FROM links WHERE src=? OR dst=?", (eid, eid)).fetchone()[0]
    out = {**{k: e[k] for k in e.keys()}, "flags": flags, "links": n}
    if request.state.anon:
        out.update(flags=[], score=0)
    return out
