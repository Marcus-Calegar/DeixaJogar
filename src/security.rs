//! O app conversa com a própria janela por HTTP em 127.0.0.1. Isto garante que só ela consiga:
//! nem outro aparelho da rede, nem outro site aberto no navegador.
use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::{IpAddr, SocketAddr};

fn host_name(authority: &str) -> String {
    let a = authority.trim();
    let name = match a.strip_prefix('[') {
        Some(rest) => rest.split(']').next(),
        None => a.split(':').next(),
    };
    name.unwrap_or("").trim_end_matches('.').to_ascii_lowercase()
}

/// Um domínio externo apontado para 127.0.0.1 (DNS rebinding) chega com outro `Host`.
fn is_loopback_host(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(host_name)
        .is_some_and(|n| n == "localhost" || n.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

/// Sem `Origin` (navegação comum) é aceito. Com `Origin`, precisa ser a própria página.
fn is_same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    match (origin.to_str(), headers.get(header::HOST).map(|h| h.to_str())) {
        (Ok(origin), Some(Ok(host))) => origin
            .strip_prefix("http://")
            .is_some_and(|a| a.eq_ignore_ascii_case(host.trim())),
        _ => false,
    }
}

pub async fn guard(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let headers = req.headers();
    let acts = !matches!(*req.method(), Method::GET | Method::HEAD)
        || headers.contains_key(header::UPGRADE);
    if !addr.ip().is_loopback() || !is_loopback_host(headers) || (acts && !is_same_origin(headers)) {
        return (StatusCode::FORBIDDEN, "Acesso só pela janela do DeixaJogar.").into_response();
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str, origin: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, host.parse().unwrap());
        if let Some(o) = origin {
            h.insert(header::ORIGIN, o.parse().unwrap());
        }
        h
    }

    #[test]
    fn only_loopback_names() {
        for ok in ["127.0.0.1:7878", "localhost:7878", "[::1]:7878"] {
            assert!(is_loopback_host(&headers(ok, None)), "{ok}");
        }
        for bad in ["atacante.example", "192.168.1.10:7878", "localhost.atacante.example"] {
            assert!(!is_loopback_host(&headers(bad, None)), "{bad}");
        }
    }

    #[test]
    fn origin_must_match_including_port() {
        let host = "127.0.0.1:7878";
        assert!(is_same_origin(&headers(host, None)));
        assert!(is_same_origin(&headers(host, Some("http://127.0.0.1:7878"))));
        for bad in ["http://127.0.0.1:9999", "https://atacante.example", "null"] {
            assert!(!is_same_origin(&headers(host, Some(bad))), "{bad}");
        }
    }
}
