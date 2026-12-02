//! Обръчи и посредници (compute_rings, compute_brokers в bgosint/analysis.py).
//! Обръч: общност от фирми, свързани чрез общи лица (управление/собственост), без хъбове.
//! Посредник: лице, през което минават пътищата в обръча (betweenness) или чието премахване го разделя.
use std::collections::{BTreeSet, HashMap, VecDeque};

use anyhow::Result;
use rusqlite::{params, Connection};

use crate::labels::CONTRACT_ROLE;
use crate::util::{f, s};
use crate::rows;

const HUB_LIMIT: usize = 60; // лица с повече връзки (регистрационни агенти) не свързват обръчи
const MIN_COMPANIES: usize = 3;
const LOUVAIN_ABOVE: usize = 300; // голям компонент: разделя се на общности
const MAX_BROKER_RING: usize = 400; // shortcut: за много големи групи betweenness е бавен; там посредниците не се изчисляват

/// Неориентиран граф без хъбовете: възлите са номера, имената – в `ids`.
pub struct Graph {
    pub ids: Vec<String>,
    pub adj: Vec<Vec<usize>>,
}

impl Graph {
    fn build(conn: &Connection) -> Result<(Graph, usize)> {
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut ids: Vec<String> = vec![];
        let mut adj: Vec<BTreeSet<usize>> = vec![];
        let mut node = |id: &str, ids: &mut Vec<String>, adj: &mut Vec<BTreeSet<usize>>| -> usize {
            *index.entry(id.to_string()).or_insert_with(|| {
                ids.push(id.to_string());
                adj.push(BTreeSet::new());
                ids.len() - 1
            })
        };
        // акции (напр. от борсата) не са контрол върху фирмата
        let mut stmt = conn.prepare(&format!(
            "SELECT src, dst FROM links WHERE until IS NULL AND role NOT LIKE '≈%'
             AND role NOT IN ('{CONTRACT_ROLE}', 'дарител', 'декларирани акции (КПК)') AND src NOT LIKE 'icij:%'"
        ))?;
        let mut q = stmt.query([])?;
        while let Some(r) = q.next()? {
            let (a, b): (String, String) = (r.get(0)?, r.get(1)?);
            let (x, y) = (node(&a, &mut ids, &mut adj), node(&b, &mut ids, &mut adj));
            if x != y {
                adj[x].insert(y);
                adj[y].insert(x);
            }
        }
        let hubs: Vec<bool> = adj.iter().map(|n| n.len() > HUB_LIMIT).collect();
        let n_hubs = hubs.iter().filter(|h| **h).count();
        let adj = adj.into_iter().enumerate().map(|(i, n)| if hubs[i] { vec![] } else { n.into_iter().filter(|j| !hubs[*j]).collect() }).collect();
        // хъбовете остават като изолирани възли без връзки: в компонент с под 3 фирми, т.е. не влизат в обръч
        Ok((Graph { ids, adj }, n_hubs))
    }

    fn components(&self) -> Vec<Vec<usize>> {
        let mut seen = vec![false; self.ids.len()];
        let mut out = vec![];
        for start in 0..self.ids.len() {
            if seen[start] || self.adj[start].is_empty() {
                continue;
            }
            let (mut comp, mut queue) = (vec![], VecDeque::from([start]));
            seen[start] = true;
            while let Some(v) = queue.pop_front() {
                comp.push(v);
                for &w in &self.adj[v] {
                    if !seen[w] {
                        seen[w] = true;
                        queue.push_back(w);
                    }
                }
            }
            out.push(comp);
        }
        out
    }

    fn companies(&self, nodes: &[usize]) -> usize {
        nodes.iter().filter(|n| self.ids[**n].starts_with("c:")).count()
    }
}

