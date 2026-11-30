//! App settings persisted to `config.json` (spec §10).
//!
//! Currently just the per-network Starknet RPC URLs that power the node client
//! (broadcast + fee estimation). Empty means Bramble's wallet gateway (#82). These are managed only in the desktop app
//! (the "control panel"), are IPC-only, and are never exposed over the wallet's
//! HTTP service — an RPC URL may embed an API key.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wallet_core::ChainId;
use wallet_rpc::{HttpStarknetRpc, StarknetRpc};

fn default_auto_lock_minutes() -> u64 {
    15
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub sepolia_rpc: String,
    #[serde(default)]
    pub mainnet_rpc: String,
    /// Auto-lock the wallet after this many minutes of inactivity. 0 = never.
    #[serde(default = "default_auto_lock_minutes")]
    pub auto_lock_minutes: u64,
    /// Allow mainnet operations (#79). Off by default, including for a
    /// `config.json` written before this field existed: the crypto path is
    /// unaudited, so a mainnet RPC URL alone no longer enables mainnet.
    #[serde(default)]
    pub mainnet_enabled: bool,
    /// Send the gateway's analytics headers to Bramble's wallet gateway only
    /// (#82). Off by default; the user opts in.
    #[serde(default)]
    pub telemetry_enabled: bool,
    /// Random UUIDv4 sent as the installation ID while telemetry is on.
    /// Created the first time the user opts in and kept across upgrades and
    /// later opt-outs. Non-secret; the UI can't set it.
    #[serde(default)]
    pub installation_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            sepolia_rpc: String::new(),
            mainnet_rpc: String::new(),
            auto_lock_minutes: default_auto_lock_minutes(),
            mainnet_enabled: false,
            telemetry_enabled: false,
            installation_id: String::new(),
        }
    }
}

impl Settings {
    /// The RPC URL the user set for a network ("" if unset).
    pub fn rpc_for(&self, chain: ChainId) -> &str {
        match chain {
            ChainId::Sepolia => &self.sepolia_rpc,
            ChainId::Mainnet => &self.mainnet_rpc,
        }
    }

    /// The RPC URL in use for a network: the user's, else Bramble's wallet
    /// gateway (#82). Shared by the wallet node and proving.
    pub fn effective_rpc(&self, chain: ChainId) -> String {
        match self.rpc_for(chain).trim() {
            "" => wallet_rpc::gateway::rpc_url(chain).to_string(),
            url => url.to_string(),
        }
    }

    /// Build the node client for `chain` (always: the gateway is the default).
    pub fn node_for(&self, chain: ChainId) -> Arc<dyn StarknetRpc> {
        Arc::new(HttpStarknetRpc::new(self.effective_rpc(chain)))
    }

    /// The telemetry the gateway client should send: `Some` only while the
    /// user has opted in and an installation ID exists.
    pub fn telemetry(&self) -> Option<wallet_rpc::gateway::Telemetry> {
        (self.telemetry_enabled && wallet_rpc::gateway::is_uuid_v4(&self.installation_id)).then(
            || wallet_rpc::gateway::Telemetry {
                installation_id: self.installation_id.clone(),
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                release_channel: if cfg!(debug_assertions) {
                    "development"
                } else {
                    "production"
                },
            },
        )
    }

    /// Light validation: URLs must be http(s) or empty (empty = the gateway).
    pub fn validate(&self) -> Result<(), String> {
        for (name, url) in [
            ("sepolia_rpc", &self.sepolia_rpc),
            ("mainnet_rpc", &self.mainnet_rpc),
        ] {
            let u = url.trim();
            if !(u.is_empty() || u.starts_with("http://") || u.starts_with("https://")) {
                return Err(format!("{name} must be an http(s) URL or empty"));
            }
        }
        Ok(())
    }
}

/// Load settings from `config.json` (defaults if missing/unreadable).
pub fn load(path: &Path) -> Settings {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

/// Persist settings to `config.json` (pretty JSON, `0600` on unix).
pub fn save(path: &Path, settings: &Settings) -> std::io::Result<()> {
    let json =
        serde_json::to_string_pretty(settings).map_err(|e| std::io::Error::other(e.to_string()))?;
    std::fs::write(path, json.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_is_off_by_default_and_needs_an_installation_id() {
        let mut s: Settings = serde_json::from_str("{}").unwrap();
        assert!(!s.telemetry_enabled && s.telemetry().is_none());
        s.telemetry_enabled = true;
        assert!(s.telemetry().is_none(), "no installation id yet");
        s.installation_id = wallet_rpc::gateway::new_installation_id().unwrap();
        let t = s.telemetry().unwrap();
        assert_eq!(t.installation_id, s.installation_id);
        assert_eq!(t.app_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn rpc_defaults_to_the_gateway_and_a_user_url_overrides_it() {
        let mut s = Settings::default();
        assert_eq!(
            s.effective_rpc(ChainId::Sepolia),
            "https://wallet.nodes.starknet.org/rpc/sepolia/v0_10"
        );
        assert_eq!(
            s.effective_rpc(ChainId::Mainnet),
            "https://wallet.nodes.starknet.org/rpc/mainnet/v0_10"
        );
        s.sepolia_rpc = " https://node.example/rpc ".into();
        assert_eq!(
            s.effective_rpc(ChainId::Sepolia),
            "https://node.example/rpc"
        );
    }

    #[test]
    fn mainnet_is_off_for_a_config_written_before_the_switch() {
        // A 0.5.0 config.json with a mainnet RPC URL and no `mainnet_enabled`.
        let old = r#"{ "sepolia_rpc": "", "mainnet_rpc": "https://mainnet.example", "auto_lock_minutes": 15 }"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert!(!s.mainnet_enabled);
        assert_eq!(s.mainnet_rpc, "https://mainnet.example");
        assert!(!Settings::default().mainnet_enabled);
    }
}
