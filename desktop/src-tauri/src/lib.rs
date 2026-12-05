//! Bramble Companion desktop (Tauri 2). Menu-bar companion that hosts the wallet core:
//! starts the loopback JSON-RPC service (so agents/apps can call it), surfaces
//! approval prompts from the service as menu-bar confirmation dialogs, and
//! exposes IPC commands for the app's own UI (onboarding, unlock, accounts,
//! request log).
//!
//! No key material crosses into this crate's own logic beyond what `wallet-rpc`
//! / `wallet-core` already own — the session lives inside the shared
//! `ServerState`. The one exception is onboarding, where a freshly generated
//! mnemonic is briefly held (zeroized) so the user can back it up and set a
//! passphrase.

mod settings;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use settings::Settings;

use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use wallet_rpc::PRODUCT_NAME;

const TRAY_ID: &str = "main-tray";
/// The menu-bar icon: the Bramble mark in black on transparent (rendered from
/// `desktop/tray-icon.svg`). It is set as a macOS template image, so the system
/// tints it to suit a light or dark menu bar. The Dock/app icon is separate
/// (`app-icon.png` → `tauri icon`).
const TRAY_BASE: &[u8] = include_bytes!("../icons/tray.png");

fn tray_image(dot: bool) -> Option<Image<'static>> {
    if !dot {
        return Image::from_bytes(TRAY_BASE).ok();
    }
    // Overlay a notification dot in the empty top-left corner, clear of the
    // bird. A template image is drawn in a single colour, so the dot cannot be
    // red; the Dock badge carries the red.
    let mut rgba = image::load_from_memory(TRAY_BASE).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let (cx, cy, r) = (w as f32 * 0.17, h as f32 * 0.17, w as f32 * 0.15);
    let gap = w as f32 * 0.06;
    for y in 0..h {
        for x in 0..w {
            let d = (((x as f32 - cx).powi(2)) + ((y as f32 - cy).powi(2))).sqrt();
            if d <= r {
                rgba.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            } else if d <= r + gap {
                rgba.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
            }
        }
    }
    Some(Image::new_owned(rgba.into_raw(), w, h))
}

/// Reflect the pending-approval count on every surface we have: a red-dot tray
/// icon + tooltip in the menu bar, AND a Dock-tile badge (the standard macOS
/// count bubble). Both clear when nothing is pending. The Dock badge is the most
/// reliable signal — it shows even if OS notification permission is denied, and
/// needs the `Regular` activation policy (set in setup) so the app has a Dock
/// tile. Non-invasive (never steals window focus).
fn refresh_tray(app: &AppHandle, pending: usize) {
    // macOS requires menu-bar (NSStatusItem) and Dock-tile updates to run on the
    // main thread. refresh_tray is called from the approval bridge's async task,
    // so marshal onto the main thread — otherwise the red dot / badge can fail to
    // render even though the call "succeeds".
    let handle = app.clone();
    let res = app.run_on_main_thread(move || {
        if let Some(tray) = handle.tray_by_id(TRAY_ID) {
            let _ = tray.set_icon(tray_image(pending > 0));
            let _ = tray.set_icon_as_template(true);
            let tip = if pending > 0 {
                format!("{PRODUCT_NAME} — {pending} pending request(s)")
            } else {
                format!("{PRODUCT_NAME} — Starknet wallet companion")
            };
            let _ = tray.set_tooltip(Some(&tip));
        } else {
            eprintln!("[desktop] refresh_tray: tray '{TRAY_ID}' not found");
        }
        // Dock-tile badge: visible on the Dock icon regardless of notification perms.
        if let Some(w) = handle.get_webview_window("main") {
            let _ = w.set_badge_count(if pending > 0 {
                Some(pending as i64)
            } else {
                None
            });
        } else {
            eprintln!("[desktop] refresh_tray: main window not found");
        }
    });
    if let Err(e) = res {
        eprintln!("[desktop] refresh_tray: run_on_main_thread failed: {e}");
    }
}

use prover::{
    build_prover_state, Activity, ProofRecord, ProofSummary, ProverConfig, ProverState,
    Settings as ProverSettings, StorageStats,
};
use tauri_plugin_notification::NotificationExt;
use wallet_core::{generate_mnemonic, validate_mnemonic, AccountRef, ChainId, Registry};
use wallet_rpc::{
    bind_loopback, ChannelApprover, Decision, LogEntry, PendingApproval, RequestLog, ServerState,
    VaultStore, WalletSession,
};

/// Tauri-managed app state. The wallet session, clients, log and approver all
/// live inside the shared `ServerState` (which the loopback service also uses);
/// this struct adds the desktop-only bits.
struct DesktopState {
    server: Arc<ServerState>,
    vault_store: VaultStore,
    config_path: PathBuf,
    chain: ChainId,
    service_url: String,
    /// In-flight approval prompts awaiting a user decision, keyed by id.
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Decision>>>>,
    /// Mnemonic staged during onboarding (between generate/import and finalize).
    onboarding: Mutex<Option<Zeroizing<String>>>,
    /// On-device proving companion (the same `Arc` is attached to `server` so
    /// the loopback `companion_prove*` methods and the Proving panel share one
    /// job/storage/settings store). Holds no key material.
    prover: Arc<ProverState>,
    /// Escalating delay after wrong passphrases, shared by unlock and seed
    /// reveal (both take the vault passphrase over IPC).
    passphrase_backoff: Mutex<wallet_rpc::PassphraseBackoff>,
}

fn chain_name(c: ChainId) -> &'static str {
    match c {
        ChainId::Mainnet => "SN_MAIN",
        ChainId::Sepolia => "SN_SEPOLIA",
    }
}

/// Show + focus the main window (from the tray, or when a prompt arrives).
fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Banner title for an incoming approval request (pairing and funding are the
/// ones a user most wants to catch).
fn notif_title(method: &str) -> String {
    let what = match method {
        "companion_requestPairing" => "pairing request",
        "companion_requestFunding" => "funding (top-up) request",
        _ => "approval needed",
    };
    format!("{PRODUCT_NAME} — {what}")
}

/// A macOS system sound name (guaranteed audible); a generic name elsewhere.
fn notif_sound() -> &'static str {
    if cfg!(target_os = "macos") {
        "Ping"
    } else {
        "default"
    }
}

