//! The HTTP serve loop: a time limit on request headers and a bounded shutdown.

use std::future::Future;
use std::time::Duration;

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

/// How long a connection may take to send the headers of a request. hyper starts the clock when
/// it waits for the next request, so this also closes an idle keep-alive connection. ~keep
pub(crate) const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a shutdown waits for open connections before it closes them.
pub(crate) const DRAIN_DEADLINE: Duration = Duration::from_secs(30);
/// Pause after a failed accept, so a condition such as descriptor exhaustion does not spin.
const ACCEPT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Wait for a shutdown signal: SIGTERM on Unix platforms or Ctrl-C on all platforms.
///
/// The future resolves as soon as the first signal arrives, so [`serve_connections`] can drain
/// open connections before the process exits.
pub(crate) async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("Failed to install SIGTERM handler: {}", e);
                tokio::signal::ctrl_c()
                    .await
                    .unwrap_or_else(|e| tracing::warn!("Failed to listen for Ctrl-C: {}", e));
                tracing::info!("Shutting down gracefully on signal...");
                return;
            }
        };

        tokio::select! {
            _ = sigterm.recv() => {
                tracing::info!("Shutting down gracefully on signal...");
            }
            result = tokio::signal::ctrl_c() => {
                if let Err(e) = result {
                    tracing::warn!("Failed to listen for Ctrl-C: {}", e);
                }
                tracing::info!("Shutting down gracefully on signal...");
            }
        }
    }

    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .unwrap_or_else(|e| tracing::warn!("Failed to listen for Ctrl-C: {}", e));
        tracing::info!("Shutting down gracefully on signal...");
    }
}

/// Serve `router` over HTTP/1, without protocol upgrades, on `listener` until `shutdown` resolves.
///
/// A connection that does not send request headers within `header_timeout` is closed. After
/// `shutdown`, no connection is accepted and open ones get `drain` to finish before they are
/// closed.
pub(crate) async fn serve_connections(
    listener: TcpListener,
    router: Router,
    header_timeout: Duration,
    drain: Duration,
    shutdown: impl Future<Output = ()> + Send,
) {
    let mut builder = http1::Builder::new();
    builder.timer(TokioTimer::new()).header_read_timeout(header_timeout);
    let graceful = GracefulShutdown::new();
    let mut connections = JoinSet::new();
    let mut shutdown = std::pin::pin!(shutdown);

    loop {
        let accepted = tokio::select! {
            () = &mut shutdown => break,
            Some(_) = connections.join_next() => continue,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, peer)) => {
                let service = TowerToHyperService::new(router.clone());
                let connection = builder.serve_connection(TokioIo::new(stream), service);
                let watched = graceful.watch(connection);
                connections.spawn(async move {
                    if let Err(error) = watched.await {
                        tracing::debug!(%peer, %error, "connection closed with an error");
                    }
                });
            }
            // The peer gave up before the accept; the listener itself is fine.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                ) => {}
            Err(error) => {
                tracing::error!(%error, "failed to accept a connection");
                tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
            }
        }
    }

    drop(listener);
    if tokio::time::timeout(drain, graceful.shutdown()).await.is_err() {
        tracing::warn!("shutdown deadline reached; closing the remaining connections");
        connections.abort_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::{Notify, oneshot};

    use super::*;

    const TEST_WAIT: Duration = Duration::from_secs(5);

    async fn bind() -> (TcpListener, std::net::SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        (listener, address)
    }

    /// Everything the server sends before it closes the connection; a reset counts as closed.
    async fn read_until_closed(client: &mut TcpStream) -> Vec<u8> {
        let mut received = Vec::new();
        let _closed_or_reset = tokio::time::timeout(TEST_WAIT, client.read_to_end(&mut received))
            .await
            .expect("the server must close the connection");
        received
    }

    /// A router whose `/slow` route signals `entered` and then answers after `delay`.
    fn slow_router(entered: &Arc<Notify>, delay: Duration) -> Router {
        let entered = Arc::clone(entered);
        Router::new().route(
            "/slow",
            get(move || {
                let entered = Arc::clone(&entered);
                async move {
                    entered.notify_one();
                    tokio::time::sleep(delay).await;
                }
            }),
        )
    }

    #[tokio::test]
    async fn should_close_a_connection_whose_headers_do_not_arrive_in_time() {
        let (listener, address) = bind().await;
        let server = tokio::spawn(serve_connections(
            listener,
            Router::new(),
            Duration::from_millis(200),
            Duration::from_millis(200),
            std::future::pending(),
        ));
        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();

        let received = read_until_closed(&mut client).await;

        assert_eq!(String::from_utf8_lossy(&received), "");
        server.abort();
    }

    #[tokio::test]
    async fn should_close_running_connections_once_the_drain_deadline_passes() {
        let (listener, address) = bind().await;
        let entered = Arc::new(Notify::new());
        let (stop, stopped) = oneshot::channel::<()>();
        let drain = Duration::from_millis(200);
        let server = tokio::spawn(serve_connections(
            listener,
            slow_router(&entered, Duration::from_secs(60)),
            TEST_WAIT,
            drain,
            async {
                let _ = stopped.await;
            },
        ));
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        tokio::time::timeout(TEST_WAIT, entered.notified()).await.unwrap();

        let started = tokio::time::Instant::now();
        stop.send(()).unwrap();
        tokio::time::timeout(drain + Duration::from_secs(1), server)
            .await
            .expect("shutdown must not wait past the drain deadline")
            .unwrap();

        assert!(started.elapsed() >= drain, "returned after {:?}", started.elapsed());
        assert_eq!(String::from_utf8_lossy(&read_until_closed(&mut client).await), "");
    }

    #[tokio::test]
    async fn should_answer_a_request_that_finishes_within_the_drain_deadline() {
        let (listener, address) = bind().await;
        let entered = Arc::new(Notify::new());
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(serve_connections(
            listener,
            slow_router(&entered, Duration::from_millis(100)),
            TEST_WAIT,
            TEST_WAIT,
            async {
                let _ = stopped.await;
            },
        ));
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        tokio::time::timeout(TEST_WAIT, entered.notified()).await.unwrap();

        stop.send(()).unwrap();
        let received = read_until_closed(&mut client).await;

        assert!(
            received.starts_with(b"HTTP/1.1 200 OK\r\n"),
            "got {:?}",
            String::from_utf8_lossy(&received)
        );
        tokio::time::timeout(TEST_WAIT, server).await.unwrap().unwrap();
    }
}
