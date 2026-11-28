"""Обхождане на графа: околност на обект и най-кратък път между два обекта към дата."""

CHUNK = 400


def _chunks(ids):
    ids = list(ids)
    for i in range(0, len(ids), CHUNK):
        yield ids[i:i + CHUNK]


def links_of(conn, ids, date=None):
    rows = {}
    for chunk in _chunks(ids):
        qm = ",".join("?" * len(chunk))
        sql = f"SELECT * FROM links WHERE (src IN ({qm}) OR dst IN ({qm}))"
        args = chunk + chunk
        if date:
            sql += " AND since <= ? AND (until IS NULL OR until > ?)"
            args += [date, date]
        for r in conn.execute(sql, args):
            rows[(r["src"], r["dst"], r["role"], r["since"])] = r
    return list(rows.values())


def entities(conn, ids):
    out = {}
    for chunk in _chunks(ids):
        qm = ",".join("?" * len(chunk))
        for r in conn.execute(f"SELECT * FROM entities WHERE id IN ({qm})", chunk):
            out[r["id"]] = r
    return out


def subgraph(conn, center, depth=1, date=None, limit=400):
    nodes, frontier, edges = {center}, {center}, {}
    for _ in range(depth):
        new = set()
        for r in links_of(conn, frontier, date):
            edges[(r["src"], r["dst"], r["role"], r["since"])] = r
            new |= {r["src"], r["dst"]} - nodes
        nodes |= new
        frontier = new
        if not frontier or len(nodes) > limit:
            break
    return entities(conn, nodes), list(edges.values())


def shortest_path(conn, a, b, date=None, max_depth=6, max_nodes=200_000):
    """Връща (възли, връзки) по пътя от a до b или None."""
    if a == b:
        return [a], []
    parent = {a: None}
    frontier = [a]
    # shortcut: еднопосочно BFS; при бавни заявки върху целия регистър -> двупосочно.
    for _ in range(max_depth):
        fset, nxt = set(frontier), []
        for r in links_of(conn, frontier, date):
            for x, y in ((r["src"], r["dst"]), (r["dst"], r["src"])):
                if x in fset and y not in parent:
                    parent[y] = (x, r)
                    nxt.append(y)
                    if y == b:
                        nodes, links = [b], []
                        while parent[nodes[-1]]:
                            prev, link = parent[nodes[-1]]
                            nodes.append(prev)
                            links.append(link)
                        return nodes[::-1], links[::-1]
        frontier = nxt
        if not frontier or len(parent) > max_nodes:
            break
    return None
