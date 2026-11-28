"""Команден ред: python -m bgosint <команда>

  update [--days 30] [--months 12]   сваля и внася всичко, после пресмята флаговете и обръчите
  tr-download [--days N | --since ГГГГ-ММ-ДД]
  tr-import [папка]                  по подразбиране data/tr
  ted [--months 12]
  opensanctions [--no-download]
  icij [--no-download]
  donations                          дарения за партии от ЕРИК (Сметна палата)
  eufunds [--no-download]            еврофондове от Kohesio
  analyze                            червени флагове и обръчи
"""
import argparse
import os

from . import analysis, db, donations, eufunds, icij, ingest_tr, opensanctions, ted, tr_download

SOURCES = ["update", "tr-download", "tr-import", "ted", "opensanctions", "icij", "donations", "eufunds", "analyze"]


def main(argv=None):
    p = argparse.ArgumentParser(prog="bgosint", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("command", choices=SOURCES)
    p.add_argument("path", nargs="?")
    p.add_argument("--db", default=os.environ.get("BGOSINT_DB", "bgosint.db"))
    p.add_argument("--data", default=os.environ.get("BGOSINT_DATA", "data"), help="папка за свалените файлове")
    p.add_argument("--days", type=int, default=30)
    p.add_argument("--since")
    p.add_argument("--months", type=int, default=12)
    p.add_argument("--no-download", action="store_true")
    a = p.parse_args(argv)
    conn = db.connect(a.db)
    c = a.command
    d = lambda *p: os.path.join(a.data, *p)  # noqa: E731
    if c in ("update", "tr-download"):
        tr_download.run(d("tr"), days=a.days, since=a.since)
    if c in ("update", "tr-import"):
        ingest_tr.run(a.path or d("tr"), conn)
    if c in ("update", "ted"):
        ted.run(conn, a.months)
    if c in ("update", "opensanctions"):
        if not a.no_download:
            opensanctions.download(d("opensanctions"))
        opensanctions.run(conn, d("opensanctions"))
    if c in ("update", "icij"):
        if not a.no_download and not os.path.exists(d("icij", "full-oldb.zip")):
            icij.download(d("icij", "full-oldb.zip"))
        icij.run(conn, d("icij", "full-oldb.zip"))
    if c in ("update", "donations"):
        donations.run(conn)
    if c in ("update", "eufunds"):
        if not a.no_download:
            eufunds.download(d("kohesio"))
        eufunds.run(conn, d("kohesio"))
    if c != "tr-download":
        db.reindex(conn)
        analysis.run(conn)


if __name__ == "__main__":
    main()
