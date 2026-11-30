//! Bramble's wallet gateway (`wallet.nodes.starknet.org`) and the HTTP
//! behaviour every remote call shares (#82).
//!
//! The gateway rate-limits per client. A throttled request gets HTTP 429 and
//! was not processed, so it is safe to resend, including a paymaster execute.
//! [`send_with_backoff`] resends a few times with growing delays (honouring
//! `Retry-After`), never in a tight loop, then hands the 429 back so the
//! caller can report a retryable error.

use std::future::Future;
use std::time::Duration;

use wallet_core::ChainId;

/// The gateway's origin.
pub const GATEWAY_ORIGIN: &str = "https://wallet.nodes.starknet.org";
/// STRK20 private relay: AVNU's two `sponsored_private` methods for the
/// canonical mainnet pool, no API key.
pub const STRK20_PAYMASTER_URL: &str = "https://wallet.nodes.starknet.org/api/strk20/paymaster";
/// STRK20 deposit prover (`starknet_proveTransaction`, mainnet).
pub const STRK20_PROVER_URL: &str = "https://wallet.nodes.starknet.org/api/strk20/prover";

/// The gateway's Starknet JSON-RPC endpoint for `chain` (spec v0.10): the
/// default node when the user has not set one.
pub fn rpc_url(chain: ChainId) -> &'static str {
    match chain {
        ChainId::Mainnet => "https://wallet.nodes.starknet.org/rpc/mainnet/v0_10",
        ChainId::Sepolia => "https://wallet.nodes.starknet.org/rpc/sepolia/v0_10",
    }
}

// ── Opt-in telemetry headers ─────────────────────────────────────────────────
//
// The gateway's analytics header set, sent only when the user opts in and only
// to the gateway's own origin (agreed with its owner in #81). Telemetry only:
// the headers neither authenticate nor change rate limits, and a value the
// gateway does not recognise is discarded without failing the request. No
// account or flow identifiers are sent.

const INSTALLATION_HEADER: &str = "X-MC-Installation-ID";
const VERSION_HEADER: &str = "X-MC-App-Version";
const PLATFORM_HEADER: &str = "X-MC-Platform";
const RELEASE_CHANNEL_HEADER: &str = "X-MC-Release-Channel";
/// The Companion's platform value (the gateway owner is adding it).
pub const PLATFORM: &str = "desktop";

/// What the Companion reports when the user has opted in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telemetry {
    /// Random lowercase UUIDv4, kept across upgrades; never derived from an
    /// address, a key or the device.
    pub installation_id: String,
    /// The app's version.
    pub app_version: String,
    /// `production`, `beta` or `development`.
    pub release_channel: &'static str,
}

static TELEMETRY: std::sync::RwLock<Option<Telemetry>> = std::sync::RwLock::new(None);

/// Turn the headers on (`Some`, the user opted in) or off (`None`). A value
/// that doesn't match the gateway's formats turns them off.
pub fn set_telemetry(t: Option<Telemetry>) {
    let t = t.filter(|t| {
        is_uuid_v4(&t.installation_id)
            && (1..=32).contains(&t.app_version.len())
            && t.app_version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
            && ["production", "beta", "development"].contains(&t.release_channel)
    });
    *TELEMETRY.write().unwrap_or_else(|e| e.into_inner()) = t;
}

/// Whether `url`'s origin is exactly the gateway's (https, that host, default
/// port). A lookalike host, another scheme or an explicit port is not.
pub fn is_gateway_url(url: &str) -> bool {
    match url.strip_prefix(GATEWAY_ORIGIN) {
        Some(rest) => rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'),
        None => false,
    }
}

/// Add the telemetry headers to a request for `url` when the user opted in
/// and `url` is the gateway; otherwise return the request unchanged.
pub fn with_telemetry(req: reqwest::RequestBuilder, url: &str) -> reqwest::RequestBuilder {
    if !is_gateway_url(url) {
        return req;
    }
    let guard = TELEMETRY.read().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(t) => req
            .header(INSTALLATION_HEADER, &t.installation_id)
            .header(VERSION_HEADER, &t.app_version)
            .header(PLATFORM_HEADER, PLATFORM)
            .header(RELEASE_CHANNEL_HEADER, t.release_channel),
        None => req,
    }
}

/// A new random installation ID: a canonical lowercase UUIDv4 from the OS RNG.
pub fn new_installation_id() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|_| "OS RNG unavailable".to_string())?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// A canonical lowercase UUIDv4.
pub fn is_uuid_v4(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            14 => *c == b'4',
            19 => b"89ab".contains(c),
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(c),
        })
}

/// Resends after a 429, at most this many times.
const MAX_RETRIES: u32 = 3;
/// Delay before the first resend when the server gives no `Retry-After`;
/// doubles on each later one.
const FIRST_DELAY: Duration = Duration::from_secs(2);
/// No single wait is longer than this, whatever `Retry-After` asks for.
const MAX_DELAY: Duration = Duration::from_secs(30);

/// The text callers use when the 429 persists after the resends.
pub const RATE_LIMITED: &str =
    "rate limited (HTTP 429) after retrying with backoff: wait a minute and try again";

/// How long to wait before resend `attempt` (0-based), from the response's
/// `Retry-After` seconds if any, else exponential from [`FIRST_DELAY`].
pub fn backoff_delay(attempt: u32, retry_after: Option<&str>) -> Duration {
    let d = retry_after
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(FIRST_DELAY * 2u32.pow(attempt));
    d.min(MAX_DELAY)
}

