//! The self-describing usage document served at `GET /` (and `GET /usage`).
//!
//! This is the **complete agent-facing contract**: point a client at the base
//! URL, `GET /`, and follow it — no external docs needed. It covers the
//! transport, the account/network/funding/permission model, the full method
//! catalogue, and every error code. Hand-authored so it stays the single source
//! of truth alongside the dispatch handlers (`dispatch.rs`). Contains no secrets
//! and needs no auth (it's discovery).
//!
//! Keep this in sync when adding/changing a method. `tests/server.rs` guards its
//! shape.

use serde_json::{json, Value};

/// Build the usage document. `api_version` / `spec_versions` come from
/// `ServerState`.
pub fn usage_doc(api_version: &str, spec_versions: &[String]) -> Value {
    json!({
        "service": format!("{} — Starknet wallet companion", crate::PRODUCT_NAME),
        "version": env!("CARGO_PKG_VERSION"),
        "wallet_api_version": api_version,
        "supported_specs": spec_versions,
        "summary": "A local wallet that holds Starknet accounts and signs on your behalf. \
    By default every sensitive action (signing, funding, account creation) pops a confirmation on \
    the user's screen and only proceeds if the human approves. Private keys never leave the wallet \
    — you get signatures, signed transactions, and (when a node is configured) on-chain broadcasts, \
    never keys. It also PROVES SNIP-36 transactions on-device (sign + prove a private virtual tx in \
    one call, then broadcast the verifier tx) — see concepts.proving + snip36_proving.",

        "alpha_notice": {
            "status": "The companion is ALPHA software under active development. Expect missing methods, \
    rough edges, partial features, and capabilities that simply do not exist yet.",
            "do_not_work_around": "If you hit a limitation — a missing method, a confusing or \
    unexpected error, a parameter that isn't accepted, or behaviour that blocks your task — DO NOT \
    invent a workaround, fake or guess a result, fall back to handling keys/seeds/signing yourself, \
    or silently abandon the step. A workaround hides the gap and makes it permanent. STOP and report \
    it instead. The maintainer reads these reports and fixes the companion, so a clear report is the FASTEST \
    path to the capability you want.",
            "call_to_action": "Tell your operator (the human running the companion) exactly what you need, \
    using the report format below. Emit the filled-in block VERBATIM in your reply to them — don't \
    just mention it in passing. They relay it to the maintainer.",
            "github_shortcut": "Faster path when your operator can reach the repo: call \
    companion_reportIssue with these same fields and you get back a PREFILLED GitHub new-issue `url`. \
    Hand them the url — they open it, review/edit, and submit in their own browser. The companion files nothing \
    itself and holds no GitHub token. The COMPANION-FEEDBACK block below is the universal fallback when \
    they can't (or don't want to) use GitHub.",
            "report_format": "Copy this block, fill every field, and hand it to your operator verbatim:\n\n\
    === COMPANION-FEEDBACK ===\n\
    goal:        <the task you were trying to accomplish, one line>\n\
    attempted:   <method(s) + params you called — or \"no method exists for this\">\n\
    observed:    <the exact JSON-RPC error code + message, or \"capability missing\">\n\
    limitation:  <what the companion could not do, stated plainly>\n\
    needed:      <the specific method / param / behaviour that would unblock you>\n\
    impact:      <blocked | degraded | cosmetic> — <what you could NOT do as a result>\n\
    workaround_avoided: <what you were tempted to do instead, so we can design it away; \"none\" if N/A>\n\
    context:     v<version> · network <from companion_getStatus> · <UTC timestamp>\n\
    === END ===",
            "guidance": [
                "One report per distinct limitation — don't batch unrelated gaps into one block.",
                "Be concrete in `needed`: 'a companion_getBalance {address} method' beats 'better balance support'.",
                "Fill `context` from companion_getStatus (version + network) so the maintainer can reproduce.",
                "If a call errored, paste the literal JSON-RPC error object into `observed` — don't paraphrase it.",
                "After emitting the report, do the safe thing: stop, or ask the operator how to proceed. Never continue by mishandling keys, seeds, or the user's funds."
            ]
        },

        "discovery": "This wallet runs a loopback service. The desktop app writes its bound port \
    to `port.lock` in the app data dir as {port, nonce} — the port is stable across restarts, so once \
    you've discovered the URL you may cache it. GET / (this document) is how a client learns the API \
    once it has the URL.",

        "transport": {
            "protocol": "JSON-RPC 2.0 over HTTP POST to / (this base URL). GET / returns this doc.",
            "headers": {
                "X-Companion-Client": "required on every POST — any stable identifier for your client",
                "Authorization": "Bearer <token> — required after pairing (see quickstart)",
                "Content-Type": "application/json"
            },
            "rejected": "Requests carrying an Origin/Referer header, or a non-loopback Host, or no \
    X-Companion-Client are rejected with HTTP 403 / error -32003 (CSRF & DNS-rebinding guard). Callers \
    are expected to be local native processes."
        },

        "concepts": {
            "accounts": "All accounts derive from one seed. As an agent you can only see and use \
    accounts YOU created (companion_createAgentAccount); requestAccounts/listAccounts are scoped to \
    them. A new account is counterfactual (off-chain) until you deploy it (companion_deployAccount). \
    An account's address is identical on Mainnet and Sepolia.",
            "networks": "Pick the network PER REQUEST: pass an optional chainId (felt-encoded, \
    e.g. SN_SEPOLIA / SN_MAIN) to the operational methods (wallet_addInvokeTransaction, \
    wallet_addDeclareTransaction, companion_deployAccount, companion_estimateFee, \
    companion_requestFunding). Omit it to use the wallet's default network. This is the recommended, \
    race-free way to choose a chain. wallet_requestChainId reports the current default. \
    wallet_switchStarknetChain is DEPRECATED for agents — it mutates a single shared default for ALL \
    clients (one agent can switch it out from under another); the human sets the default in the app's \
    Settings. Broadcasting and fee estimation use Bramble's wallet gateway as the RPC node by default; \
    the user can set their own node in the app's Settings. The gateway rate-limits per client: a \
    persistent HTTP 429 comes back as an error saying so (the wallet already retried with backoff), so wait \
    about a minute before trying again. MAINNET IS OFF BY DEFAULT: \
    while it is off, every mainnet request (signing, typed data with an SN_MAIN domain, broadcast, \
    fee estimation, funding, deploys, STRK20, switching to SN_MAIN) is refused with -32006. Only the \
    user can turn it on, in the app's Settings; companion_getStatus reports mainnet_enabled.",
            "funding": "Accounts pay their own fees. Get STRK with companion_requestFunding: it \
    transfers from the USER's manager account into one of YOUR accounts. This ALWAYS needs the user's \
    approval (it spends their funds) — see permissions.",
            "permissions": "By default every prompts:true call waits for the user. The user MAY \
    grant your client a time-bounded auto-approval window (up to 3 months, revocable) — then your \
    own-account operations (sign/invoke/declare/deploy/create) run WITHOUT a prompt. \
    companion_requestFunding ALWAYS prompts, grant or not. Check companion_getStatus.grant to see if a \
    grant is active; request one yourself with companion_requestGrant (always prompts).",
            "proving": "The companion bundles an ON-DEVICE prover for SNIP-36 (prove a private Starknet \
    computation off-chain, verify only the result on-chain). The prover holds NO keys — it proves an \
    ALREADY-SIGNED transaction. SNIP-36 is TWO transactions: (Tx A) a PRIVATE virtual invoke (e.g. \
    your contract's create_proof(public, private)) that is signed + proven off-chain and NEVER \
    broadcast; (Tx B) a verifier invoke (e.g. verify_result(public_message)) broadcast on-chain \
    carrying proof_facts + proof. Fastest path: companion_signAndProve signs Tx A and proves it in one \
    call (your private inputs never leave this machine), then you broadcast Tx B yourself with \
    wallet_addInvokeTransaction {proof_facts, proof, submit:true}. See the snip36_proving flow below. \
    CRITICAL: a virtual tx carries PRIVATE calldata, so you MUST pass explicit resource_bounds — the companion \
    refuses to fee-estimate it (estimating online would send your private inputs to the RPC node). \
    Tx A is NOT proof-carrying (proof_facts are an OUTPUT of proving, not in Tx A's hash). Proving \
    needs the native prover (bundled on-device) or a configured remote prover, plus a per-network RPC, \
    set in the app's Settings. There is NO mock/fake proof: an unconfigured backend FAILS the prove \
    with a clear error rather than returning a fake."
        },

        "approval_model": "prompts:true means the call blocks until the user clicks Approve/Reject \
    in the menu bar (auto-rejected after ~60s → error 113), UNLESS your client holds an active grant \
    (funding still always prompts). Expect human-scale latency on prompts.",

        "submit_model": "Transaction methods (addInvokeTransaction, addDeclareTransaction, \
    requestFunding, deployAccount) are SIGN-ONLY by default: they return a signed transaction you \
    broadcast yourself (broadcasting is keyless — the signature authorizes it). Pass submit:true to \
    have the wallet broadcast via its node (requires a node for the active network). With a node, \
    nonce + fee are auto-filled; without one, supply nonce + resource_bounds yourself.",

        "quickstart": [
            "1. Pair once: POST {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"companion_requestPairing\",\"params\":{\"name\":\"my-agent\",\"kind\":\"agent\"}} with header X-Companion-Client. The user approves; you receive {client_id, token}. (Pairing + grants persist across restarts.)",
            "2. On every later call send Authorization: Bearer <token> and X-Companion-Client.",
            "3. Create an account: companion_createAgentAccount {label?} → {address, index} (counterfactual).",
            "4. Fund it: companion_requestFunding {amount} (amount in fri; +submit:true to broadcast). The user approves; the manager account pays. Fund before deploying.",
            "5. Deploy it: companion_deployAccount {} (+submit:true), or broadcast the returned signed DEPLOY_ACCOUNT yourself.",
            "6. Transact: wallet_addInvokeTransaction {account_address, calls} (+submit:true). Each call = {contract_address, entry_point_selector (name or 0x), calldata}.",
            "Check state anytime with companion_getStatus (locked? which network?)."
        ],

        "snip36_proving": {
            "what": "Prove a PRIVATE Starknet computation off-chain (SNIP-36) and verify only the \
    result on-chain — your private inputs never leave this machine. It is a TWO-transaction flow; \
    The companion automates the key-holding half (sign + prove), you broadcast the verifier tx. See \
    concepts.proving.",
            "steps": [
                "1. Build the VIRTUAL call (Tx A) — your contract's virtual function, e.g. create_proof(public_input, private_input). Choose resource_bounds MANUALLY (~2× current gas prices); do NOT estimate (that would leak your private calldata to the RPC node).",
                "2. Sign + prove in one step: companion_signAndProve {account_address, calls, resource_bounds, nonce, block_number?, chainId?} → {job_id}. The companion signs Tx A and proves it on-device; the signed tx is never broadcast. (nonce must equal the account nonce at the reference block.)",
                "3. Poll companion_proveStatus {job_id} until status is \"succeeded\" → result = {proof, proof_facts, l2_to_l1_messages} (or \"failed\" with an error).",
                "4. Decode l2_to_l1_messages[0].payload into your verifier's public_message and build Tx B — the ON-CHAIN verifier call, e.g. verify_result(public_message).",
                "5. Broadcast Tx B: wallet_addInvokeTransaction {account_address, calls:[<verifier call>], proof_facts, proof, resource_bounds, submit:true}. proof_facts extend the signed hash; proof rides along on broadcast (both required on submit). The companion cannot build Tx B for you — its calldata is app-specific.",
                "Already hold a signed virtual tx (signed elsewhere)? Skip step 2 and call companion_prove {payload:{transaction:<signed invoke-v3>, block_number?}, network?} instead — same proof result."
            ]
        },

        "strk20_privacy": {
            "what": "Private balances in the Starknet privacy pool (STRK20, wallet-API 0.10.4). \
    Funds in the pool are notes only your account's viewing key can read or spend; the companion derives that \
    key per call (same derivation as bramble, so the same seed sees the same notes) and never returns it.",
            "how_it_runs": "register, transfer and withdraw are PROVED ON THIS MACHINE (~20-70 s). \
    A deposit must be screened, so it is proved by a remote screening prover (the user's own, else \
    Starkscan with the user's key, else the bramble gateway; mainnet only for the latter two) — that \
    prover sees the transaction, viewing key included. Register and deposits are public and submitted \
    from your account. Transfers and withdrawals are relayed privately by a paymaster: on the canonical \
    mainnet pool, Bramble's wallet gateway by default (no key needed); on Sepolia or another pool, only if \
    the user set an AVNU key or paymaster URL. Otherwise use wallet_strk20PrepareInvoke and submit the \
    result from ANY other account. Each call is approval-gated and synchronous (expect up to ~1-2 min).",
            "steps": [
                "1. Register once: companion_strk20Register {account_address?} → {transaction_hash}. Opens your channel to yourself too.",
                "2. Shield: wallet_strk20InvokeTransaction {actions:[{type:\"deposit\", token, amount}]} → {transaction_hash}. Deposits can't share a batch with private actions.",
                "3. Read: wallet_strk20Balances {tokens:[…]} → [{token, balance}] (hex, base units). Notes become spendable ~12 blocks after they land.",
                "4. Send privately / unshield: wallet_strk20InvokeTransaction {actions:[{type:\"transfer\", token, amount, recipient}, {type:\"withdraw\", token, amount, recipient}]} (needs the AVNU key) — or wallet_strk20PrepareInvoke with the same actions → {call, proof}, then submit from another account: wallet_addInvokeTransaction {account_address:<other>, calls:[call], proof_facts:proof.proof_facts, proof:proof.data, submit:true}.",
                "Amounts are felts in base units (0x…). The recipient of a transfer must be registered (else 118). Not supported yet: transfer amount \"OPEN\", invoke and shadow_account_invoke actions (-32601).",
                "Pool: the user picks it per network in Settings → STRK20 (default: the canonical pool); you can't. The STRK20 methods (and companion_strk20Plan) accept an optional pool_address that only asserts which pool you expect: a mismatch is 114, nothing runs. On a testnet pool the user deployed, deposits may be screened by a local test screener key instead of a remote prover."
            ],
            "owner_contracts": "A deployed contract that advertises SRC5 is_custom_signature_valid \
    (interface 0x2eb9faa4ce06e09879e93803798b87d22877b73964334356bf9e0d8cc22ded) can own private notes: the pool asks \
    the contract itself to approve each spend. Enrol it with companion_strk20AddOwner (always prompts, even under a \
    grant); the companion then holds its viewing key, derived from one of your accounts (the controller). The contract's code \
    sees that key and the channel keys of every batch while it is proved (the pool passes them to its check), so enrol \
    only contracts whose code you trust. List with \
    companion_strk20ListOwners, forget with companion_strk20RemoveOwner. Then PLAN a batch with \
    companion_strk20Plan {owner_address, register:true | actions:[…]}: the companion fixes the actions (signs and proves \
    nothing) and returns plan_hash, the SNIP-12 digest of typed_data (companion_typedDataHash reproduces it with \
    account_address = the owner). The owner contract approves plan_hash on-chain; then PROVE it with \
    companion_strk20Prove {plan_id, signature:[…]} → {job_id} and poll companion_proveStatus. The owner's approval \
    must be in state at or before the reference block B, which defaults to head − 12: wait about 12 blocks after the \
    approval lands, or pass block_number ≥ the approval's block. Plans also work for your own accounts \
    (account_address); the companion signs those at prove time. owner_address on the wallet_strk20* methods still returns \
    -32601, and owner_address together with account_address is a 114.",
            "plans": "A plan lives in memory only: bound to the client that made it, expires_at (Unix ms) after \
    ttl_secs (default 3600, max 86400), and wiped when the wallet locks or restarts. One live plan per owner and pool \
    for your client (another client's plans don't count, and their plans race yours on the same notes: the second to \
    land fails), 4 per client, 32 in all (else -32006 PLAN_LIMIT). By default you get plan_hash, typed_data and a summary (tokens, \
    amounts, recipients, action count, pool fee), not the actions. reveal_actions:true asks the user separately (a grant \
    never covers it) and returns client_actions + client_actions_felts: they hold channel keys, which disclose every \
    past and future payment on those channels, irrevocably (they cannot spend). If the user refuses, the plan still \
    comes back with actions_revealed:false. A register plan is never revealed: its SetViewingKey random would let anyone \
    recover the viewing key from the pool's auditor ciphertext, so reveal_actions:true on it shows no prompt and returns \
    the plan with actions_revealed:false and reveal_refused:\"REVEAL_UNSAFE_FOR_REGISTER\" (no actions). One new channel per batch: opening channels to two or more new recipients \
    in one transaction shows the pool that they share a sender (error 120). An owner contract that must pay several new \
    recipients atomically can pass allow_linkage:true; the user then sees the list of recipients it links, even under a \
    grant, and summary.linkage_allowed is true. Accounts can't (114 LINKAGE_OWNERS_ONLY).",
            "prove": "companion_strk20Prove runs every check before queueing (errors come back at once with \
    data.reason), consumes the plan, and queues a proving job only your client can poll. The companion never signs for an \
    owner: signature is the felts its is_custom_signature_valid reads, passed verbatim (required; [] if it only checks \
    the on-chain approval). submit:\"none\" (default) → result {call, proof}, submit it yourself like \
    wallet_strk20PrepareInvoke's; submit:\"account\" → the companion submits from submitter_address (default: the owner's \
    controller), which pays the gas and the pool fee and is publicly linked to the owner → result {transaction_hash, \
    submitter_address, call}. A rejected owner signature fails the job with error_reason OWNER_SIGNATURE_REJECTED; the \
    plan is spent either way, so make and approve a new one. Results are kept 1 h and dropped when the wallet locks; \
    nothing about the job is written to proof storage.",
            "note_disclosure": "To let a third party (an app, or a proof it consumes) verify a private payment \
    without anyone's viewing key: (1) wallet_strk20PrepareInvoke, wallet_strk20InvokeTransaction, companion_strk20Plan \
    and the companion_strk20Prove job result return notes: [{recipient, token, amount, index, note_id, salt}], one per \
    TRANSFER note the batch creates (change and deposit notes back to you are not listed; an explicit transfer to \
    yourself is). index is the note's position on the (you → recipient, token) subchannel; note_id = \
    H('NOTE_ID_TAG:V1', channel_key, token, index, 0) is what the pool's get_note takes; salt is public once the note \
    lands. No key is in a locator. (2) companion_strk20ChannelKey {recipient} returns the channel key and marker the \
    verifier needs: channel_exists(marker) proves you opened the channel, get_note(note_id) plus the amount pad \
    (low 128 bits of H('ENC_AMOUNT_TAG:V1', channel_key, token, index, 0, salt)) gives the amount. WARNING: the \
    channel key reveals EVERY past and future payment from you to that recipient, in every token, and cannot be \
    revoked; it does not allow spending. It always prompts, even under a grant. Ask for it only when the user wants \
    that disclosure."
        },

        "methods": [
            { "method": "companion_getStatus", "auth": false, "prompts": false,
              "params": "{}", "returns": "{ locked, network, api_version, grant }",
              "note": "No auth. Detects lock state / active network. If you present your Bearer token, `grant` = { active, expires_at } for your client (null otherwise) — use it to know whether your calls will prompt or auto-approve." },
            { "method": "wallet_supportedWalletApi", "auth": false, "prompts": false,
              "params": "{}", "returns": "SEMVER[]" },
            { "method": "wallet_supportedSpecs", "auth": false, "prompts": false,
              "params": "{}", "returns": "Starknet JSON-RPC spec version[]" },
            { "method": "wallet_getPermissions", "auth": false, "prompts": false,
              "params": "{}", "returns": "[\"accounts\"] if paired, else []" },
            { "method": "companion_requestPairing", "auth": false, "prompts": true,
              "params": "{ name, kind: \"agent\"|\"app\", reattach? }", "returns": "{ client_id, token } (+ reattached:true on re-attach)",
              "note": "Call once; persist the token (it survives restarts). If you lose it, re-pair with the SAME name + reattach:true to recover your existing client_id and its accounts (user-approved) instead of starting fresh. Always prompts." },

            { "method": "companion_createAgentAccount", "auth": "agent", "prompts": true,
              "params": "{ label? }", "returns": "{ address, index, label }",
              "note": "Derives the next account in your (agent) branch." },
            { "method": "companion_listAccounts", "auth": true, "prompts": false,
              "params": "{}", "returns": "Account[] — { domain, index, address, label } (yours only)" },
            { "method": "wallet_requestAccounts", "auth": true, "prompts": false,
              "params": "{}", "returns": "address[] (yours only)" },
            { "method": "wallet_requestChainId", "auth": true, "prompts": false,
              "params": "{}", "returns": "chain id felt (SN_SEPOLIA / SN_MAIN encoded)" },
            { "method": "wallet_deploymentData", "auth": true, "prompts": false,
              "params": "{}", "returns": "{ address, class_hash, salt, constructor_calldata }",
              "note": "Counterfactual deployment data for your first in-scope account." },

            { "method": "companion_fundingSource", "auth": true, "prompts": false,
              "params": "{}", "returns": "{ address, index }",
              "note": "The manager account that funds agents — look up its nonce before requestFunding if no node is configured." },
            { "method": "companion_reportIssue", "auth": true, "prompts": false,
              "params": "{ goal, needed, attempted?, observed?, limitation?, impact?, workaround_avoided?, title? }",
              "returns": "{ url, title, body, repo, filed:false, instructions }",
              "note": "The companion is alpha — when you hit a limitation, call this to turn your COMPANION-FEEDBACK fields into a PREFILLED GitHub new-issue link. goal + needed are required; the rest mirror the report template. It files NOTHING and stores no credential — your operator opens the returned `url`, reviews/edits it, and submits it in their own browser (so repo access + human review are the gate). Works whether the wallet is locked or not. See alpha_notice." },
            { "method": "companion_requestGrant", "auth": true, "prompts": true,
              "params": "{ days? }", "returns": "{ granted, expires_at, days }",
              "note": "Ask the user for an auto-approval window (1–90 days, default 30). Always prompts — a permission escalation is never auto-approved. While granted, your own-account ops skip prompts (funding still prompts). The user can also grant/revoke from the desktop Agents panel." },
            { "method": "companion_estimateFee", "auth": true, "prompts": false,
              "params": "{ account_address, calls, nonce?, chainId? }",
              "returns": "{ nonce, resource_bounds (canonical hex) }",
              "note": "Opt-in fee help for sign-only callers: suggested bounds + nonce from the node, even if you'll sign-only and broadcast elsewhere. Paste resource_bounds straight into addInvokeTransaction. Needs a node. Do NOT use for SNIP-36 virtual txs with private calldata (it simulates the calls online)." },
            { "method": "companion_requestFunding", "auth": "agent", "prompts": "always",
              "params": "{ amount (fri), recipient?, token?, funding_source_index?, submit?, nonce?, resource_bounds?, chainId? }",
              "returns": "{ transaction_hash, recipient, amount, submitted } (+ signature/signed_transaction when not submitted)",
              "note": "Funds one of YOUR accounts with STRK from the user's manager account. recipient defaults to your first account; you can only fund accounts you own. ALWAYS requires the user's approval (even under a grant) — it spends the user's funds. If the manager isn't deployed on the active network, returns -32006 naming the manager + the fix (not an opaque node error)." },
            { "method": "companion_deployAccount", "auth": true, "prompts": true,
              "params": "{ account?, submit?, resource_bounds?, chainId? }",
              "returns": "{ transaction_hash, contract_address, submitted } (+ signature/signed_transaction when not submitted)",
              "note": "Deploy one of YOUR accounts (DEPLOY_ACCOUNT v3). account defaults to your first. Must already hold funds for its deploy fee — fund it first. submit:true broadcasts; else broadcast the returned signed tx. Nonce is 0; fee auto-estimated with a node, else pass resource_bounds." },

            { "method": "companion_prove", "auth": true, "prompts": false,
              "params": "{ payload, network?: \"mainnet\"|\"testnet\", label? }",
              "returns": "{ job_id, status: \"queued\", next }",
              "note": "On-device proving companion. Hand it an opaque, ALREADY-SIGNED payload; it proves locally and returns the proof — it never signs and holds no key material. For SNIP-36 the payload is { transaction: <signed invoke-v3>, block_number? }; the proof comes back as { proof (base64 STWO), proof_facts, l2_to_l1_messages }, which you feed into wallet_addInvokeTransaction (proof_facts at sign time, proof on submit). Returns a job id immediately — poll companion_proveStatus. Needs the native prover (bundled) or a configured remote prover; the RPC it reads state from is the wallet's (Bramble's wallet gateway unless the user set a node). An unconfigured backend fails with a clear error (no mock/fake proof). Proving is local-only: no separate open port, and settings/keys are never exposed here. SIZE: measured on the bundled V2 prover, one tx with 420 ECDSA verifies (~100M L2 gas) proves in ~15 s with a ~0.23 MB proof; the prover's own cap was not reached. resource_bounds.l2_gas must cover the execution, and the account must hold enough STRK for the bounds. If a trace ever exceeds the prover's maximum size, the job fails with 'transaction too large to prove'; split the work across separate txs (calls inside one tx share one trace)." },
            { "method": "companion_proveStatus", "auth": true, "prompts": false,
              "params": "{ job_id }",
              "returns": "{ job_id, status: queued|proving|succeeded|failed, started_at_ms, label?, result?, error?, error_reason?, finished_at_ms?, result_expires_at_ms?, result_dropped?: \"expired\"|\"wiped_on_lock\" }",
              "note": "Poll a proving job until status is succeeded (result holds the proof) or failed (error explains why). You see only the jobs your own client queued: any other job_id, including another client's, → error 114 (unknown job). STRK20 prove jobs keep their result 1 h after finishing (result_expires_at_ms) and drop it when the wallet locks (result_dropped says which)." },
            { "method": "companion_proofActivity", "auth": true, "prompts": false,
              "params": "{}", "returns": "{ activity: Activity[] }",
              "note": "Recent proving activity (most-recent first) of the jobs your own client queued." },
            { "method": "companion_signAndProve", "auth": true, "prompts": true,
              "params": "{ account_address, calls, resource_bounds, nonce?, block_number?, chainId?, label? }",
              "returns": "{ job_id, status: \"queued\", transaction_hash, next }",
              "note": "ONE-STEP sign + on-device prove for SNIP-36: signs the VIRTUAL tx (\"Tx A\" — a normal v3 invoke calling your contract's virtual function, e.g. create_proof(public, private)) and hands the signed tx straight to the local prover, so the secret never leaves the machine and you skip the manual addInvoke(sign-only)→companion_prove round-trip. Tx A is NOT proof-carrying (proof_facts are an OUTPUT of proving). resource_bounds is REQUIRED — the virtual tx holds private calldata, so the companion refuses to fee-estimate it online (that would leak the inputs to the RPC); set bounds manually (~2× gas). nonce must equal the account nonce at the reference block. Returns a job id — poll companion_proveStatus; on success take result.proof / proof_facts / l2_to_l1_messages, decode the message into the verifier call, and BROADCAST the verifier invoke (\"Tx B\", e.g. verify_result(public_message)) via wallet_addInvokeTransaction { proof_facts, proof, submit:true }. The companion does not build Tx B — its calldata is app-specific. Approval-gated (signs a real tx, though it's proven locally and never broadcast)." },

            { "method": "companion_sponsorTransaction", "auth": true, "prompts": true,
              "params": "{ account_address, sponsor_address, calls, submit?, valid_for_secs? (60–86400, default 3600), resource_bounds?, nonce?, chainId? }",
              "returns": "{ transaction_hash, submitted, signature?, signed_transaction?, outside_execution: { account_address, sponsor_address, nonce, execute_after, execute_before } }",
              "note": "Sponsored transaction (SNIP-9 v2 outside execution): calls run AS account_address, and sponsor_address sends and pays the fee. Both must be your accounts (in your scope) and different; account_address must be deployed (outside execution can't deploy it). The companion signs the OutsideExecution as account_address with sponsor_address as the only allowed caller and a window based on the latest block's timestamp (execute_after = block time − 10 min, execute_before = block time + valid_for_secs), then builds execute_from_outside_v2 on account_address and signs it from sponsor_address. submit:true broadcasts; otherwise it returns the sponsor's signed invoke like wallet_addInvokeTransaction. resource_bounds and nonce are the SPONSOR's (estimated when omitted, fitted to the sponsor's STRK balance). One approval prompt covers both signatures and shows the sponsor's max fee; a grant covers it. Errors: 114 bad params or sponsor = account; -32002 an account outside your scope; -32006 account_address not deployed; 113 refused." },
            { "method": "wallet_signTypedData", "auth": true, "prompts": true,
              "params": "{ account_address, typed_data (SNIP-12 doc) }", "returns": "signature felts, encoded for the account's contract ([r, s] for OpenZeppelin, the only class the companion deploys today)",
              "note": "account_address must be one of yours. SNIP-12 REVISION 1 (Poseidon; StarkNet-Message prefix = short-string 'StarkNet Message'). The digest signed is exactly starknet.js typedData.getMessageHash(typed_data, account_address), so the account's on-chain is_valid_signature accepts the returned signature — that's the standard SNIP-12 committee/multisig approval pattern. To confirm the hash before/after signing, call companion_typedDataHash (no signing, no prompt)." },
            { "method": "companion_typedDataHash", "auth": true, "prompts": false,
              "params": "{ account_address, typed_data (SNIP-12 doc) }", "returns": "{ hash, revision: \"1\" }",
              "note": "Pure, key-free: returns the SNIP-12 rev-1 message hash wallet_signTypedData would sign (== starknet.js typedData.getMessageHash). Use it to verify the companion's hashing matches yours and to know exactly which felt a returned signature covers for is_valid_signature. Works while locked; no approval." },
            { "method": "wallet_addInvokeTransaction", "auth": true, "prompts": true,
              "params": "{ account_address, calls, submit?, nonce?, resource_bounds?, proof_facts?, proof?, chainId? }",
              "call_shape": "calls = [{ contract_address, entry_point_selector, calldata: [felt…] }]. \
    entry_point_selector may be a FUNCTION NAME (e.g. \"transfer\") or a 0x selector. Aliases accepted: \
    contractAddress/to for the address; entrypoint/entry_point/selector for the selector.",
              "returns": "{ transaction_hash, submitted }. When sign-only: also `signature` and `signed_transaction` — a COMPLETE, canonical-hex INVOKE_TXN_V3 (all fields incl. signature, tip, paymaster_data, account_deployment_data, both DA modes, and proof/proof_facts when proof-carrying) that you can submit to starknet_addInvokeTransaction as-is.",
              "note": "See submit_model for sign-only vs broadcast and nonce/fee rules. No need to hand-assemble the tx — signed_transaction is broadcast-ready. Sign-only forces you to supply resource_bounds unless you call companion_estimateFee first.",
              "snip36": "Proof-carrying invoke: pass proof_facts (felt[]) and the signed V3 hash is \
    extended with Poseidon(proof_facts) so the signature covers them (required at sign time). On \
    submit:true also pass proof (standard-base64 STWO string; surrounding whitespace is stripped and \
    url-safe '-'/'_' is rejected) — required to broadcast. With submit:true and the proof, the companion \
    estimates the fee WITH the proof attached (its on-chain verification dominates the fee), so \
    resource_bounds may be omitted. Sign-only without the proof needs explicit resource_bounds \
    (~2× current gas prices); companion_estimateFee does not include the proof and undercharges. Sign-only echoes proof_facts/proof so you can assemble the broadcast yourself. Omit both for a \
    normal invoke." },
            { "method": "wallet_addDeclareTransaction", "auth": true, "prompts": true,
              "params": "{ account_address, compiled_class_hash, contract_class?, class_hash?, submit?, nonce?, resource_bounds?, chainId? }",
              "returns": "{ transaction_hash, class_hash, submitted } (+ signature/signed_transaction when not submitted)",
              "note": "PASS contract_class — the whole compiled Sierra class (scarb's *.contract_class.json works as-is, ABI array and debug info included; so does the RPC CONTRACT_CLASS object). class_hash is then DERIVED from it and you can omit it. That matters: the node re-derives the class hash from the class you broadcast and the account validates the signature against the tx hash built from THAT value, so a class_hash that disagrees with the class produces 'Account: invalid signature' on-chain. Pass both and the wallet cross-checks them and refuses (114, naming both hashes) instead of signing a doomed declare. class_hash alone (no class) still signs, on trust, for offline flows. Estimation and submit:true need contract_class. Some RPC providers can't simulate Sierra 1.10 declares and answer the fee estimate with a bare -32603 Internal error (the error then says so): pass resource_bounds to skip the estimate; the broadcast still works. Sign-only returns a COMPLETE BROADCASTED_DECLARE_TXN_V3 in signed_transaction, class included — POST it as declare_transaction unchanged." },

            { "method": "companion_strk20Register", "auth": true, "prompts": true,
              "params": "{ account_address?, chainId? }", "returns": "{ transaction_hash }",
              "note": "Registers the account's STRK20 viewing key with the pool and opens its channel to itself, proved on this machine and submitted from the account (registration is public: it links the address to the pool). Once per account and pool; -32006 if already registered." },
            { "method": "companion_strk20AddOwner", "auth": true, "prompts": true,
              "params": "{ owner_address, account_address?, label?, chainId? }",
              "returns": "{ owner_address, chain, pool, controller: { address, domain, index }, label, registered, viewing_public_key }",
              "note": "Enrols an external contract as a STRK20 owner for the active (or given) chain's pool. account_address picks the controller (default: your first account); the companion derives the owner's viewing key from it and never returns the key, only its public key. ALWAYS prompts, even under a grant. Errors carry data.reason: OWNER_NOT_DEPLOYED (-32006, no contract at the address), OWNER_NO_CUSTOM_VALIDATION (-32006, supports_interface(0x2eb9…ded) is not true), OWNER_KEY_MISMATCH (-32006, already registered with the pool under a key this controller does not derive: it cannot be enrolled), OWNER_ALREADY_ENROLLED (-32006). An agent only ever sees owners it enrolled." },
            { "method": "companion_strk20ListOwners", "auth": true, "prompts": false,
              "params": "{}", "returns": "[{ owner_address, chain, pool, controller: { address, domain, index }, label }]",
              "note": "The owners you enrolled (an app client: the user's). No prompt." },
            { "method": "companion_strk20RemoveOwner", "auth": true, "prompts": true,
              "params": "{ owner_address, chainId? }", "returns": "true",
              "note": "Forgets an owner on the active (or given) chain's pool. Approval-gated (a grant covers it). Nothing on chain changes, and enrolling again derives the same key. Unknown or not yours → -32002 with data.reason OWNER_NOT_ENROLLED." },
            { "method": "companion_strk20Plan", "auth": true, "prompts": true,
              "params": "{ owner_address | account_address, register?: bool, actions?: [STRK20_ACTION…], reveal_actions?: bool, allow_linkage?: bool, ttl_secs?, chainId? }",
              "returns": "{ plan_id, plan_version: 1, expires_at, plan_block, chain_id, pool, owner, subject: \"owner\"|\"account\", controller, plan_hash, actions_hash, typed_data, summary: { description, register, transfers, withdrawals, action_count, notes_spent, change, pool, pool_fee, pool_fee_token, channels_opened, linkage_allowed }, notes: [{ recipient, token, amount, index, note_id, salt }], actions_revealed?, reveal_refused?, client_actions?, client_actions_felts? }",
              "note": "Plans a batch WITHOUT signing or proving it: register:true (register the viewing key + open the self-channel) or transfer/withdraw actions (deposits → -32601 DEPOSIT_UNSUPPORTED). State is read 12 blocks behind the head (plan_block). plan_hash = SNIP-12 rev 1 message hash of typed_data (StarknetDomain {name: \"strkd.Strk20Plan\", version: \"1\", chainId, revision: \"1\"}, Strk20Plan {pool, owner, actions_hash}) with account_address = owner, where actions_hash = poseidon(client_actions_felts) = poseidon(compile_actions calldata[2..]). For an owner contract, it must approve plan_hash on-chain before the proof is built. Approval-gated (a grant covers it); reveal_actions adds a separate prompt a grant never covers, except on a register plan, which is never revealed: no prompt, actions_revealed:false, reveal_refused:\"REVEAL_UNSAFE_FOR_REGISTER\" (a result field, not an error; the plan is still created). A batch that opens more than one new channel is refused (120) because it publicly links those recipients as counterparties of one sender. allow_linkage:true (owner_address only) plans it anyway, for an owner contract that must pay several new recipients atomically: the plan prompt then lists the recipients it links and is shown even under a grant, and summary.linkage_allowed is true (channels_opened counts the batch's new channels). Errors (data.reason): OWNER_NOT_ENROLLED (-32002), OWNER_NO_CUSTOM_VALIDATION / OWNER_NOT_DEPLOYED at plan_block (-32006), ALREADY_REGISTERED (-32006, register:true on a registered owner/account), PLAN_LIMIT (-32006), LINKAGE_OWNERS_ONLY (114, allow_linkage on an account); 118 not registered, 119 insufficient private balance, 120 privacy leak (opens >1 new channel; for an owner, retry with allow_linkage:true if the linkage is acceptable)." },
            { "method": "companion_strk20Prove", "auth": true, "prompts": "only if the prover changed since the plan or submit is \"account\"",
              "params": "{ plan_id, block_number?, signature?: [felt…], submit?: \"none\"|\"account\", submitter_address? }",
              "returns": "{ job_id, status: \"queued\", plan_id, plan_hash, plan_created_at, block_number, subject, submit, submitter_address?, next }",
              "note": "Proves a stored plan against reference block B (default head − 12; must be ≤ head − 12, ≥ plan_block, and young enough that the proof lands inside the pool's proof window, keeping 120 blocks in hand). The owner's on-chain approval must be at or before B. Checks run first, synchronously: plan (PLAN_NOT_FOUND 114), subject still enrolled (OWNER_NOT_ENROLLED -32002), BLOCK_TOO_RECENT / BLOCK_BEFORE_PLAN / BLOCK_TOO_OLD (-32006), OWNER_NOT_DEPLOYED / OWNER_NO_CUSTOM_VALIDATION at B (-32006), PLAN_STALE (-32006: the subject's private state moved since the plan; the plan is dropped). Owner plans need signature (missing → 114 SIGNATURE_REQUIRED; passed verbatim, the companion never signs for an owner); account plans are signed by the companion (a signature → 114 SIGNATURE_NOT_ALLOWED). submit:\"relay\" → -32601 RELAY_UNSUPPORTED. The plan is consumed when the job is queued. Poll companion_proveStatus: result {call, proof, notes} (submit none) or {transaction_hash, submitter_address, call, notes} (account), notes being the plan's transfer-note locators; a failed job has error + error_reason (OWNER_SIGNATURE_REJECTED, INVALID_SIGNATURE, PROVING_FAILED, WIPED_ON_LOCK, SUBMITTER_NOT_IN_SCOPE, or a submission reason); error is fixed text by class, never the prover's own output or a revert reason (contract code chooses those, and could put secrets in them). The job is never written to proof storage; its result is dropped 1 h after it finishes or when the wallet locks." },
            { "method": "companion_strk20DiscardPlan", "auth": true, "prompts": false,
              "params": "{ plan_id }", "returns": "true",
              "note": "Drops one of your plans (it is wiped). Unknown, expired, already discarded or another client's → 114 with data.reason PLAN_NOT_FOUND." },
            { "method": "companion_strk20ChannelKey", "auth": true, "prompts": "always (a grant never covers it)",
              "params": "{ recipient, account_address? | owner_address?, chainId?, pool_address? }",
              "returns": "{ channel_key, sender, recipient, recipient_public_key, marker, pool, chainId, subchannels: [{ token, note_count }] }",
              "note": "DISCLOSURE WARNING: returns the key of your outgoing STRK20 channel to recipient. Whoever holds it can see EVERY private payment the sender has sent or will ever send to that recipient, in every token (amounts, and the transactions that carried them), and this cannot be revoked: the key is fixed for the pair. It does not allow spending, does not show whether a note was spent, and does not reveal payments to other recipients. Use it so a verifier can check a note from the notes locators: channel_exists(marker) authenticates the sender (marker = H('CHANNEL_MARKER_TAG:V1', channel_key, sender, recipient, recipient_public_key)), and get_note(note_id) plus the amount pad gives the amount. The sender is your account (account_address, default your first) or an owner you enrolled (owner_address). ALWAYS prompts. The outgoing-channel index is never returned, and channel_key is kept out of the request log. Errors: 113 refused; 114 SELF_CHANNEL (recipient is the sender); -32006 CHANNEL_NOT_FOUND (you have not sent to recipient on this pool yet); 118 recipient not registered; -32002 outside your scope (OWNER_NOT_ENROLLED for owners)." },
            { "method": "wallet_strk20Balances", "auth": true, "prompts": true,
              "params": "{ tokens: [address…], account_address?, chainId? }", "returns": "[{ token, balance }]",
              "note": "Private balance per token (hex, base units), read from the pool and decrypted locally — no indexer sees the viewing key. Approval-gated: it reveals private balances. 118 if the account isn't registered." },
            { "method": "wallet_strk20PrepareInvoke", "auth": true, "prompts": true,
              "params": "{ actions: [STRK20_ACTION…], simulate?, account_address?, chainId? }", "returns": "{ call: { contract_address, entry_point, calldata }, proof: { data, output, proof_facts }, notes: [{ recipient, token, amount, index, note_id, salt }] }",
              "note": "Plans, signs and proves a batch WITHOUT submitting it: submit `call` from any account with proof_facts + proof (wallet_addInvokeTransaction does it). Actions: {type:\"deposit\",token,amount} | {type:\"transfer\",token,amount,recipient} | {type:\"withdraw\",token,amount,recipient}. simulate:true returns empty proof fields. notes locates each transfer note (see strk20_privacy.note_disclosure); it holds only if this call lands before any other batch from the account to the same recipient and token. Errors: 118 not registered, 119 insufficient private balance, 120 the batch would link you (opens >1 channel)." },
            { "method": "wallet_strk20InvokeTransaction", "auth": true, "prompts": true,
              "params": "{ actions: [STRK20_ACTION…], account_address?, chainId? }", "returns": "{ transaction_hash, notes: [{ recipient, token, amount, index, note_id, salt }] }",
              "note": "Prepares AND submits. Deposit-only batches go from your account (approve + apply_actions, with the screening attestation). Private batches go through a private relay (the gateway's on the canonical mainnet pool by default, else AVNU or a paymaster URL the user set), whose fee is withdrawn from your shielded balance; with no relay available → -32006 pointing to wallet_strk20PrepareInvoke. Same errors as PrepareInvoke." },
            { "method": "wallet_switchStarknetChain", "auth": true, "prompts": true, "deprecated": true,
              "params": "{ chainId (felt: SN_SEPOLIA / SN_MAIN encoded) }", "returns": "true",
              "note": "DEPRECATED for agents. Switches the wallet's shared DEFAULT network for ALL clients (one agent can switch it out from under another). Prefer a per-request chainId on the operational methods. Kept for EIP-1193 compatibility + as the omitted-chainId fallback (the human sets the default in Settings). Unknown chain → error 117." },
            { "method": "wallet_watchAsset", "auth": true, "prompts": true,
              "params": "{ asset: { address, symbol?, decimals?, name? } }", "returns": "true",
              "note": "Adds a token to the wallet's watch list (display only)." }
        ],

        "deferred": {
            "note": "In the Starknet wallet spec but not built yet; returns -32601. \
    wallet_addStarknetChain needs a chain id beyond Sepolia/Mainnet; the STRK20 shadow-account \
    commitment comes with shadow-account invokes.",
            "methods": ["wallet_addStarknetChain", "wallet_strk20ShadowAccountCommitment"]
        },

        "errors": {
            "data.reason": "Some errors also carry error.data = { reason: \"UPPER_SNAKE\" }, a stable machine-readable reason (the message starts with it too). The code is unchanged; branch on data.reason when present. Current reasons: OWNER_NOT_DEPLOYED, OWNER_NO_CUSTOM_VALIDATION, OWNER_KEY_MISMATCH, OWNER_ALREADY_ENROLLED, ALREADY_REGISTERED, PLAN_LIMIT, PLAN_STALE, BLOCK_TOO_RECENT, BLOCK_BEFORE_PLAN, BLOCK_TOO_OLD, CHANNEL_NOT_FOUND, INSUFFICIENT_BALANCE_FOR_BOUNDS (-32006); OWNER_NOT_ENROLLED (-32002); PLAN_NOT_FOUND, SIGNATURE_REQUIRED, SIGNATURE_NOT_ALLOWED, SELF_CHANNEL (114); DEPOSIT_UNSUPPORTED, RELAY_UNSUPPORTED (-32601); PLAN_HASH_MISMATCH (163). Failed proving jobs carry error_reason instead: OWNER_SIGNATURE_REJECTED, INVALID_SIGNATURE, PROVING_FAILED, WIPED_ON_LOCK.",
            "113": "USER_REFUSED — the user rejected the prompt (or it timed out after ~60s)",
            "114": "INVALID_REQUEST_PAYLOAD — malformed params / missing field",
            "116": "DEPLOYMENT_DATA_NOT_AVAILABLE — no in-scope account",
            "117": "CHAIN_ID_NOT_SUPPORTED — only SN_SEPOLIA / SN_MAIN are supported",
            "118": "NOT_REGISTERED — pair first, or your token is unknown/invalid. On wallet_strk20* methods: the account (or a transfer recipient) has no viewing key on the pool — companion_strk20Register",
            "119": "INSUFFICIENT_PRIVATE_BALANCE — not enough spendable notes; notes younger than ~12 blocks aren't spendable yet",
            "120": "PRIVACY_LEAK — the STRK20 batch would let an observer link your activity (e.g. opening channels to two new recipients at once); split it, or, for an owner contract's companion_strk20Plan, pass allow_linkage:true to accept the linkage",
            "163": "INTERNAL_ERROR — an unexpected internal failure (key material is never leaked in the message); safe to retry, and report it if it persists",
            "-32001": "LOCKED — the wallet is locked; ask the user to unlock it",
            "-32002": "FORBIDDEN — you tried to act outside your own accounts (or wrong client kind)",
            "-32003": "TRANSPORT_REJECTED — missing X-Companion-Client, non-loopback Host, or Origin present",
            "-32004": "NODE_ERROR — fee estimate / nonce / broadcast failed at the Starknet node",
            "-32005": "NO_NODE — broadcast/estimate needs a node; pass nonce + resource_bounds, or ask the user to set an RPC URL",
            "-32006": "PRECONDITION_FAILED — the request is valid but on-chain state blocks it (e.g. the manager/funding-source account is not deployed on the active network, or the account is already deployed). The message names the account + the human fix. Surface it to the user. With data.reason INSUFFICIENT_BALANCE_FOR_BOUNDS: the paying account's STRK can't cover the fee bounds even after the companion tightened them toward the estimate (the message gives estimated fee, max fee and balance in STRK) — fund the account or pass explicit resource_bounds.",
            "-32601": "NOT_IMPLEMENTED — method not available in this build",
            "-32700": "PARSE_ERROR — body is not valid JSON"
        },

        "notes": [
            "Scoping: an agent can only see, sign with, fund, and deploy accounts it created. Acting on another account → -32002.",
            "Sign-only (no node, or submit omitted): broadcast the returned signed_transaction yourself at any Starknet node — it's keyless, the signature authorizes it.",
            "On -32001 (locked) or -32005 (no node), surface it to the user — those need a human action (unlock / configure RPC).",
            "Pairings and grants persist across wallet restarts; you should not need to re-pair.",
            "SNIP-36: wallet_addInvokeTransaction takes optional proof_facts (extends the signed hash) and proof (base64, for broadcast) — see that method. Proofs can be multi-MB; the loopback service accepts large request bodies."
        ]
    })
}
