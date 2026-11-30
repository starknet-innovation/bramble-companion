//! `companion_sponsorTransaction` (#74): one Companion account (the sponsor)
//! pays the fee for calls that run as another (the user), through SNIP-9 v2
//! outside execution.
//!
//! The user account signs an `OutsideExecution` naming the sponsor as the only
//! allowed caller; the sponsor sends `execute_from_outside_v2` on the user
//! account. Both accounts must be in the caller's scope and the user account
//! must be deployed (outside execution cannot deploy it). The OpenZeppelin
//! class the Companion deploys implements SNIP-9 v2.

use serde_json::{json, Value};
use wallet_core::{get_selector_from_name, Call, ChainId, Felt};

use crate::approval::Decision;
use crate::auth::PairedClient;
use crate::dispatch::{
    bounds_summary, chain_name, gated_approval, normalize_address, param_str, parse_calls,
    resolve_chain, resolve_exec, scope_account, sign_and_submit, summarize_calls, ServerState,
};
use crate::error::WalletRpcError;

/// Default and largest validity window of the outside execution, in seconds.
const DEFAULT_VALID_FOR_SECS: u64 = 3600;
const MAX_VALID_FOR_SECS: u64 = 86_400;
/// `execute_after` is set this far before the latest block's timestamp. The
/// window is based on chain time, not the local clock: Sepolia's block
/// timestamps have been seen 37 minutes behind wall-clock time, and a window
/// opened from the local clock was refused (`SRC9: now <= execute_after`).
const EXECUTE_AFTER_SLACK_SECS: u64 = 600;

fn hex(f: &Felt) -> String {
    format!("0x{f:x}")
}