// ---------------------------------------------------------------------------
// IPC commands
// ---------------------------------------------------------------------------

/// Overall app/service status for the UI's header + routing (onboarding vs
/// unlock vs main).
#[tauri::command]
async fn status(state: State<'_, DesktopState>) -> Result<serde_json::Value, String> {
    // Version check only — no passphrase, no decryption.
    let vault_unsupported = matches!(
        state.vault_store.load(),
        Ok(Some(ref v)) if !v.is_supported_version()
    );
    let session = state.server.session.lock().await;
    let accounts = session.registry().map(|r| r.accounts.len()).unwrap_or(0);
    Ok(serde_json::json!({
        "locked": session.is_locked(),
        "needs_onboarding": !state.vault_store.exists(),
        // A vault this build cannot open is NOT the same as a wrong passphrase,
        // and must not route to the unlock screen: unlock would fail forever
        // with no way out, since onboarding only appears when no file exists.
        "vault_unsupported": vault_unsupported,
        "network": chain_name(session.chain()),
        "version": env!("CARGO_PKG_VERSION"),
        "service_url": state.service_url,
        "accounts": accounts,
        // When false, the wallet is sign-only (no broadcast / fee estimation):
        // set an RPC URL in Settings to enable. No URL echoed (it may embed an API key).
        "node_configured": state.server.has_node_for(session.chain()),
        // Mainnet is refused everywhere until the user turns it on (#79).
        "mainnet_enabled": state.server.mainnet_enabled(),
    }))
}

/// Generate a fresh mnemonic and stage it for backup. Returns it for one-time
/// display; the user confirms they've saved it before `finalize_setup`.
#[tauri::command]
async fn generate(state: State<'_, DesktopState>, word_count: usize) -> Result<String, String> {
    let m = generate_mnemonic(word_count).map_err(|e| e.to_string())?;
    *state.onboarding.lock().unwrap() = Some(Zeroizing::new(m.clone()));
    Ok(m)
}

/// Stage an imported mnemonic (validated) for `finalize_setup`.
#[tauri::command]
async fn import(state: State<'_, DesktopState>, phrase: String) -> Result<(), String> {
    validate_mnemonic(&phrase).map_err(|_| "invalid mnemonic".to_string())?;
    *state.onboarding.lock().unwrap() = Some(Zeroizing::new(phrase));
    Ok(())
}

/// Encrypt the staged mnemonic under `passphrase`, write the vault, and enter
/// the unlocked state.
#[tauri::command]
async fn finalize_setup(state: State<'_, DesktopState>, passphrase: String) -> Result<(), String> {
    let mnemonic = {
        let mut g = state.onboarding.lock().unwrap();
        g.take()
            .ok_or("no mnemonic staged; generate or import first")?
    };
    let session = WalletSession::new_unlocked(
        state.chain,
        mnemonic.to_string(),
        passphrase,
        Registry::default(),
    );
    let vault = session.reseal().map_err(|e| e.to_string())?;
    state.vault_store.save(&vault).map_err(|e| e.to_string())?;
    *state.server.session.lock().await = session;
    Ok(())
}

/// Unlock an existing vault with `passphrase`.
#[tauri::command]
async fn unlock(state: State<'_, DesktopState>, passphrase: String) -> Result<(), String> {
    let passphrase = Zeroizing::new(passphrase);
    let blocked = state
        .passphrase_backoff
        .lock()
        .unwrap()
        .check(std::time::Instant::now());
    if let Err(wait) = blocked {
        return Err(format!(
            "too many wrong passphrases — try again in {}s",
            wait.as_secs().max(1)
        ));
    }
    let vault = state
        .vault_store
        .load()
        .map_err(|e| e.to_string())?
        .ok_or("no vault file")?;
    let mut session = state.server.session.lock().await;
    // Report the real reason. Collapsing these was harmless while a wrong
    // passphrase was the only realistic failure; once a vault version can be
    // refused, "corrupt vault" is both false and dangerous — it invites someone
    // to delete a vault that is perfectly intact.
    let opened = session.unlock(&vault, &passphrase);
    // Only a wrong passphrase counts toward the delay; a refused vault version
    // is not a guess.
    match &opened {
        Ok(()) => state.passphrase_backoff.lock().unwrap().record_success(),
        Err(wallet_core::CoreError::UnsupportedVaultVersion(_)) => {}
        Err(_) => state
            .passphrase_backoff
            .lock()
            .unwrap()
            .record_failure(std::time::Instant::now()),
    }
    opened.map_err(|e| match e {
        wallet_core::CoreError::UnsupportedVaultVersion(found) => format!(
            "this vault is version {found}; this build uses version {}. \
Your vault is not damaged and your passphrase is not wrong — this version changed how \
accounts are derived, so old vaults are deliberately not opened. Start over from your \
recovery phrase; the old vault file is kept as a backup.",
            wallet_core::EncryptedVault::supported_version(),
        ),
        _ => "incorrect passphrase".to_string(),
    })?;
    drop(session);
    state.server.touch_activity(); // start the auto-lock idle clock fresh
    Ok(())
}

/// Move an unopenable vault aside so onboarding can run, and return where it went.
///
/// **Renames, never deletes.** A vault this build refuses is still the user's
/// only copy of their seed if they have no written backup, and a build that
/// destroys it to unblock its own UI would be indefensible. The file is kept
/// next to the original with its version and a timestamp in the name, so it can
/// be restored by hand or opened by an older build.
///
/// Refuses to touch a vault this build *can* open — that would be a wipe, not a
/// migration, and it is not what this exists for.
#[tauri::command]
async fn archive_unsupported_vault(state: State<'_, DesktopState>) -> Result<String, String> {
    let vault = state
        .vault_store
        .load()
        .map_err(|e| e.to_string())?
        .ok_or("no vault file to archive")?;
    if vault.is_supported_version() {
        return Err("this vault is readable by this build; refusing to move it aside".into());
    }

    let path = state.vault_store.path().to_path_buf();
    let stamp = wallet_rpc::now_unix_ms();
    let backup = path.with_file_name(format!(
        "{}.v{}.{}.bak",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vault.bin"),
        vault.version,
        stamp
    ));
    std::fs::rename(&path, &backup).map_err(|e| format!("could not move the vault aside: {e}"))?;

    let where_ = backup.display().to_string();
    log_ui_action(
        &state,
        "ui_archiveVault",
        chain_name(state.chain),
        "ok",
        None,
        Some(format!("{{\"backup\":\"{where_}\"}}")),
    )
    .await;
    Ok(where_)
}

