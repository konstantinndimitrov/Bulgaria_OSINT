-- Копие на SCHEMA от bgosint/db.py (до превключването Python е източникът на истина).
CREATE TABLE IF NOT EXISTS entities(
  id TEXT PRIMARY KEY,           -- c:<ЕИК> фирма, p:<хеш> лице, f:<име> чужда фирма, os:/icij: външни източници
  kind TEXT NOT NULL,            -- company | person | offshore
  name TEXT NOT NULL,
  name_norm TEXT,
  legal_form TEXT,
  address TEXT,
  address_key TEXT,
  country TEXT,
  capital TEXT,
  registered TEXT,               -- дата на вписване (ако е известна)
  source TEXT,
  updated TEXT
);
CREATE INDEX IF NOT EXISTS entities_norm ON entities(name_norm);
CREATE INDEX IF NOT EXISTS entities_addr ON entities(address_key);
CREATE TABLE IF NOT EXISTS links(
  src TEXT NOT NULL,             -- кой
  dst TEXT NOT NULL,             -- къде (фирмата / възложителя / съвпадението)
  role TEXT NOT NULL,
  since TEXT NOT NULL,           -- ISO дата ('' ако е неизвестна)
  until TEXT,                    -- ISO дата на заличаване, NULL = действаща
  source TEXT NOT NULL,
  field TEXT,                    -- FieldIdent от ТР (за заличаване на цяло поле)
  note TEXT,
  confidence INTEGER,            -- само за ≈ връзки: 0-100
  PRIMARY KEY(src, dst, role, since)
);
CREATE INDEX IF NOT EXISTS links_dst ON links(dst);
CREATE INDEX IF NOT EXISTS links_role ON links(role);  -- анализът търси по вид връзка (роднини, ликвидатори, ≈)
CREATE TABLE IF NOT EXISTS tags(
  entity_id TEXT NOT NULL, tag TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '', source TEXT,
  PRIMARY KEY(entity_id, tag, detail)
);
CREATE INDEX IF NOT EXISTS tags_tag ON tags(tag);
CREATE TABLE IF NOT EXISTS contracts(
  id TEXT PRIMARY KEY, notice TEXT, buyer_id TEXT, buyer_name TEXT, winner_id TEXT, winner_name TEXT,
  value REAL, currency TEXT, date TEXT, procedure TEXT, bids INTEGER, cpv TEXT, title TEXT, url TEXT
);
CREATE INDEX IF NOT EXISTS contracts_winner ON contracts(winner_id);
CREATE INDEX IF NOT EXISTS contracts_buyer ON contracts(buyer_id);
CREATE INDEX IF NOT EXISTS contracts_notice ON contracts(notice);
CREATE TABLE IF NOT EXISTS donations(
  id TEXT PRIMARY KEY, election_id INTEGER, election TEXT, donor_id TEXT, donor_name TEXT, party_id TEXT, party TEXT,
  date TEXT, amount REAL, value REAL, type TEXT
);
CREATE INDEX IF NOT EXISTS donations_donor ON donations(donor_id);
CREATE TABLE IF NOT EXISTS eu_projects(
  id TEXT PRIMARY KEY, code TEXT, name TEXT, beneficiary_id TEXT, beneficiary_name TEXT, start TEXT, end TEXT,
  eligible REAL, eu_budget REAL, currency TEXT, fund TEXT, programme TEXT, period TEXT, authority TEXT, url TEXT
);
CREATE INDEX IF NOT EXISTS eu_beneficiary ON eu_projects(beneficiary_id);
CREATE TABLE IF NOT EXISTS tenders(
  notice TEXT, bidder_id TEXT, bidder_name TEXT, won INTEGER, PRIMARY KEY(notice, bidder_id)
);
CREATE INDEX IF NOT EXISTS tenders_bidder ON tenders(bidder_id);
CREATE TABLE IF NOT EXISTS match_decisions(
  ext_id TEXT, tr_id TEXT, status TEXT NOT NULL, decided TEXT, note TEXT, PRIMARY KEY(ext_id, tr_id)
);
CREATE INDEX IF NOT EXISTS entities_country ON entities(country);  -- офшорни държави
CREATE TABLE IF NOT EXISTS cais_tenders(unp TEXT PRIMARY KEY, tender_id INTEGER);
-- подробности от отворените данни на ЦАИС ЕОП: договор (по позиция и изпълнител), анекси, обявления
CREATE TABLE IF NOT EXISTS cais_contracts(unp TEXT, lot TEXT, contract_no TEXT, supplier_eik TEXT, buyer_eik TEXT,
  buyer_type TEXT, procedure TEXT, legal_basis TEXT, estimated REAL, value REAL, offers INTEGER, disqualified INTEGER,
  subcontractor_eik TEXT, eu_funded INTEGER, direct_award TEXT, date TEXT, PRIMARY KEY(unp, lot, contract_no, supplier_eik));
