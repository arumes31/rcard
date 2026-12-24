// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! cmd/rcard/server.go: the HTTP/1.1 server with Go's timeouts and graceful shutdown.
//! ReadTimeout 15 s maps to hyper's header read timeout; WriteTimeout (WRITE_TIMEOUT s,
//! <= 0 disables) bounds each response except POST /api/scan and /binders/auto-name,
//! and like Go it drops the connection instead of answering when it expires.
use axum::{Router, extract::ConnectInfo, http::Method};
use hyper::body::Incoming;
use hyper_util::{rt::{TokioIo, TokioTimer}, server::graceful::GracefulShutdown};
use std::{convert::Infallible, net::SocketAddr, time::Duration};
use tower::ServiceExt;


#[derive(Debug)]
struct WriteTimeout;

impl std::fmt::Display for WriteTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("write timeout")
    }
}
impl std::error::Error for WriteTimeout {}

/// The primary-provider routes whose write deadline Go clears.
pub fn deadline_exempt(method: &Method, path: &str) -> bool {
    method == Method::POST && (path == "/api/scan" || path == "/binders/auto-name")
}

/// SIGINT or SIGTERM (signal.Notify in main).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

/// Accepts connections until `stop` resolves; returns the watcher that drains them.
pub async fn serve(listener: tokio::net::TcpListener, router: Router, write_timeout_secs: i64, stop: impl std::future::Future<Output = ()>) -> GracefulShutdown {
    let write_timeout = (write_timeout_secs > 0).then(|| Duration::from_secs(write_timeout_secs as u64));
    let graceful = GracefulShutdown::new();
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(15)).keep_alive(true);
    tokio::pin!(stop);
    let mut backoff = Duration::ZERO;
    loop {
        let (stream, addr) = tokio::select! {
            r = listener.accept() => match r {
                Ok(c) => {
                    backoff = Duration::ZERO;
                    c
                }
                Err(e) => {
                    // Exponential backoff (5ms..1s) prevents 100% CPU spin on EMFILE/ENFILE.
                    backoff = if backoff.is_zero() { Duration::from_millis(5) } else { (backoff * 2).min(Duration::from_secs(1)) };
                    crate::log::warn("Accept error, retrying", &[("error", &e.to_string())]);
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => continue,
                        _ = &mut stop => break,
                    }
                }
            },
            _ = &mut stop => break,
        };
        let router = router.clone();
        let svc = hyper::service::service_fn(move |mut req: hyper::Request<Incoming>| {
            let router = router.clone();
            req.extensions_mut().insert(ConnectInfo::<SocketAddr>(addr));
            let limit = write_timeout.filter(|_| !deadline_exempt(req.method(), req.uri().path()));
            async move {
                let fut = router.oneshot(req.map(axum::body::Body::new));
                let res: Result<Result<_, Infallible>, WriteTimeout> = match limit {
                    Some(d) => tokio::time::timeout(d, fut).await.map_err(|_| WriteTimeout),
                    None => Ok(fut.await),
                };
                res.map(|r| r.unwrap_or_else(|never| match never {}))
            }
        });
        let conn = builder.serve_connection(TokioIo::new(stream), svc);
        let watched = graceful.watch(conn);
        tokio::spawn(async move {
            let _ = watched.await;
        });
    }
    graceful
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn exempt_routes() {
        assert!(deadline_exempt(&Method::POST, "/api/scan"));
        assert!(deadline_exempt(&Method::POST, "/binders/auto-name"));
        assert!(!deadline_exempt(&Method::GET, "/api/scan"));
        assert!(!deadline_exempt(&Method::POST, "/api/scan/"));
    }

    async fn request(addr: SocketAddr, path: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out).await;
        out
    }

    // TestNewHTTPServer / TestGracefulShutdown: write timeout drops the connection, shutdown drains.
    #[tokio::test]
    async fn write_timeout_and_graceful_drain() {
        let router = Router::new()
            .route("/fast", get(|| async { "ok" }))
            .route("/slow", get(|| async { tokio::time::sleep(Duration::from_secs(3)).await; "late" }))
            .route("/ip", get(|ConnectInfo(a): ConnectInfo<SocketAddr>| async move { a.ip().to_string() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, router, 1, async { let _ = rx.await; }));
        assert!(request(addr, "/fast").await.ends_with("ok"));
        assert!(request(addr, "/ip").await.ends_with("127.0.0.1"));
        assert_eq!(request(addr, "/slow").await, "", "Go closes the connection without a response");
        tx.send(()).unwrap();
        let graceful = server.await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), graceful.shutdown()).await.unwrap();
        assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    }
}
