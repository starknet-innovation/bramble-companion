//! `companion_sponsorTransaction` (#74) through `dispatch`, against a mock node.
//!
//! Uses the public BIP-39 test vector. No real key material.

use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use wallet_core::{
    address_hex, get_selector_from_name, oz_address, AccountRef, ChainId, Domain, Felt, Registry,
    ResourceBounds,
};
use wallet_rpc::{
    dispatch, ApprovalRequest, Approver, Decision, FeeBounds, NodeError, Request, Response,
    ServerState, StarknetRpc, WalletSession,
};

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
const BLOCK_TS: u64 = 1_796_000_000;

fn address(i: u32) -> String {
    address_hex(&oz_address(MNEMONIC, Domain::User, i, None, ChainId::Sepolia).unwrap())
}

#[derive(Default)]
struct Sent {
    /// (sender, calldata) of every add_invoke.
    invokes: Vec<(Felt, Vec<Felt>)>,
    /// sender of every estimate_invoke.
    estimates: Vec<Felt>,
}

struct SponsorNode {
    deployed: bool,
    sent: Arc<StdMutex<Sent>>,
}

fn bounds() -> FeeBounds {
    let rb = |a, p| ResourceBounds {
        max_amount: a,
        max_price_per_unit: p,
    };
    FeeBounds {
        l1_gas: rb(0, 7),
        l2_gas: rb(200_000, 11),
        l1_data_gas: rb(100, 3),
    }
}

#[async_trait]
impl StarknetRpc for SponsorNode {
    async fn get_nonce(&self, _: &Felt) -> Result<Felt, NodeError> {
        Ok(Felt::from(5u64))
    }
    async fn estimate_invoke(
        &self,
        sender: &Felt,
        _: &[Felt],
        _: &Felt,
    ) -> Result<FeeBounds, NodeError> {
        self.sent.lock().unwrap().estimates.push(*sender);
        Ok(bounds())
    }
    async fn add_invoke(
        &self,
        sender: &Felt,
        calldata: &[Felt],
        _: &[Felt],
        _: &Felt,
        _: &FeeBounds,
        _: &[Felt],
        _: Option<&str>,
    ) -> Result<Felt, NodeError> {
        self.sent
            .lock()
            .unwrap()
            .invokes
            .push((*sender, calldata.to_vec()));
        Ok(Felt::from(0xabcu64))
    }
    async fn raw(&self, method: &str, _: Value) -> Result<Value, NodeError> {
        match method {
            "starknet_getBlockWithTxHashes" => Ok(json!({ "timestamp": BLOCK_TS })),
            m => Err(NodeError::Rpc(format!("{m}: unexpected"))),
        }
    }
    async fn is_deployed(&self, _: &Felt) -> Result<bool, NodeError> {
        Ok(self.deployed)
    }
    async fn balance_of(&self, _: &Felt, _: &Felt) -> Result<u128, NodeError> {
        Ok(1_000_000_000_000_000_000)
    }
    async fn estimate_deploy_account(
        &self,
        _: &Felt,
        _: &Felt,
        _: &[Felt],
        _: &Felt,
    ) -> Result<FeeBounds, NodeError> {
        unimplemented!()
    }
    async fn add_deploy_account(
        &self,
        _: &Felt,
        _: &[Felt],
        _: &Felt,
        _: &[Felt],
        _: &FeeBounds,
    ) -> Result<Felt, NodeError> {
        unimplemented!()
    }
    async fn estimate_declare(
        &self,
        _: &Felt,
        _: &Felt,
        _: &Value,
        _: &Felt,
    ) -> Result<FeeBounds, NodeError> {
        unimplemented!()
    }
    async fn add_declare(
        &self,
        _: &Felt,
        _: &Felt,
        _: &Value,
        _: &[Felt],
        _: &Felt,
        _: &FeeBounds,
    ) -> Result<Felt, NodeError> {
        unimplemented!()
    }
}

/// Approves pairing; answers `decision` to every other prompt.
struct PairThen(Decision);

#[async_trait]
impl Approver for PairThen {
    async fn request_approval(&self, req: ApprovalRequest) -> Decision {
        if req.method == "companion_requestPairing" {
            Decision::Approve
        } else {
            self.0
        }
    }
}

fn state(decision: Decision, deployed: bool) -> (Arc<ServerState>, Arc<StdMutex<Sent>>) {
    let mut reg = Registry::default();
    for i in 0..2 {
        reg.add(AccountRef {
            domain: Domain::User,
            index: i,
            address: address(i),
            label: format!("test {i}"),
            contract: Default::default(),
            owner_client_id: None,
        });
    }
    let session = WalletSession::new_unlocked(ChainId::Sepolia, MNEMONIC, "test-pass", reg);
    let sent = Arc::new(StdMutex::new(Sent::default()));
    let node = SponsorNode {
        deployed,
        sent: sent.clone(),
    };
    let s = ServerState::new(Arc::new(Mutex::new(session)), Arc::new(PairThen(decision)))
        .with_node(ChainId::Sepolia, Arc::new(node));
    (Arc::new(s), sent)
}

async fn call(state: &ServerState, token: Option<&str>, method: &str, params: Value) -> Response {
    let req: Request = serde_json::from_value(
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }),
    )
    .unwrap();
    dispatch(state, token, req).await
}