CREATE TABLE IF NOT EXISTS annex_notices(notice_id INTEGER PRIMARY KEY, unp TEXT, contract_no TEXT, lot TEXT, published TEXT, before REAL,
  after REAL, reason TEXT, description TEXT, ted TEXT, tender_id INTEGER);
CREATE INDEX IF NOT EXISTS annex_notices_unp ON annex_notices(unp, contract_no);
CREATE TABLE IF NOT EXISTS cais_annexes(unp TEXT, contract_no TEXT, before REAL, after REAL, published TEXT,
  PRIMARY KEY(unp, contract_no, published));
-- частни бенефициенти по еврофондове: изборът им на доставчик (ИСУН) не е обществена поръчка по ЗОП
CREATE TABLE IF NOT EXISTS private_buyers(id TEXT PRIMARY KEY);
CREATE VIEW IF NOT EXISTS public_contracts AS SELECT * FROM contracts
  WHERE NOT (id LIKE 'isun:%' AND buyer_id IN (SELECT id FROM private_buyers));
CREATE TABLE IF NOT EXISTS pep_risk(contract TEXT, company TEXT, official TEXT, who TEXT, L REAL, B INTEGER, V REAL,
  R REAL, reasons TEXT, PRIMARY KEY(contract, official));
CREATE INDEX IF NOT EXISTS pep_risk_company ON pep_risk(company);
CREATE TABLE IF NOT EXISTS cais_notices(unp TEXT PRIMARY KEY, published TEXT, deadline TEXT, cancelled INTEGER, changes INTEGER);
CREATE TABLE IF NOT EXISTS mayors(oik TEXT PRIMARY KEY, municipality TEXT, party TEXT, name TEXT, round INTEGER);
CREATE TABLE IF NOT EXISTS positions(entity_id TEXT, post TEXT, start TEXT, end TEXT, source TEXT,
  PRIMARY KEY(entity_id, post, start));
