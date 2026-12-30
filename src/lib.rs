//! Exact 1:1 Rust translation of e4mc by vgskye
//! (github.com/vgskye/e4mc-minecraft-architectury, v1.0.0, MIT): open your
//! Horizon world to friends through the e4mc relay. The relay session is
//! `session` <- QuiclimeSession.java; the control messages and their varint
//! JSON framing are `proto` <- quiclime's src/proto.rs and the Java
//! ControlMessageCodec; the config is `config` <- Config.java; the doctor
//! report is `doctor` <- Doctor.java; the mod API wiring is here, for
//! E4mcClient.java.
//!
//! Wired on the mod API: the four Config.java toggles register as settings
//! (same defaults, the URL, host, port and target strings stay file-held),
//! the integrated server's start and stop drive the session, and /e4mc stop,
//! doctor, restart and conninfo ride the server command hooks.
//!
//! Seams (upstream behaviors the mod API does not expose yet, tracked):
//! - the in-chat domain-assigned message (click-to-copy, click-to-stop) has
//!   no surface from the session thread; the domain lands in the game log
//!   and `/e4mc` reports it until a chat-write hook covers background sends.
//! - the dialtone (Iroh peer-to-peer) transport, its sidecar ticket flow and
//!   /e4mc conninfo's dialtone diagnostics are unported; conninfo answers
//!   with a failure note.
//! - the doctor report runs synchronously in the command instead of on the
//!   original's daemon thread (feedback cannot cross hook boundaries).

pub mod config;
pub mod doctor;
pub mod proto;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub mod tests;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use mod_api::{
    ClientSetupEvent, ClientHost, Command, Flow, RegisterCommandsEvent, RegistrationContext,
    Registrar, RunModCommandEvent, ServerAboutToStartEvent, ServerHost, ServerStoppedEvent,
    SettingSpec, Text,
};

#[cfg(not(target_arch = "wasm32"))]
static SESSION: OnceLock<RwLock<Arc<session::Session>>> = OnceLock::new();

pub fn game_dir() -> PathBuf {
    std::env::var("XI_GAME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    game_dir().join("config").join("e4mc").join("config.json")
}

#[cfg(not(target_arch = "wasm32"))]
fn session() -> Arc<session::Session> {
    let holder = SESSION.get_or_init(|| {
        RwLock::new(session::Session::new(config::Config::load(&config_path())))
    });
    holder.read().expect("session cell not poisoned").clone()
}

#[cfg(not(target_arch = "wasm32"))]
fn swap_session(config: config::Config) {
    let holder = SESSION.get_or_init(|| {
        RwLock::new(session::Session::new(config::Config::load(&config_path())))
    });
    *holder.write().expect("session cell not poisoned") = session::Session::new(config);
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl mod_api::Hooks for Mod {
    /// java: Config.java's four booleans as settings; same defaults.
    fn register(&self, registrar: &mut dyn Registrar, _context: &RegistrationContext) {
        let _ = registrar.register_setting(SettingSpec::toggle(
            "hide_domain_in_chat",
            "setting.e4mc.hideDomainInChat",
            false,
        ));
        let _ = registrar.register_setting(SettingSpec::toggle(
            "use_broker",
            "setting.e4mc.useBroker",
            true,
        ));
        let _ = registrar.register_setting(SettingSpec::toggle(
            "host_enabled",
            "setting.e4mc.hostEnabled",
            true,
        ));
        let _ = registrar.register_setting(SettingSpec::toggle(
            "use_whitelist",
            "setting.e4mc.useWhitelist",
            false,
        ));
    }

    /// java: the settings overlay the file config, like the original's TOML.
    fn client_setup(&self, host: &mut dyn ClientHost, _event: &mut ClientSetupEvent) {
        let mut config = config::Config::load(&config_path());
        if let Some(value) = host.setting_bool("hide_domain_in_chat") {
            config.hide_domain_in_chat = value;
        }
        if let Some(value) = host.setting_bool("use_broker") {
            config.use_broker = value;
        }
        if let Some(value) = host.setting_bool("host_enabled") {
            config.host_enabled = value;
        }
        if let Some(value) = host.setting_bool("use_whitelist") {
            config.use_whitelist = value;
        }
        config.save(&config_path());
        #[cfg(not(target_arch = "wasm32"))]
        session().set_config(config);
    }

    /// java: E4mcClient starts the session when the integrated (LAN) server
    /// opens; `dedicated` tells a dedicated server from the single player one.
    fn server_about_to_start(
        &self,
        _host: &mut dyn ServerHost,
        event: &mut ServerAboutToStartEvent,
    ) {
        if !event.dedicated {
            #[cfg(not(target_arch = "wasm32"))]
            session().start_async();
        }
    }

    /// java: the session rides the server's lifecycle.
    fn server_stopped(&self, _host: &mut dyn ServerHost, _event: &mut ServerStoppedEvent) {
        #[cfg(not(target_arch = "wasm32"))]
        session().stop();
    }

    /// java: registerCommands — /e4mc stop, doctor, restart, conninfo <player>.
    fn register_commands(
        &self,
        _host: &mut dyn ServerHost,
        commands: &mut RegisterCommandsEvent<'_>,
    ) {
        // java: requires op level 4 on a dedicated server; the singleplayer
        // owner rides the same level here, a seam the command API can't split.
        commands.commands.push(Command::op("e4mc stop", 4));
        commands.commands.push(Command::op("e4mc doctor", 4));
        commands.commands.push(Command::op("e4mc restart", 4));
        commands
            .commands
            .push(Command::op("e4mc conninfo <player:player>", 4));
    }

    /// java: the four literal handlers, feedback texts included.
    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        let invocation = &event.command;
        if invocation.literals.len() < 2 || invocation.literals[0] != "e4mc" {
            return Flow::Continue;
        }
        match invocation.literals[1].as_str() {
            #[cfg(not(target_arch = "wasm32"))]
            "stop" => {
                let current = session();
                if current.state() != session::State::Stopped {
                    current.stop();
                    let _ = host.commands().feedback(Text::literal("Local game no longer publicly hosted"));
                } else {
                    let _ = host.commands().feedback(Text::literal("Local game not publicly hosted"));
                }
                Flow::Cancel
            }
            #[cfg(not(target_arch = "wasm32"))]
            "doctor" => {
                let _ = host.commands().feedback(Text::literal(
                    "Generating troubleshooting information. Please stand by.",
                ));
                let report = doctor::build_report(Some(session().as_ref()));
                let _ = host.commands().feedback(Text::literal(report));
                Flow::Cancel
            }
            #[cfg(not(target_arch = "wasm32"))]
            "restart" => {
                let current = session();
                if current.state() != session::State::Started {
                    current.stop();
                    let config = current.config();
                    swap_session(config);
                    #[cfg(not(target_arch = "wasm32"))]
            session().start_async();
                }
                Flow::Cancel
            }
            "conninfo" => {
                let _ = host.commands().feedback(Text::literal(
                    "the dialtone transport is unported; no connection information available",
                ));
                Flow::Cancel
            }
            _ => Flow::Continue,
        }
    }
}
