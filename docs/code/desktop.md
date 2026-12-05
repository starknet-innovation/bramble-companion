# `desktop` — Reference (Tauri app shell)

The macOS menu-bar app that hosts the wallet. It starts the loopback JSON-RPC
service, surfaces the service's approval prompts as menu-bar confirmation
dialogs, and gives the user a UI for onboarding, unlock, accounts, and the
request log.

- **Stack:** Tauri 2 + React 18 + TypeScript + Vite (mirrors `../dinner`).
- **Source:** `desktop/` (frontend) and `desktop/src-tauri/` (Rust shell).
- **Design rationale:** spec §3 (architecture), §8 (confirmation UX).

> ⚠️ **Verification boundary.** Unlike the headless crates, the GUI is **not**
> covered by automated tests. What's verified: the Rust shell **compiles**
> (`cargo build`), the frontend **type-checks + builds** (`tsc && vite build`),
> and clippy is clean. What's **not** verified by us: that the tray appears, the
> window shows, and the onboarding/unlock/approval flows behave at runtime —
> those require **running the app** on a machine with a display (see
> [`/verify`](../../README.md) / "run the app"). Treat this layer as
> *built, not yet run-verified*.

## Layout

```
desktop/
├── package.json, vite.config.ts, tsconfig*.json, index.html
├── app-icon.png              # source icon (icons/ generated from it via `tauri icon`)
├── src/                      # React frontend
│   ├── main.tsx, App.tsx, api.ts, styles.css
│   └── components/{Onboarding,Unlock,Accounts,ActivityLog,Agents,Connect,Settings,ApprovalDialog}.tsx
└── src-tauri/                # Rust shell (own crate, excluded from root workspace)
    ├── Cargo.toml, build.rs, tauri.conf.json
    ├── capabilities/default.json
    ├── icons/                # generated
    └── src/{main.rs, lib.rs, settings.rs}
```

## Rust shell (`src-tauri/src/lib.rs`)

Reuses `wallet-core` + `wallet-rpc` by path. On `setup`:

1. macOS `Regular` activation policy — the Bramble Companion icon shows in the Dock; a
   `RunEvent::Reopen` handler re-shows the window when the Dock icon is clicked.