/// Re-lock the wallet (wipes the in-memory seed).
#[tauri::command]
async fn lock(state: State<'_, DesktopState>) -> Result<(), String> {
    state.server.session.lock().await.lock();
    Ok(())
}

/// Set the wallet's active network. Accounts (keys/addresses) are the same on
/// both networks; this changes which network operations (deploy/fund/sign) and
/// deploy-status target, and which per-network node is used.
#[tauri::command]
async fn set_network(state: State<'_, DesktopState>, network: String) -> Result<(), String> {
    let chain = match network.to_lowercase().as_str() {
        "mainnet" | "sn_main" => ChainId::Mainnet,
        "testnet" | "sepolia" | "sn_sepolia" => ChainId::Sepolia,
        other => return Err(format!("unknown network '{other}'")),
    };
    state
        .server
        .check_chain_allowed(chain)
        .map_err(|e| e.message())?;
    state.server.session.lock().await.set_chain(chain);
    Ok(())
}

/// Current settings (per-network RPC URLs). IPC-only; carries an endpoint that
/// may embed an API key, so it's never exposed over the HTTP service.
#[tauri::command]
async fn get_settings(state: State<'_, DesktopState>) -> Result<Settings, String> {
    Ok(settings::load(&state.config_path))
}

/// The wallet's per-network RPC URLs are the single source of truth; the prover
/// reuses them for its proof preflight. Mirror them into the prover's settings
/// (Sepolia → testnet) so both sides always hit the same node. Preserves the
/// prover's own fields (backend, remote-prover URL/key).
async fn sync_prover_rpc(prover: &ProverState, wallet: &Settings) {
    let mut ps = prover.settings.get().await;
    ps.testnet.rpc_url = wallet.effective_rpc(ChainId::Sepolia);
    ps.mainnet.rpc_url = wallet.effective_rpc(ChainId::Mainnet);
    let _ = prover.settings.update(ps).await;
}

/// Persist settings and rebuild the node client for the active network at
/// runtime (no restart needed).
#[tauri::command]
async fn set_settings(state: State<'_, DesktopState>, settings: Settings) -> Result<(), String> {
    settings.validate()?;
    // The installation ID is never taken from the UI: keep the stored one, and
    // create it the first time the user opts in to telemetry.
    let mut settings = settings;
    settings.installation_id = settings::load(&state.config_path).installation_id;
    if settings.telemetry_enabled && !wallet_rpc::gateway::is_uuid_v4(&settings.installation_id) {
        settings.installation_id = wallet_rpc::gateway::new_installation_id()?;
    }
    settings::save(&state.config_path, &settings).map_err(|e| e.to_string())?;
    wallet_rpc::gateway::set_telemetry(settings.telemetry());
    // Mainnet on/off (#79). Turning it off moves a mainnet default back to
    // Sepolia, so the desktop's own actions (which use the default) follow too.
    state.server.set_mainnet_enabled(settings.mainnet_enabled);
    if !settings.mainnet_enabled {
        let mut session = state.server.session.lock().await;
        if session.chain() == ChainId::Mainnet {
            session.set_chain(ChainId::Sepolia);
        }
    }
    // Register a node for each network (so switchStarknetChain picks the right one).
    state
        .server
        .set_node(ChainId::Sepolia, Some(settings.node_for(ChainId::Sepolia)));
    state
        .server
        .set_node(ChainId::Mainnet, Some(settings.node_for(ChainId::Mainnet)));
    // Proving shares these RPC nodes — mirror them into the prover's settings.
    sync_prover_rpc(&state.prover, &settings).await;
    Ok(())
}

/// All accounts in the registry (empty while locked).
#[tauri::command]
async fn list_accounts(state: State<'_, DesktopState>) -> Result<Vec<AccountRef>, String> {
    let session = state.server.session.lock().await;
    Ok(session
        .registry()
        .map(|r| r.accounts.clone())
        .unwrap_or_default())
}

/// Record a user-initiated (desktop UI) action in the shared request log, so
/// account creation / deployment show up in the Activity tab alongside agent RPC
/// calls. `decision` is "user" and the client reads "desktop (you)" to set these
/// apart from paired agents. Only locks the log (never the session), so it's safe
/// to call while a session guard is held.
async fn log_ui_action(
    state: &DesktopState,
    method: &str,
    network: &str,
    outcome: &str,
    error_code: Option<i64>,
    result_json: Option<String>,
) {
    state.server.log.lock().await.record(LogEntry {
        ts_unix_ms: wallet_rpc::now_unix_ms(),
        method: method.to_string(),
        client: Some("desktop (you)".into()),
        network: Some(network.to_string()),
        decision: "user".into(),
        outcome: outcome.to_string(),
        error_code,
        latency_ms: 0,
        params_json: None,
        result_json,
    });
}

// ── STRK20 (privacy pool) ────────────────────────────────────────────────────
//
// The desktop runs the very handlers behind the `wallet_strk20*` RPC methods,
// as `Caller::Desktop`: any of the user's accounts, no approval prompt (the
// click is the consent). Errors keep their wallet-API code, e.g. 118 = the
// account has not registered with the pool yet.

async fn strk20_run(
    state: &DesktopState,
    ui_method: &str,
    result: Result<serde_json::Value, wallet_rpc::WalletRpcError>,
) -> Result<serde_json::Value, String> {
    let network = chain_name(state.server.session.lock().await.chain()).to_string();
    match result {
        Ok(v) => {
            // Log the transaction hash only: params carry amounts and recipients.
            let hash = v.get("transaction_hash").map(|h| h.to_string());
            log_ui_action(state, ui_method, &network, "ok", None, hash).await;
            Ok(v)
        }
        Err(e) => {
            log_ui_action(
                state,
                ui_method,
                &network,
                &format!("error {}", e.code()),
                Some(e.code()),
                None,
            )
            .await;
            Err(format!("{} ({})", e.message(), e.code()))
        }
    }
}

