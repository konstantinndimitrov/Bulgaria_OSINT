"""Команден ред: python -m bgosint <команда>

  update [--days 30] [--months 12]   сваля и внася всичко, после пресмята анализите
  daily                              нощно обновяване: последните дни, после известия
  tr-download [--days N | --since ГГГГ-ММ-ДД]
  tr-import [папка]                  по подразбиране data/tr
  ted [--months 12]                  поръчки над европейските прагове (TED)
  eop [--no-download]                всички национални поръчки (ЦАИС ЕОП и РОП)
  opensanctions [--no-download]      ПЕП, мандати, санкции
  icij [--no-download]
  donations                          дарения за партии от ЕРИК (Сметна палата)
  eufunds [--no-download]            еврофондове от Kohesio
  isun [--no-download]               изпълнители и подизпълнители по еврофондовете (ИСУН 2020)
  subsidies [--no-download]          земеделски субсидии (ДФ „Земеделие“)
  cik [--no-download]                кандидати на местните избори 2023 (ЦИК)
  parliament [--no-download]         депутати: мандати, комисии, законопроекти (parliament.bg); министри (Wikidata)
  declarations [--years 2025,2024]   декларации пред КПК: декларирани дялове и акции, потвърждение на самоличност
  media                              медии (регистър на СЕМ)
  geo [--no-download]                координати на населените места за картата (GeoNames)
  analyze                            червени флагове, обръчи, роднини, посредници
  alerts                             изпраща известия за наблюдаваните обекти (data/alerts.json)
  backup [папка]                     копие на базата (по подразбиране <data>/backup), пази последните 3
  adduser ИМЕ                        добавя потребител; след първия приложението изисква вход
"""
import argparse
import getpass
import os

from . import (alerts, analysis, cik, db, declarations, donations, eop, eufunds, geo, icij, ingest_tr, isun, media,
               ministers, opensanctions, parliament, subsidies, ted, tr_download, users)

SOURCES = ["update", "daily", "tr-download", "tr-import", "ted", "eop", "opensanctions", "icij", "donations", "eufunds",
           "isun", "subsidies", "cik", "parliament", "declarations", "media", "geo", "analyze", "alerts", "backup", "adduser"]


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
    p.add_argument("--years", help="години на декларациите пред КПК, напр. 2025,2024")
    a = p.parse_args(argv)
    c = a.command
    d = lambda *x: os.path.join(a.data, *x)  # noqa: E731
    full = c == "update"
    if c == "backup":
        print(db.backup(a.db, a.path or d("backup")))
        return
    conn = db.connect(a.db)
    if c == "adduser":
        if not a.path:
            raise SystemExit("Употреба: python -m bgosint adduser ИМЕ")
        users.add(conn, a.path, getpass.getpass(f"Парола за {a.path}: "))
        print(f"Потребителят {a.path} е добавен. Приложението вече изисква вход.")
        return
    if c == "alerts":
        alerts.send(conn, os.path.join(a.data, "alerts.json"))
        return
    if c == "daily":  # нощно: само новото
        a.days, a.months, full = 3, 1, True
        a.since = None
    if full or c == "tr-download":
        tr_download.run(d("tr"), days=a.days, since=a.since)
    if full or c == "tr-import":
        ingest_tr.run(a.path or d("tr"), conn)
    if full or c == "ted":
        ted.run(conn, a.months)
    if full or c == "eop":
        if not a.no_download:
            eop.download(d("eop"))
        eop.run(conn, d("eop"))
        if not a.no_download:
            eop.cais_links(conn)  # линкове към ЦАИС: новите дни от отворените данни
    if full or c == "opensanctions":
        if not a.no_download:
            opensanctions.download(d("opensanctions"))
        opensanctions.run(conn, d("opensanctions"))
    if full or c == "icij":
        if not a.no_download and not os.path.exists(d("icij", "full-oldb.zip")):
            icij.download(d("icij", "full-oldb.zip"))
        icij.run(conn, d("icij", "full-oldb.zip"))
    if full or c == "donations":
        donations.run(conn)
    if full or c == "eufunds":
        if not a.no_download:
            eufunds.download(d("kohesio"))
        eufunds.run(conn, d("kohesio"))
    if (full and c != "daily") or c == "isun":  # големи/редки източници: не всяка нощ
        if not a.no_download:
            isun.download(d("isun"))
        isun.run(conn, d("isun"))
    if (full and c != "daily") or c == "subsidies":
        if not a.no_download:
            subsidies.download(d("dfz"))
        subsidies.run(conn, d("dfz"))
    if (full and c != "daily") or c == "cik":
        cik.run(conn, d("cik", "mi2023.zip") if a.no_download else cik.download(d("cik")))
        cik.mayors(conn, d("cik", "mi2023.zip"), d("cik", "mi2023-tur2.zip"))
    if (full and c != "daily") or c == "parliament":
        if not a.no_download:
            parliament.download(d("parliament"))
            ministers.download(d("parliament"))
        parliament.run(conn, d("parliament"))
        ministers.run(conn, d("parliament"))
    if full or c == "declarations":
        declarations.run(conn, d("kpk"), a.years.split(",") if a.years else None)
    if full or c == "media":
        media.run(conn)
    if full or c == "geo":
        if not a.no_download and not os.path.exists(d("geo", "BG.zip")):
            geo.download(d("geo"))
        geo.load(conn, d("geo", "BG.zip"))
    if c != "tr-download":
        db.reindex(conn)
        analysis.run(conn)
        geo.assign(conn)
    if c == "daily":
        alerts.send(conn, os.path.join(a.data, "alerts.json"))


if __name__ == "__main__":
    main()
