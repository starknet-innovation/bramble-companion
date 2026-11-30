//! Live check of `companion_sponsorTransaction` (#74) on Sepolia: test account
//! `<sponsor>` pays for a STRK transfer that runs as test account `<user>`.
//!
//! ```text
//! cargo run --locked -p wallet-rpc --example sponsor_live -- <user> <sponsor> <to> <amount_wei>
//! ```
//!
//! Goes through the real `dispatch` path, then polls the receipt and prints the
//! Transfer events. IT SENDS A TRANSACTION. Accounts are test-seed indices (the
//! published all-`abandon` BIP-39 vector; never real keys).

use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::Mutex;
use wallet_core::{address_hex, oz_address, AccountRef, ChainId, Domain, Registry};
use wallet_rpc::{
    dispatch, AutoApprover, Decision, HttpStarknetRpc, Request, ServerState, StarknetRpc,
    WalletSession,
};

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const RPC: &str = "https://sepolia.nodes.starknet.org/rpc/v0_10";
const STRK: &str = "0x04718f5a0fc34cc1af16a1cdee98ffb20c31f5cd61d6ab07201858f4287c938d";
const TRANSFER_KEY: &str = "0x99cd8bde557814842a3121e8ddfd433a539b8c9f14bf31ebf108d12e6196e9";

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let user_i: u32 = args[0].parse().unwrap();
    let sponsor_i: u32 = args[1].parse().unwrap();
    let to = address(args[2].parse().unwrap());
    let amount = &args[3];

    let mut reg = Registry::default();
    for i in [user_i, sponsor_i] {
        reg.add(AccountRef {
            domain: Domain::User,
            index: i,
            address: address(i),
            label: format!("test {i}"),
            contract: Default::default(),
            owner_client_id: None,
        });
    }
    let session = WalletSession::new_unlocked(ChainId::Sepolia, MNEMONIC, "sponsor-live", reg);
    let node = Arc::new(HttpStarknetRpc::new(RPC));
    let state = ServerState::new(
        Arc::new(Mutex::new(session)),
        Arc::new(AutoApprover(Decision::Approve)),
    )
    .with_node(ChainId::Sepolia, node.clone());
    let paired = rpc(
        &state,
        None,
        "companion_requestPairing",
        json!({ "name": "sponsor-live", "kind": "app" }),
    )
    .await;
    let token = paired["result"]["token"]
        .as_str()
        .expect("paired")
        .to_string();

    let sent = rpc(
        &state,
        Some(&token),
        "companion_sponsorTransaction",
        json!({
            "account_address": address(user_i),
            "sponsor_address": address(sponsor_i),
            "calls": [{ "contract_address": STRK, "entry_point_selector": "transfer",
                        "calldata": [to, amount, "0x0"] }],
            "submit": true,
        }),
    )
    .await;
    println!("{sent}");
    let Some(hash) = sent["result"]["transaction_hash"].as_str() else {
        return;
    };
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let Ok(r) = node
            .raw("starknet_getTransactionReceipt", json!([hash]))
            .await
        else {
            continue;
        };
        println!(
            "{} {} block {} fee {}",
            r["execution_status"], r["finality_status"], r["block_number"], r["actual_fee"]
        );
        for e in r["events"].as_array().into_iter().flatten() {
            if e["keys"][0] == TRANSFER_KEY {
                println!(
                    "Transfer {} → {} {}",
                    e["keys"][1], e["keys"][2], e["data"][0]
                );
            }
        }
        return;
    }
    println!("no receipt after 5 min");
}
