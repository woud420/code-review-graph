use anyhow::Result;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::transport::{
    StreamableHttpServerConfig, StreamableHttpService,
    streamable_http_server::session::local::LocalSessionManager,
};
use std::{net::IpAddr, sync::Arc};

fn loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn allowed(authority: &str, implicit: Option<u16>, port: u16) -> bool {
    let raw = authority.trim();
    if raw.is_empty()
        || raw.contains(['/', '\\', '?', '#', '@'])
        || raw.chars().any(char::is_whitespace)
    {
        return false;
    }
    let (host, rest) = if let Some(v6) = raw.strip_prefix('[') {
        let Some((host, tail)) = v6.split_once(']') else {
            return false;
        };
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        (host, tail)
    } else {
        let end = raw.find(':').unwrap_or(raw.len());
        if raw.contains(['[', ']']) {
            return false;
        }
        (&raw[..end], &raw[end..])
    };
    let effective = if rest.is_empty() {
        implicit
    } else {
        let Some(digits) = rest.strip_prefix(':') else {
            return false;
        };
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(value) = digits.parse::<u16>() else {
            return false;
        };
        Some(value)
    };
    loopback(host) && effective.is_none_or(|value| value == port)
}

fn rejection(headers: &HeaderMap, port: u16) -> Option<&'static str> {
    if !headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| allowed(s, None, port))
    {
        return Some("Forbidden: unrecognized Host header");
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let valid = origin
            .to_str()
            .ok()
            .and_then(|v| v.split_once("://"))
            .is_some_and(|(scheme, authority)| {
                let default = if scheme.eq_ignore_ascii_case("http") {
                    80
                } else if scheme.eq_ignore_ascii_case("https") {
                    443
                } else {
                    return false;
                };
                allowed(authority, Some(default), port)
            });
        if !valid {
            return Some("Forbidden: cross-origin request");
        }
    }
    None
}

async fn guard(State(port): State<u16>, request: Request, next: Next) -> Response {
    if let Some(reason) = rejection(request.headers(), port) {
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    next.run(request).await
}

async fn session_response(request: Request, next: Next) -> Response {
    let closing = request.method() == axum::http::Method::DELETE;
    let session = request.headers().get("mcp-session-id").cloned();
    let mut response = next.run(request).await;
    // The pinned clients require 200 for explicit session termination.
    if closing && response.status() == StatusCode::ACCEPTED {
        *response.status_mut() = StatusCode::OK;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        );
        if let Some(id) = session {
            response.headers_mut().insert("mcp-session-id", id);
        }
    }
    response
}

pub(super) fn serve(server: super::Server, host: &str, port: u16) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let bind_host = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            let listener = tokio::net::TcpListener::bind((bind_host, port)).await?;
            // The middleware handles the entire loopback range and checks the bound port.
            let config = StreamableHttpServerConfig::default().disable_allowed_hosts();
            let service = StreamableHttpService::new(
                move || Ok(server.clone()),
                Arc::new(LocalSessionManager::default()),
                config,
            );
            let mut app = Router::new()
                .route_service("/mcp", service.clone())
                .route_service("/mcp/", service)
                .layer(middleware::from_fn(session_response));
            if loopback(host) {
                app = app.layer(middleware::from_fn_with_state(
                    listener.local_addr()?.port(),
                    guard,
                ));
            }
            axum::serve(listener, app).await?;
            Ok(())
        })
}
