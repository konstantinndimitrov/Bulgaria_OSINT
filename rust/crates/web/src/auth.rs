//! Вход, публичен режим и дневник (middleware auth_and_audit в app.py).
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State as S};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use bgosint_core::users;

use crate::{db, AppError, State, Viewer};

/// Публичен режим: без вход само тези страници, и без флагове, рискови оценки и ≈ съвпадения –
/// те са хипотези за проверка, не факти, и не се публикуват за конкретни хора.
const PUBLIC_PATHS: &[&str] = &[
    "/search", "/e/", "/life/", "/tr/", "/contracts", "/buyers", "/eufunds", "/sources", "/methodology", "/static/",
    "/api/search", "/api/graph/", "/api/entity/", "/api/flows/", "/api/heatmap/","/api/months", "/api/timeline/", "/api/history/",
    // анализите: само четене, ≈ под високата сигурност са скрити (entity.rs, journalist.rs)
    "/flags", "/rings", "/path", "/donations", "/peps", "/declarations", "/sanctions", "/media", "/map", "/offshore",
    "/api/map", "/api/rotation/", "/api/split/",
];
const MAX_FAILED: usize = 10;
const FAILED_WINDOW: Duration = Duration::from_secs(15 * 60);

fn locked(st: &State, ip: IpAddr) -> bool {
    let mut f = st.failed.lock().unwrap_or_else(|e| e.into_inner());
    let list = f.entry(ip).or_default();
    list.retain(|t| t.elapsed() < FAILED_WINDOW);
    list.len() >= MAX_FAILED
}

/// Вход, ако има потребители (или в публичен режим извън публичните страници); най-много 10 грешни
/// опита за 15 минути от един адрес; всяко успешно действие (POST) се записва в дневника.
pub async fn middleware(S(st): S<State>, mut req: Request, next: Next) -> Result<Response, AppError> {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::from([127, 0, 0, 1]), |c| c.0.ip());
    let header = req.headers().get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).map(str::to_string);
    let mut viewer = Viewer::default();

    if !path.starts_with("/static/") && (st.public || db(&st, users::enabled).await?) {
        if let Some(h) = header {
            if locked(&st, ip) {
                return Ok((StatusCode::TOO_MANY_REQUESTS, "Твърде много грешни опити за вход. Опитайте след 15 минути.")
                    .into_response());
            }
            match db(&st, move |c| users::check(c, &h)).await? {
                Some(u) => viewer.user = u,
                None => st.failed.lock().unwrap_or_else(|e| e.into_inner()).entry(ip).or_default().push(Instant::now()),
            }
        }
        if viewer.user.is_empty() {
            if st.public && method == Method::GET && PUBLIC_PATHS.iter().any(|p| path.starts_with(p)) {
                viewer.anon = true;
            } else if st.public && path == "/" {
                return Ok(Redirect::to("/search").into_response());
            } else {
                return Ok((
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, "Basic realm=\"bulgaria_osint\"")],
                    "Нужен е вход",
                )
                    .into_response());
            }
        }
    }

    let user = viewer.user.clone();
    req.extensions_mut().insert(viewer);
    let resp = next.run(req).await;
    if method == Method::POST && resp.status().as_u16() < 400 {
        st.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        db(&st, move |c| users::audit(c, &user, "POST", &path, "")).await?;
    }
    Ok(resp)
}