/// Louvain (модулярност, резолюция 1) върху подграфа: детерминиран ред на възлите.
/// shortcut: networkx разбърква възлите със seed=1, затова големите групи се делят малко различно от Python.
fn louvain(g: &Graph, nodes: &[usize]) -> Vec<Vec<usize>> {
    let local: HashMap<usize, usize> = nodes.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    // претеглен граф на текущото ниво: съседи с тегла
    let mut adj: Vec<HashMap<usize, f64>> = nodes
        .iter()
        .map(|n| g.adj[*n].iter().filter_map(|w| local.get(w)).map(|w| (*w, 1.0)).collect())
        .collect();
    let mut members: Vec<Vec<usize>> = nodes.iter().map(|n| vec![*n]).collect();
    loop {
        let n = adj.len();
        // симетрична матрица A (A_ii – връзките вътре в свитата общност): степен k_i = Σ_j A_ij, 2m = Σ k_i
        let k: Vec<f64> = adj.iter().map(|a| a.values().sum()).collect();
        let m2: f64 = k.iter().sum();
        if m2 == 0.0 {
            break;
        }
        let mut comm: Vec<usize> = (0..n).collect();
        let mut tot: Vec<f64> = k.clone();
        let mut improved = false;
        loop {
            let mut moved = false;
            for i in 0..n {
                let ki = k[i];
                let old = comm[i];
                let mut links: HashMap<usize, f64> = HashMap::new();
                for (j, w) in &adj[i] {
                    if *j != i {
                        *links.entry(comm[*j]).or_default() += w;
                    }
                }
                tot[old] -= ki;
                let gain = |c: usize, l: f64| l - tot[c] * ki / m2;
                let (mut best, mut best_gain) = (old, gain(old, links.get(&old).copied().unwrap_or(0.0)));
                let mut cands: Vec<(&usize, &f64)> = links.iter().collect();
                cands.sort_by_key(|(c, _)| **c);
                for (c, l) in cands {
                    let g = gain(*c, *l);
                    if g > best_gain + 1e-12 {
                        best = *c;
                        best_gain = g;
                    }
                }
                tot[best] += ki;
                if best != old {
                    comm[i] = best;
                    moved = true;
                    improved = true;
                }
            }
            if !moved {
                break;
            }
        }
        if !improved {
            break;
        }
        // нивото се свива: общностите стават възли
        let mut renum: HashMap<usize, usize> = HashMap::new();
        for c in &comm {
            let next = renum.len();
            renum.entry(*c).or_insert(next);
        }
        let mut next_adj: Vec<HashMap<usize, f64>> = vec![HashMap::new(); renum.len()];
        let mut next_members: Vec<Vec<usize>> = vec![vec![]; renum.len()];
        for i in 0..n {
            let ci = renum[&comm[i]];
            next_members[ci].extend(members[i].iter().copied());
            for (j, w) in &adj[i] {
                *next_adj[ci].entry(renum[&comm[*j]]).or_default() += w;
            }
        }
        adj = next_adj;
        members = next_members;
    }
    members
}

/// Betweenness (Brandes), нормализирано като в networkx за неориентиран граф: / ((n-1)(n-2)).
fn betweenness(g: &Graph, nodes: &[usize]) -> HashMap<usize, f64> {
    let local: HashMap<usize, usize> = nodes.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    let adj: Vec<Vec<usize>> = nodes.iter().map(|n| g.adj[*n].iter().filter_map(|w| local.get(w).copied()).collect()).collect();
    let n = nodes.len();
    let mut bc = vec![0.0; n];
    for s in 0..n {
        let (mut stack, mut pred, mut sigma, mut dist) = (vec![], vec![vec![]; n], vec![0.0; n], vec![-1i64; n]);
        sigma[s] = 1.0;
        dist[s] = 0;
        let mut queue = VecDeque::from([s]);
        while let Some(v) = queue.pop_front() {
            stack.push(v);
            for &w in &adj[v] {
                if dist[w] < 0 {
                    dist[w] = dist[v] + 1;
                    queue.push_back(w);
                }
                if dist[w] == dist[v] + 1 {
                    sigma[w] += sigma[v];
                    pred[w].push(v);
                }
            }
        }
        let mut delta = vec![0.0; n];
        while let Some(w) = stack.pop() {
            for &v in &pred[w] {
                delta[v] += sigma[v] / sigma[w] * (1.0 + delta[w]);
            }
            if w != s {
                bc[w] += delta[w];
            }
        }
    }
    let scale = if n > 2 { 1.0 / ((n - 1) as f64 * (n - 2) as f64) } else { 0.0 };
    nodes.iter().enumerate().map(|(i, v)| (*v, bc[i] * scale)).collect()
}

/// Точки на прекъсване (без тях групата се разпада), Тарян.
fn articulation(g: &Graph, nodes: &[usize]) -> BTreeSet<usize> {
    let local: HashMap<usize, usize> = nodes.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    let adj: Vec<Vec<usize>> = nodes.iter().map(|n| g.adj[*n].iter().filter_map(|w| local.get(w).copied()).collect()).collect();
    let n = nodes.len();
    let (mut disc, mut low, mut out) = (vec![usize::MAX; n], vec![0; n], BTreeSet::new());
    let mut time = 0;
    for root in 0..n {
        if disc[root] != usize::MAX {
            continue;
        }
        // итеративно DFS: (възел, родител, следващ съсед)
        let mut stack = vec![(root, usize::MAX, 0usize)];
        let mut children = 0;
        disc[root] = time;
        low[root] = time;
        time += 1;
        while let Some(&mut (v, parent, ref mut i)) = stack.last_mut() {
            if *i < adj[v].len() {
                let w = adj[v][*i];
                *i += 1;
                if disc[w] == usize::MAX {
                    disc[w] = time;
                    low[w] = time;
                    time += 1;
                    if v == root {
                        children += 1;
                    }
                    stack.push((w, v, 0));
                } else if w != parent {
                    low[v] = low[v].min(disc[w]);
                }
            } else {
                stack.pop();
                if parent != usize::MAX {
                    low[parent] = low[parent].min(low[v]);
                    if parent != root && low[v] >= disc[parent] {
                        out.insert(nodes[parent]);
                    }
                }
            }
        }
        if children > 1 {
            out.insert(nodes[root]);
        }
    }
    out
}

