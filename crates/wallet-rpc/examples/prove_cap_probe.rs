//! Probe of the on-device prover's per-transaction size cap (#29), on Sepolia.
//!
//! ```text
//! BRAMBLE_COMPANION_SNIP36_BIN=…/resources/prover/snip36 \
//! BRAMBLE_COMPANION_SNIP36_WORK_DIR=…/resources/prover \
//! cargo run --locked -p wallet-rpc --example prove_cap_probe -- <n> [<n>…]
//! ```
//!
//! For each `n`, test account 0 signs a virtual invoke of `n` calls to
//! `is_valid_signature` on test account 1, so the trace holds `n` ECDSA
//! verifications (the workload #29 reported). The signatures are in range but
//! not valid: the verifier does the full curve work and returns 0, so nothing
//! reverts. The tx is proved through `companion_signAndProve` and never sent.
//! Prints one line per `n`: outcome, wall time, proof size, error.
//!
//! Test accounts come from the published BIP-39 all-`abandon` vector; never real keys.

use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use tokio::sync::Mutex;
use wallet_core::{address_hex, oz_address, AccountRef, ChainId, Domain, Registry};
use wallet_rpc::{
    dispatch, AutoApprover, Decision, HttpStarknetRpc, Request, ServerState, WalletSession,
};

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const RPC: &str = "https://sepolia.nodes.starknet.org/rpc/v0_10";

fn address(i: u32) -> String {
    address_hex(&oz_address(MNEMONIC, Domain::User, i, None, ChainId::Sepolia).unwrap())
}

async fn rpc(state: &ServerState, token: Option<&str>, method: &str, params: Value) -> Value {
    let req: Request = serde_json::from_value(
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
    )
    .unwrap();
    serde_json::to_value(dispatch(state, token, req).await).unwrap()
}

#[tokio::main]
async fn main() {
    let ns: Vec<u32> = std::env::args()
        .skip(1)
        .map(|a| a.parse().expect("n"))
        .collect();
    let l2_amount = std::env::var("L2_GAS").unwrap_or_else(|_| "0x41a2b580".into()); // 1.1e9
    let l2_price = std::env::var("L2_PRICE").unwrap_or_else(|_| "0xb2d05e000".into()); // 48e9 fri
    let l1_price = std::env::var("L1_PRICE").unwrap_or_else(|_| "0x5af3107a4000".into()); // 1e14
    let l1d_price = std::env::var("L1D_PRICE").unwrap_or_else(|_| "0x16bcc41e90000".into()); // 4e14

    let mut reg = Registry::default();
    for i in 0..3 {
        reg.add(AccountRef {
            domain: Domain::User,
            index: i,
            address: address(i),
            label: format!("test {i}"),
            contract: Default::default(),
            owner_client_id: None,
        });
    }
    let session = WalletSession::new_unlocked(ChainId::Sepolia, MNEMONIC, "cap-probe", reg);
    let data_dir = std::env::temp_dir().join(format!("bramble-cap-probe-{}", std::process::id()));
    let prover = prover::build_prover_state(
        data_dir,
        &prover::ProverConfig {
            prover_backend: "native".into(),
        },
    );
    let mut settings = prover.settings.get().await;
    settings.testnet.rpc_url = RPC.into();
    prover.settings.update(settings).await.unwrap();
    let mut state = ServerState::new(
        Arc::new(Mutex::new(session)),
        Arc::new(AutoApprover(Decision::Approve)),
    )
    .with_node(ChainId::Sepolia, Arc::new(HttpStarknetRpc::new(RPC)));
    state.prover = Some(Arc::new(prover));

    let paired = rpc(
        &state,
        None,
        "companion_requestPairing",
        json!({ "name": "cap-probe", "kind": "app" }),
    )
    .await;
    let token = paired["result"]["token"]
        .as_str()
        .expect("paired")
        .to_string();
    let t = Some(token.as_str());

    let sender = std::env::var("SENDER")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0u32);
    let target = address(if sender == 1 { 0 } else { 1 });
    eprintln!("sender {} target {target}", address(sender));
    let bounds =
        |amount: &str, price: &str| json!({"max_amount": amount, "max_price_per_unit": price});
    for n in ns {
        let calls: Vec<Value> = (0..n)
            .map(|i| {
                json!({
                    "contract_address": target,
                    "entry_point_selector": "is_valid_signature",
                    // hash, signature len 2, r, s (in range, not a valid signature)
                    "calldata": [format!("{:#x}", 0x1234 + i), "0x2", "0x5", "0x7"],
                })
            })
            .collect();
        let started = Instant::now();
        let queued = rpc(
            &state,
            t,
            "companion_signAndProve",
            json!({
                "account_address": address(sender),
                "calls": calls,
                "resource_bounds": {
                    "l1_gas": bounds("0x0", &l1_price),
                    "l2_gas": bounds(&l2_amount, &l2_price),
                    "l1_data_gas": bounds("0x400", &l1d_price),
                },
                "chainId": "0x534e5f5345504f4c4941",
                "label": format!("cap-probe n={n}"),
            }),
        )
        .await;
        let Some(job_id) = queued["result"]["job_id"].as_str().map(str::to_string) else {
            println!("n={n} QUEUE-ERROR {queued}");
            continue;
        };
        let job = loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let job = rpc(
                &state,
                t,
                "companion_proveStatus",
                json!({ "job_id": job_id }),
            )
            .await;
            let s = job["result"]["status"].as_str().unwrap_or_default();
            if s == "succeeded" || s == "failed" || job["error"].is_object() {
                break job;
            }
        };
        let secs = started.elapsed().as_secs_f64();
        let r = &job["result"];
        if r["status"] == "succeeded" {
            let b64 = r["result"]["proof"].as_str().unwrap_or_default().len();
            let facts = r["result"]["proof_facts"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0);
            println!(
                "n={n} OK {secs:.0}s proof≈{:.3} MB proof_facts={facts}",
                b64 as f64 * 0.75 / 1e6
            );
        } else {
            let err = r["error"]
                .as_str()
                .map(str::to_string)
                .unwrap_or(job.to_string());
            println!("n={n} FAIL {secs:.0}s {}", &err[..err.len().min(1500)]);
        }
    }
}
