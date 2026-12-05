# `wallet-rpc` — Reference

The local JSON-RPC service. It implements the read-only + signing slice of the
standard `wallet_*` API plus the `companion_*` extensions (spec §7), with
pairing-based caller authentication (§5.5) and a blocking approval broker (§8).

It holds **no key material**: all signing goes through
[`session::WalletSession`], which delegates to `wallet-core`. See the
[security boundary](./architecture.md#security-boundary-the-most-important-diagram).

- **Source:** `crates/wallet-rpc/src/`
- **Design rationale:** spec §7 (service API), §5.5 (pairing), §8 (confirmation)

## Module map

| Module | Purpose |
|---|---|
| `jsonrpc.rs` | JSON-RPC 2.0 `Request` / `Response` / error object types. |
| `error.rs` | `WalletRpcError` + mapping to standard `wallet_rpc.json` codes (and JSON-RPC reserved codes for transport/lock conditions). |
| `auth.rs` | `ClientStore`: pairing, per-client bearer tokens (only SHA-256 hashes stored), `ClientKind` (Agent/App), time-bounded auto-approval grants (`grant`/`revoke_grant`/`list`), **persisted** to `clients.json` (`open`/`persist`). |
| `approval.rs` | The `Approver` trait + `AutoApprover` (tests) and `ChannelApprover` (real UI). Carries only public info in a prompt. |
| `session.rs` | `WalletSession`: holds the unlocked mnemonic + vault passphrase + registry (and the in-memory STRK20 plan store, dropped on lock); runs its lock hooks on every lock (`with_prover` adds one that wipes STRK20 proving results); performs deployment-data, typed-data signing, invoke signing, user/agent-account creation, and re-sealing. |
| `log.rs` | `RequestLog` — SQLite-backed (file or in-memory), with full-payload redaction toggle. |
| `store.rs` | `VaultStore` — atomic on-disk `vault.bin` load/save (temp + rename, `0600`). |
| `node.rs` | `StarknetRpc` trait + `HttpStarknetRpc` (reqwest JSON-RPC): nonce, fee estimate, broadcast, deploy-status, deploy-account. |
| `fee.rs` | Fee bounds (#61): `FeeEstimate` → padded bounds (amount and price padded separately), `fit_bounds_to_balance` (tighten to the payer's STRK balance, or `INSUFFICIENT_BALANCE_FOR_BOUNDS`), `broadcast_error` (names the node's code-55 "exceed balance" refusal). |
| `dispatch.rs` | `dispatch()` — transport-agnostic request routing, auth, scoping, approval, logging. |
| `server.rs` | Loopback axum HTTP transport + `port.lock` discovery + transport hardening + `GET /` usage doc. |
| `usage.rs` | Self-describing usage document served at `GET /` / `GET /usage`. |
| `data_migration.rs` | `migrate_legacy_data_dir`: one-time copy of the app data from the directory an earlier bundle identifier used (old directory left intact). `LEGACY_APP_IDENTIFIERS` holds `org.starknet.strkd`, the identifier up to 0.4.0 (see [`desktop.md`](./desktop.md#upgrading-from-strkd)). |
| `lib.rs` | `PRODUCT_NAME`: the one constant runtime text takes the product's name from (must match the bundle's `productName`; `desktop/src/brand.ts` is the UI's copy). |

## Discovery: `GET /` — the complete agent contract

`GET /` (and `GET /usage`) return a self-describing JSON usage document
(`usage.rs`) that is the **full agent-facing contract** — an agent should need no
other docs. It covers: service identity/versions, transport + required headers +
what's rejected, a `concepts` block (accounts/scoping, networks, funding,
**permission grants**), the `approval_model` and `submit_model`, a step-by-step
`quickstart`, the **complete method catalogue** (each with auth/prompts/params/
returns/notes, plus the Call shape + accepted aliases), a `deferred` list, and
**every error code**. It also carries an **`alpha_notice`**: a disclaimer that
Bramble Companion is alpha, plus a call-to-action telling agents **not to work around
limitations** but to emit a structured `=== COMPANION-FEEDBACK ===` block (goal /
attempted / observed / limitation / needed / impact / workaround-avoided /
context) for their operator to relay to the maintainer — so gaps surface as
actionable reports instead of silent hacks. For operators who can reach the repo,
`companion_reportIssue` turns those same fields into a **prefilled GitHub
new-issue link** (`issues/new?title=…&body=…`) the operator opens, reviews, and
submits in their own browser — Bramble Companion files nothing itself and holds no GitHub
token, so repo access + human review stay the gate. The target repo defaults to
`starknet-innovation/bramble-companion` (`ServerState::with_issue_repo` to override). It's **open** (no auth, no transport
guard) — public info only — so a client can discover it before pairing.
`usage.rs` is the single source of truth, and `tests/server.rs` asserts the doc
lists every implemented method + the core sections (incl. `alpha_notice` and its
feedback sentinel), so it can't silently drift from the dispatcher. The
desktop "Connect" tab shows a copy-paste prompt that points agents here (see
[`desktop.md`](./desktop.md)).

## Implemented methods (this phase)

| Method | Auth | Prompts | Notes |
|---|---|---|---|
| `wallet_supportedWalletApi` | public | no | API versions |
| `wallet_supportedSpecs` | public | no | Spec versions (`0.10.2`, verified against the Sepolia node) |
| `wallet_getPermissions` | public | no | `["accounts"]` if paired, else `[]` |
| `companion_getStatus` | public | no | `{locked, network, api_version, grant}` (`grant` is per-client when a token is sent, else null) |
| `companion_requestPairing` | public | **yes** | `{name, kind}` → `{client_id, token}` |
| `wallet_requestChainId` | paired | no | chain id felt |
| `wallet_requestAccounts` | paired | no | scoped addresses |
| `companion_listAccounts` | paired | no | scoped accounts (detailed) |
| `wallet_deploymentData` | paired | no | OZ counterfactual deploy data for first in-scope account |
| `wallet_signTypedData` | paired | **yes** | SNIP-12 (rev 1) sign → `[r, s]`. The signed digest is exactly `starknet.js typedData.getMessageHash`, so the account's on-chain `is_valid_signature` accepts it (the standard committee/multisig approval pattern) |
| `companion_typedDataHash` | paired | no | pure, key-free: the SNIP-12 rev-1 digest `wallet_signTypedData` would sign (`{hash, revision}`), for cross-checking against `starknet.js`. Works while locked; no prompt |
| `wallet_addInvokeTransaction` | paired | **yes** | encode multicall, V3 hash, sign; `submit:true` broadcasts (needs node). With a node, nonce + fee auto-filled; else caller supplies them. Call = `{contract_address, entry_point_selector, calldata}` — selector accepts a **name or 0x**; aliases `contractAddress`/`to`, `entrypoint`/`entry_point`/`selector`. Optional per-request `chainId`. **SNIP-36:** optional `proof_facts` (extends the signed hash via `Poseidon(proof_facts)`) + `proof` (standard base64, required on broadcast). With the proof supplied, the fee is estimated with it attached (`estimate_invoke_with_proof`); without it, proof-carrying invokes need explicit `resource_bounds` |
| `companion_deployAccount` | paired | **yes** | deploy one of the caller's own accounts (DEPLOY_ACCOUNT v3); sign-only or `submit:true`; account must be funded |
| `wallet_addDeclareTransaction` | paired | **yes** | declare a class; sign needs `class_hash` + `compiled_class_hash`; estimate/`submit:true` need the full `contract_class` |
| `wallet_switchStarknetChain` | paired | **yes** | **deprecated for agents** — sets the shared *default* network (Sepolia ⇄ Mainnet) for all clients; prefer a per-request `chainId`. Also switches the per-network node |
| `wallet_watchAsset` | paired | **yes** | add a token to the watch list (display-only, in-memory) |
| `companion_createAgentAccount` | paired (agent) | **yes** | derive next agent account |
| `companion_fundingSource` | paired | no | manager (funding-source) account address |
| `companion_reportIssue` | paired | no | build a **prefilled GitHub new-issue link** from an agent's feedback (`goal` + `needed` required); files nothing, stores no token — the operator opens + submits it |
| `companion_estimateFee` | paired | no | suggested `resource_bounds` (canonical hex) + nonce from the node — opt-in fee help for sign-only callers |
| `companion_requestGrant` | paired | **yes (always)** | agent asks for an auto-approval window (1–90 days); always prompts (escalation is never auto-approved) |
| `companion_requestFunding` | paired (agent) | **yes** | sign a STRK transfer **manager → agent's own account** (sign-only) |
| `companion_prove` | paired | no | on-device proof of an **already-signed** payload (`{payload, network?, label?}`) → `{job_id}`; the `prover` crate holds no keys. Returns `-32601` if no prover is wired |
| `companion_proveStatus` | paired | no | poll a proving job by `job_id` → status + `result`/`error`(+`error_reason`). Only the client that queued the job sees it; any other id is 114 "unknown job" |
| `companion_proofActivity` | paired | no | recent proving activity feed of the calling client's jobs (the desktop's Proving tab reads every job over IPC) |
| `companion_strk20Register` | paired | **yes** | register the account's STRK20 viewing key (+ self-channel), proved locally, submitted from the account → `{transaction_hash}`. See [`strk20.md`](./strk20.md) |
| `companion_strk20AddOwner` | paired | **yes (always)** | enrol an external contract with SRC5 `is_custom_signature_valid` as a STRK20 owner (#48). Checks deployed, SRC5, and that any existing pool registration uses the key the controller derives. A grant never covers it → `{owner_address, chain, pool, controller, label, registered, viewing_public_key}` |
| `companion_strk20ListOwners` | paired | no | the owners in the caller's scope (an agent: those it enrolled; an app: the user's) |
| `companion_strk20RemoveOwner` | paired | **yes** | forget an owner record on the active or given chain's pool → `true` |
| `companion_strk20Plan` | paired | **yes** (+ **always** for `reveal_actions`, and for an `allow_linkage` plan that opens >1 channel) | plan a STRK20 batch for an owner or an account without signing or proving it (#48) → `{plan_id, plan_version, expires_at, plan_block, plan_hash, actions_hash, typed_data, summary, notes, …}`; `client_actions` only after the separate `reveal_actions` prompt, and never for a register batch (no prompt; `actions_revealed: false`, `reveal_refused: "REVEAL_UNSAFE_FOR_REGISTER"`, #66). `allow_linkage: true` (owners only, else 114 `LINKAGE_OWNERS_ONLY`) lets one batch open several channels, with a disclosure listing the recipients it links and `summary.linkage_allowed: true` (#64). See [`strk20.md`](./strk20.md#external-owners-48) |
| `companion_strk20DiscardPlan` | paired | no | drop one of the caller's plans → `true`; else `PLAN_NOT_FOUND` |
| `companion_strk20Prove` | paired | only if the prover changed since the plan, or `submit: "account"` | check and consume a plan, then queue an unrecorded proving job (#48) → `{job_id, status: "queued", block_number, …}`; poll `companion_proveStatus` → `{call, proof, notes}` or `{transaction_hash, submitter_address, call, notes}`. Owners: the caller's `signature` is used verbatim; accounts: Bramble Companion signs |
| `companion_strk20ChannelKey` | paired | **yes (always)** | disclose the key of the subject's outgoing channel to `recipient` (#49) → `{channel_key, sender, recipient, recipient_public_key, marker, pool, chainId, subchannels}`. Reveals every past and future payment on that channel, in every token, irrevocably; cannot spend. A grant never covers it. Refuses the self-channel (`SELF_CHANNEL`) and a missing channel (`CHANNEL_NOT_FOUND`) before prompting. See [`strk20.md`](./strk20.md#note-disclosure-49) |
| `wallet_strk20Balances` | paired | **yes** | private balance per token, discovered and decrypted locally |
| `wallet_strk20PrepareInvoke` | paired | **yes** | plan + sign + prove STRK20 actions → `{call, proof, notes}` unsubmitted (`notes`: one locator per transfer note, #49) |
| `wallet_strk20InvokeTransaction` | paired | **yes** | same, then submit (deposits from the account; private batches via the AVNU relay) → `{transaction_hash, notes}` |

The STRK20 methods use the pool set per network in Settings → STRK20 (default:
the canonical pool). An optional `pool_address` param only asserts it; a
mismatch is `114`. Prompts flag a non-canonical pool. See
[`strk20.md`](./strk20.md#which-pool).
| `companion_signAndProve` | paired | **yes** | sign the SNIP-36 **virtual tx (Tx A)** + prove it on-device in one call → `{job_id, transaction_hash}`. Requires explicit `resource_bounds` (a virtual tx carries private calldata — never fee-estimate it online). Tx A is **not** proof-carrying; the on-chain verifier tx (Tx B) is broadcast separately via `wallet_addInvokeTransaction` (its calldata is app-specific). See [`prover.md`](./prover.md) |
| `companion_sponsorTransaction` | paired | **yes** | sponsored transaction (#74): `calls` run as `account_address` through SNIP-9 v2 `execute_from_outside_v2`, sent and paid for by `sponsor_address`. Both accounts in the caller's scope; the user account must be deployed. The outside-execution window is based on the latest block timestamp, not the local clock. The user's signature is made before the prompt (the sponsor's fee can only be estimated with it) and names the sponsor as the only caller; nothing is returned or sent on refusal. `src/sponsor.rs` |

`wallet_addInvokeTransaction`: `entry_point_selector` may be a name or a `0x…`
selector. **With a node configured** (see [Node](#node-broadcast--fee-estimation)),
`nonce` and `resource_bounds` are optional (auto-fetched / estimated) and
`submit: true` broadcasts, returning the on-chain `transaction_hash`. **Without
a node**, it's sign-only: pass `nonce` + `resource_bounds`
(`l1_gas`/`l2_gas`/`l1_data_gas`, each `{max_amount, max_price_per_unit}`); omit
`submit`. The approval prompt shows the decoded calls, network, and fee.

**Network selection.** The operational methods (`wallet_addInvokeTransaction`,
`wallet_addDeclareTransaction`, `companion_deployAccount`, `companion_estimateFee`,
`companion_requestFunding`) take an optional per-request `chainId` (felt-encoded,
`SN_SEPOLIA` / `SN_MAIN`), resolved by `resolve_chain`; omit it to use the wallet's
active default. This is the race-free way for concurrent clients to pick a network —
`wallet_switchStarknetChain` is deprecated for agents because it mutates the one
shared default for everyone.

Still **deferred** (return `-32601`): `addStarknetChain` (arbitrary custom chains
need a generalized `ChainId` beyond Sepolia/Mainnet) and the `strk20*` privacy
methods, which are **parked** rather than pending — see
[`backlog.md`](../project/backlog.md) and
[issue #20](https://github.com/starknet-innovation/bramble-companion/issues/20).

## Node (broadcast & fee estimation)

**Rate limiting (#82).** Remote services, and Bramble's wallet gateway in particular, rate-limit per
client. `gateway::send_with_backoff` wraps the node client (`HttpStarknetRpc`), the STRK20
paymaster and the JSON-RPC deposit prover: after an HTTP 429 it resends at most three times,
waiting `Retry-After` seconds when given, else 2, 4 and 8 s, never more than 30 s per wait. A 429
was refused before processing, so resending even a paymaster execute cannot submit twice. If the
429 persists, the caller gets an error containing `gateway::RATE_LIMITED` ("rate limited (HTTP 429)
after retrying with backoff: wait a minute and try again"). The bundled prover CLI makes its own
RPC calls and does not use this; its 429s are classified in `prover::snip36`.

**Opt-in telemetry (#82).** When the user opts in (desktop Settings, off by default),
`gateway::with_telemetry` adds the gateway's analytics headers (`X-MC-Installation-ID`,
`X-MC-App-Version`, `X-MC-Platform: desktop`, `X-MC-Release-Channel`) to requests whose origin is
exactly `https://wallet.nodes.starknet.org`, and to nothing else: not a user-entered node, not AVNU,
not a lookalike host. The installation ID is a random UUIDv4 the desktop app creates on the first
opt-in and keeps across upgrades; no account or flow identifiers are sent. The setting is
process-wide (`gateway::set_telemetry`), applied at startup and on every Settings save. The bundled
prover CLI's own RPC calls don't carry the headers.

`node.rs` is the I/O seam for Starknet (Phase 2). `StarknetRpc` (trait) exposes
`get_nonce`, `estimate_invoke`, `add_invoke`; `HttpStarknetRpc` is the reqwest
JSON-RPC impl. Nodes are kept **per network** (`HashMap<ChainId, _>` behind an `RwLock`), so
the per-request `chainId` (or the active default) also selects the RPC endpoint, and a
node configured only for one chain is never reused on another. Attach at construction via
`with_node(chain, node)`, or **swap at runtime** via `set_node(chain, …)` (the
Settings panel registers both networks when the user saves). `has_node_for` /
`node_for` read them (the clone is never held across an await). When present,
`wallet_addInvokeTransaction` and `companion_requestFunding` auto-fetch the
nonce, estimate the fee (see [Fee bounds](#fee-bounds)), and broadcast on `submit:true`.
When absent, those calls are sign-only and require caller-supplied `nonce` +
`resource_bounds` (else `-32005 NoNode`).

`add_invoke` also carries optional **SNIP-36** `proof_facts` + `proof` on
broadcast (attached to the invoke tx JSON when present). The exact SNIP-36 wire
fields share the broadcast wire-format caveat (verify against a v0.10 node); the
hash extension itself is krusty's parity-tested `compute_invoke_v3_hash_with_proof_facts`.

The trait also covers **account deployment**: `is_deployed` (via
`getClassHashAt`), `estimate_deploy_account`, and `add_deploy_account`
(`starknet_addDeployAccountTransaction`), plus `balance_of` (ERC-20 `balanceOf`
via `starknet_call`, used for the desktop balance display). `wallet-core::sign_deploy_account_v3`
computes the DEPLOY_ACCOUNT v3 hash from the OZ deployment data and signs it; the
desktop's `deploy_account` command estimates → signs → broadcasts. The account
must be **pre-funded** (it pays its own deploy fee).

**Precondition pre-checks (`-32006`).** Two handlers verify on-chain state
*before* touching the node so callers get a clear, actionable error instead of an
opaque one: `companion_requestFunding` checks the **manager is deployed** on the
active network (else the node would fail fee-estimation with "Contract not
found"), and `companion_deployAccount` checks the account **isn't already
deployed** (else a second deploy reuses nonce 0 → confusing "invalid nonce"). The
desktop `deploy_account` command applies the same already-deployed guard. The
STRK20 handlers that prove check the account **is deployed at the proving block**
(head − 12), so registering right after a deploy says to retry in about a minute
instead of failing inside the prover ([`strk20.md`](./strk20.md)).

### Fee bounds

A V3 transaction pays `amount used × the block's price` per resource; its
`resource_bounds` are maxima. The node refuses a transaction whose max fee
(`Σ max_amount × max_price_per_unit`) exceeds the payer's STRK balance (code 55,
"Resources bounds … exceed balance"). Up to 0.4.0 Bramble Companion padded both the amount
and the price by 1.5×, so it asked for ~2.25× the estimate in balance (#61).
`fee.rs` now pads them separately:

| | headroom | why |
|---|---|---|
| gas amounts | 1.5× | estimates skip `__validate__`; running out of gas reverts *and is charged* |
| L2 gas price | 1.2× | largest rise seen within 10 min: 0.7 % (mainnet) |
| L1 gas price | 1.5× | 1.8 % within 10 min, but large swings over days; L1 gas is usually 0 |
| L1 data gas price | 2× | 4.4 % within 10 min, 12× swings over days (mainnet), more on Sepolia; few units used |

The price data (8 × 300 block headers per network, 2026-11-15) is in
`fee.rs`'s module doc and the PR that fixed #61. For an L2-dominated fee the max fee is now
~1.8× the estimate.

**Balance fit.** Auto-estimated bounds (`wallet_addInvokeTransaction`,
`companion_requestFunding`, `wallet_addDeclareTransaction`,
`companion_deployAccount`, the desktop deploy, and every STRK20 submission from
an account: `companion_strk20Register`, deposits via
`wallet_strk20InvokeTransaction`, `companion_strk20Prove` `submit:"account"`)
then go through `fit_bounds_to_balance`, which reads the payer's STRK balance
(one `balanceOf`) before the prompt:

- max fee ≤ balance → the padded bounds, unchanged;
- otherwise the price headroom shrinks toward 1.05× first (a price bound that is
  too low only keeps the tx out of a block), then the amount margin toward 1.1×,
  to the largest bounds the balance covers;
- if even 1.1× amounts at 1.05× prices exceed it → `-32006` with
  `data.reason: INSUFFICIENT_BALANCE_FOR_BOUNDS` and a message giving the
  estimated fee, padded max fee, tightest max fee and balance in STRK.

STRK20 submissions subtract the STRK the batch itself pulls (pool fee, STRK
deposits) from the balance first. Caller-supplied `resource_bounds` are used as
given (no read), and `companion_estimateFee` returns the padded bounds without a
balance read. A failed balance read keeps the padded bounds. If the node still
refuses a broadcast with "exceed balance", `broadcast_error` turns it into the
same `-32006` + `INSUFFICIENT_BALANCE_FOR_BOUNDS` (max fee and balance in STRK)
instead of a bare `-32004`.

**Wire format — live-verified (2026-06-09)** against a Sepolia **v0.10** node
(`sepolia.nodes.starknet.org/rpc/v0_10`) using the real client: `getNonce`,
`getClassHashAt`/deploy-status, and `estimateFee` (3-resource fee model, V3 tx
JSON, DA modes) all work, as does the http→https redirect. Two bugs the live run
caught and fixed: the block tag (`pending` → `latest`; v0.10 dropped `pending`)
and 301-redirect handling (reqwest turns a 301 POST into a GET, so the client
re-POSTs to the `Location` once and caches it). The only path **not** yet
confirmed end-to-end is the actual **broadcast** (`add_invoke` /
`add_deploy_account`) — it needs a signed tx from a funded account, but it
submits the same tx object `estimateFee` already accepted, so only the submit
wrapper is unconfirmed. (Verify live with `cargo run -p wallet-rpc --example
node_probe`.)

## Key design points

- **`dispatch()` is the testable core.** It takes `(state, token, Request)` and
  returns a `Response` — no HTTP needed. `server.rs` is a thin axum wrapper.
- **Transport hardening (spec §5.4)** in `server.rs::transport_guard`, applied
  before dispatch: reject requests carrying `Origin`/`Referer`; require `Host`
  to be loopback (`127.0.0.1`/`localhost`/`[::1]`, defeats DNS-rebinding);
  require a non-empty `X-Companion-Client` header (forces browsers into a CORS
  preflight the server never answers). Failures return **HTTP 403** with JSON-RPC
  error `-32003`. The header value is *not* authenticated — the bearer token does
  auth; the header is purely the CSRF/rebinding tripwire.
- **Scoping (spec §6.3):** an `Agent` client is scoped to the accounts it owns
  (`Registry::scoped_for(Some(id))`); an `App` client sees user accounts
  (`scoped_for(None)`). A caller cannot sign with, or even see, an account
  outside its scope — enforced before the approval prompt (`Forbidden`).
- **Approval is blocking and lock-free across the await.** Account resolution
  takes a brief lock, drops it, then awaits the user's decision; only after
  approval is the session locked again to sign. This avoids holding the session
  mutex across user-think-time.
- **Tokens:** high-entropy bearer tokens; only the SHA-256 hash is stored. An
  unknown/invalid token → `118 NOT_REGISTERED`.
- **Permission grants (auto-approval):** a paired client may carry a
  `granted_until` expiry (`ClientStore::grant`/`revoke_grant`, capped to ≤90 days
  by the desktop). `gated_approval` auto-approves the client's **own-account**
  ops (sign/invoke/declare/deploy/create) while the grant is active —
  `companion_requestFunding`, pairing, and wallet-config calls bypass it and
  always prompt. Safe because the client is independently scoped to its own
  accounts. Auto-approved ops are still logged. **Pairings + grants persist** to
  `clients.json` (`ClientStore::open`/`persist`, `0600`, token *hashes* only), so
  they survive restarts. `companion_getStatus` echoes `grant: {active, expires_at}`
  when a token is presented, so a client can tell whether it will prompt.
- **Re-attach (`reattach:true` on pairing):** if a client with the same
  `(name, kind)` exists, `ClientStore::reattach` issues a fresh token keeping the
  existing `client_id` + grant + accounts (user-approved, with the account count
  shown) — so a re-paired agent isn't stranded from funds it created.
- **Sign-only returns a complete tx:** the sign-only response's
  `signed_transaction` is a full canonical-hex `INVOKE_TXN_V3` built by the shared
  `node::invoke_v3_tx_json` (same builder broadcast uses), so callers broadcast it
  as-is instead of hand-assembling tip/DA-modes/bounds.
- **Activity tracking for auto-lock:** `dispatch()` calls `touch_activity()` on
  every RPC request (so a busy agent keeps the session unlocked); the desktop's
  status-polling is IPC and doesn't count. The desktop runs the actual auto-lock
  timer (see [`desktop.md`](./desktop.md)) off `ServerState::last_activity_ms`.
- **Agent funding (`companion_requestFunding`):** an agent requests STRK; the
  wallet builds a `transfer` **from the manager account (user root by default,
  resolved by the wallet — never chosen by the agent) to one of the agent's own
  scoped accounts**, prompts, and signs. The manager pays the fee. Sign-only
  this phase (caller supplies the manager's nonce + bounds; `companion_fundingSource`
  reveals the manager address to look the nonce up). Because the approval broker
  is generic, this prompt surfaces in the desktop menu bar with **no desktop
  code change**. STRK token address is a constant (`STRK_TOKEN_ADDRESS`),
  overridable via `token` and flagged for network verification.
- **Durable registry changes (transactional):** the unlocked session retains the
  vault passphrase so it can `reseal()` itself. When a `VaultStore` is configured
  (`ServerState::with_vault_store`), `companion_createAgentAccount` re-seals and
  writes `vault.bin` **atomically** (temp + rename, `0600`). If the write fails,
  the in-memory add is **rolled back** (`rollback_account`) so memory and disk
  never diverge. With no store configured (e.g. tests), the change is in-memory
  only. `dispatch::persist_registry` does this for every registry change: agent
  accounts, and STRK20 owner records (`companion_strk20AddOwner` /
  `RemoveOwner`, rolled back with `rollback_strk20_owner` or a re-add).
- **Machine-readable error reasons (`data.reason`):** an error built with
  `WalletRpcError::with_reason("UPPER_SNAKE")` keeps its code, gets the message
  prefix `UPPER_SNAKE: `, and its JSON-RPC error object gains
  `data: { "reason": "UPPER_SNAKE" }`. Errors without a reason serialize exactly
  as before (no `data` member), so existing clients are unaffected. Current
  reasons: `OWNER_NOT_DEPLOYED`, `OWNER_NO_CUSTOM_VALIDATION`,
  `OWNER_KEY_MISMATCH`, `OWNER_ALREADY_ENROLLED`, `ALREADY_REGISTERED`,
  `PLAN_LIMIT`, `PLAN_STALE`, `BLOCK_TOO_RECENT`, `BLOCK_BEFORE_PLAN`,
  `BLOCK_TOO_OLD` (`-32006`), `OWNER_NOT_ENROLLED` (`-32002`),
  `PLAN_NOT_FOUND`, `SIGNATURE_REQUIRED`, `SIGNATURE_NOT_ALLOWED` (114),
  `DEPOSIT_UNSUPPORTED`, `RELAY_UNSUPPORTED` (`-32601`) and
  `PLAN_HASH_MISMATCH` (163). Proving jobs carry the same idea as
  `error_reason` on the job (`OWNER_SIGNATURE_REJECTED`, `INVALID_SIGNATURE`,
  `PROVING_FAILED`, `WIPED_ON_LOCK`, `SUBMITTER_NOT_IN_SCOPE`, or a submission
  reason). The #48 design
  note's §7 has the table.
- **Proving jobs are client-scoped:** `companion_prove`, `companion_signAndProve`
  and `companion_strk20Prove` tag each job with the calling client's id, and
  `companion_proveStatus` reads with `Jobs::get_for`, so a client sees only its
  own jobs (others are "unknown job", 114). Before #48 part 3, job ids were
  sequential (`p{n}`) and any paired client could poll any job.
  `companion_proofActivity` lists only the caller's jobs too (#48 review).
- **No secrets in logs/prompts:** `ApprovalRequest` carries only public info.
  The request log (`log.rs`) persists timestamp, method, caller label, network,
  decision, outcome, error code, and latency; with `full_payloads` on (default,
  debug) it also stores request params + result JSON (public data only). It
  **never** stores seed/key/passphrase/raw tokens — bearer tokens ride the
  header and only the resolved client label/id is logged. Redaction is
  centralized in `RequestLog::record`, and `set_full_payloads(false)` drops the
  params/result columns for subsequent rows (spec §9). One result is redacted
  even with full payloads on: `companion_strk20Plan`'s `client_actions` and
  `client_actions_felts` (channel keys) and `companion_strk20ChannelKey`'s
  `channel_key` are logged as `"<redacted>"`
  (`dispatch::redact_for_log`), and so are `result` and `error` of
  `companion_proveStatus` for a STRK20 job (label `STRK20 …`; status and
  `error_reason` stay). STRK20 prover errors are fixed text in the first place
  (`strk20::safe_prover_error`), so neither the caller nor the log sees revert
  text that contract code chose. The store is SQLite
  (file-backed in production via `ServerState::with_log`, in-memory by default /
  in tests); inserts are synchronous under the log mutex — fine at wallet
  request rates, movable to a writer task if throughput ever demands it.

## Known limitations (this phase)

- **Node wire format unverified** against a live node (see the Node caveat
  above). Broadcast/estimate orchestration is mock-tested only.
- **End-to-end invoke-hash acceptance is unproven** — see the caveat in the
  [`tx` module reference](./wallet-core.md#tx--invoke-transactions).
- **`addStarknetChain`** still returns `-32601` (see the deferred note above).
  `watchAsset`'s list is in-memory only (lost on restart). For declare, the node
  declare wire format (`contract_class` encoding) shares the same
  needs-live-verification caveat as broadcast.
- **BIP-39 passphrase assumed empty.** When supported it must be stored in the
  unlocked state and threaded into every derivation call.
- **No transport hardening yet** beyond loopback binding — Origin/Host checks
  and the custom-header requirement (spec §5.4) are a follow-up. UDS is future
  hardening.
- **`spec_versions` is a placeholder** until confirmed against the target node.

## Tests

| File | Covers |
|---|---|
| `tests/dispatch.rs` (56) | public vs authed methods, unpaired rejection (118), permissions reflect pairing, app/agent **scoping**, agent-account creation, app-can't-create-agent (forbidden), typed-data sign success/reject(113)/scope, invoke sign-only/scope/empty-calls(114), **submit without node (-32005), submit with mock node broadcasts, auto nonce+fee when omitted, runtime set/clear node, entrypoint-name alias**, funding (source/transfer/reject/forbidden/unowned/zero-amount) + **turnkey-with-node**, **deploy-account (sign-only / submit / no-node-errors)**, **declare (sign-only / submit / missing-class-hash-114)**, **SNIP-36 proof-carrying invoke (proof_facts extends+echoes hash / submit requires proof)**, **switchChain (success/unknown-117/reject-113), watchAsset**, **grant auto-approves own-account ops / does NOT auto-approve funding / revoke+expiry re-prompt**, **estimateFee returns canonical hex bounds / errors without node**, **getStatus reports grant state**, **reattach keeps a client's accounts**, **requestGrant approved→active / always prompts under an existing grant**, **dispatch records activity (auto-lock)**, **funding errors clearly when manager not deployed (-32006), deploy errors when already deployed (-32006)**, deferred → not-implemented, locked blocks access, logging. |
| `server.rs` unit (5) | `is_loopback_host` parsing (IPv4/host/IPv6, with/without port); `transport_guard` accepts a well-formed native request and rejects Origin/Referer, non-loopback Host, and missing custom header. |
| `tests/server.rs` (3) | real loopback HTTP via reqwest: `port.lock` written with bound port, public call, unauth rejected (118), pair → bearer-authed call; **403 without `X-Companion-Client`; 403 when `Origin` present**. |
| `tests/log.rs` (5) | SQLite log: newest-first ordering, full-payloads on keeps params/result, off redacts them but keeps the summary, toggle applies to subsequent rows, file-backed persistence across reopen. |
| `tests/persistence.rs` (2) | agent-account creation re-seals + writes `vault.bin`; the account survives a reopen + unlock cycle; wrong passphrase can't open the persisted vault. |
| `tests/session.rs` (3) | `create_user_account` derives a user-domain account and grows the registry; fails when locked; `sign_deploy_account_for` produces a hash/signature + deployment fields matching the account. Also: STRK20 owner records survive reseal + unlock, with per-scope duplicates refused and rollback; the owner key comes from the controller and differs from its own key. |
| `tests/dispatch.rs` (STRK20 owners) | `companion_strk20AddOwner` happy path (prompt shown, only the public key returned), registered under the derived key, prompts even under a grant, not deployed, no SRC5 (false and revert), key mismatch, param validation; scoping (agent B can't list, use or remove agent A's owner); remove (prompted, refused keeps it); `owner_address` + `account_address` → 114; errors without a reason have no `data`. |
| `tests/dispatch.rs` (STRK20 plans) | `companion_strk20Plan` for an owner: one prompt naming owner/label/controller/chain/action count/pool/on-chain approval, no pool-nonce read and no proving job (nothing signed), SRC5 re-checked at `plan_block`, `plan_hash` reproduced by `companion_typedDataHash`, no actions without `reveal_actions`; `reveal_actions` on a register plan (owner under a grant, and account) is refused with `REVEAL_UNSAFE_FOR_REGISTER` and no reveal prompt, the plan still proves, and its `SetViewingKey.random` (read from the prover's input) is in no result, job result or log row (#66); a grant covers the plan prompt and a refused plan is not stored; one plan per owner + discard; TTL expiry and validation; another client gets `PLAN_NOT_FOUND`; lock wipes plans; accounts; SRC5 gone / unregistered / already registered; param validation. Unit tests in `strk20/plan.rs`: PR #53's SNIP-12 vector, hash bindings, store caps/expiry/client binding, wipe on drop, and #66's recovery demonstration (a test-seed viewing key recovered from `SetViewingKey.random` and the pool's public ciphertext, so `reveal_refusal`/`revealed` refuse it and `action_json` omits it). |
| `tests/dispatch.rs` (STRK20 prove) | `companion_strk20Prove` with a mock node (`ProveNode`) and a recording stub prover: owner happy path (caller signature verbatim in the virtual tx, empty signature stays empty, pool nonce read at `B`, `{call, proof}` result, no prompt, nothing in proof storage, plan consumed, job invisible to another client); account plans signed under the account key over the rebuilt invocation hash; `SIGNATURE_REQUIRED` / `SIGNATURE_NOT_ALLOWED` / malformed signatures; `PLAN_STALE` drops the plan; `BLOCK_TOO_RECENT` / `BLOCK_BEFORE_PLAN` / `BLOCK_TOO_OLD` and the default `B`; SRC5 gone at `B`; owner removed → `OWNER_NOT_ENROLLED`; another client → `PLAN_NOT_FOUND`; lock wipes results (status kept, 1 h TTL reported); `submit: "account"` prompts (link named) and submits from the controller; refused prompt keeps the plan; relay refused; prover-kind change and remote-URL change prompt (same URL doesn't); `INVALID_SIGNATURE` → `OWNER_SIGNATURE_REJECTED` with no prover text; revert text carrying an encoded secret reaches neither `proveStatus` nor the request log, and STRK20 job results aren't logged; a lock + quick unlock while submitting stops before signing (`WIPED_ON_LOCK`, nothing broadcast); a submitter that left scope doesn't sign (`SUBMITTER_NOT_IN_SCOPE`); a `u64::MAX` `block_number` is `BLOCK_TOO_RECENT`; `companion_prove` jobs and `companion_proofActivity` client-scoped; a second client can plan for the same owner; labels and client names lose format characters. Unit tests in `strk20/prove.rs`: `B` bounds, signature-text detection and scrubbing, params, plan tamper/staleness detection. |
| `tests/strk20_disclosure.rs` (#49, #64) | Against an in-memory pool built with the pool's hashes and encryptions: `notes` locators from `wallet_strk20PrepareInvoke`, `companion_strk20Plan` and the `companion_strk20Prove` job, recomputed from the channel key, token and index; salts match the revealed `create_enc_note` actions; change excluded; no viewing or channel key in any result or log. `companion_strk20ChannelKey`: prompts under a grant, prompt wording, key and marker equal the pool derivation (the marker is set, notes decrypt, a later note too), no channel index, key redacted from the log; refusal → 113 with nothing returned; self → `SELF_CHANNEL`, no channel → `CHANNEL_NOT_FOUND`, unregistered → 118, all without a prompt; an agent can't reach user accounts or another client's owner; an owner subject works; `pool_address` only confirms. `allow_linkage` (#64): an owner's plan to two new recipients succeeds, prompts even under a grant with a disclosure listing both recipients (never "already public"), records `linkage_allowed` and `channels_opened`, and proves (stub prover); a refused linkage prompt stores nothing; an owner without the flag gets 120 naming `allow_linkage`; the flag on a one-channel batch changes nothing; an account with the flag gets 114 `LINKAGE_OWNERS_ONLY`, and without it the unchanged 120. `reveal_actions` on a transfer + withdraw plan (#66): prompts even under a grant with wording that names channel keys, the new channel's and the withdrawal's random values, and "does not reveal the viewing key"; felts hash to `actions_hash` and `plan_hash`; the log holds no random value or key; a refused reveal returns the plan without actions or `reveal_refused`. Unit tests in `strk20/channel.rs` (prompt scope, error scrubbing) and `strk20::planner` (locators for transfers only, transfer to self listed, two new recipients get consecutive channel indices and valid actions). |
| `tests/clients.rs` (2) | pairings + grants survive reopen (token still verifies, grant still active); raw token never persisted (hash only); revoke persists. |
| `tests/server.rs` (+1) | `GET /` usage doc is open (no auth/headers), 200, self-describing (lists pairing + funding methods); `/usage` alias. |

Run them:
```bash
cargo test -p wallet-rpc
```
All tests use the public BIP-39 test vector; no real key material.

## Extending

- New method → add a branch in `dispatch::handle`, decide whether it needs auth
  and approval, enforce scope before prompting, and add a dispatch-level test.
- Anything that broadcasts or talks to a node belongs in the next phase and
  needs the Starknet RPC client wired in (spec §7.4).
