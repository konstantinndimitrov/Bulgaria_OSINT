"""Обхождане на графа: околност, най-кратък път, връзки между много обекти; филтър по дата и вид връзка."""
from .ingest_tr import OWNER_ROLES
from .ted import ROLE as CONTRACT_ROLE

CHUNK = 400
GROUPS = {"mgmt": "управление", "own": "собственост", "contract": "поръчки", "donation": "дарения", "match": "съвпадения",
          "family": "роднини", "debt": "запори и залози"}
DEFAULT_GROUPS = ("mgmt", "own", "contract", "donation", "match", "family")


def group(role):
    if role.startswith(("≈ възможен родител", "≈ възможен брат")):
        return "family"
    if role.startswith("≈"):
        return "match"
    if role == "дарител":
        return "donation"
    if role == CONTRACT_ROLE:
        return "contract"
    if role in OWNER_ROLES or any(w in role for w in ("офшор", "акционер", "бенефициент", "дял")):
        return "own"
    if any(w in role for w in ("запор", "залог", "длъжник", "кредитор")):
        return "debt"
    return "mgmt"


def _chunks(ids):
    ids = list(ids)
    for i in range(0, len(ids), CHUNK):
        yield ids[i:i + CHUNK]


def links_of(conn, ids, date=None, groups=DEFAULT_GROUPS):
    rows = {}
    for chunk in _chunks(ids):
        qm = ",".join("?" * len(chunk))
        sql = f"SELECT * FROM links WHERE (src IN ({qm}) OR dst IN ({qm}))"
        args = chunk + chunk
        if date:
            sql += " AND since <= ? AND (until IS NULL OR until > ?)"
            args += [date, date]
        for r in conn.execute(sql, args):
            if group(r["role"]) in groups:
                rows[(r["src"], r["dst"], r["role"], r["since"])] = r
    return list(rows.values())


def entities(conn, ids):
    out = {}
    for chunk in _chunks(ids):
        qm = ",".join("?" * len(chunk))
        for r in conn.execute(f"""SELECT e.*, (SELECT coalesce(sum(weight), 0) FROM flags f WHERE f.entity_id = e.id) score,
                                  (SELECT group_concat(DISTINCT tag) FROM tags t WHERE t.entity_id = e.id) tags
                                  FROM entities e WHERE id IN ({qm})""", chunk):
            out[r["id"]] = r
    return out


HUB = 40  # след първата стъпка не разгръщаме обекти с повече връзки (възложители, банки, агенти)


def subgraph(conn, centers, depth=1, date=None, groups=DEFAULT_GROUPS, limit=350):
    centers = [centers] if isinstance(centers, str) else list(centers)
    nodes, frontier, edges, truncated = set(centers), set(centers), {}, False
    for step in range(depth):
        new = set()
        rows = links_of(conn, frontier, date, groups)
        if step:
            deg = {}
            for r in rows:
                for n in (r["src"], r["dst"]):
                    deg[n] = deg.get(n, 0) + 1
            hubs = {n for n in frontier if deg.get(n, 0) > HUB}
            kept = [r for r in rows if not ({r["src"], r["dst"]} & hubs) or {r["src"], r["dst"]} <= nodes]
            truncated |= len(kept) < len(rows)
            rows = kept
        for r in rows:
            if len(nodes) + len(new) >= limit and not ({r["src"], r["dst"]} <= nodes):
                truncated = True
                continue
            edges[(r["src"], r["dst"], r["role"], r["since"])] = r
            new |= {r["src"], r["dst"]} - nodes
        nodes |= new
        frontier = new
        if not frontier or truncated:
            break
    return entities(conn, nodes), list(edges.values()), truncated


def shortest_path(conn, a, b, date=None, groups=DEFAULT_GROUPS, max_depth=6, max_nodes=200_000):
    """Връща (възли, връзки) по пътя от a до b или None. Двупосочно търсене в ширина.
    a и b може да са и множества (напр. всички членове на два обръча): намира най-късия път между тях."""
    A = [a] if isinstance(a, str) else list(a)
    B = [b] if isinstance(b, str) else list(b)
    common = set(A) & set(B)
    if common:
        return [next(iter(common))], []
    par = {x: None for x in A}, {x: None for x in B}
    front = A, B
    for _ in range(max_depth):
        side = 0 if len(front[0]) <= len(front[1]) else 1  # разширяваме по-малкия фронт
        fset, nxt = set(front[side]), []
        for r in links_of(conn, front[side], date, groups):
            for x, y in ((r["src"], r["dst"]), (r["dst"], r["src"])):
                if x in fset and y not in par[side]:
                    par[side][y] = (x, r)
                    nxt.append(y)
                    if y in par[1 - side]:
                        return _join(par, y)
        front = (nxt, front[1]) if side == 0 else (front[0], nxt)
        if not nxt or len(par[0]) + len(par[1]) > max_nodes:
            break
    return None


def _join(par, meet):
    left, llinks, n = [meet], [], meet
    while par[0][n]:
        n, link = par[0][n]
        left.append(n)
        llinks.append(link)
    right, rlinks, n = [], [], meet
    while par[1][n]:
        n, link = par[1][n]
        right.append(n)
        rlinks.append(link)
    return left[::-1] + right, llinks[::-1] + rlinks


def connect_all(conn, ids, date=None, groups=DEFAULT_GROUPS):
    """Най-кратки пътища между всички двойки (за казуси). Връща възли, връзки и непсвързаните двойки."""
    nodes, links, missing = set(ids), {}, []
    ids = list(ids)[:12]
    for i, a in enumerate(ids):
        for b in ids[i + 1:]:
            res = shortest_path(conn, a, b, date, groups)
            if res:
                nodes |= set(res[0])
                for r in res[1]:
                    links[(r["src"], r["dst"], r["role"], r["since"])] = r
            else:
                missing.append((a, b))
    return entities(conn, nodes), list(links.values()), missing


def to_cy(ents, edges, highlight=()):
    nodes = [{"data": {"id": i, "label": e["name"], "kind": e["kind"], "score": e["score"] or 0,
                       "tags": e["tags"] or "", "hl": i in highlight}} for i, e in ents.items()]
    links = [{"data": {"id": f'{r["src"]}|{r["dst"]}|{r["role"]}|{r["since"]}', "source": r["src"], "target": r["dst"],
                       "label": r["role"] + (f" {r['confidence']}%" if r["confidence"] else ""),
                       "group": group(r["role"]), "since": r["since"], "until": r["until"],
                       "doc": r["source"], "note": r["note"], "confidence": r["confidence"]}}
             for r in edges if r["src"] in ents and r["dst"] in ents]
    return nodes + links
