"""Импорт на дневните XML файлове на Търговския регистър (data.egov.bg, Агенция по вписванията, CC0).

Всеки файл съдържа промените за един ден. Полетата имат FieldOperation=Add|Erase и FieldEntryDate.
Erase без съдържание заличава цялото поле (напр. всички съдружници).
Употреба: python -m bgosint tr-import <папка|файл>
"""
import json
import re
import sys
import xml.etree.ElementTree as ET
from datetime import date, datetime, timedelta
from pathlib import Path

from . import db

ROLES = {
    "Manager": "управител",
    "Partner": "съдружник",
    "LimitedLiabilityPartner": "съдружник",
    "UnlimitedLiabilityPartner": "неограничено отговорен съдружник",
    "SoleCapitalOwner": "едноличен собственик",
    "PhysicalPersonTrader": "едноличен търговец",
    "ActualOwner": "действителен собственик",
    "Procurator": "прокурист",
    "BranchManager": "управител на клон",
    "Director": "член на съвета на директорите",
    "ChairMan": "председател",
    "ManagementBody12d": "член на управителен орган",
    "BoardOfManagersMember": "член на управителния съвет",
    "SupervisionBodyMember": "член на надзорния съвет",
    "Representative503": "представител",
    "Liquidator": "ликвидатор",
    "Trustee": "синдик",
    "SpecialManager": "особен управител",
    "OffshoreDirectControlCompanyRepresentative2": "представител на офшорна фирма с пряк контрол",
    "OffshoreNoDirectControlCompanyRepresentative2": "представител на офшорна фирма с непряк контрол",
    "BoardManager": "член на управителния съвет",
    "BoardManager2": "член на управителния съвет",
    "Supervisor": "член на контролен орган",
    "ControllingBoardPerson": "член на контролния съвет",
    "Representative": "представител",
    "Representative102": "представител",
    "Representative103": "представител",
    "Trustee13g": "синдик",
    "CommissionMember15b": "член на комисия",
    "Distraint": "запор в полза на",
    "Description406": "длъжник по запор",
    "Pledgor": "залогодател",
    "PledgeCreditor": "заложен кредитор",
    "AtPawnCreditor": "заложен кредитор",
    "SecuredClaimDebtor": "длъжник по обезпечено вземане",
    "DebtorOverSecureClaim": "длъжник по обезпечено вземане",
    "TransferringEnterprise": "прехвърлящо предприятие",
    "AcquisitionEnterprise": "придобиващо предприятие",
}
OWNER_ROLES = {"съдружник", "едноличен собственик", "действителен собственик", "едноличен търговец",
               "неограничено отговорен съдружник", "придобил дял"}
SINGLE_VALUE_FIELDS = {"00230"}  # едноличен собственик: новото вписване сменя предишния
SKIP = {"OldOwner", "NewOwner", "ContactPerson550a"}
LEGAL_FORMS = {"EOOD": "ЕООД", "OOD": "ООД", "AD": "АД", "EAD": "ЕАД", "ET": "ЕТ", "SD": "СД", "KD": "КД",
               "KDA": "КДА", "K": "Кооперация", "KOOP": "Кооперация", "CL": "Клон", "ASSOC": "Сдружение",
               "FOUND": "Фондация", "EUIG": "ЕОИИ", "SE": "Европейско дружество"}
PERSON_TYPES = {"EGN", "LNCH"}


def local(tag):
    return tag.rsplit("}", 1)[-1]


def child_text(el, name):
    for x in el.iter():
        if local(x.tag) == name and (x.text or "").strip():
            return x.text.strip()
    return None


