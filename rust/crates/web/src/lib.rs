//! Уеб интерфейсът (bgosint/app.py): същите адреси, шаблони и правила за вход.
// грешка в параметрите е готов отговор (422/400), който страницата връща веднага; рядко е и не е горещ път
#![allow(clippy::result_large_err)]
mod auth;
mod cases;
mod docs;
pub(crate) mod entity;
mod journalist;
mod pages;
mod req;
mod review;
pub(crate) mod sources;
pub(crate) mod viz;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::Router;
use bgosint_core::labels::{level_name, LABELS};
use bgosint_core::Pool;
use minijinja::{context, Environment, Value};
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeDir;

pub use req::Page;

pub struct Config {
    pub db: PathBuf,
    /// BGOSINT_PUBLIC=1: анонимните посетители виждат само публичните страници
    pub public: bool,
    /// папката с bgosint/templates и bgosint/static (споделени с Python версията)
    pub web_dir: PathBuf,
}

/// Тежките сметки се менят само при нощния анализ или при действие на журналист:
/// пазят се 10 минути и се изтриват при всяко записване (POST).
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);

pub struct AppState {
    pool: Pool,
    public: bool,
    env: Environment<'static>,
    // shortcut: броячите и кешът са в паметта на процеса (нулират се при рестарт), стига за един сървър
    failed: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    tr_lookups: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    cache: Mutex<HashMap<String, (Instant, serde_json::Value)>>,
}

pub type State = Arc<AppState>;

impl AppState {
    fn cached(&self, key: &str) -> Option<serde_json::Value> {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.get(key).filter(|(t, _)| t.elapsed() < CACHE_TTL).map(|(_, v)| v.clone())
    }

    /// Стойност от кеша на всяка възраст и дали е още свежа.
    fn peek(&self, key: &str) -> Option<(bool, serde_json::Value)> {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.get(key).map(|(t, v)| (t.elapsed() < CACHE_TTL, v.clone()))
    }

    fn store(&self, key: String, v: serde_json::Value) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (Instant::now(), v));
    }
}

/// Кой гледа страницата: потребител или анонимен посетител в публичен режим.
#[derive(Clone, Default)]
pub struct Viewer {
    pub user: String,
    pub anon: bool,
}

pub fn app(cfg: &Config) -> Result<Router> {
    let state = Arc::new(AppState {
        pool: bgosint_core::pool(&cfg.db, 16)?,
        public: cfg.public,
        env: templates(cfg.web_dir.join("templates")),
        failed: Mutex::default(),
        tr_lookups: Mutex::default(),
        cache: Mutex::default(),
    });
    warm_up(cfg.db.clone());
    let bg = state.clone();
    std::thread::spawn(move || loop {
        journalist::precompute(&bg);
        std::thread::sleep(CACHE_TTL - Duration::from_secs(60));
    });
    Ok(pages::routes()
        .merge(entity::routes())
        .merge(journalist::routes())
        .merge(cases::routes())
        .merge(docs::routes())
        .merge(viz::routes())
        .merge(review::routes())
        .nest_service("/static", ServeDir::new(cfg.web_dir.join("static")))
        .layer(axum::middleware::from_fn(cache_static))
        .layer(axum::middleware::from_fn_with_state(state.clone(), auth::middleware))
        .layer(CompressionLayer::new()) // HTML и JSON се свиват 5–10 пъти
        .with_state(state))
}