2. Resolve the data dir, copying a strkd data dir across on the first launch
   ([Upgrading from strkd](#upgrading-from-strkd)); open the file-backed
   `RequestLog` and `VaultStore` (`vault.bin`, `requests.db`, `port.lock` — spec §10).
3. Build a `ServerState` with a `ChannelApprover` + file log + vault store, a
   **locked** session (onboarding/unlock fills it).
4. Start the loopback service (`bind_loopback` → binds `127.0.0.1`, writes
   `port.lock`).
5. Spawn the **approval bridge** (below).
6. Build the tray (Open / Quit); closing the window hides it.

### Approval bridge

The defining menu-bar feature. `wallet-rpc`'s `ChannelApprover` yields
`PendingApproval`s (each carries only public info + a `oneshot` responder). The
bridge task drains them, assigns an id, stores the responder in a shared map,
and emits an `approval-request` event to the frontend. The frontend shows
`ApprovalDialog` and calls `respond_approval(id, approved)`, which resolves the
`oneshot` the service is blocked on. Unanswered prompts **auto-reject after 60s**
(spec §8). Key material never enters the prompt.

**Non-invasive notification (no focus stealing):** on a new request the bridge
does **not** raise the window. It emits the event and updates three pending
indicators via `refresh_tray` (cleared on response/timeout): the **tray icon**
gets a dot overlay + "N pending" tooltip, and the **Dock tile** gets a
**badge count** (`WebviewWindow::set_badge_count`, macOS — needs the `Regular`
activation policy so a Dock tile exists). The frontend (`notify.ts`) also posts a
menu-bar **notification with Approve / Deny buttons**
(`@tauri-apps/plugin-notification`: `registerActionTypes` + `onAction` →
`respond_approval` on the front-of-queue request).

Indicator reliability, in order: the in-app **`ApprovalDialog`** is the
ground-truth prompt; the **Dock badge** + **tray dot** always reflect pending
count; the **OS notification** is best-effort — it needs notification permission
(System Settings → Notifications → Bramble Companion) and is most reliable from the
**installed, bundled app**, not `tauri dev`. All of this is **GUI, not
run-verified**.

> **No indicator at all is usually correct, not a bug.** A prompt (and therefore
> every indicator) only fires when an operation actually needs approval. Two
> recent features legitimately suppress it: (1) if the wallet has **auto-locked**,
> incoming requests are rejected with `-32001 LOCKED` *before* prompting; (2) if
> the caller holds an **active grant**, its own-account ops **auto-approve** with
> no prompt (funding still prompts). Either way the **Activity tab** records what
> happened (`error -32001` vs `approved`) — that's the place to diagnose "why
> didn't I get prompted?".

**Auto-lock.** A background task locks the wallet after `auto_lock_minutes` of
inactivity (Settings; default 15, **0 = never**). "Activity" is any RPC request
or an unlock (`ServerState::touch_activity`), so a busy granted agent keeps the
session alive while a truly idle wallet locks; the desktop's own status-polling
doesn't count. For fully-unattended agents, set 0.

### Icons

The app, Dock and window icons derive from `app-icon.png`, a 1024 px render of
the Bramble mark (`docs/chrome-web-store/assets/icon.svg` in
starknet-innovation/bramble); re-run `npm run tauri icon app-icon.png` after
changing it. The **tray** uses its own `icons/tray.png`: the same bird in black on
transparent, rendered from `tray-icon.svg` (`npm run tauri icon tray-icon.svg --
--png 64 -o <dir>`, then copy `64x64.png`). It is a macOS **template image**, so
the system tints it for a light or dark menu bar. The pending **dot** is overlaid
on it **at runtime** (via the `image` crate → `Image::new_owned`) in the empty
top-left corner: one colour, as a template requires. Needs tauri's `image-png`
feature.

### IPC commands

| Command | Purpose |
|---|---|
| `status` | locked / needs_onboarding / network / version / service_url / account count / mainnet_enabled |
| `generate(word_count)` | generate + stage a mnemonic, return it for one-time backup |
| `import(phrase)` | validate + stage an existing mnemonic |
| `finalize_setup(passphrase)` | encrypt staged mnemonic → write vault → unlock |
| `unlock(passphrase)` / `lock` | open/close the vault |
| `set_network(network)` | switch the active network (`"mainnet"`/`"testnet"`) — drives deploy/fund/sign + deploy-status; refuses mainnet while it is off |
| `get_settings` / `set_settings` | read/write RPC URLs (empty = Bramble's wallet gateway, #82), `auto_lock_minutes` and `mainnet_enabled` (`config.json`); `set_settings` rebuilds the node at runtime and applies the mainnet switch (turning it off moves a mainnet default back to Sepolia) |
| `list_clients` / `grant_permission(days)` / `revoke_permission` | Agents-tab permission control |
| `list_accounts` | registry accounts (empty while locked) |
| `add_user_account(label)` | derive next user account, persist (rollback on failure); **logged** to Activity |
| `balance(address)` | STRK balance in fri (string; `null` if no node) — works for undeployed accounts |
| `deploy_status(address)` | `Some(true/false)` if a node is set, else `None` |
| `deploy_account(address)` | already-deployed pre-check → estimate → sign DEPLOY_ACCOUNT → broadcast (needs node + a funded account); **logged** to Activity |
| `recent_log(limit)` | recent request-log entries |
| `list_clients` | paired clients + grant status |
| `grant_permission(client_id, days)` | grant auto-approval (clamped 1–90 days) |
| `revoke_permission(client_id)` | revoke a grant immediately |
| `respond_approval(id, approved)` | resolve a pending approval prompt |
| `get_prover_settings` / `set_prover_settings` | prover + STRK20 settings (`settings.json`, `0600`); a stored testnet screener key reads back as `<stored>` and is kept when `<stored>` is sent back; `set_prover_settings` validates the STRK20 fields and refuses a mainnet screener key |
| `strk20_check_pool(network, pool, screener_key?)` | Settings → STRK20 "Check pool": class hash vs the known pool class, version, fee, screener public key, whether the screener key matches; warnings only, never the key |

## Frontend (`src/`)

`api.ts` wraps the IPC commands (`invoke`) and the `approval-request` event
listener. `App.tsx` routes by `status`: **onboarding** (no vault) → **unlock**
(locked) → **main** (Accounts / Activity / Agents / Connect / Settings tabs),
with a global `ApprovalDialog` shown whenever a prompt is queued. The **Agents**
tab (`Agents.tsx`) lists paired clients and grants/revokes a **time-bounded
auto-approval** window (1/2/3 months) per agent — while active, that agent's
own-account ops skip the prompt (funding still prompts). Shows remaining time;
revocable. A `useZoom` hook wires
**⌘/Ctrl +, −, 0** to scale the whole UI (persisted in `localStorage`); the base
font is 14px. The Accounts tab has **Testnet / Mainnet subtabs** that switch the
active network (`set_network`) — accounts (keys/addresses) are identical on both
networks (krusty's OZ class hash matches across them), so the same list shows
under each subtab; what changes is **deployment status** and where operations
run. The **default network is Sepolia (testnet)** (`ChainId::Sepolia`, hardcoded
at startup; not persisted across restarts yet). Each row shows its **STRK
balance** (when a node is configured) and a **copy-address** button, and — for
accounts the node reports **undeployed** on the active network — a **Deploy**
button (estimate → sign DEPLOY_ACCOUNT → broadcast; needs a node + a funded
account). Deploy UX guards against the common foot-guns: clicking **Deploy on a
zero-balance account wiggles** the button and explains (it pays its own fee)
rather than failing on-chain; after a successful broadcast the button stays in a
**"Deploying…" pending** state and **polls** until the node confirms deployment,
so it never reverts to "Deploy" and lets you submit a second nonce-conflicting tx
(the already-deployed pre-check in `deploy_account` is the backstop). Node-derived
data (balance + deployment status) refreshes **every ~10 s** (and on network
switch / after deploy); each fetch hits the node fresh at the `latest` block.

The **Connect** tab (`Connect.tsx`) shows the local endpoint and a
**copy-paste prompt** for the user to hand their agent — it points the agent at
`GET <url>/` for full usage (which the service serves from `wallet-rpc`'s
`usage.rs`). Mirrors the equivalent feature in `../dinner`.

The **Settings** tab (`Settings.tsx` + `settings.rs`) is the control panel for
the Starknet RPC endpoints (per network) that power broadcasting + fee
estimation. They persist to `config.json` and `set_settings` rebuilds the node
**at runtime via `ServerState::set_node`** — no restart. The URLs are IPC-only
(they may embed an API key) and never exposed over the wallet's HTTP service.
Since #82 the URL fields sit under an **Advanced** disclosure and an empty one
means Bramble's wallet gateway (`wallet.nodes.starknet.org/rpc/{network}/v0_10`):
`Settings::effective_rpc` resolves it, for the wallet node and, mirrored by
`sync_prover_rpc`, for proving. Every network therefore always has a node.
A **Share usage metrics** checkbox (`telemetry_enabled`, off by default) turns on
the gateway's analytics headers (see `docs/code/wallet-rpc.md`); `set_settings`
creates `installation_id` on the first opt-in and never takes it from the UI.

Its **Private balances (STRK20)** section edits each network's pool (empty =
canonical; a set pool shows a warning that every STRK20 call uses it), deposit
prover URL, Starkscan/AVNU keys and paymaster URL (these four under an
**Advanced** disclosure; empty = the gateway where it serves) and, on Sepolia only, a test
pool's screener key (password field, write-only, with a warning never to enter
a real screener's key). **Check pool** runs `strk20_check_pool`.

## Build / run

Two modes:

```bash
cd desktop
npm install

# Dev (hot reload). Runs Vite + the app as child processes; Ctrl-C can leave
# them around, so this is for active development, not daily use.
npm run tauri dev

# Build + install (recommended for actual use). Produces a real bundle:
npm run tauri build
#   → src-tauri/target/release/bundle/macos/Bramble Companion.app   (drag to /Applications)
#   → src-tauri/target/release/bundle/dmg/Bramble Companion_<ver>_<arch>.dmg
```

The DMG window shows `src-tauri/dmg/background.png`: the drag-to-Applications hint and
the experimental warning (#83). The image is generated by `src-tauri/dmg/make-background.py`;
change the wording there, in step with `EXPERIMENTAL_NOTICE` in `src/brand.ts`, and rerun it.

Launch the installed `Bramble Companion.app` like any app — its icon shows in the Dock and
it also lives in the menu bar (the tray); closing the window only hides it, and
clicking the Dock icon re-shows it (`Regular` activation policy + `Reopen`
handler). **Quit via the tray → Quit** (`app.exit(0)`), which
shuts down cleanly and releases the loopback port. The bound port is ephemeral
and `port.lock` is rewritten on each launch, so a stale lock self-heals; there's
no lingering-port problem the way an un-reaped `tauri dev` child can cause.

`npm run build` (tsc + vite) type-checks the frontend and produces `dist/`,
which the Rust `cargo build` needs (`generate_context!` reads `frontendDist`).
Icons are generated from `app-icon.png` via `npm run tauri icon app-icon.png`.

## Known gaps / follow-ups

- **Not run-verified** (see boundary above) — needs a human to launch and click
  through. This is the natural place to use the `/verify` or run-the-app flow.
- Default network is **Sepolia**, hardcoded; network switching is Phase 2.
- The app-icon is a generated placeholder, not final art.
- BIP-39 passphrase (distinct from the vault passphrase) is not surfaced in
  onboarding yet.
- No `companion_unlock` over RPC — unlock is UI-only (by design for now).

## Recovery-phrase reveal

Settings → **Show recovery phrase** reveals the wallet's mnemonic, gated on a fresh passphrase
check. `reveal_seed` is an **IPC command only**; the loopback service has no equivalent and must
never get one (see `wallet_rpc::reveal_mnemonic`, and the guard test
`the_service_exposes_no_way_to_reveal_the_seed`).

Re-authentication is cryptographic rather than a comparison: the command decrypts the on-disk vault
with the passphrase supplied at that moment, so a wrong one fails at the AES-GCM tag. It
deliberately does not read the mnemonic from the unlocked session — the app stays unlocked for a
whole session, and that must not be the same thing as consenting to show the seed. Reveal is also
refused while locked, and after 3 wrong passphrases each further attempt waits 5 s, doubling up to
5 min (`wallet_rpc::PassphraseBackoff`); a right one resets it. Unlock shares the same limiter.

The request log records the event (`ui_revealSeed`) and never the phrase. The UI keeps it blurred
until clicked, clears on hide, on leaving the tab, and after two minutes, and offers no copy
button — the system clipboard is readable by every other process on the machine, including the
agents this wallet serves.

Per-account private keys are **not** revealed. See spec §6.5.

## Design tokens

`src/styles.css` carries bramble's design system, ported from
`packages/presentation/ui-kit/src/theme/`: the `SPACE` / `RADIUS` / `FONT` /
`TYPE` / `WEIGHT` / `TRACKING` / `MOTION` / `CONTROL` scales as CSS custom
properties, plus both skins — `midnight` (the default, as in bramble) and
`daylight`, opt-in via `data-theme="light"` on `<html>`.

The system is deliberately **achromatic**: hierarchy comes from contrast,
weight, space and motion, with colour reserved for positive / danger / degraded
semantics. Do not reintroduce a brand hue for emphasis — avoiding one is the
point of bramble's language. The accent is near-white in midnight and near-black
in daylight, so ink on an accent surface must come from `--bramble-accent-text`,
never a literal.

The legacy `--bg` / `--panel` / `--line` / `--text` / `--muted` / `--accent` /
`--ok` / `--err` variables are kept as aliases onto skin tokens, so existing
rules keep working and a skin swap moves everything at once.

The button vocabulary mirrors bramble's `controls.ts`: variants `primary` /
`secondary` / `ghost`, a `small` size, and `danger` as a **tone** that combines
with a variant rather than a fourth variant. The base `button` rule *is* the
secondary treatment, so a button without a variant class is still on-system.
The templates themselves cannot be shared — bramble renders escaped HTML
strings, this is React — so this is the same contract reimplemented.

Reduced motion is honoured by zeroing the duration tokens, and by switching off
keyframe animations (the deploy wiggle) that don't read them.

See [issues #18 and #19](https://github.com/starknet-innovation/bramble-companion/issues/18)
and [`bramble-convergence.md`](../project/bramble-convergence.md) §5.5.

## Mainnet is off by default

Since #79, the wallet refuses every mainnet request until the user turns on
**Settings → Mainnet → Allow mainnet** (`mainnet_enabled` in `config.json`). The
check sits in the service (`ServerState::check_chain_allowed`, applied when a
request's chain is resolved), so it covers paired agents and this app alike:
signing, typed data with an `SN_MAIN` domain, broadcast, fee estimation, funding,
deploys, STRK20, and switching the default network to mainnet. The refusal is
`-32006` with a message that says mainnet is off.

A `config.json` written before the switch existed has no `mainnet_enabled`, so
mainnet is **off after upgrading** even if a mainnet RPC URL is set. The URL is
kept; the user turns mainnet back on in Settings, after the warning shown there.

`companion_prove` (proving an already-signed payload, no keys involved) is not
gated.

## Upgrading from strkd

The data directory is named after the bundle identifier, which changed from
`org.starknet.strkd` to `org.starknet.bramble-companion` in 0.5.0. On macOS that
is `~/Library/Application Support/<identifier>/`.

On its first launch, Bramble Companion copies the old directory to the new one
(`wallet_rpc::data_migration::migrate_legacy_data_dir`):

- **When.** Only if the new directory is missing or empty and the old one holds
  a `vault.bin`. A new directory that already holds anything is never touched.
- **What.** Every regular file and directory: the vault and its backups,
  `clients.json` (pairings and grants), `config.json`, `requests.db`,
  `cli-token.json`, the `prover/` data, and `port.lock`. Carrying `port.lock`
  keeps the service on the same port, so a paired client's saved URL still works.
  Symlinks are skipped. A `migrated-from.txt` file records the source path.
- **How.** The copy is built in `<new>.migrating` and renamed into place, so the
  new directory is either absent or complete. A leftover staging directory from an
  interrupted run is discarded and rebuilt.
- **The old directory is left as it was.** It is the backup. Delete it by hand
  once the new app has been checked; until then a strkd build can still open it,
  and the two copies then drift apart.
- **On failure the app does not start.** Starting with an empty directory would
  show onboarding to someone who already has a wallet.

Quit strkd before the first launch: a request log copied while strkd is writing
to it may not open, and the old app would also be holding the port.

Other things that change with the name:

- macOS treats the app as new, so it asks for notification permission again, and
  `strkd.app` stays in `/Applications` until deleted.
- The CLI binary is `bramble-companion`. It reads the old data directory when the
  new one does not exist, so it still works against a strkd app that has not been
  upgraded. A `strkd` binary keeps looking in the old directory only.
- `STRKD_*` environment variables are still read ([`prover.md`](./prover.md)).
- Two strings keep the old name on purpose, because they are part of a format:
  the STRK20 owner key tag `strkd.strk20.owner.v1` and the SNIP-12 domain
  `strkd.Strk20Plan` ([`strk20.md`](./strk20.md)).