def party(el, uic):
    """Връща (id, вид, име, държава) за Person/Subject вътре в el."""
    who = next((x for x in el.iter() if local(x.tag) in ("Person", "Subject", "OldOwner", "NewOwner")), el)
    name = child_text(who, "Name")
    if not name:
        return None
    indent, itype = child_text(who, "Indent"), child_text(who, "IndentType")
    country = child_text(who, "CountryName")
    if itype in PERSON_TYPES and indent:
        return "p:" + indent, "person", name, country  # в отворените данни ЕГН/ЛНЧ е хеширан, но стабилен
    if indent and (itype == "UIC" or re.fullmatch(r"\d{9}|\d{13}", indent)):
        return "c:" + indent, "company", name, country
    if itype == "BirthDate" and indent:
        return f"p:{db.norm(name)}|{indent}", "person", name, country  # чужденец: име + рождена дата
    if who.get("LegalForm") or who.get("RegistrationNumber"):
        return f"f:{db.norm(name)}", "company", name, country  # чуждестранно юридическо лице
    # shortcut: без идентификатор съименниците в различни фирми остават отделни лица; сливане само при доказана връзка.
    return f"p:{db.norm(name)}@{uic}", "person", name, country


def address_of(el):
    a = next((x for x in el.iter() if local(x.tag) == "Address"), None)
    if a is None:
        return None, None
    g = {local(x.tag): (x.text or "").strip() for x in a}
    parts = [g.get("Country") if g.get("Country") not in (None, "", "БЪЛГАРИЯ") else "", g.get("Settlement") or g.get("ForeignPlace"),
             g.get("HousingEstate"), g.get("Street"), g.get("StreetNumber") and "№ " + g["StreetNumber"],
             g.get("Block") and "бл. " + g["Block"], g.get("Entrance") and "вх. " + g["Entrance"],
             g.get("Floor") and "ет. " + g["Floor"], g.get("Apartment") and "ап. " + g["Apartment"]]
    text = ", ".join(p for p in parts if p)
    key_parts = [g.get(k, "") for k in ("SettlementEKATTE", "Settlement", "ForeignPlace", "HousingEstate", "Street",
                                        "StreetNumber", "Block", "Entrance", "Floor", "Apartment")]
    key = db.norm(" ".join(key_parts)) or None
    return text or None, key