/// Private balances of `address` for `tokens` (`[{token, balance}]`, hex).
#[tauri::command]
async fn strk20_balances(
    state: State<'_, DesktopState>,
    address: String,
    tokens: Vec<String>,
) -> Result<serde_json::Value, String> {
    let params = serde_json::json!({ "account_address": address, "tokens": tokens });
    // Reads only: not logged.
    wallet_rpc::strk20::balances(&state.server, wallet_rpc::strk20::Caller::Desktop, &params)
        .await
        .map_err(|e| format!("{} ({})", e.message(), e.code()))
}

/// Register `address` with the pool ("activate private balance").
#[tauri::command]
async fn strk20_register(
    state: State<'_, DesktopState>,
    address: String,
) -> Result<serde_json::Value, String> {
    let params = serde_json::json!({ "account_address": address });
    let r =
        wallet_rpc::strk20::register(&state.server, wallet_rpc::strk20::Caller::Desktop, &params)
            .await;
    strk20_run(&state, "ui_strk20Register", r).await
}

/// Prove and submit a batch of STRK20 actions (wallet-API action objects).
#[tauri::command]
async fn strk20_invoke(
    state: State<'_, DesktopState>,
    address: String,
    actions: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let params = serde_json::json!({ "account_address": address, "actions": actions });
    let r = wallet_rpc::strk20::invoke_transaction(
        &state.server,
        wallet_rpc::strk20::Caller::Desktop,
        &params,
    )
    .await;
    strk20_run(&state, "ui_strk20Invoke", r).await
}

/// Prove a batch without submitting it: `{call, proof}` to submit elsewhere.
#[tauri::command]
async fn strk20_prepare(
    state: State<'_, DesktopState>,
    address: String,
    actions: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let params = serde_json::json!({ "account_address": address, "actions": actions });
    let r = wallet_rpc::strk20::prepare_invoke(
        &state.server,
        wallet_rpc::strk20::Caller::Desktop,
        &params,
    )
    .await;
    strk20_run(&state, "ui_strk20Prepare", r).await
}

/// STRK balance of `address` (fri, as a string to avoid JS precision loss).
/// `None` when no node is configured. Works for counterfactual (undeployed)
/// accounts — they can hold tokens before deployment.
#[tauri::command]
async fn balance(
    state: State<'_, DesktopState>,
    address: String,
) -> Result<Option<String>, String> {
    let chain = state.server.session.lock().await.chain();
    let node = match state.server.node_for(chain) {
        Some(n) => n,
        None => return Ok(None),
    };
    let token = wallet_core::Felt::from_hex(wallet_rpc::dispatch::STRK_TOKEN_ADDRESS)
        .map_err(|_| "bad STRK token address".to_string())?;
    let holder = wallet_core::Felt::from_hex(&address).map_err(|_| "bad address".to_string())?;
    node.balance_of(&token, &holder)
        .await
        .map(|v| Some(v.to_string()))
        .map_err(|e| e.to_string())
}

