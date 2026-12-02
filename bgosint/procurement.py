"""Сигнали в обществените поръчки: картел, фиктивни участници, концентрация, поръчки след дарение.

Всичко е сигнал за проверка. Участниците идват от TED (organisation-*-tenderer), стойностите са обявените.
"""
from collections import defaultdict

from .family import PARENT_ROLE, SIBLING_ROLE

MIN_BUYER_CONTRACTS = 5
MIN_BUYER_VALUE = 100_000
CONCENTRATION = 0.5
COVER_MIN_BIDS = 4
COVER_SHARE = 0.75


class Relations:
    """Защо две фирми не са независими: един обръч, общо лице, роднини, общ адрес."""

    def __init__(self, conn):
        self.ring = {r[0]: r[1] for r in conn.execute("SELECT entity_id, ring_id FROM rings")}
        self.people = defaultdict(set)
        for r in conn.execute("""SELECT src, dst FROM links WHERE src LIKE 'p:%' AND dst LIKE 'c:%'
                                 AND role NOT LIKE '≈%' AND role != 'изпълнител по поръчка'"""):
            self.people[r[1]].add(r[0])
        self.addr = {r[0]: r[1] for r in conn.execute(
            "SELECT id, address_key FROM entities WHERE kind='company' AND address_key IS NOT NULL")}
        self.family = set()
        for r in conn.execute("SELECT src, dst FROM links WHERE role IN (?, ?)", (PARENT_ROLE, SIBLING_ROLE)):
            self.family.add(frozenset(r))
        self.names = {}
        self.conn = conn

    def name(self, eid):
        if eid not in self.names:
            r = self.conn.execute("SELECT name FROM entities WHERE id=?", (eid,)).fetchone()
            self.names[eid] = r[0] if r else eid
        return self.names[eid]

    def why(self, a, b):
        reasons = []
        if self.ring.get(a) and self.ring.get(a) == self.ring.get(b):
            reasons.append(f"един обръч #{self.ring[a]}")
        shared = self.people[a] & self.people[b]
        if shared:
            reasons.append("общо лице: " + ", ".join(sorted(self.name(p) for p in shared)[:3]))
        elif any(frozenset((x, y)) in self.family for x in self.people[a] for y in self.people[b]):
            reasons.append("собственици/управители са възможни роднини")
        if self.addr.get(a) and self.addr.get(a) == self.addr.get(b):
            reasons.append("общ адрес на управление")
        return "; ".join(reasons)


# Съперничество има само в процедура с един победител: при обособени позиции всеки печели своя част.
SINGLE_WINNER = "(SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1)"


def run(conn, add):
    rel = Relations(conn)
    # 1) свързани фирми, които участват една срещу друга в една процедура
    pairs = conn.execute("""SELECT a.bidder_id a, b.bidder_id b, count(*) n, sum(a.won) wa, sum(b.won) wb
                            FROM tenders a JOIN tenders b ON a.notice = b.notice AND a.bidder_id < b.bidder_id
                            WHERE a.notice IN (SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1)
                            GROUP BY a.bidder_id, b.bidder_id""").fetchall()
    for p in pairs:
        why = rel.why(p["a"], p["b"])
        if why:
            for x, y in ((p["a"], p["b"]), (p["b"], p["a"])):
                add(x, "collusion", f"участва срещу {rel.name(y)} в {p['n']} процедури, а са свързани ({why})", 4)
        elif p["n"] >= 3 and p["wa"] and p["wb"]:
            for x, y in ((p["a"], p["b"]), (p["b"], p["a"])):
                add(x, "bid_rotation", f"редува победите с {rel.name(y)}: {p['n']} общи процедури, "
                                       f"{p['wa'] if x == p['a'] else p['wb']} спечелени", 2)
    # 2) фиктивен участник: много участия, нито една победа, почти винаги губи от един и същ
    for r in conn.execute(f"""SELECT bidder_id, count(*) n FROM tenders WHERE notice IN (SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1) GROUP BY bidder_id
                              HAVING n >= {COVER_MIN_BIDS} AND sum(won) = 0""").fetchall():
        top = conn.execute("""SELECT w.bidder_id, count(*) k FROM tenders t JOIN tenders w ON w.notice = t.notice AND w.won = 1
                              WHERE t.bidder_id = ? AND t.notice IN (SELECT notice FROM tenders GROUP BY notice HAVING sum(won) = 1) GROUP BY w.bidder_id ORDER BY k DESC LIMIT 1""", (r[0],)).fetchone()
        if top and top["k"] / r["n"] >= COVER_SHARE:
            add(r[0], "cover_bidder", f"{r['n']} участия без победа; в {top['k']} печели {rel.name(top[0])}", 2)
            add(top[0], "cover_bidder", f"постоянен губещ съперник: {rel.name(r[0])} ({top['k']} процедури)", 2)
    # 3) концентрация при възложител и повтарящи се двойки с една оферта
    totals = {r[0]: (r[1], r[2] or 0) for r in conn.execute(
        "SELECT buyer_id, count(*), sum(value) FROM public_contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id")}
    for r in conn.execute("""SELECT buyer_id, buyer_name, winner_id, count(*) n, sum(value) v, coalesce(sum(bids = 1), 0) single
                             FROM public_contracts WHERE buyer_id IS NOT NULL GROUP BY buyer_id, winner_id""").fetchall():
        n_all, v_all = totals.get(r["buyer_id"], (0, 0))
        if n_all >= MIN_BUYER_CONTRACTS and v_all >= MIN_BUYER_VALUE and (r["v"] or 0) / v_all >= CONCENTRATION:
            add(r["winner_id"], "concentration",
                f"{100 * (r['v'] or 0) / v_all:.0f}% от поръчките на {r['buyer_name']} ({r['v'] or 0:,.0f} € от {v_all:,.0f} €)", 2)
        if (r["single"] or 0) >= 3:
            add(r["winner_id"], "single_bid_pair", f"{r['single']} поръчки с една оферта от {r['buyer_name']}", 3)
    # 4) поръчка до година след дарение (от фирмата или от неин собственик/управител, ≈ по име)
    for r in conn.execute("""
        WITH donor_firm AS (
          SELECT m.dst cid, d.date, d.party, d.donor_name FROM donations d
            JOIN links m ON m.src = d.donor_id AND m.role LIKE '≈%' AND m.dst LIKE 'c:%'
          UNION
          SELECT l.dst, d.date, d.party, d.donor_name FROM donations d
            JOIN links m ON m.src = d.donor_id AND m.role LIKE '≈%'
            JOIN links l ON l.src = m.dst AND l.dst LIKE 'c:%' AND l.role NOT LIKE '≈%' AND l.role != 'изпълнител по поръчка')
        SELECT f.cid, f.party, f.donor_name, f.date, min(c.date) cdate, count(*) n, sum(c.value) v
        FROM donor_firm f JOIN public_contracts c ON c.winner_id = f.cid AND c.date BETWEEN f.date AND date(f.date, '+365 days')
        GROUP BY f.cid, f.party""").fetchall():
        add(r["cid"], "donation_then_contract",
            f"{r['donor_name']} дарява на {r['party']} ({r['date']}); след това {r['n']} поръчки за {r['v'] or 0:,.0f} € "
            "(кой контролира възложителя не се проверява автоматично)", 2)