/// Файловете в /static се викат с версия (?v=N), която сменяме при всяка промяна: браузърът може да ги пази година.
async fn cache_static(req: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    let versioned = req.uri().path().starts_with("/static/") && req.uri().query().is_some_and(|q| q.contains("v="));
    let mut res = next.run(req).await;
    if versioned && res.status().is_success() {
        res.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    res
}

pub async fn serve(cfg: Config, addr: SocketAddr) -> Result<()> {
    let app = app(&cfg)?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("http://{addr}");
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

/// Голяма база (GB): първото произволно четене от диска е бавно. Файлът се прочита веднъж на заден фон,
/// за да е в кеша на ОС, преди някой да отвори страница.
fn warm_up(db: PathBuf) {
    std::thread::spawn(move || {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open(db) {
            let mut buf = vec![0u8; 1 << 24];
            while matches!(f.read(&mut buf), Ok(n) if n > 0) {}
        }
    });
}

fn templates(dir: PathBuf) -> Environment<'static> {
    let mut env = Environment::new();
    env.set_loader(minijinja::path_loader(dir));
    minijinja_contrib::add_to_environment(&mut env);
    // шаблоните са писани за Jinja2: .items(), .startswith(), .isdigit()...
    env.set_unknown_method_callback(|state, value, method, args| {
        // pycompat няма rsplit и list.index (ползват се в sanctions.html и case.html)
        if let (Some(s), "rsplit") = (value.as_str(), method) {
            let (sep, max): (String, Option<i64>) = minijinja::value::from_args(args)?;
            let mut parts: Vec<&str> = match max {
                Some(m) if m >= 0 => s.rsplitn(m as usize + 1, sep.as_str()).collect(),
                _ => s.rsplit(sep.as_str()).collect(),
            };
            parts.reverse();
            return Ok(Value::from(parts.into_iter().map(String::from).collect::<Vec<_>>()));
        }
        // list.index(x) (ползва се в case.html)
        if method == "index" && value.kind() == minijinja::value::ValueKind::Seq {
            let (x,): (Value,) = minijinja::value::from_args(args)?;
            return match value.try_iter()?.position(|v| v == x) {
                Some(i) => Ok(Value::from(i)),
                None => Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("{x} is not in list"))),
            };
        }
        minijinja_contrib::pycompat::unknown_method_callback(state, value, method, args)
    });
    for k in ["FLAG_NAMES", "FLAG_SHORT", "STATUSES", "CLAIM_STATUSES", "SOURCE_KINDS", "STORIES", "EVIDENCE", "LEVELS", "GROUPS", "BASELINE"] {
        env.add_global(k, Value::from_serialize(&LABELS[k]));
    }
    env.add_global("LEVEL", Value::from_function(|c: Value| level_name(f64::try_from(c).unwrap_or(0.0))));
    env.add_global(
        "CERT",
        Value::from_function(|role: String, conf: Option<f64>, note: Option<String>| {
            let (kind, label, basis) = bgosint_core::labels::link_cert(&role, conf, note.as_deref().unwrap_or(""));
            Value::from_serialize(serde_json::json!({"kind": kind, "label": label, "basis": basis}))
        }),
    );
    env.add_global("group", Value::from_function(|role: String| bgosint_core::graph::group(&role)));
    env.add_filter("money", |v: Value| bgosint_core::util::money(f64::try_from(v).unwrap_or(0.0)));
    env.add_filter("links", links);
    env.add_filter("format", format);
    env.add_filter("urlencode", urlencode);
    env.add_filter("round", round);
    env.set_formatter(|out, state, value| {
        if value.is_none() {
            return Ok(out.write_str("None")?); // като Jinja2
        }
        if value.is_safe() || value.is_undefined() || state.auto_escape() == minijinja::AutoEscape::None {
            return minijinja::escape_formatter(out, state, value);
        }
        Ok(out.write_str(&escape_html(&value.to_string()))?)
    });
    env
}


/// Фильтър `links`: екранира като форматера и превръща `[[id|име]]` в препратки (`ring:N` -> /rings/N).
/// Текстът се показва целият (без съкращаване); дългият се пренася в клетката.
fn links(v: Value) -> Value {
    let s = if v.is_none() { "None".to_string() } else { v.to_string() };
    let mut o = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find("[[") {
        let Some(j) = rest[i..].find("]]").map(|j| i + j) else { break };
        match rest[i + 2..j].split_once('|') {
            Some((id, name)) if !id.is_empty() && !id.contains(['"', '<', '>', ' ']) => {
                o.push_str(&escape_html(&rest[..i]));
                let href = id.strip_prefix("ring:").map_or(format!("/e/{id}"), |n| format!("/rings/{n}"));
                o.push_str(&format!("<a href=\"{}\">{}</a>", escape_html(&href), escape_html(name)));
            }
            _ => o.push_str(&escape_html(&rest[..j + 2])),
        }
        rest = &rest[j + 2..];
    }
    o.push_str(&escape_html(rest));
    Value::from_safe_string(o)
}

