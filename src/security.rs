//! Barreiras contra outros sites abertos no navegador do anfitrião (CSRF, sequestro de WebSocket,
//! DNS rebinding e clickjacking).
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::IpAddr;
use std::sync::Arc;

/// Extrai o nome (sem porta, sem colchetes, minúsculo) de um valor `Host`.
pub fn host_name(authority: &str) -> String {
    let a = authority.trim();
    let name = if let Some(rest) = a.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        a.split(':').next().unwrap_or("")
    };
    name.trim_end_matches('.').to_ascii_lowercase()
}

pub fn is_loopback_name(name: &str) -> bool {
    name == "localhost" || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// DNS rebinding precisa de um domínio controlado pelo atacante. IPs literais, `localhost`,
/// nomes `*.ts.net` e os nomes configurados pelo anfitrião são aceitos; o resto é recusado.
pub fn is_allowed_host(authority: &str, configured: &[String]) -> bool {
    let name = host_name(authority);
    if name.is_empty() {
        return false;
    }
    name == "localhost"
        || name.parse::<IpAddr>().is_ok()
        || name.ends_with(".ts.net")
        || configured.iter().any(|h| h.eq_ignore_ascii_case(&name))
}

/// Sem `Origin` (curl, navegação comum) é aceito. Com `Origin`, precisa ser a própria página.
pub fn is_same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let (Ok(origin), Some(Ok(host))) = (
        origin.to_str(),
        headers.get(header::HOST).map(|h| h.to_str()),
    ) else {
        return false;
    };
    origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .is_some_and(|authority| authority.eq_ignore_ascii_case(host.trim()))
}

pub async fn guard(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host_ok = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| is_allowed_host(h, &state.config.allowed_hosts));
    if !host_ok {
        return (
            StatusCode::MISDIRECTED_REQUEST,
            "Endereço não reconhecido. Se este nome é seu, adicione-o em DEIXAJOGAR_ALLOWED_HOSTS.",
        )
            .into_response();
    }

    let changes_state = !matches!(*req.method(), Method::GET | Method::HEAD);
    let is_websocket = headers.contains_key(header::UPGRADE);
    if (changes_state || is_websocket) && !is_same_origin(headers) {
        return (StatusCode::FORBIDDEN, "Origem não permitida.").into_response();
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
    fn accepts_only_known_hosts() {
        let mine = vec!["jogos.exemplo.com".to_string()];
        for ok in [
            "127.0.0.1:7878",
            "localhost:7878",
            "[::1]:7878",
            "192.168.1.10:7878",
            "seu-pc.sua-tailnet.ts.net:8443",
            "JOGOS.exemplo.com",
        ] {
            assert!(is_allowed_host(ok, &mine), "{ok}");
        }
        for bad in ["atacante.example", "", "ts.net.atacante.example", "xts.net"] {
            assert!(!is_allowed_host(bad, &mine), "{bad}");
        }
    }

    #[test]
    fn origin_must_match_host_including_port() {
        assert!(is_same_origin(&headers("127.0.0.1:7878", None)));
        assert!(is_same_origin(&headers(
            "127.0.0.1:7878",
            Some("http://127.0.0.1:7878")
        )));
        assert!(is_same_origin(&headers(
            "seu-pc.sua-tailnet.ts.net:8443",
            Some("https://seu-pc.sua-tailnet.ts.net:8443")
        )));
        for bad in ["http://127.0.0.1:9999", "https://atacante.example", "null"] {
            assert!(!is_same_origin(&headers("127.0.0.1:7878", Some(bad))), "{bad}");
        }
    }
}
