use crate::{
    app::App,
    config::{self, text},
    monitor, process,
};
use anyhow::Result;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::get,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use reqwest::Url;
#[derive(Clone)]
struct Web {
    app: Arc<App>,
    monitor: monitor::Shared,
}
fn error(e: anyhow::Error) -> Response {
    let msg = e.to_string();
    (StatusCode::BAD_REQUEST,Json(json!({"error":msg,"code":if msg.starts_with("ACTIVE_REQUEST"){Some("CONFIRM_INTERRUPT")}else{None},"details":if msg.starts_with("ACTIVE_REQUEST"){json!({"active":true})}else{Value::Null}}))).into_response()
}
async fn get_api(
    State(w): State<Web>,
    Path(route): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    match w.app.get(&route, &q).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(e),
    }
}
async fn post_api(
    State(w): State<Web>,
    Path(route): Path<String>,
    Json(b): Json<Value>,
) -> Response {
    match w.app.post(&route, b).await {
        Ok(v) => Json(v).into_response(),
        Err(e) if e.to_string().starts_with("ACTIVE_REQUEST") => (StatusCode::CONFLICT,Json(json!({"error":e.to_string(),"code":"CONFIRM_INTERRUPT","details":process::activity(&w.app).await}))).into_response(),
        Err(e) => error(e),
    }
}
async fn status(State(w): State<Web>) -> Json<Value> {
    Json(w.monitor.read().await.snapshot.clone())
}
async fn events(
    State(w): State<Web>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let stream = futures_util::stream::unfold(w, |w| async move {
        tokio::select! {_ = w.app.shutdown.cancelled()=>return None,_=tokio::time::sleep(Duration::from_secs(1))=>{}}
        let data = w.monitor.read().await.snapshot.clone();
        Some((Ok(Event::default().data(data.to_string())), w))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
async fn reset(State(w): State<Web>, Json(_): Json<Value>) -> Json<Value> {
    *w.monitor.write().await = monitor::Monitor::new(json!({}));
    Json(json!({"ok":true}))
}
async fn context(State(w): State<Web>, Json(b): Json<Value>) -> Response {
    let result = async {
        let _g = w.app.server_lock.lock().await;
        let active = process::owned(&w.app).ok_or_else(|| anyhow::anyhow!("Сервер остановлен"))?;
        process::idle_guard(&w.app, b["interrupt"] == true).await?;
        let n = b["context"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("Контекст: 0 или положительное целое"))?;
        if n > 2147483647 {
            anyhow::bail!("Слишком большой контекст")
        }
        let cfg = config::change(&active["launchSettings"], &json!({"context":n}))?;
        process::stop(&w.app).await?;
        if let Err(e) =
            process::start(&w.app, &cfg, &tokio_util::sync::CancellationToken::new()).await
        {
            process::start(
                &w.app,
                &active["launchSettings"],
                &tokio_util::sync::CancellationToken::new(),
            )
            .await?;
            return Err(e);
        }
        w.app.save_settings(&cfg)?;
        Ok::<_, anyhow::Error>(json!({"ok":true}))
    }
    .await;
    match result {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(e),
    }
}
async fn monitor_settings(State(w): State<Web>, Json(b): Json<Value>) -> Response {
    let result = async {
        let url = reqwest::Url::parse(text(&b, "server"))?;
        if url.scheme() != "http"
            || url
                .host_str()
                .is_none_or(|h| h != "127.0.0.1" && h != "localhost" && h != "[::1]")
        {
            anyhow::bail!("Для управления укажите локальный llama-server")
        }
        let mut cfg = w.app.settings()?;
        cfg["port"] = json!(url.port().unwrap_or(80));
        w.app.save_settings(&cfg)?;
        Ok::<_, anyhow::Error>(json!({"ok":true}))
    }
    .await;
    match result {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(e),
    }
}
async fn assets(uri: axum::http::Uri) -> Response {
    let (mime, bytes): (&str, &[u8]) = match uri.path() {
        "/" => (
            "text/html; charset=utf-8",
            include_bytes!("../llama-monitor/dist/index.html"),
        ),
        "/theme.js" => (
            "text/javascript",
            include_bytes!("../llama-monitor/dist/theme.js"),
        ),
        "/workbench.js" => (
            "text/javascript",
            include_bytes!("../llama-monitor/dist/workbench.js"),
        ),
        "/app.js" => (
            "text/javascript",
            include_bytes!("../llama-monitor/dist/app.js"),
        ),
        "/workbench.css" => (
            "text/css",
            include_bytes!("../llama-monitor/dist/workbench.css"),
        ),
        "/style.css" => (
            "text/css",
            include_bytes!("../llama-monitor/dist/style.css"),
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, mime)], bytes).into_response()
}
pub fn allowed_host(host: &str) -> bool {
    let hostname = host.split(':').next().unwrap_or(host);
    if ["localhost", "127.0.0.1", "["].contains(&hostname) {
        return true;
    }
    hostname
        .parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_private() || ip.is_loopback() || ip.is_link_local())
}

/// Parse origin from header and validate against allowed hosts
fn validate_origin(origin_header: &str, host_header: &str) -> bool {
    let origin_url = match Url::parse(origin_header) {
        Ok(u) => u,
        Err(_) => return false,
    };
    
    // Parse the host header to get the expected origin
    let expected_url = match Url::parse(&format!("http://{}", host_header)) {
        Ok(u) => u,
        Err(_) => return false,
    };
    
    // Compare origins (scheme, host, port)
    // For proper origin comparison, we need to consider default ports
    let origin_scheme = origin_url.scheme();
    let expected_scheme = expected_url.scheme();
    if origin_scheme != expected_scheme {
        return false;
    }
    
    let origin_host = origin_url.host_str().unwrap_or("");
    let expected_host = expected_url.host_str().unwrap_or("");
    if !origin_host.eq_ignore_ascii_case(expected_host) {
        return false;
    }
    
    // Compare ports, considering default ports for the scheme
    let origin_port = origin_url.port_or_known_default().unwrap_or(0);
    let expected_port = expected_url.port_or_known_default().unwrap_or(0);
    if origin_port != expected_port {
        return false;
    }
    
    true
}

async fn guard(req: axum::extract::Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !allowed_host(host) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req.method() == axum::http::Method::POST {
        if let Some(origin) = req.headers().get(header::ORIGIN) {
            let origin_str = origin.to_str().unwrap_or("");
            if !validate_origin(origin_str, host) {
                return StatusCode::FORBIDDEN.into_response();
            }
        }
        if !req
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|s| s.as_bytes().starts_with(b"application/json"))
        {
            return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
        }
    }
    let mut r = next.run(req).await;
    let headers = r.headers_mut();
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("cache-control", "no-store".parse().unwrap());
    headers.insert("content-security-policy","default-src 'self'; connect-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; frame-ancestors 'none'".parse().unwrap());
    r
}
pub async fn serve(app: Arc<App>, host: String, port: u16) -> Result<()> {
    app.acquire_home()?;
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    let bound = listener.local_addr()?.port();
    app.is_server.store(true, Ordering::Relaxed);
    config::write(
        app.data.join("site-state.json"),
        &json!({"pid":std::process::id(),"fingerprint":process::fingerprint(std::process::id()),"port":bound,"home":app.home,"runtime":"rust"}),
    )?;
    let m = monitor::start(app.clone());
    let web = Web {
        app: app.clone(),
        monitor: m,
    };
    let router = Router::new()
        .route("/api/workbench/{route}", get(get_api).post(post_api))
        .route("/api/status", get(status))
        .route("/api/export", get(status))
        .route("/api/events", get(events))
        .route("/api/reset", axum::routing::post(reset))
        .route("/api/context", axum::routing::post(context))
        .route("/api/settings", axum::routing::post(monitor_settings))
        .fallback(assets)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn(guard))
        .with_state(web);
    println!(
        "Llama Workbench {} · Rust\nСайт: http://127.0.0.1:{bound}\nСлушает: {host}:{bound}\nДомашняя папка: {}\nCtrl+C выключает сайт; модель продолжает работать.",
        env!("CARGO_PKG_VERSION"),
        app.home.display()
    );
    let shutdown = app.shutdown.clone();
    axum::serve(listener,router).with_graceful_shutdown(async move{tokio::select!{_ = shutdown.cancelled()=>{},_=tokio::signal::ctrl_c()=>{shutdown.cancel();}}}).await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_external_hosts() {
        assert!(allowed_host("192.168.10.90:8090"));
        assert!(allowed_host("localhost:8090"));
        assert!(!allowed_host("attacker.example:8090"));
        assert!(!allowed_host("8.8.8.8:8090"));
    }
}
