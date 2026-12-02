//! Общо ядро: базата (същата схема като bgosint/db.py), нормализиране на имена, търсене, потребители,
//! граф, доклади и декларации за показване.
pub mod analysis;
pub mod baselines;
pub mod casework;
pub mod db;
pub mod declarations;
pub mod draft;
pub mod family;
pub mod financials;
pub mod graph;
pub mod labels;
pub mod leads;
pub mod matching;
pub mod names;
pub mod nlp;
pub mod procurement;
pub mod report;
pub mod review;
pub mod rings;
pub mod risk;
pub mod schemes;
pub mod users;
pub mod util;

pub use db::{connect, pool, rows, Pool, Row};
pub use names::{core_name, norm, search_text, translit};
