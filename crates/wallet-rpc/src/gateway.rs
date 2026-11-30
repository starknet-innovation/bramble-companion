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