/// Jinja2 urlencode за низ: urllib quote със safe="/" (None -> „None“).
fn urlencode(v: Value) -> String {
    let s = if v.is_none() { "None".to_string() } else { v.to_string() };
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b'/' => o.push(b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// Jinja2 round(precision=0, method='common'): закръгляне към четно, като round() в Python.
fn round(v: Value, precision: Option<i32>, method: Option<String>) -> Result<f64, minijinja::Error> {
    let x = f64::try_from(v)?;
    let p = 10f64.powi(precision.unwrap_or(0));
    Ok(match method.as_deref().unwrap_or("common") {
        "ceil" => (x * p).ceil() / p,
        "floor" => (x * p).floor() / p,
        _ if precision.unwrap_or(0) == 0 => x.round_ties_even(),
        _ => format!("{x:.*}", precision.unwrap_or(0).max(0) as usize).parse().unwrap_or(x),
    })
}

/// '%.0f' | format(x): само видовете, ползвани в шаблоните.
fn format(fmt: String, v: Value) -> Result<String, minijinja::Error> {
    match fmt.as_str() {
        "%.0f" => Ok(format!("{:.0}", f64::try_from(v)?)),
        "%s" => Ok(v.to_string()),
        _ => Err(minijinja::Error::new(minijinja::ErrorKind::InvalidOperation, format!("format {fmt}"))),
    }
}

/// Екраниране като markupsafe в Jinja2 (без „/“), за да е HTML-ът същият като в Python версията.
fn escape_html(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&#34;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// Шаблон с общия контекст: request.url и anon().
pub fn render(st: &AppState, page: &Page, name: &str, ctx: Value) -> Result<Response, AppError> {
    let anon = page.viewer.anon;
    let html = st.env.get_template(name)?.render(context! {
        request => context! { url => Value::from_object(page.url.clone()), query_params => page.url.with(&[]).query },
        anon => Value::from_function(move || anon),
        ..ctx
    })?;
    Ok(Html(html).into_response())
}

/// Флаговете зависят от ≈ съвпаденията: след решение на журналист се смятат наново на заден фон.
/// Едно изчисление наведнъж; поискано по време на текущото – още едно след него.
pub fn recompute_flags(st: &State) {
    static RUNNING: Mutex<(bool, bool)> = Mutex::new((false, false));
    {
        let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if r.0 {
            r.1 = true;
            return;
        }
        *r = (true, false);
    }
    let st = st.clone();
    tokio::task::spawn_blocking(move || loop {
        let res = st.pool.get().map_err(anyhow::Error::from).and_then(|c| bgosint_core::analysis::refresh_flags(&c));
        if let Err(e) = res {
            tracing::error!("преизчисляване на флаговете: {e:#}");
        }
        st.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if !r.1 {
            r.0 = false;
            return;
        }
        r.1 = false;
    });
}

pub fn now() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Заявка към базата извън async нишките.
pub async fn db<T: Send + 'static>(
    st: &State,
    f: impl FnOnce(&rusqlite::Connection) -> Result<T> + Send + 'static,
) -> Result<T, AppError> {
    let pool = st.pool.clone();
    Ok(tokio::task::spawn_blocking(move || f(&*pool.get()?)).await??)
}

/// Грешка в обработката: 500 и запис в лога (подробностите не се показват на посетителя).
pub struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!("{:#}", self.0);
        #[cfg(test)]
        eprintln!("AppError: {:#}", self.0);
        (StatusCode::INTERNAL_SERVER_ERROR, "Вътрешна грешка").into_response()
    }
}

#[cfg(test)]
mod tests;
