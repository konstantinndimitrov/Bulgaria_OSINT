//! Учтив HTTP клиент без лични данни в заявките (bgosint/net.py).
use std::time::Duration;

use anyhow::Result;

const UA: &str = "bulgaria_osint/1.0 (journalism research tool)";

fn send(url: &str, timeout: Duration) -> Result<reqwest::blocking::Response> {
    let client = reqwest::blocking::Client::builder().user_agent(UA).timeout(timeout).build()?;
    Ok(client.get(url).send()?.error_for_status()?)
}

/// Тялото на отговора; грешка при мрежов проблем или статус 4xx/5xx (като urllib).
pub fn get(url: &str, timeout: Duration) -> Result<Vec<u8>> {
    Ok(send(url, timeout)?.bytes()?.to_vec())
}

/// Тялото и една заглавка на отговора (напр. Content-Disposition за името на файла).
pub fn get_with_header(url: &str, timeout: Duration, header: &str) -> Result<(Vec<u8>, Option<String>)> {
    let r = send(url, timeout)?;
    let h = r.headers().get(header).and_then(|v| v.to_str().ok()).map(String::from);
    Ok((r.bytes()?.to_vec(), h))
}