/// The SNIP-9 v2 `OutsideExecution` typed data (SNIP-12 revision 1), in the
/// shape starknet.js `outsideExecution.getTypedData(…, "2")` builds.
pub fn outside_execution_typed_data(
    chain: ChainId,
    caller: &Felt,
    nonce: &Felt,
    execute_after: u64,
    execute_before: u64,
    calls: &[Call],
) -> Value {
    json!({
        "types": {
            "StarknetDomain": [
                { "name": "name", "type": "shortstring" },
                { "name": "version", "type": "shortstring" },
                { "name": "chainId", "type": "shortstring" },
                { "name": "revision", "type": "shortstring" },
            ],
            "OutsideExecution": [
                { "name": "Caller", "type": "ContractAddress" },
                { "name": "Nonce", "type": "felt" },
                { "name": "Execute After", "type": "u128" },
                { "name": "Execute Before", "type": "u128" },
                { "name": "Calls", "type": "Call*" },
            ],
            "Call": [
                { "name": "To", "type": "ContractAddress" },
                { "name": "Selector", "type": "selector" },
                { "name": "Calldata", "type": "felt*" },
            ],
        },
        "primaryType": "OutsideExecution",
        "domain": {
            "name": "Account.execute_from_outside",
            "version": "2",
            "chainId": hex(&chain.as_felt()),
            "revision": "1",
        },
        "message": {
            "Caller": hex(caller),
            "Nonce": hex(nonce),
            "Execute After": execute_after,
            "Execute Before": execute_before,
            "Calls": calls.iter().map(|c| json!({
                "To": hex(&c.to),
                "Selector": hex(&c.selector),
                "Calldata": c.calldata.iter().map(hex).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        },
    })
}

/// Calldata of `execute_from_outside_v2(outside_execution, signature)`.
pub fn outside_execution_calldata(
    caller: &Felt,
    nonce: &Felt,
    execute_after: u64,
    execute_before: u64,
    calls: &[Call],
    signature: &[Felt],
) -> Vec<Felt> {
    let mut out = vec![
        *caller,
        *nonce,
        Felt::from(execute_after),
        Felt::from(execute_before),
        Felt::from(calls.len() as u64),
    ];
    for c in calls {
        out.push(c.to);
        out.push(c.selector);
        out.push(Felt::from(c.calldata.len() as u64));
        out.extend_from_slice(&c.calldata);
    }
    out.push(Felt::from(signature.len() as u64));
    out.extend_from_slice(signature);
    out
}

/// A random 128-bit outside-execution nonce. SNIP-9 nonces are single-use
/// values, not a counter, so a fresh random one never collides in practice.
fn random_nonce() -> Result<Felt, WalletRpcError> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b)
        .map_err(|_| WalletRpcError::Unknown("OS RNG unavailable".into()))?;
    Ok(Felt::from_bytes_be_slice(&b))
}

async fn latest_block_timestamp(
    state: &ServerState,
    chain: ChainId,
) -> Result<u64, WalletRpcError> {
    let node = state.node_for(chain).ok_or(WalletRpcError::NoNode)?;
    let block = node
        .raw("starknet_getBlockWithTxHashes", json!(["latest"]))
        .await
        .map_err(|e| WalletRpcError::Node(e.to_string()))?;
    block
        .get("timestamp")
        .and_then(Value::as_u64)
        .ok_or_else(|| WalletRpcError::Node("latest block has no timestamp".into()))
}

pub(crate) async fn handle_sponsor_transaction(
    state: &ServerState,
    client: &PairedClient,
    params: &Value,
) -> Result<Value, WalletRpcError> {
    let submit = params.get("submit").and_then(Value::as_bool) == Some(true);
    let user_addr = normalize_address(&param_str(params, "account_address")?)?;
    let sponsor_addr = normalize_address(&param_str(params, "sponsor_address")?)?;
    if user_addr == sponsor_addr {
        return Err(WalletRpcError::InvalidRequest(
            "sponsor_address must differ from account_address".into(),
        ));
    }
    let calls = parse_calls(params)?;
    let valid_for = match params.get("valid_for_secs") {
        None | Some(Value::Null) => DEFAULT_VALID_FOR_SECS,
        Some(v) => v
            .as_u64()
            .filter(|s| (60..=MAX_VALID_FOR_SECS).contains(s))
            .ok_or_else(|| {
                WalletRpcError::InvalidRequest(format!(
                    "valid_for_secs must be an integer from 60 to {MAX_VALID_FOR_SECS}"
                ))
            })?,
    };

    let user = scope_account(state, client, &user_addr).await?;
    let sponsor = scope_account(state, client, &sponsor_addr).await?;
    let chain = resolve_chain(state, params).await?;
    let user_felt = Felt::from_hex(&user.address)
        .map_err(|_| WalletRpcError::Unknown("bad stored address".into()))?;
    let sponsor_felt = Felt::from_hex(&sponsor.address)
        .map_err(|_| WalletRpcError::Unknown("bad stored address".into()))?;

    let node = state.node_for(chain).ok_or(WalletRpcError::NoNode)?;
    let deployed = node
        .is_deployed(&user_felt)
        .await
        .map_err(|e| WalletRpcError::Node(e.to_string()))?;
    if !deployed {
        return Err(WalletRpcError::Precondition(format!(
            "account {} is not deployed: outside execution cannot deploy it. Deploy it first \
             (companion_deployAccount).",
            user.address
        )));
    }

    let now = latest_block_timestamp(state, chain).await?;
    let execute_after = now.saturating_sub(EXECUTE_AFTER_SLACK_SECS);
    let execute_before = now + valid_for;
    let oe_nonce = random_nonce()?;
    let typed_data = outside_execution_typed_data(
        chain,
        &sponsor_felt,
        &oe_nonce,
        execute_after,
        execute_before,
        &calls,
    );

    // Signed before the prompt: the sponsor's fee can only be estimated with a
    // valid user signature, because execute_from_outside_v2 checks it during
    // execution. The signature names the sponsor as the only allowed caller,
    // so it is usable only in a transaction the sponsor signs, which happens
    // after approval. It is not returned on refusal.
    let user_sig = {
        let session = state.session.lock().await;
        let sig = session.sign_typed_data_for(&user, &typed_data.to_string())?;
        user.contract.serialize_signature(&sig)
    };

    let outer = vec![Call {
        to: user_felt,
        selector: get_selector_from_name("execute_from_outside_v2"),
        calldata: outside_execution_calldata(
            &sponsor_felt,
            &oe_nonce,
            execute_after,
            execute_before,
            &calls,
            &user_sig,
        ),
    }];
    let encoded = wallet_core::encode_calls(&outer);
    let (nonce, bounds) = resolve_exec(state, chain, &sponsor_felt, &encoded, params, None).await?;

    let decision = gated_approval(
        state,
        client,
        "companion_sponsorTransaction",
        format!(
            "{} {} sponsored call(s) on {}: they run as {}, and {} pays the fee. {}. Max fee \
             (paid by the sponsor): {}",
            if submit { "Submit" } else { "Sign" },
            calls.len(),
            chain_name(chain),
            user.address,
            sponsor.address,
            summarize_calls(&calls),
            bounds_summary(&bounds)
        ),
    )
    .await;
    if decision == Decision::Reject {
        return Err(WalletRpcError::UserRefused);
    }

    let mut out = sign_and_submit(
        state,
        chain,
        &sponsor,
        &outer,
        nonce,
        bounds,
        submit,
        Vec::new(),
        None,
    )
    .await?;
    out["outside_execution"] = json!({
        "account_address": user.address,
        "sponsor_address": sponsor.address,
        "nonce": hex(&oe_nonce),
        "execute_after": execute_after,
        "execute_before": execute_before,
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Known answer from starknet.js 10.8.0 `outsideExecution.getTypedData(…,
    /// "2")` + `typedData.getMessageHash`, for the payload sent live on Sepolia
    /// in block 18928007 (#74): test account 0 transfers 0x1000 STRK-wei to
    /// test account 1, sponsored by test account 2.
    #[test]
    fn typed_data_hash_matches_starknet_js() {
        let f = |s: &str| Felt::from_hex(s).unwrap();
        let calls = [Call {
            to: f("0x04718f5a0fc34cc1af16a1cdee98ffb20c31f5cd61d6ab07201858f4287c938d"),
            selector: get_selector_from_name("transfer"),
            calldata: vec![
                f("0x024680b5c991308b71103b02c2b17507e30ce70fc639fa9ef4de873c634f8270"),
                f("0x1000"),
                f("0x0"),
            ],
        }];
        let td = outside_execution_typed_data(
            ChainId::Sepolia,
            &f("0x059f8f1b677e8b011a809d8307cde96eecb7229b96338ee771d029b8af2dce66"),
            &f("0x6b0d5f47c0ffee"),
            1796037871,
            1796042071,
            &calls,
        );
        let user = f("0x0497e8446398aa1c30e6533382cedc0bca6df29f059fdbb227d9b727c04b7b4f");
        let h = wallet_core::typed_data_message_hash(&td.to_string(), &user).unwrap();
        assert_eq!(
            h,
            f("0x2679d9e2e0be92f1dff1e680a11d63f6305097dc64d44b5c2cbe145489fb6cf")
        );
    }

    #[test]
    fn calldata_layout() {
        let one = Felt::from(1u64);
        let calls = [Call {
            to: Felt::from(10u64),
            selector: Felt::from(11u64),
            calldata: vec![Felt::from(12u64), Felt::from(13u64)],
        }];
        let cd = outside_execution_calldata(
            &one,
            &Felt::from(2u64),
            3,
            4,
            &calls,
            &[Felt::from(20u64), Felt::from(21u64)],
        );
        let want: Vec<Felt> = [1u64, 2, 3, 4, 1, 10, 11, 2, 12, 13, 2, 20, 21]
            .into_iter()
            .map(Felt::from)
            .collect();
        assert_eq!(cd, want);
    }
}
