"""Compares the analysis results of two databases row by row (Python vs Rust on identical copies).

Usage: python rust/tools/parity_analysis.py D:\\osint\\parity.db D:\\osint\\parity_rs.db [--rings]
Compares flags, pep_risk, the ≈ matches (assessment and reasons), private beneficiaries, and the relatives;
with --rings also the rings: the small groups exactly, the large ones (Louvain) only as a count.
"""
import argparse
import sqlite3
from collections import Counter

TABLES = {
    "flags": "SELECT entity_id, code, detail, weight FROM flags",
    "pep_risk": "SELECT contract, company, official, who, L, B, V, R, reasons FROM pep_risk",
    "≈ matches": "SELECT src, dst, confidence, note FROM links WHERE role = '≈ възможно същото лице'",
    "private_buyers": "SELECT id FROM private_buyers",
    "relatives": "SELECT src, dst, role, confidence FROM links WHERE source = 'анализ на имената'",
}


def load(path, sql):
    c = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    return Counter(tuple(r) for r in c.execute(sql))


def rings(path):
    c = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    groups = {}
    for rid, eid in c.execute("SELECT ring_id, entity_id FROM rings"):
        groups.setdefault(rid, set()).add(eid)
    small = {frozenset(g) for g in groups.values() if len(g) <= 300}
    return small, len(groups)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("a")
    p.add_argument("b")
    p.add_argument("--rings", action="store_true")
    a = p.parse_args()
    bad = 0
    for name, sql in TABLES.items():
        x, y = load(a.a, sql), load(a.b, sql)
        only_x, only_y = x - y, y - x
        print(f"{name}: {sum(x.values())} vs {sum(y.values())} rows; only in A {sum(only_x.values())}, only in B {sum(only_y.values())}")
        for r in list(only_x)[:3]:
            print("   A:", r)
        for r in list(only_y)[:3]:
            print("   B:", r)
        bad += bool(only_x or only_y)
    if a.rings:
        (sx, nx), (sy, ny) = rings(a.a), rings(a.b)
        print(f"rings: {nx} vs {ny}; groups up to 300 members: {len(sx)} vs {len(sy)}, matching {len(sx & sy)}")
    raise SystemExit(1 if bad else 0)


if __name__ == "__main__":
    main()