class Importer:
    def __init__(self, conn):
        self.conn = conn
        self.unknown = {}

    def event(self, eid, date, kind, text, source):
        self.conn.execute("INSERT INTO events VALUES(?, ?, ?, ?, ?)", (eid, date, kind, text, source))

    def close_field(self, cid, field, date, source, except_src=None):
        rows = self.conn.execute("SELECT l.src, l.role, e.name FROM links l JOIN entities e ON e.id = l.src "
                                 "WHERE l.dst=? AND l.field=? AND l.until IS NULL", (cid, field)).fetchall()
        for r in rows:
            if r["src"] == except_src:
                continue
            self.conn.execute("UPDATE links SET until=? WHERE src=? AND dst=? AND field=? AND until IS NULL",
                              (date, r["src"], cid, field))
            self.event(cid, date, "erase", f"заличен {r['role']}: {r['name']}", source)

    def add_link(self, pid, cid, role, date, source, field, note=None):
        cur = self.conn.execute("INSERT OR IGNORE INTO links(src, dst, role, since, until, source, field, note) VALUES(?, ?, ?, ?, NULL, ?, ?, ?)",
                                (pid, cid, role, date, source, field, note))
        return cur.rowcount

    def role_entry(self, el, role, cid, uic, date, erased, field, source):
        p = party(el, uic)
        if not p:
            return
        pid, kind, name, country = p
        who = next((x for x in el.iter() if local(x.tag) in ("Person", "Subject")), None)
        if who is not None and (who.get("Position") or "").strip():
            role = who.get("Position").strip().lower()  # напр. „председател на управителния съвет“
        db.upsert_entity(self.conn, pid, kind, name, source, country=country)
        if erased:
            n = self.conn.execute("UPDATE links SET until=? WHERE src=? AND dst=? AND role=? AND until IS NULL",
                                  (date, pid, cid, role)).rowcount
            if n:
                self.event(cid, date, "erase", f"заличен {role}: {name}", source)
            return
        if field in SINGLE_VALUE_FIELDS:
            self.close_field(cid, field, date, source, except_src=pid)
        if self.add_link(pid, cid, role, date, source, field):
            self.event(cid, date, "add", f"вписан {role}: {name}", source)

    def walk(self, el, ctx):
        """ctx = (cid, uic, date, erased, field, source)"""
        cid, uic, date, erased, field, source = ctx
        tag = local(el.tag)
        if el.get("FieldIdent"):
            field = el.get("FieldIdent")
            date = (el.get("FieldEntryDate") or date)[:10]
            erased = el.get("FieldOperation") == "Erase"
            if erased and not any(True for _ in el):
                self.close_field(cid, field, date, source)
                return
        ctx = (cid, uic, date, erased, field, source)
        if tag == "ShareTransfer":
            new = party(next((x for x in el if local(x.tag) == "NewOwner"), el), uic)
            old = party(next((x for x in el if local(x.tag) == "OldOwner"), el), uic)
            if new and not erased:
                db.upsert_entity(self.conn, new[0], new[1], new[2], source, country=new[3])
                note = f"дял {child_text(el, 'ShareAmount') or '?'} {child_text(el, 'ShareAmountCurrency') or ''}"
                note += f" от {old[2]}" if old else ""
                if self.add_link(new[0], cid, "придобил дял", date, source, field, note.strip()):
                    self.event(cid, date, "add", f"прехвърлен дял: {old[2] if old else '?'} → {new[2]} ({note})", source)
            return
        if tag in ROLES:
            self.role_entry(el, ROLES[tag], cid, uic, date, erased, field, source)
            return
        if tag not in SKIP and any(local(c.tag) in ("Person", "Subject") for c in el):
            self.unknown[tag] = self.unknown.get(tag, 0) + 1  # непозната роля: пазим я с техническото име
            self.role_entry(el, tag, cid, uic, date, erased, field, source)
            return
        for ch in el:
            self.walk(ch, ctx)

    def deed(self, deed, day, source):
        uic = deed.get("UIC")
        if not uic:
            return
        cid = "c:" + uic
        name = (deed.get("CompanyName") or "").strip() or uic
        form = LEGAL_FORMS.get(deed.get("LegalForm"), deed.get("LegalForm"))
        old = self.conn.execute("SELECT name FROM entities WHERE id=?", (cid,)).fetchone()
        pkg = next((x for x in deed if local(x.tag) == "IncomingPackageInfo"), None)
        registered = day if pkg is not None and pkg.get("PackageType") == "New" else None
        seat = next((x for x in deed.iter() if local(x.tag) == "Seat" and x.get("FieldOperation") != "Erase"), None)
        address, key = address_of(seat) if seat is not None else (None, None)
        funds = next((x for x in deed.iter() if local(x.tag) == "Funds"), None)
        capital = f"{funds.text.strip()} {funds.get('currency', '')}".strip() if funds is not None and funds.text else None
        db.upsert_entity(self.conn, cid, "company", name, source, legal_form=form, address=address,
                         address_key=key, capital=capital, registered=registered)
        self.conn.execute("UPDATE entities SET kind='company', updated=? WHERE id=?", (day, cid))
        if old and old["name"] != name and deed.get("CompanyName"):
            self.conn.execute("UPDATE entities SET name=?, name_norm=? WHERE id=?", (name, db.norm(name), cid))
            self.event(cid, day, "rename", f"ново наименование: {old['name']} → {name}", source)
        if registered:
            self.event(cid, day, "new", f"нова фирма: {name} {form or ''}", source)
        for tag in ("Liquidators", "AddemptionOfTrader"):
            if any(local(x.tag) == tag and x.get("FieldOperation") != "Erase" for x in deed.iter()):
                self.conn.execute("INSERT OR IGNORE INTO tags VALUES(?, ?, '', ?)",
                                  (cid, "ликвидация" if tag == "Liquidators" else "заличен търговец", source))
        for x in deed.iter():
            if local(x.tag).startswith("OffshoreDirectControlCompany") and child_text(x, "DCName"):
                oid = f"f:{db.norm(child_text(x, 'DCName'))}"
                db.upsert_entity(self.conn, oid, "offshore", child_text(x, "DCName"), source,
                                 country=child_text(x, "OtherCountryText") or child_text(x, "CountryCodeBRIS"))
                self.add_link(oid, cid, "офшорна фирма с контрол", day, source, x.get("FieldIdent"))
                self.conn.execute("INSERT OR IGNORE INTO tags VALUES(?, 'офшорен контрол', '', ?)", (cid, source))
        self.walk(deed, (cid, uic, day, False, None, source))