async fn pair(state: &ServerState, kind: &str) -> String {
    let r = call(
        state,
        None,
        "companion_requestPairing",
        json!({ "name": "t", "kind": kind }),
    )
    .await;
    r.result.unwrap()["token"].as_str().unwrap().to_string()
}

const STRK: &str = "0x04718f5a0fc34cc1af16a1cdee98ffb20c31f5cd61d6ab07201858f4287c938d";

fn params(user: &str, sponsor: &str) -> Value {
    json!({
        "account_address": user,
        "sponsor_address": sponsor,
        "calls": [{ "contract_address": STRK, "entry_point_selector": "transfer",
                    "calldata": ["0x123", "0x1000", "0x0"] }],
        "submit": true,
    })
}

fn code(r: &Response) -> i64 {
    serde_json::to_value(r).unwrap()["error"]["code"]
        .as_i64()
        .unwrap()
}

#[tokio::test]
async fn sponsor_sends_execute_from_outside_from_the_sponsor() {
    let (s, sent) = state(Decision::Approve, true);
    let t = pair(&s, "app").await;
    let (user, sponsor) = (address(0), address(1));
    let r = call(
        &s,
        Some(&t),
        "companion_sponsorTransaction",
        params(&user, &sponsor),
    )
    .await;
    let v = r.result.expect("ok");
    assert_eq!(v["submitted"], json!(true));
    assert_eq!(
        v["outside_execution"]["execute_after"],
        json!(BLOCK_TS - 600)
    );
    assert_eq!(
        v["outside_execution"]["execute_before"],
        json!(BLOCK_TS + 3600)
    );

    let f = |s: &str| Felt::from_hex(s).unwrap();
    let sent = sent.lock().unwrap();
    assert_eq!(
        sent.estimates,
        vec![f(&sponsor)],
        "the sponsor's fee is estimated"
    );
    let (sender, cd) = &sent.invokes[0];
    assert_eq!(*sender, f(&sponsor), "the sponsor sends and pays");
    // __execute__ calldata: [n_calls, to, selector, len, ...inner]
    assert_eq!(cd[0], Felt::from(1u64));
    assert_eq!(cd[1], f(&user));
    assert_eq!(cd[2], get_selector_from_name("execute_from_outside_v2"));
    let inner = &cd[4..];
    assert_eq!(inner[0], f(&sponsor), "only the sponsor may execute it");
    assert_eq!(
        inner[1],
        f(v["outside_execution"]["nonce"].as_str().unwrap())
    );
    assert_eq!(inner[2], Felt::from(BLOCK_TS - 600));
    assert_eq!(inner[3], Felt::from(BLOCK_TS + 3600));
    assert_eq!(inner[4], Felt::from(1u64));
    assert_eq!(inner[5], f(STRK));
    assert_eq!(inner[6], get_selector_from_name("transfer"));
    assert_eq!(inner[7], Felt::from(3u64));
    assert_eq!(
        inner[11],
        Felt::from(2u64),
        "an OpenZeppelin [r, s] signature"
    );
    assert_eq!(inner.len(), 14);
}

#[tokio::test]
async fn refused_sponsorship_sends_nothing() {
    let (s, sent) = state(Decision::Reject, true);
    let t = pair(&s, "app").await;
    let r = call(
        &s,
        Some(&t),
        "companion_sponsorTransaction",
        params(&address(0), &address(1)),
    )
    .await;
    assert_eq!(code(&r), 113);
    assert!(sent.lock().unwrap().invokes.is_empty());
}

#[tokio::test]
async fn undeployed_user_account_is_a_precondition_error() {
    let (s, sent) = state(Decision::Approve, false);
    let t = pair(&s, "app").await;
    let r = call(
        &s,
        Some(&t),
        "companion_sponsorTransaction",
        params(&address(0), &address(1)),
    )
    .await;
    assert_eq!(code(&r), -32006);
    assert!(sent.lock().unwrap().estimates.is_empty());
}

#[tokio::test]
async fn sponsor_and_user_must_differ() {
    let (s, _) = state(Decision::Approve, true);
    let t = pair(&s, "app").await;
    let r = call(
        &s,
        Some(&t),
        "companion_sponsorTransaction",
        params(&address(0), &address(0)),
    )
    .await;
    assert_eq!(code(&r), 114);
}

#[tokio::test]
async fn accounts_outside_an_agents_scope_are_forbidden() {
    let (s, sent) = state(Decision::Approve, true);
    let t = pair(&s, "agent").await;
    let r = call(
        &s,
        Some(&t),
        "companion_sponsorTransaction",
        params(&address(0), &address(1)),
    )
    .await;
    assert!(r.error.is_some());
    assert!(sent.lock().unwrap().invokes.is_empty());
}

#[tokio::test]
async fn window_outside_bounds_is_rejected() {
    let (s, _) = state(Decision::Approve, true);
    let t = pair(&s, "app").await;
    let mut p = params(&address(0), &address(1));
    p["valid_for_secs"] = json!(10);
    let r = call(&s, Some(&t), "companion_sponsorTransaction", p).await;
    assert_eq!(code(&r), 114);
}