/// Derive the next user-domain account, persist the vault, return it. Rolls the
/// in-memory add back if the write fails. Logged to the Activity tab.
#[tauri::command]
async fn add_user_account(
    state: State<'_, DesktopState>,
    label: String,
) -> Result<AccountRef, String> {
    let mut session = state.server.session.lock().await;
    let network = chain_name(session.chain()).to_string();
    let account = match session.create_user_account(label) {
        Ok(a) => a,
        Err(e) => {
            let msg = e.to_string();
            log_ui_action(
                &state,
                "ui_addUserAccount",
                &network,
                &format!("error: {msg}"),
                Some(163),
                None,
            )
            .await;
            return Err(msg);
        }
    };
    let save = match session.reseal() {
        Ok(vault) => state.vault_store.save(&vault).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = save {
        session.rollback_account(&account.address);
        log_ui_action(
            &state,
            "ui_addUserAccount",
            &network,
            &format!("error: {e}"),
            Some(163),
            None,
        )
        .await;
        return Err(e);
    }
    log_ui_action(
        &state,
        "ui_addUserAccount",
        &network,
        "ok",
        None,
        Some(format!(
            "{{\"address\":\"{}\",\"label\":\"{}\"}}",
            account.address, account.label
        )),
    )
    .await;
    Ok(account)
}

/// Deployment status of an account: `Some(true/false)` if a node is configured,
/// `None` if not (can't tell without a node).
#[tauri::command]
async fn deploy_status(
    state: State<'_, DesktopState>,
    address: String,
) -> Result<Option<bool>, String> {
    let chain = state.server.session.lock().await.chain();
    let node = match state.server.node_for(chain) {
        Some(n) => n,
        None => return Ok(None),
    };
    let felt = wallet_core::Felt::from_hex(&address).map_err(|_| "bad address".to_string())?;
    match node.is_deployed(&felt).await {
        Ok(b) => Ok(Some(b)),
        Err(e) => Err(e.to_string()),
    }
}

/// Deploy an account: estimate the deploy fee, sign DEPLOY_ACCOUNT, and broadcast.
/// Requires a node (Settings → RPC URL) and the account to already hold funds for
/// its own deploy fee. The user clicking Deploy is the consent.
#[tauri::command]
async fn deploy_account(
    state: State<'_, DesktopState>,
    address: String,
) -> Result<serde_json::Value, String> {
    let want = {
        let f = wallet_core::Felt::from_hex(&address).map_err(|_| "bad address".to_string())?;
        format!("0x{:064x}", f)
    };
    let session = state.server.session.lock().await;
    let chain = session.chain();
    let network = chain_name(chain).to_string();
    let node = state
        .server
        .node_for(chain)
        .ok_or("set a Starknet RPC URL in Settings to deploy")?;

    let account = session
        .registry()
        .map_err(|e| e.to_string())?
        .accounts
        .iter()
        .find(|a| a.address == want)
        .cloned()
        .ok_or("unknown account")?;
    let addr_felt =
        wallet_core::Felt::from_hex(&account.address).map_err(|_| "bad address".to_string())?;

    // Small helper to log + return an error outcome to the Activity tab.
    macro_rules! fail {
        ($code:expr, $msg:expr) => {{
            let msg: String = $msg;
            log_ui_action(
                &state,
                "ui_deployAccount",
                &network,
                &format!("error: {msg}"),
                Some($code),
                None,
            )
            .await;
            return Err(msg);
        }};
    }

    // Pre-check: don't re-deploy an already-deployed account. A second deploy
    // reuses nonce 0 and the node rejects it with a confusing "invalid nonce"
    // (the account's nonce is already 1) — surface a clear message instead.
    match node.is_deployed(&addr_felt).await {
        Ok(true) => fail!(
            -32006,
            format!(
                "account {} is already deployed on {network}",
                account.address
            )
        ),
        Ok(false) => {}
        Err(e) => fail!(-32004, e.to_string()),
    }

    // Estimate the deploy fee from the deployment data.
    let d = session
        .deployment_data_for(&account)
        .map_err(|e| e.to_string())?;
    let bounds = match node
        .estimate_deploy_account(&d.address, &d.class_hash, &d.constructor_calldata, &d.salt)
        .await
    {
        Ok(b) => b,
        Err(e) => fail!(-32004, e.to_string()),
    };
    // Fit the bounds to the account's STRK balance (#61): it pays its own deploy.
    let bounds = match wallet_rpc::fit_bounds_to_balance(node.as_ref(), &d.address, bounds, 0).await
    {
        Ok(b) => b,
        Err(e) => fail!(e.code(), e.message()),
    };

    let params = wallet_core::InvokeV3Params {
        nonce: wallet_core::Felt::ZERO,
        tip: 0,
        l1_gas: bounds.l1_gas,
        l2_gas: bounds.l2_gas,
        l1_data_gas: bounds.l1_data_gas,
        ..Default::default()
    };
    let signed = session
        .sign_deploy_account_for(&account, session.chain(), &params)
        .map_err(|e| e.to_string())?;

    let hash = match node
        .add_deploy_account(
            &signed.class_hash,
            &signed.constructor_calldata,
            &signed.salt,
            &signed.signature,
            &bounds,
        )
        .await
    {
        Ok(h) => h,
        Err(e) => {
            let e = wallet_rpc::fee::broadcast_error(e, &bounds);
            fail!(e.code(), e.message())
        }
    };

    let tx = format!("0x{:x}", hash);
    log_ui_action(
        &state,
        "ui_deployAccount",
        &network,
        "ok",
        None,
        Some(format!(
            "{{\"transaction_hash\":\"{tx}\",\"address\":\"{}\"}}",
            account.address
        )),
    )
    .await;
    Ok(serde_json::json!({ "transaction_hash": tx }))
}

/// Reveal the wallet's recovery phrase, after re-authenticating.
///
/// **IPC only.** The loopback JSON-RPC service has no equivalent and must never
/// get one — it is reachable by any local process, including the AI agents the
/// wallet exists to serve, and its contract is that it never returns key
/// material. `wallet_rpc::reveal_mnemonic` carries the full rationale, and
/// `the_service_exposes_no_way_to_reveal_the_seed` guards it.
///
/// Re-authentication is cryptographic rather than a comparison: the on-disk
/// vault is decrypted with the passphrase supplied *now*, so a wrong one fails
/// at the AEAD tag. Being unlocked is deliberately not sufficient — the app
/// stays unlocked for a whole session, and that should not be the same thing as
/// consenting to show the seed.
///
/// The phrase is returned to the app's own window and nowhere else. The request
/// is logged; the phrase never is.
#[tauri::command]
async fn reveal_seed(state: State<'_, DesktopState>, passphrase: String) -> Result<String, String> {
    // Wiped when this command returns. (Tauri deserialized it from the IPC
    // message, so earlier copies exist outside our control.)
    let passphrase = Zeroizing::new(passphrase);
    let network = chain_name(state.server.session.lock().await.chain()).to_string();

    // Read into a local so the std guard is dropped before any `.await`.
    let blocked = state
        .passphrase_backoff
        .lock()
        .unwrap()
        .check(std::time::Instant::now());
    if let Err(wait) = blocked {
        let msg = format!(
            "too many wrong passphrases — try again in {}s",
            wait.as_secs().max(1)
        );
        log_ui_action(
            &state,
            "ui_revealSeed",
            &network,
            &format!("error: {msg}"),
            Some(114),
            None,
        )
        .await;
        return Err(msg);
    }

    let vault = match state.vault_store.load() {
        Ok(Some(v)) => v,
        Ok(None) => {
            let msg = "no vault on disk".to_string();
            log_ui_action(
                &state,
                "ui_revealSeed",
                &network,
                &format!("error: {msg}"),
                Some(163),
                None,
            )
            .await;
            return Err(msg);
        }
        Err(e) => {
            let msg = e.to_string();
            log_ui_action(
                &state,
                "ui_revealSeed",
                &network,
                &format!("error: {msg}"),
                Some(163),
                None,
            )
            .await;
            return Err(msg);
        }
    };

    // Refused from the lock screen, and otherwise re-authenticated against the
    // vault — see `wallet_rpc::reveal_for_session`.
    let revealed = {
        let session = state.server.session.lock().await;
        wallet_rpc::reveal_for_session(&session, &vault, &passphrase)
    };
    match revealed {
        Ok(phrase) => {
            state.passphrase_backoff.lock().unwrap().record_success();
            // Logged as an event only. `result_json` stays None — the phrase must
            // never reach the request log, which the Activity tab renders.
            log_ui_action(&state, "ui_revealSeed", &network, "ok", None, None).await;
            // The IPC reply needs a plain String; the Zeroizing original is wiped
            // here, but Tauri's serialized copy is not. That is the limit of
            // returning a secret over IPC at all.
            Ok(phrase.to_string())
        }
        Err(e) => {
            let code = if matches!(e, wallet_rpc::WalletRpcError::Locked) {
                -32001
            } else {
                114
            };
            if code == 114 {
                state
                    .passphrase_backoff
                    .lock()
                    .unwrap()
                    .record_failure(std::time::Instant::now());
            }
            let msg = if code == -32001 {
                "unlock the wallet first".to_string()
            } else {
                e.to_string()
            };
            log_ui_action(
                &state,
                "ui_revealSeed",
                &network,
                &format!("error: {msg}"),
                Some(code),
                None,
            )
            .await;
            Err(msg)
        }
    }
}

/// Paired clients with their grant status (for the Agents control panel).
#[tauri::command]
async fn list_clients(
    state: State<'_, DesktopState>,
) -> Result<Vec<wallet_rpc::ClientInfo>, String> {
    Ok(state.server.clients.lock().await.list())
}

/// Grant a client an auto-approval window of `days` (clamped to 1..=90 = 3 months).
/// While active, that client's own-account operations skip the prompt; funding
/// always still prompts.
#[tauri::command]
async fn grant_permission(
    state: State<'_, DesktopState>,
    client_id: String,
    days: u64,
) -> Result<(), String> {
    let days = days.clamp(1, 90);
    let until = wallet_rpc::now_unix_ms() + days * 24 * 60 * 60 * 1000;
    if state.server.clients.lock().await.grant(&client_id, until) {
        Ok(())
    } else {
        Err("unknown client".into())
    }
}

/// Revoke a client's auto-approval grant immediately.
#[tauri::command]
async fn revoke_permission(
    state: State<'_, DesktopState>,
    client_id: String,
) -> Result<(), String> {
    if state.server.clients.lock().await.revoke_grant(&client_id) {
        Ok(())
    } else {
        Err("unknown client".into())
    }
}

/// The most recent request-log entries (newest first).
#[tauri::command]
async fn recent_log(state: State<'_, DesktopState>, limit: usize) -> Result<Vec<LogEntry>, String> {
    Ok(state.server.log.lock().await.recent(limit))
}

/// Answer a pending approval prompt. Sync (no await) — just resolves the oneshot
/// the service is blocked on.
#[tauri::command]
fn respond_approval(
    app: AppHandle,
    state: State<'_, DesktopState>,
    id: u64,
    approved: bool,
) -> Result<(), String> {
    let (tx, remaining) = {
        let mut g = state.pending.lock().unwrap();
        (g.remove(&id), g.len())
    };
    match tx {
        Some(tx) => {
            let _ = tx.send(if approved {
                Decision::Approve
            } else {
                Decision::Reject
            });
            refresh_tray(&app, remaining);
            Ok(())
        }
        None => Err("no pending approval with that id (it may have timed out)".into()),
    }
}

// ---------------------------------------------------------------------------
// IPC commands — on-device proving (Proving panel)
//
// The prover holds no key material; it proves an already-signed payload. Its
// per-network settings carry a remote-prover API key, so — like the wallet's
// settings — they are reachable over trusted IPC only, never the loopback
// service. Agents prove via `companion_prove` on the loopback service instead.
// ---------------------------------------------------------------------------

/// Prover backend kind + readiness, for the Proving panel header.
#[tauri::command]
async fn prover_status(state: State<'_, DesktopState>) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "prover": state.prover.prover.kind(),
        "ready": state.prover.prover.ready(),
        "version": env!("CARGO_PKG_VERSION"),
        // Proving is reachable to paired agents via companion_prove on the
        // loopback service (no separate open port).
        "service_url": state.service_url,
    }))
}