CREATE TABLE IF NOT EXISTS audit(at TEXT, user TEXT, action TEXT, target TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS places(name_norm TEXT PRIMARY KEY, name TEXT, lat REAL, lon REAL);
CREATE TABLE IF NOT EXISTS company_place(entity_id TEXT PRIMARY KEY, place TEXT);
CREATE INDEX IF NOT EXISTS company_place_place ON company_place(place);
CREATE TABLE IF NOT EXISTS brokers(entity_id TEXT, ring_id INTEGER, score REAL, articulation INTEGER);
CREATE INDEX IF NOT EXISTS brokers_entity ON brokers(entity_id);
CREATE INDEX IF NOT EXISTS brokers_ring ON brokers(ring_id);
CREATE TABLE IF NOT EXISTS events(entity_id TEXT, date TEXT, kind TEXT, text TEXT, source TEXT);
CREATE INDEX IF NOT EXISTS events_entity ON events(entity_id, date);
CREATE INDEX IF NOT EXISTS events_date ON events(date);  -- „последни промени“ на таблото
CREATE TABLE IF NOT EXISTS flags(entity_id TEXT, code TEXT, detail TEXT, weight INTEGER);
CREATE INDEX IF NOT EXISTS flags_entity ON flags(entity_id);
-- база за флаговете-проценти (baselines.rs): същият дял за сектора (CPV раздел), възложителя, всички ('all', '')
CREATE TABLE IF NOT EXISTS flag_baselines(code TEXT, scope TEXT, key TEXT, rate REAL, n INTEGER, PRIMARY KEY(code, scope, key));
-- обектът срещу базата за всеки вдигнат флаг-процент (за стълбчетата); buyer е [[id|име]] или описание
CREATE TABLE IF NOT EXISTS flag_rates(entity_id TEXT, code TEXT, rate REAL, n INTEGER, sector TEXT, sector_rate REAL,
  buyer TEXT, buyer_rate REAL, PRIMARY KEY(entity_id, code));
-- проверка на флаговете (review.rs): извадка за ръчна проверка и решенията (важи последното за обект и флаг)
CREATE TABLE IF NOT EXISTS flag_samples(code TEXT, entity_id TEXT, kind TEXT, PRIMARY KEY(code, entity_id));
CREATE TABLE IF NOT EXISTS flag_reviews(entity_id TEXT, code TEXT, verdict TEXT NOT NULL CHECK(verdict IN ('true', 'false', 'unclear')),
  note TEXT, user TEXT, at TEXT, PRIMARY KEY(entity_id, code));
CREATE TABLE IF NOT EXISTS rings(ring_id INTEGER, entity_id TEXT);
CREATE INDEX IF NOT EXISTS rings_ring ON rings(ring_id);
CREATE INDEX IF NOT EXISTS rings_entity ON rings(entity_id);
CREATE TABLE IF NOT EXISTS ring_info(ring_id INTEGER PRIMARY KEY, label TEXT, companies INTEGER, persons INTEGER,
  score INTEGER, contracts_value REAL);
CREATE TABLE IF NOT EXISTS watch(entity_id TEXT PRIMARY KEY, added TEXT, seen TEXT);
CREATE TABLE IF NOT EXISTS cases(id INTEGER PRIMARY KEY, title TEXT NOT NULL, description TEXT, created TEXT);
CREATE TABLE IF NOT EXISTS case_items(case_id INTEGER, entity_id TEXT, note TEXT, added TEXT, PRIMARY KEY(case_id, entity_id));
CREATE TABLE IF NOT EXISTS case_notes(id INTEGER PRIMARY KEY, case_id INTEGER, created TEXT, text TEXT);
CREATE TABLE IF NOT EXISTS case_claims(id INTEGER PRIMARY KEY, case_id INTEGER, text TEXT NOT NULL, evidence TEXT,
  url TEXT, ext_id TEXT, tr_id TEXT,      -- ext_id/tr_id: ≈ съвпадение, което трябва да се потвърди
  status TEXT NOT NULL DEFAULT 'open',    -- open | confirmed | refuted
  how TEXT, checked TEXT, user TEXT);
CREATE TABLE IF NOT EXISTS case_replies(id INTEGER PRIMARY KEY, case_id INTEGER, party TEXT NOT NULL, channel TEXT,
  asked TEXT, deadline TEXT, answered TEXT, response TEXT);
CREATE TABLE IF NOT EXISTS case_sources(id INTEGER PRIMARY KEY, case_id INTEGER, kind TEXT, title TEXT NOT NULL, url TEXT,
  accessed TEXT, note TEXT, confidential INTEGER DEFAULT 0, added TEXT);
CREATE TABLE IF NOT EXISTS docs(id INTEGER PRIMARY KEY, case_id INTEGER, filename TEXT, uploaded TEXT, text TEXT, note TEXT);
CREATE TABLE IF NOT EXISTS doc_hits(doc_id INTEGER, entity_id TEXT, match TEXT);
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
-- декларации пред КПК по години: кой е подал за годината и какви дялове е декларирал (за промените година към година)
CREATE TABLE IF NOT EXISTS kpk_filings(official_id TEXT, year TEXT, post TEXT, PRIMARY KEY(official_id, year, post));
CREATE TABLE IF NOT EXISTS kpk_holdings(official_id TEXT, year TEXT, holder_id TEXT, holder TEXT, company_id TEXT,
  company TEXT, role TEXT, share TEXT, value TEXT);
CREATE INDEX IF NOT EXISTS kpk_holdings_official ON kpk_holdings(official_id, year);
CREATE INDEX IF NOT EXISTS kpk_holdings_company ON kpk_holdings(company_id);
-- годишни финансови отчети, извлечени при поискване за една фирма (стойностите са автоматично извлечени, с доказателство)
CREATE TABLE IF NOT EXISTS financials(company_id TEXT, year TEXT, revenue REAL, unit TEXT, revenue_eur REAL,
  staff_costs REAL, employees INTEGER, no_activity INTEGER,
  evidence TEXT, docs TEXT, note TEXT, fetched TEXT, PRIMARY KEY(company_id, year));
CREATE TABLE IF NOT EXISTS lead_dismissals(lead_key TEXT PRIMARY KEY, reason TEXT NOT NULL, user TEXT, at TEXT);
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(id UNINDEXED, text, tokenize='trigram');
-- анексите на договор от ЦАИС ЕОП (cais_annexes), свързани с изпълнителя и възложителя по ЕИК: първа и последна стойност
CREATE TABLE IF NOT EXISTS contract_annexes(unp TEXT, contract_no TEXT, winner_id TEXT, buyer_id TEXT, original REAL,
  final REAL, annexes INTEGER, last TEXT, PRIMARY KEY(unp, contract_no, winner_id));
CREATE INDEX IF NOT EXISTS contract_annexes_winner ON contract_annexes(winner_id);
CREATE INDEX IF NOT EXISTS contract_annexes_buyer ON contract_annexes(buyer_id);
-- Национален концесионен регистър (nkr.government.bg, публичен CSV); фирмата е по еднозначно име, регистърът не дава ЕИК
CREATE TABLE IF NOT EXISTS concessions(id TEXT PRIMARY KEY, opened TEXT, procedure TEXT, status TEXT, threshold TEXT,
  name TEXT, kind TEXT, subject TEXT, grantor TEXT, joint TEXT, concessionaire TEXT, company_id TEXT, place TEXT,
  signed TEXT, starts TEXT, ends TEXT);
CREATE INDEX IF NOT EXISTS concessions_company ON concessions(company_id);
