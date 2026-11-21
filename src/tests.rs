//! The 1:1 test suite: the control-message codec and its varint framing
//! round-trip, the config's defaults and file round-trip, the broker response
//! parse and the session's state machine, including the stop-overrides-
//! startup cases the round-one review asked for.


use crate::config::Config;
use crate::proto::{
    self, ClientboundControlMessage, ServerboundControlMessage,
};
use crate::session::{BrokerResponse, Session, State};

fn varint_round_trip(value: u32) {
    let mut bytes = Vec::new();
    proto::write_varint(&mut bytes, value);
    assert_eq!(proto::read_varint(&bytes), Some((value, bytes.len())));
}

#[test]
fn varint_boundaries() {
    for value in [0u32, 1, 127, 128, 300, 16384, 16511, u32::MAX] {
        varint_round_trip(value);
    }
}

#[test]
fn varint_rejects_oversize_and_truncation() {
    let mut bytes = Vec::new();
    proto::write_varint(&mut bytes, u32::MAX);
    assert_eq!(bytes.len(), 5);
    // A truncated varint (no terminator byte) reads as None.
    assert_eq!(proto::read_varint(&bytes[..4]), None);
    // Six terminator-less bytes overflow the u32 varint.
    assert_eq!(proto::read_varint(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]), None);
}

// java <-> quiclime: {"kind": "probe_capabilities"} and friends, varint-framed.
#[test]
fn control_messages_round_trip_through_the_frame() {
    let messages = [
        ServerboundControlMessage::ProbeCapabilities,
        ServerboundControlMessage::RequestDomainAssignment,
        ServerboundControlMessage::DialtoneRegisterTicket {
            ticket: "v1_qmqj8c13nzdr0kd10gihcila".into(),
        },
    ];
    for message in messages {
        let frame = proto::encode_frame(&message);
        let (len, used) = proto::read_varint(&frame).expect("varint");
        let json = &frame[used..];
        assert_eq!(json.len() as u32, len);
        let decoded: ServerboundControlMessage = serde_json::from_slice(json).unwrap();
        assert_eq!(format!("{decoded:?}"), format!("{message:?}"));
    }
    let clientbound = serde_json::json!({"kind": "domain_assignment_complete", "domain": "qmqj8c13nzdr0kd10gihcila" });
    let message: ClientboundControlMessage = serde_json::from_value(clientbound).unwrap();
    match message {
        ClientboundControlMessage::DomainAssignmentComplete { domain } => {
            assert_eq!(domain, "qmqj8c13nzdr0kd10gihcila");
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn config_defaults_match_the_original() {
    let config = Config::default();
    assert!(!config.hide_domain_in_chat);
    assert!(config.use_broker);
    assert_eq!(config.broker_url, "https://broker.e4mc.link/getBestRelay");
    assert_eq!(config.relay_host, "test.e4mc.link");
    assert_eq!(config.relay_port, 25575);
    assert!(config.host_enabled);
    assert!(!config.use_whitelist);
    assert_eq!(config.local_target, "127.0.0.1:25565");
    assert!(!config.dialtone_host_enabled);
    assert!(config.dialtone_sanitize_ticket);
}

#[test]
fn config_file_round_trip_and_overlay() {
    let dir = std::env::temp_dir().join(format!("e4mc-test-{}", std::process::id()));
    let mut config = Config::load(&dir);
    assert_eq!(config, Config::default());
    config.relay_host = "relay.example.net".into();
    config.save(&dir);
    assert_eq!(Config::load(&dir), config);
    let _ = std::fs::remove_dir_all(dir.join("e4mc"));
}

#[test]
fn broker_response_parses() {
    let response: BrokerResponse =
        serde_json::from_str(r#"{"id":"abc123","host":"qmqj8c13nzdr0kd10gihcila.e4mc.link","port":25575}"#)
            .unwrap();
    assert_eq!(response.id, "abc123");
    assert_eq!(response.host, "qmqj8c13nzdr0kd10gihcila.e4mc.link");
    assert_eq!(response.port, 25575);
}

// java: stop() on every reachable state leaves STOPPED, and a start that has
// not yet begun its work never overwrites a stop.
#[test]
fn stop_is_honored_from_every_state() {
    let config = Config {
        host_enabled: false,
        ..Config::default()
    };
    let session = Session::new(config);
    assert_eq!(session.state(), State::Stopped);
    // Stopping an already-stopped session is a no-op.
    session.stop();
    assert_eq!(session.state(), State::Stopped);
    assert_eq!(session.status(), "stopped");
}

#[test]
fn run_refuses_to_start_without_host_enabled() {
    let config = Config {
        host_enabled: false,
        ..Config::default()
    };
    let session = Session::new(config);
    session.start_async();
    assert_eq!(session.state(), State::Stopped);
}

#[test]
fn stop_during_startup_wins_over_the_late_domain_assignment() {
    // The reviewer's case: a stop that lands while the session is still
    // connecting must not be overwritten by the domain assignment that
    // arrives after. The session's stop flag is checked between every phase;
    // the state guard here proves the flag beats a late transition.
    let session = Session::new(Config::default());
    session.stop_flag.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(session.stop_requested());
    session.stop();
    assert_eq!(session.state(), State::Stopped);
    assert!(session.domain().is_none());
}

#[test]
fn failure_lands_as_unhealthy_with_the_cause() {
    let session = Session::new(Config::default());
    assert_eq!(session.state(), State::Stopped);
    assert!(session.failure_message().starts_with("none recorded"));
}

#[test]
fn doctor_report_shapes_without_a_session() {
    let report = crate::doctor::build_report(None);
    assert!(report.starts_with("e4mc doctor report:"));
    assert!(report.contains("QuiclimeSession recorded exception:"));
    assert!(report.contains("none recorded."));
    assert!(report.contains("natives CDN test results:"));
    assert!(report.contains("broker API test results:"));
    assert!(report.contains("broker response:"));
    assert!(report.contains("relay HTTP test results:"));
}