/// Recent proof activity (live jobs + recent terminal states), newest first.
#[tauri::command]
async fn proof_activity(state: State<'_, DesktopState>) -> Result<Vec<Activity>, String> {
    Ok(state.prover.jobs.recent_activity().await)
}

/// Current per-network prover settings (backend + remote-prover URL/keys). The
/// `rpc_url` fields are mirrored from the wallet's RPC settings (shared nodes),
/// not edited here. Trusted IPC only — these carry secrets and are never exposed
/// over the loopback service.
#[tauri::command]
async fn get_prover_settings(state: State<'_, DesktopState>) -> Result<ProverSettings, String> {
    let mut s = state.prover.settings.get().await;
    // The testnet screener key is write-only: the UI gets a placeholder.
    for net in [&mut s.testnet, &mut s.mainnet] {
        if !net.strk20.screener_key.is_empty() {
            net.strk20.screener_key = SCREENER_KEY_SET.into();
        }
    }
    Ok(s)
}

/// What `get_prover_settings` shows instead of a stored screener key, and what
/// `set_prover_settings` reads as "keep the stored key".
const SCREENER_KEY_SET: &str = "<stored>";

/// Replace + persist prover settings (backend + remote-prover config). RPC URLs
/// are NOT taken from the caller — proving shares the wallet's RPC nodes, so we
/// force them from the wallet config regardless of what the UI sends.
#[tauri::command]
async fn set_prover_settings(
    state: State<'_, DesktopState>,
    settings: ProverSettings,
) -> Result<(), String> {
    let mut settings = settings;
    let wallet = crate::settings::load(&state.config_path);
    settings.testnet.rpc_url = wallet.effective_rpc(ChainId::Sepolia);
    settings.mainnet.rpc_url = wallet.effective_rpc(ChainId::Mainnet);
    let current = state.prover.settings.get().await;
    if settings.testnet.strk20.screener_key == SCREENER_KEY_SET {
        settings.testnet.strk20.screener_key = current.testnet.strk20.screener_key;
    }
    if settings.mainnet.strk20.screener_key == SCREENER_KEY_SET {
        settings.mainnet.strk20.screener_key = current.mainnet.strk20.screener_key;
    }
    // Pool and URLs well-formed; a local screener key only on testnet (#57).
    wallet_rpc::strk20::screener::validate(&settings.testnet.strk20, ChainId::Sepolia)?;
    wallet_rpc::strk20::screener::validate(&settings.mainnet.strk20, ChainId::Mainnet)?;
    state
        .prover
        .settings
        .update(settings)
        .await
        .map_err(|e| e.to_string())
}