/// Send the request `make` builds, resending after a 429 as described in the
/// module docs. Returns the last response, which may still be a 429.
pub async fn send_with_backoff<F, Fut>(make: F) -> reqwest::Result<reqwest::Response>
where
    F: Fn() -> Fut,
    Fut: Future<Output = reqwest::Result<reqwest::Response>>,
{
    send_with_backoff_using(make, |d| tokio::time::sleep(d)).await
}

/// [`send_with_backoff`] with an injectable sleep, for tests.
pub async fn send_with_backoff_using<F, Fut, S, SFut>(
    make: F,
    sleep: S,
) -> reqwest::Result<reqwest::Response>
where
    F: Fn() -> Fut,
    Fut: Future<Output = reqwest::Result<reqwest::Response>>,
    S: Fn(Duration) -> SFut,
    SFut: Future<Output = ()>,
{
    let mut attempt = 0;
    loop {
        let resp = make().await?;
        if resp.status() != reqwest::StatusCode::TOO_MANY_REQUESTS || attempt >= MAX_RETRIES {
            return Ok(resp);
        }
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        sleep(backoff_delay(attempt, retry_after.as_deref())).await;
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_ids_are_canonical_uuid_v4() {
        for _ in 0..100 {
            let id = new_installation_id().unwrap();
            assert!(is_uuid_v4(&id), "{id}");
        }
        assert!(
            !is_uuid_v4("2B7D6A1E-0C3F-4E8A-9B1C-5D6E7F8A9B0C"),
            "uppercase"
        );
        assert!(
            !is_uuid_v4("2b7d6a1e-0c3f-1e8a-9b1c-5d6e7f8a9b0c"),
            "version 1"
        );
        assert!(
            !is_uuid_v4("2b7d6a1e-0c3f-4e8a-7b1c-5d6e7f8a9b0c"),
            "bad variant"
        );
    }

    /// The only test that touches the process-wide setting, so parallel tests
    /// never race on it.
    #[test]
    fn headers_go_only_to_the_gateway_and_only_when_opted_in() {
        let client = reqwest::Client::new();
        let headers = |url: &str| {
            with_telemetry(client.post(url), url)
                .build()
                .unwrap()
                .headers()
                .clone()
        };
        let gw = rpc_url(ChainId::Sepolia);
        assert!(
            headers(gw).get(INSTALLATION_HEADER).is_none(),
            "off by default"
        );

        let id = new_installation_id().unwrap();
        set_telemetry(Some(Telemetry {
            installation_id: id.clone(),
            app_version: "0.5.0".into(),
            release_channel: "production",
        }));
        let h = headers(gw);
        assert_eq!(h[INSTALLATION_HEADER], id.as_str());
        assert_eq!(h[VERSION_HEADER], "0.5.0");
        assert_eq!(h[PLATFORM_HEADER], "desktop");
        assert_eq!(h[RELEASE_CHANNEL_HEADER], "production");
        for other in [
            "https://sepolia.nodes.starknet.org/rpc/v0_10",
            "https://starknet.paymaster.avnu.fi",
            "https://wallet.nodes.starknet.org.evil.example/",
        ] {
            assert!(headers(other).get(INSTALLATION_HEADER).is_none(), "{other}");
        }

        // A malformed value turns them off rather than sending it.
        set_telemetry(Some(Telemetry {
            installation_id: "not-a-uuid".into(),
            app_version: "0.5.0".into(),
            release_channel: "production",
        }));
        assert!(headers(gw).get(INSTALLATION_HEADER).is_none());

        set_telemetry(None);
        assert!(headers(gw).get(INSTALLATION_HEADER).is_none());
    }

    #[test]
    fn only_the_gateway_origin_counts() {
        assert!(is_gateway_url(
            "https://wallet.nodes.starknet.org/rpc/sepolia/v0_10"
        ));
        assert!(is_gateway_url(STRK20_PAYMASTER_URL));
        assert!(!is_gateway_url(
            "https://wallet.nodes.starknet.org.evil.example/rpc"
        ));
        assert!(!is_gateway_url(
            "https://wallet.nodes.starknet.org:8443/rpc"
        ));
        assert!(!is_gateway_url("http://wallet.nodes.starknet.org/rpc"));
        assert!(!is_gateway_url(
            "https://sepolia.nodes.starknet.org/rpc/v0_10"
        ));
        assert!(!is_gateway_url("https://starknet.paymaster.avnu.fi"));
    }

    #[test]
    fn delays_double_and_are_capped() {
        assert_eq!(backoff_delay(0, None), Duration::from_secs(2));
        assert_eq!(backoff_delay(1, None), Duration::from_secs(4));
        assert_eq!(backoff_delay(2, None), Duration::from_secs(8));
        assert_eq!(backoff_delay(9, None), MAX_DELAY);
    }

    #[test]
    fn retry_after_wins_but_is_capped() {
        assert_eq!(backoff_delay(0, Some("5")), Duration::from_secs(5));
        assert_eq!(backoff_delay(0, Some("3600")), MAX_DELAY);
        // An HTTP-date or junk falls back to the exponential delay.
        assert_eq!(
            backoff_delay(1, Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            Duration::from_secs(4)
        );
    }
}
