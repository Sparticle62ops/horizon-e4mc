//! 1:1 of Config.java: the e4mc config, same fields and defaults as the
//! original's e4mc.toml. Stored as JSON at <config dir>/e4mc/config.json; the
//! four boolean fields also register as settings and overlay onto the file
//! values (the settings API only takes toggles and ranges, so the URL, host,
//! port and target strings stay file-held, like the original).

use serde::{Deserialize, Serialize};

fn d_true() -> bool {
    true
}

fn d_false() -> bool {
    false
}
fn d_broker_url() -> String {
    "https://broker.e4mc.link/getBestRelay".into()
}
fn d_relay_host() -> String {
    "test.e4mc.link".into()
}
fn d_relay_port() -> u16 {
    25575
}
fn d_local_target() -> String {
    "127.0.0.1:25565".into()
}
fn d_dialtone_relay_map() -> String {
    "https://e4mc.link/api/getRelayMap".into()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Config {
    /// Whether to hide the domain on chat and only allow copying.
    #[serde(default)]
    pub hide_domain_in_chat: bool,
    /// Whether to ask the broker for the best relay or use a hard-coded one.
    #[serde(default = "d_true")]
    pub use_broker: bool,
    #[serde(default = "d_broker_url")]
    pub broker_url: String,
    #[serde(default = "d_relay_host")]
    pub relay_host: String,
    #[serde(default = "d_relay_port")]
    pub relay_port: u16,
    /// Whether to enable sharing hosted worlds with e4mc.
    #[serde(default = "d_false")]
    pub host_enabled: bool,
    /// Whether to use whitelists on LAN worlds.
    #[serde(default)]
    pub use_whitelist: bool,
    /// Where a joining player's tunneled connection lands: the hosted world's
    /// local listener.
    #[serde(default = "d_local_target")]
    pub local_target: String,
    /// Dialtone (Iroh peer-to-peer) transport config, carried for the original
    /// but unused while the dialtone transport is unported.
    #[serde(default)]
    pub dialtone_host_enabled: bool,
    #[serde(default = "d_dialtone_relay_map")]
    pub dialtone_relay_map: String,
    #[serde(default = "d_true")]
    pub dialtone_sanitize_ticket: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hide_domain_in_chat: false,
            use_broker: true,
            broker_url: d_broker_url(),
            relay_host: d_relay_host(),
            relay_port: d_relay_port(),
            host_enabled: false,
            use_whitelist: false,
            local_target: d_local_target(),
            dialtone_host_enabled: false,
            dialtone_relay_map: d_dialtone_relay_map(),
            dialtone_sanitize_ticket: true,
        }
    }
}

impl Config {
    pub fn load(config_dir: &std::path::Path) -> Config {
        std::fs::read(config_dir.join("e4mc").join("config.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, config_dir: &std::path::Path) {
        let dir = config_dir.join("e4mc");
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(json) = serde_json::to_vec_pretty(self) {
                let _ = std::fs::write(dir.join("config.json"), json);
            }
        }
    }
}