/// Settings → STRK20 "Check pool": read `pool` on `network`'s node (class hash
/// against the known privacy-pool class, version, fee, screener public key)
/// and, when a screener key is given (or `<stored>`), whether it is that
/// pool's. Returns warnings, never the key.
#[tauri::command]
async fn strk20_check_pool(
    state: State<'_, DesktopState>,
    network: String,
    pool: String,
    screener_key: Option<String>,
) -> Result<serde_json::Value, String> {
    let chain = if network == "mainnet" {
        ChainId::Mainnet
    } else {
        ChainId::Sepolia
    };
    let node = state
        .server
        .node_for(chain)
        .ok_or("set this network's RPC URL first")?;
    let pool = match pool.trim() {
        "" => wallet_rpc::strk20::pool_for(&Default::default(), chain).map_err(|e| e.message())?,
        p => {
            wallet_core::Felt::from_hex(p).map_err(|_| format!("{p} is not a hex felt address"))?
        }
    };
    let key = match screener_key.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(_) if chain == ChainId::Mainnet => {
            return Err("a local screener key is testnet-only".into())
        }
        Some(SCREENER_KEY_SET) => {
            let stored = state
                .prover
                .settings
                .get()
                .await
                .testnet
                .strk20
                .screener_key;
            wallet_rpc::strk20::screener::local_key(
                &prover::Strk20Config {
                    screener_key: stored,
                    ..Default::default()
                },
                chain,
            )
            .map_err(|e| e.message())?
        }
        Some(k) => wallet_rpc::strk20::screener::local_key(
            &prover::Strk20Config {
                screener_key: k.to_string(),
                ..Default::default()
            },
            chain,
        )
        .map_err(|e| e.message())?,
    };
    Ok(wallet_rpc::strk20::screener::pool_info(node.as_ref(), &pool, key.as_ref()).await)
}

/// Aggregate proof-storage usage (records + bytes).
#[tauri::command]
async fn storage_stats(state: State<'_, DesktopState>) -> Result<StorageStats, String> {
    Ok(state.prover.storage.stats())
}

/// Metadata for every generated proof, newest first (Activity list).
#[tauri::command]
async fn list_proofs(state: State<'_, DesktopState>) -> Result<Vec<ProofSummary>, String> {
    Ok(state.prover.storage.list())
}

/// Full record (payload + proof + metadata) for one proof — Activity detail view.
#[tauri::command]
async fn proof_detail(
    state: State<'_, DesktopState>,
    job_id: String,
) -> Result<Option<ProofRecord>, String> {
    Ok(state.prover.storage.get_record(&job_id))
}

/// Delete all stored payloads/proofs; returns how many records were removed.
#[tauri::command]
async fn clear_storage(state: State<'_, DesktopState>) -> Result<u64, String> {
    Ok(state.prover.storage.clear())
}

// ---------------------------------------------------------------------------
// Approval bridge: service prompts → menu-bar dialogs
// ---------------------------------------------------------------------------

