//! Методология (публична) и проверка на флаговете (/validate, само с вход).
use axum::extract::State as S;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use bgosint_core::db::get_meta;
use bgosint_core::labels::{flag_name, STRONG};
use bgosint_core::review::{self, RULES};
use bgosint_core::rows;
use bgosint_core::util::s;
use minijinja::{context, Value};
use serde_json::{json, Value as J};

use crate::cases::Fields;
use crate::pages::param;
use crate::req::detail;
use crate::{db, render, sources, AppError, Page, State};

type Out = Result<Response, AppError>;

pub fn routes() -> Router<State> {
    Router::new().route("/methodology", get(methodology)).route("/validate", get(validate).post(decide))
}

/// Правилата на флаговете с измерената точност (ако има проверени случаи).
fn rules(stats: &std::collections::HashMap<String, J>) -> Vec<J> {
    RULES
        .iter()
        .map(|&(code, rule, threshold, weight, _, base)| {
            json!({"code": code, "name": flag_name(code), "rule": rule, "threshold": threshold, "weight": weight, "base": base, "st": stats.get(code)})
        })
        .collect()
}

async fn methodology(S(st): S<State>, p: Page) -> Out {
    let (meta, stats, last) = db(&st, |c| {
        let last: Option<String> = c.query_row("SELECT max(at) FROM flag_reviews", [], |r| r.get(0))?;
        Ok((get_meta(c)?, review::stats(c)?, last))
    })
    .await?;
    let fresh = sources::freshness(&meta, chrono::Local::now().date_naive());
    render(&st, &p, "methodology.html", context! { fresh, rules => rules(&stats), last, strong => STRONG, low_min => review::LOW_MIN })
}

async fn validate(S(st): S<State>, p: Page) -> Out {
    let code = p.str("code");
    let code2 = code.clone();
    let (stats, cases) = db(&st, move |c| {
        let mut cases = rows(
            c,
            "SELECT s.code, s.entity_id id, s.kind sk, e.name, e.kind, e.source, f.detail, f.weight, r.verdict, r.note, r.user, r.at
             FROM flag_samples s LEFT JOIN entities e ON e.id = s.entity_id
             LEFT JOIN flags f ON f.entity_id = s.entity_id AND f.code = s.code
             LEFT JOIN flag_reviews r ON r.entity_id = s.entity_id AND r.code = s.code
             WHERE s.code = ?1 ORDER BY s.code, s.kind = 'random', s.entity_id",
            [&code2],
        )?;
        let meta = get_meta(c)?;
        for r in &mut cases {
            let id = s(r, "id").to_string();
            let mut si: Vec<J> = vec![];
            let mut names = std::collections::HashSet::new();
            let own = std::iter::once(s(r, "source").to_string());
            let linked = rows(c, "SELECT source FROM links WHERE src = ?1 AND source != '' UNION SELECT source FROM links WHERE dst = ?1 AND source != '' LIMIT 12", [&id])?;
            for src in own.chain(linked.iter().map(|l| s(l, "source").to_string())).filter(|x| !x.is_empty()) {
                let i = sources::info(&src, &sources::eik_of(&id), &meta);
                if names.insert(i["name"].to_string()) {
                    si.push(i);
                }
            }
            r.insert("si".into(), J::from(si));
        }
        Ok((review::stats(c)?, cases))
    })
    .await?;
    render(&st, &p, "validate.html", context! { code, cases, rules => rules(&stats), first => review::FIRST, low_min => review::LOW_MIN })
}

async fn decide(S(st): S<State>, p: Page, Form(form): Form<Vec<(String, String)>>) -> Out {
    let x = Fields::from(form);
    let eid = param!(x.req("entity_id", 1, 200));
    let code = param!(x.req("code", 1, 60));
    let verdict = param!(x.req("verdict", 1, 10));
    let note = param!(x.opt("note", "", 1000));
    if !["true", "false", "unclear"].contains(&verdict.as_str()) || !code.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
        return Ok(detail(StatusCode::BAD_REQUEST, "Невалидно решение"));
    }
    let (user, at, back) = (p.viewer.user.clone(), crate::now(), format!("/validate?code={code}#{}", crate::urlencode(Value::from(eid.as_str()))));
    db(&st, move |c| review::review(c, &eid, &code, &verdict, note.trim(), &user, &at)).await?;
    Ok(Redirect::to(&back).into_response())
}