def day_from_digits(s):
    """yyyyMMdd (20210105) или ddMMyyyy (20112026 = 20.11.2026): приема първия валиден формат."""
    for fmt in ("%Y%m%d", "%d%m%Y"):
        try:
            d = datetime.strptime(s, fmt).date()
            if d.year >= 2000:
                return d.isoformat()
        except ValueError:
            pass
    return ""


def file_day(path):
    m = re.search(r"(\d{8})", Path(path).stem)
    return day_from_digits(m.group(1)) if m else ""


def is_xml(path):
    """data.egov.bg понякога връща HTML страница вместо данните."""
    with open(path, "rb") as f:
        head = f.read(200).lstrip(b"\xef\xbb\xbf \r\n\t")
    return head.startswith(b"<?xml") or head.startswith(b"<Message")


def import_file(conn, path, imp=None):
    path = Path(path)
    day = file_day(path)
    imp = imp or Importer(conn)
    source = f"ТР {day or path.name}"
    for _, el in ET.iterparse(path):
        if local(el.tag) == "Deed":
            imp.deed(el, day, source)
            el.clear()
    db.set_meta(conn, "tr_last_file", day)
    conn.commit()
    return imp


def fix_registered(conn):
    """„Нова регистрация“ в ТР не винаги е учредяване: през 2026 г. има стотици хиляди такива пакети за стари фирми.
    ЕИК се издават последователно, затова датата важи само ако ЕИК е по-голям от ЕИК на всички фирми, учредени
    поне година по-рано (в първата година на данните: от 206000000 нагоре). Иначе датата е неизвестна."""
    rows = conn.execute("""SELECT id, registered FROM entities WHERE registered IS NOT NULL AND id LIKE 'c:%'
                           AND length(id) = 11 ORDER BY registered""").fetchall()
    accepted, ptr, floor, bad = [], 0, 206_000_000, []
    for cid, day in rows:
        cutoff = str(date.fromisoformat(day[:10]) - timedelta(days=365))
        while ptr < len(accepted) and accepted[ptr][0] <= cutoff:
            floor = max(floor, accepted[ptr][1])
            ptr += 1
        eik = cid[2:]
        if eik.isdigit() and eik[0] == "2" and int(eik) >= floor:
            accepted.append((day, int(eik)))
        else:
            bad.append((cid,))
    conn.executemany("UPDATE entities SET registered = NULL WHERE id = ?", bad)
    conn.commit()
    return len(bad)


def run(path, conn):
    root = Path(path)
    # по дата: заличаванията след вписванията; файлове без дата в името се пропускат
    files = sorted((f for f in root.rglob("*.xml") if file_day(f)), key=file_day) if root.is_dir() else [root]
    missing = root / "missing.json" if root.is_dir() else None
    if missing and missing.exists():
        db.set_meta(conn, "tr_missing", ",".join(json.loads(missing.read_text("utf-8"))))
    done = set((db.get_meta(conn).get("tr_imported") or "").split(","))
    imp, broken = Importer(conn), []
    for f in files:
        if f.name in done:
            continue
        # повреден файл: спираме, за да не се внесат по-новите промени преди него (редът е важен)
        if not is_xml(f):
            broken.append(f.name)
            break
        try:
            import_file(conn, f, imp)
        except ET.ParseError as ex:
            conn.rollback()
            broken.append(f"{f.name} ({ex})")
            break
        done.add(f.name)
        db.set_meta(conn, "tr_imported", ",".join(sorted(done - {""})))
        conn.commit()
        print("ТР", f.name, file=sys.stderr)
    fix_registered(conn)
    if imp.unknown:
        print("непознати роли (записани с техническото име):", imp.unknown, file=sys.stderr)
    if broken:
        db.set_meta(conn, "tr_broken", ",".join(broken))
        conn.commit()
        raise SystemExit(f"Импортът е спрян при повреден файл {broken[0]}. Свалете го отново с tr-download "
                         "и пуснете командата пак: внесеното досега се пази.")