/// Drain approval prompts from the service's `ChannelApprover`, surface each to
/// the UI as an `approval-request` event, and auto-reject after 60s (spec §8).
fn spawn_approval_bridge(
    app: AppHandle,
    mut rx: tokio::sync::mpsc::Receiver<PendingApproval>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Decision>>>>,
) {
    let next_id = Arc::new(AtomicU64::new(1));
    tauri::async_runtime::spawn(async move {
        while let Some(p) = rx.recv().await {
            let PendingApproval { request, respond } = p;
            let id = next_id.fetch_add(1, Ordering::Relaxed);
            let count = {
                let mut g = pending.lock().unwrap();
                g.insert(id, respond);
                g.len()
            };

            // Tell the UI to show the in-app approval dialog.
            let _ = app.emit(
                "approval-request",
                serde_json::json!({
                    "id": id,
                    "client_label": request.client_label,
                    "method": request.method,
                    "summary": request.summary,
                }),
            );

            // Alert the user even when the window is hidden in the tray. This is
            // posted from Rust (this async bridge is always alive) — NOT the
            // webview, whose JS is suspended while hidden, which is why a
            // signing request used to produce zero notification. Banner + sound
            // + a Dock-icon bounce (attention, not focus-stealing) + the tray
            // red dot / Dock badge (refresh_tray) make it impossible to miss.
            let _ = app
                .notification()
                .builder()
                .title(notif_title(&request.method))
                .body(&request.summary)
                .sound(notif_sound())
                .show();
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
            }
            refresh_tray(&app, count);

            // Auto-reject if the user doesn't respond within the window.
            let pending2 = pending.clone();
            let app2 = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                let remaining = {
                    let mut g = pending2.lock().unwrap();
                    let existed = g.remove(&id).map(|tx| {
                        let _ = tx.send(Decision::Reject);
                    });
                    if existed.is_some() {
                        Some(g.len())
                    } else {
                        None
                    }
                };
                if let Some(remaining) = remaining {
                    refresh_tray(&app2, remaining);
                }
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        // Closing the window hides it — the app stays in the menu bar.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .setup(|app| {
            // macOS: run as a regular app so the Bramble Companion icon shows in the Dock
            // (clicking it re-shows the window — see the Reopen handler in run()).
            // The app still lives in the menu bar via the tray; closing the
            // window only hides it.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);

            // Request OS-notification permission up front, from Rust (so it does
            // not depend on the webview being awake). The approval bridge posts a
            // banner for every signing request; without permission macOS silently
            // drops them. First launch shows the system prompt; if the user misses
            // it, they can enable "Bramble Companion" under System Settings → Notifications.
            {
                use tauri_plugin_notification::PermissionState;
                let n = app.notification();
                if !matches!(n.permission_state(), Ok(PermissionState::Granted)) {
                    let _ = n.request_permission();
                }
            }

            // Data dir + file paths (spec §10).
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("no app data dir: {e}"))?;
            // Carry the data over from the directory an earlier bundle identifier
            // used. Refuse to start rather than open an empty wallet beside it.
            if let Some(parent) = data_dir.parent() {
                use wallet_rpc::data_migration::{
                    migrate_legacy_data_dir, Migration, LEGACY_APP_IDENTIFIERS,
                };
                for id in LEGACY_APP_IDENTIFIERS {
                    let legacy = parent.join(id);
                    match migrate_legacy_data_dir(&legacy, &data_dir) {
                        Ok(Migration::Migrated { files }) => {
                            eprintln!(
                                "[desktop] copied {files} file(s) from {} (left in place)",
                                legacy.display()
                            );
                            break;
                        }
                        Ok(Migration::NotNeeded) => {}
                        Err(e) => {
                            return Err(format!(
                                "could not copy the wallet data from {} to {}: {e}. Nothing was changed in the old folder.",
                                legacy.display(),
                                data_dir.display()
                            )
                            .into())
                        }
                    }
                }
            }
            std::fs::create_dir_all(&data_dir)?;
            let vault_path = data_dir.join("vault.bin");
            let log_path = data_dir.join("requests.db");
            let port_lock = data_dir.join("port.lock");
            let config_path = data_dir.join("config.json");

            // Default network for v1.
            let chain = ChainId::Sepolia;
            let vault_store = VaultStore::new(&vault_path);

            // Approval bridge plumbing.
            let (approver, rx) = ChannelApprover::new(32);
            let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Decision>>>> =
                Arc::new(Mutex::new(HashMap::new()));

            // File-backed request log (full payloads on by default — spec §9).
            let log = RequestLog::open(&log_path, true).map_err(|e| format!("open log: {e}"))?;

            // If a prover bundle shipped with the app (staged by
            // scripts/stage-prover.sh into resources/prover), point the native
            // backend at it — so a packaged app proves with no external checkout.
            // Skipped if BRAMBLE_COMPANION_SNIP36_BIN is already set; in dev (no bundle) this
            // is a no-op and NativeProver falls back to its sibling-checkout
            // default (only consulted when the backend is "native").
            if prover::config::env_var("SNIP36_BIN").is_none() {
                if let Ok(res) = app.path().resource_dir() {
                    // Tauri's exact resource layout varies by version/config, so
                    // try both the mapped dest and the glob-preserved path.
                    for prover_dir in [res.join("prover"), res.join("resources/prover")] {
                        let bin = prover_dir.join("snip36");
                        if bin.exists() {
                            std::env::set_var(prover::config::env_name("SNIP36_BIN"), &bin);
                            std::env::set_var(prover::config::env_name("SNIP36_WORK_DIR"), &prover_dir);
                            break;
                        }
                    }
                }
            }

            // On-device proving companion. Its own data subdir (settings.json +
            // storage/), kept separate from the wallet vault/log. Holds no key
            // material — it proves already-signed payloads. The same Arc is both
            // attached to the loopback service (companion_prove*) and handed to
            // the desktop's Proving panel.
            let prover_state =
                Arc::new(build_prover_state(data_dir.join("prover"), &ProverConfig::from_env()));

            // Session starts locked; onboarding/unlock populates it.
            let session_arc = Arc::new(tokio::sync::Mutex::new(WalletSession::new_locked(chain)));
            let mut state = ServerState::with_log(session_arc, Arc::new(approver), log)
                .with_vault_store(vault_store.clone())
                .with_clients_path(data_dir.join("clients.json"));
            // Nodes (broadcast + fee estimation) come from saved settings
            // (Settings tab → config.json), one per network. Changeable at runtime
            // via set_settings — no restart. Empty URLs use Bramble's wallet gateway (#82).
            let saved = settings::load(&config_path);
            // Proving shares the wallet's RPC nodes — seed the prover's settings
            // from the wallet config at startup (kept in sync on every save).
            tauri::async_runtime::block_on(sync_prover_rpc(&prover_state, &saved));
            state = state
                .with_node(ChainId::Sepolia, saved.node_for(ChainId::Sepolia))
                .with_node(ChainId::Mainnet, saved.node_for(ChainId::Mainnet));
            // Gateway analytics headers, only if the user opted in (#82).
            wallet_rpc::gateway::set_telemetry(saved.telemetry());
            // Mainnet stays off until the user turns it on in Settings (#79).
            state = state.with_mainnet_enabled(saved.mainnet_enabled);
            // Expose proving over the loopback service (companion_prove*).
            state = state.with_prover(prover_state.clone());
            let server = Arc::new(state);

            // Start the loopback service (binds 127.0.0.1, writes port.lock).
            let (addr, _handle) = tauri::async_runtime::block_on(bind_loopback(
                server.clone(),
                Some(port_lock.as_path()),
            ))
            .map_err(|e| format!("bind service: {e}"))?;
            let service_url = format!("http://{addr}");

            // Surface approval prompts as menu-bar dialogs.
            spawn_approval_bridge(app.handle().clone(), rx, pending.clone());

            // Auto-lock after inactivity (spec §5.3). Activity = an RPC request or
            // an unlock; the UI's status polling doesn't count. Timeout from
            // Settings (auto_lock_minutes; 0 = never). A busy agent under a grant
            // keeps the session unlocked; set 0 for fully-unattended agents.
            {
                let lock_server = server.clone();
                let cfg = config_path.clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        let mins = settings::load(&cfg).auto_lock_minutes;
                        if mins == 0 {
                            continue;
                        }
                        let idle = wallet_rpc::now_unix_ms()
                            .saturating_sub(lock_server.last_activity_ms());
                        if idle >= mins * 60 * 1000 {
                            let mut s = lock_server.session.lock().await;
                            if !s.is_locked() {
                                s.lock();
                            }
                        }
                    }
                });
            }

            app.manage(DesktopState {
                server,
                vault_store,
                config_path,
                chain,
                service_url,
                pending,
                onboarding: Mutex::new(None),
                prover: prover_state,
                passphrase_backoff: Mutex::new(Default::default()),
            });

            // Menu-bar tray.
            let open = MenuItemBuilder::with_id("open", format!("Open {PRODUCT_NAME}")).build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = MenuBuilder::new(app).items(&[&open, &quit]).build()?;
            let mut tray = TrayIconBuilder::with_id(TRAY_ID)
                .tooltip(format!("{PRODUCT_NAME} — Starknet wallet companion"))
                .menu(&menu);
            if let Some(icon) = tray_image(false) {
                tray = tray.icon(icon).icon_as_template(true);
            }
            let tray = tray
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "quit" => app.exit(0),
                    "open" => show_main(app),
                    _ => {}
                })
                .build(app)?;
            app.manage(tray);

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            generate,
            import,
            finalize_setup,
            unlock,
            archive_unsupported_vault,
            lock,
            set_network,
            get_settings,
            set_settings,
            list_accounts,
            add_user_account,
            balance,
            deploy_status,
            deploy_account,
            list_clients,
            grant_permission,
            revoke_permission,
            recent_log,
            respond_approval,
            reveal_seed,
            prover_status,
            proof_activity,
            get_prover_settings,
            set_prover_settings,
            storage_stats,
            list_proofs,
            proof_detail,
            clear_storage,
            strk20_balances,
            strk20_register,
            strk20_invoke,
            strk20_prepare,
            strk20_check_pool
        ])
        .build(tauri::generate_context!())
        .expect("error while building the desktop app")
        .run(|_app, _event| {
            // Clicking the Dock icon while the window is hidden re-shows it.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                show_main(_app);
            }
        });
}