/// Пресмята обръчите и посредниците наново.
pub fn run(conn: &Connection) -> Result<(usize, usize)> {
    let (g, hubs) = Graph::build(conn)?;
    let mut score: HashMap<String, f64> = HashMap::new();
    for r in rows(conn, "SELECT entity_id, sum(weight) s FROM flags GROUP BY entity_id", [])? {
        score.insert(s(&r, "entity_id").into(), f(&r, "s"));
    }
    let mut value: HashMap<String, f64> = HashMap::new();
    for r in rows(conn, "SELECT winner_id id, sum(value) v FROM public_contracts GROUP BY winner_id", [])? {
        *value.entry(s(&r, "id").into()).or_default() += f(&r, "v");
    }
    for r in rows(conn, "SELECT beneficiary_id id, sum(eu_budget) v FROM eu_projects GROUP BY beneficiary_id", [])? {
        *value.entry(s(&r, "id").into()).or_default() += f(&r, "v");
    }
    let sc = |n: usize| score.get(&g.ids[n]).copied().unwrap_or(0.0);
    let val = |n: usize| value.get(&g.ids[n]).copied().unwrap_or(0.0);
    let mut groups: Vec<Vec<usize>> = vec![];
    for comp in g.components() {
        if g.companies(&comp) < MIN_COMPANIES {
            continue;
        }
        if comp.len() > LOUVAIN_ABOVE {
            groups.extend(louvain(&g, &comp).into_iter().filter(|c| g.companies(c) >= MIN_COMPANIES));
        } else {
            groups.push(comp);
        }
    }
    let total = |c: &[usize]| (c.iter().map(|n| sc(*n)).sum::<f64>(), c.iter().map(|n| val(*n)).sum::<f64>(), c.len());
    groups.sort_by(|a, b| {
        let (x, y) = (total(a), total(b));
        y.0.total_cmp(&x.0).then(y.1.total_cmp(&x.1)).then(y.2.cmp(&x.2))
    });
    let names: HashMap<String, String> = rows(conn, "SELECT id, name FROM entities", [])?.iter().map(|r| (s(r, "id").to_string(), s(r, "name").to_string())).collect();
    // транзакцията е на извикващия (analysis::run): вложена тук не може
    conn.execute("DELETE FROM rings", [])?;
    conn.execute("DELETE FROM ring_info", [])?;
    conn.execute("DELETE FROM brokers", [])?;
    for (i, comp) in groups.iter().enumerate() {
        let rid = i as i64 + 1;
        let companies: Vec<usize> = comp.iter().copied().filter(|n| g.ids[*n].starts_with("c:")).collect();
        let mut top = companies[0];
        for &c in &companies[1..] {
            if (sc(c), val(c), g.adj[c].len()) > (sc(top), val(top), g.adj[top].len()) {
                top = c;
            }
        }
        for n in comp {
            conn.execute("INSERT INTO rings VALUES(?, ?)", params![rid, g.ids[*n]])?;
        }
        let (score_sum, value_sum, _) = total(comp);
        let top_id = &g.ids[top];
        conn.execute(
            "INSERT INTO ring_info VALUES(?, ?, ?, ?, ?, ?)",
            params![rid, names.get(top_id).unwrap_or(top_id), companies.len(), comp.len() - companies.len(), score_sum, value_sum],
        )?;
        if comp.len() > MAX_BROKER_RING {
            continue;
        }
        let cut = articulation(&g, comp);
        let bc = betweenness(&g, comp);
        for n in comp {
            let id = &g.ids[*n];
            let b = bc[n];
            if id.starts_with("p:") && (b >= 0.1 || cut.contains(n)) {
                let rounded: f64 = format!("{b:.3}").parse().unwrap_or(b);
                conn.execute("INSERT INTO brokers VALUES(?, ?, ?, ?)", params![id, rid, rounded, cut.contains(n) as i64])?;
            }
        }
    }
    Ok((groups.len(), hubs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_and_broker() {
        let (_d, c) = crate::db::test_db();
        // две фирми на Иван и две на Мария; Петър ги свързва: без него обръчът се разпада
        c.execute_batch(
            "INSERT INTO entities(id, kind, name) VALUES('c:1','company','А'),('c:2','company','Б'),('c:3','company','В'),('c:4','company','Г'),
               ('p:i','person','Иван'),('p:m','person','Мария'),('p:p','person','Петър');
             INSERT INTO links(src, dst, role, since, source) VALUES
               ('p:i','c:1','управител','','ТР'),('p:i','c:2','управител','','ТР'),
               ('p:m','c:3','управител','','ТР'),('p:m','c:4','управител','','ТР'),
               ('p:p','c:2','съдружник','','ТР'),('p:p','c:3','съдружник','','ТР');",
        )
        .unwrap();
        assert_eq!(run(&c).unwrap(), (1, 0));
        let (companies, persons): (i64, i64) = c.query_row("SELECT companies, persons FROM ring_info", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((companies, persons), (4, 3));
        let art: i64 = c.query_row("SELECT articulation FROM brokers WHERE entity_id='p:p'", [], |r| r.get(0)).unwrap();
        assert_eq!(art, 1);
    }
}
