//! 429 handling of remote calls (#82), against a local HTTP server that
//! throttles its first requests.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::Router;
use serde_json::json;
use wallet_core::Felt;
use wallet_rpc::gateway::{send_with_backoff_using, RATE_LIMITED};
use wallet_rpc::{HttpStarknetRpc, StarknetRpc};

/// A JSON-RPC server answering 429 (with `retry_after`, if any) to its first
/// `throttled` requests, then a nonce. Returns its URL and request counter.
async fn server(throttled: usize, retry_after: Option<&'static str>) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new().route(
        "/",
        post(move || {
            let h = h.clone();
            async move {
                let n = h.fetch_add(1, Ordering::SeqCst);
                if n < throttled {
                    let mut headers = HeaderMap::new();
                    if let Some(s) = retry_after {
                        headers.insert("retry-after", s.parse().unwrap());
                    }
                    (StatusCode::TOO_MANY_REQUESTS, headers, "slow down").into_response()
                } else {
                    axum::Json(json!({ "jsonrpc": "2.0", "id": 1, "result": "0x7" }))
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, hits)
}

async fn send(url: &str, waits: Arc<Mutex<Vec<Duration>>>) -> reqwest::StatusCode {
    let client = reqwest::Client::new();
    let resp = send_with_backoff_using(
        || client.post(url).body("{}").send(),
        move |d| {
            waits.lock().unwrap().push(d);
            async {}
        },
    )
    .await
    .unwrap();
    resp.status()
}

#[tokio::test]
async fn resends_after_429_with_growing_delays() {
    let (url, hits) = server(2, None).await;
    let waits = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(send(&url, waits.clone()).await, reqwest::StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    assert_eq!(
        *waits.lock().unwrap(),
        vec![Duration::from_secs(2), Duration::from_secs(4)]
    );
}

#[tokio::test]
async fn honours_retry_after() {
    let (url, _) = server(1, Some("7")).await;
    let waits = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(send(&url, waits.clone()).await, reqwest::StatusCode::OK);
    assert_eq!(*waits.lock().unwrap(), vec![Duration::from_secs(7)]);
}

#[tokio::test]
async fn gives_up_after_three_resends() {
    let (url, hits) = server(usize::MAX, None).await;
    let waits = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(
        send(&url, waits.clone()).await,
        reqwest::StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        4,
        "one request + three resends"
    );
    assert_eq!(waits.lock().unwrap().len(), 3);
}

/// The node client turns a persistent 429 into a clear, retryable error
/// rather than a JSON decode failure. Uses real sleeps: 2 + 4 + 8 s capped by
/// Retry-After 1 → 3 s in all.
#[tokio::test]
async fn node_client_reports_rate_limiting() {
    let (url, hits) = server(usize::MAX, Some("1")).await;
    let node = HttpStarknetRpc::new(url);
    let err = node
        .get_nonce(&Felt::from(1u64))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains(RATE_LIMITED), "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn node_client_succeeds_after_a_throttle() {
    let (url, _) = server(1, Some("1")).await;
    let node = HttpStarknetRpc::new(url);
    assert_eq!(
        node.get_nonce(&Felt::from(1u64)).await.unwrap(),
        Felt::from(7u64)
    );
}
