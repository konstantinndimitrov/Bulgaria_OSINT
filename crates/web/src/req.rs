//! Данните за заявката, нужни на страниците: кой гледа, адрес, параметри (с правилата на FastAPI).
use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use minijinja::value::{from_args, Kwargs, Object};
use minijinja::{Error, ErrorKind, Value};
use serde_json::json;

use crate::Viewer;

/// Грешка като HTTPException в FastAPI: {"detail": "..."}.
pub fn detail(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({"detail": msg.into()}))).into_response()
}

pub struct Page {
    pub viewer: Viewer,
    pub ip: IpAddr,
    pub url: Url,
    pub referer: Option<String>,
    qs: HashMap<String, String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Page {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or("").to_string();
        let host = parts.headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("127.0.0.1").to_string();
        Ok(Page {
            viewer: parts.extensions.get::<Viewer>().cloned().unwrap_or_default(),
            referer: parts.headers.get(header::REFERER).and_then(|h| h.to_str().ok()).map(String::from),
            ip: parts.extensions.get::<ConnectInfo<SocketAddr>>().map_or(IpAddr::from([127, 0, 0, 1]), |c| c.0.ip()),
            // като в FastAPI при повтарящ се параметър важи последният
            qs: form_urlencoded::parse(query.as_bytes()).into_owned().collect(),
            // Starlette показва пътя декодиран (/life/p:**, не /life/p:%2A%2A)
            url: Url {
                base: format!("http://{host}"),
                path: percent_encoding::percent_decode_str(parts.uri.path()).decode_utf8_lossy().into_owned(),
                query,
            },
        })
    }
}

fn invalid(name: &str, msg: &str) -> Response {
    detail(StatusCode::UNPROCESSABLE_ENTITY, format!("{name}: {msg}"))
}

impl Page {
    pub fn anon(&self) -> bool {
        self.viewer.anon
    }

    pub fn str(&self, k: &str) -> String {
        self.qs.get(k).cloned().unwrap_or_default()
    }

    pub fn opt(&self, k: &str) -> Option<String> {
        self.qs.get(k).cloned()
    }

    /// Като bool в pydantic: 1/true/on/yes и 0/false/off/no.
    pub fn bool(&self, k: &str) -> Result<bool, Response> {
        match self.qs.get(k).map(|v| v.to_lowercase()).as_deref() {
            None => Ok(false),
            Some("1" | "true" | "on" | "yes" | "t" | "y") => Ok(true),
            Some("0" | "false" | "off" | "no" | "f" | "n") => Ok(false),
            Some(_) => Err(invalid(k, "трябва да е да/не")),
        }
    }

    /// Число; празното поле е 0 (формата изпраща min_value= при празно поле – в Python това даваше 422).
    pub fn float(&self, k: &str) -> Result<f64, Response> {
        match self.qs.get(k).map(|v| v.trim()) {
            None | Some("") => Ok(0.0),
            Some(v) => v.parse().map_err(|_| invalid(k, "трябва да е число")),
        }
    }

    pub fn int(&self, k: &str, default: i64, min: i64, max: i64) -> Result<i64, Response> {
        match self.qs.get(k) {
            None => Ok(default),
            Some(v) => match v.trim().parse::<i64>() {
                Ok(n) if (min..=max).contains(&n) => Ok(n),
                _ => Err(invalid(k, &format!("трябва да е цяло число от {min} до {max}"))),
            },
        }
    }

    pub fn page(&self) -> Result<i64, Response> {
        self.int("page", 1, 1, i64::MAX)
    }
}

/// request.url в шаблоните: .path и .include_query_params(page=2) като в Starlette.
#[derive(Debug, Clone)]
pub struct Url {
    pub base: String,
    pub path: String,
    pub query: String,
}

/// urllib.parse.quote_plus
fn quote_plus(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

impl Url {
    /// Параметрите без дадените, после дадените накрая (MultiDict.update в Starlette).
    pub fn with(&self, set: &[(String, String)]) -> Url {
        let mut pairs: Vec<(String, String)> = form_urlencoded::parse(self.query.as_bytes()).into_owned().collect();
        pairs.retain(|(k, _)| !set.iter().any(|(s, _)| s == k));
        pairs.extend(set.iter().cloned());
        let query = pairs.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&");
        Url { base: self.base.clone(), path: self.path.clone(), query }
    }
}

impl Url {
    /// remove_query_params в Starlette: махат се всички стойности на ключовете.
    pub fn without(&self, keys: &[String]) -> Url {
        let pairs: Vec<(String, String)> =
            form_urlencoded::parse(self.query.as_bytes()).into_owned().filter(|(k, _)| !keys.contains(k)).collect();
        let query = pairs.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&");
        Url { base: self.base.clone(), path: self.path.clone(), query }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}{}", self.base, self.path)?;
        if !self.query.is_empty() {
            write!(f, "?{}", self.query)?;
        }
        Ok(())
    }
}

impl Object for Url {
    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        (key.as_str()? == "path").then(|| Value::from(self.path.clone()))
    }

    fn call_method(self: &Arc<Self>, _: &minijinja::State, name: &str, args: &[Value]) -> Result<Value, Error> {
        if name == "remove_query_params" {
            let (keys,): (Value,) = from_args(args)?;
            let keys: Vec<String> = match keys.as_str() {
                Some(k) => vec![k.to_string()],
                None => keys.try_iter()?.map(|k| k.to_string()).collect(),
            };
            return Ok(Value::from_object(self.without(&keys)));
        }
        if name != "include_query_params" {
            return Err(Error::from(ErrorKind::UnknownMethod));
        }
        let (kwargs,): (Kwargs,) = from_args(args)?;
        let mut set = vec![];
        for k in kwargs.args() {
            set.push((k.to_string(), kwargs.get::<Value>(k)?.to_string()));
        }
        kwargs.assert_all_used()?;
        Ok(Value::from_object(self.with(&set)))
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_ref(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_query_params_like_starlette() {
        let u = Url { base: "http://h".into(), path: "/contracts".into(), query: "page=1&q=%D0%B4+x&single=1".into() };
        assert_eq!(u.with(&[("page".into(), "2".into())]).to_string(), "http://h/contracts?q=%D0%B4+x&single=1&page=2");
    }
}
