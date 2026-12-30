//! Exact 1:1 of Doctor.java: the /e4mc doctor report. The recorded session
//! exception, the natives CDN test, the broker API test and the relay HTTP
//! ping, section for section in the original's order.

#[cfg(not(target_arch = "wasm32"))]
use crate::session::{self, Session};

// java: Doctor.doctor() — the report body.
#[cfg(not(target_arch = "wasm32"))]
pub fn build_report(session: Option<&Session>) -> String {
    let mut result = String::new();
    result.push_str("e4mc doctor report:\n");
    result.push_str("QuiclimeSession recorded exception:\n");
    match session {
        Some(session) => result.push_str(&session.failure_message()),
        None => result.push_str("none recorded."),
    }
    result.push('\n');
    result.push_str("natives CDN test results:\n");
    match session::https_get("https://natives.e4mc.link/doctor-test-target") {
        Ok((status, body)) => {
            let mut exceptional = false;
            if status != 200 {
                exceptional = true;
                result.push_str(&format!("status code was not 200, it was: {status}\n"));
            }
            if body != "if you can read this, e4mc natives are available. qmqj8c13nzdr0kd10gihcila" {
                exceptional = true;
                result.push_str(&format!("response was unexpected, got: {body}\n"));
            }
            if !exceptional {
                result.push_str("no issues found.\n");
            }
        }
        Err(cause) => {
            result.push_str("exception during request:\n");
            result.push_str(&cause);
            result.push('\n');
        }
    }
    result.push_str("broker API test results:\n");
    let mut broker_response = None;
    let config = session.map(|session| session.config());
    match config {
        Some(config) if config.use_broker => {
            result.push_str("using broker ");
            result.push_str(&config.broker_url);
            result.push('\n');
            match session::https_get(&config.broker_url) {
                Ok((status, body)) => {
                    let mut exceptional = false;
                    if status != 200 {
                        exceptional = true;
                        result.push_str(&format!("status code was not 200, it was: {status}\n"));
                    }
                    broker_response = serde_json::from_str(&body).ok();
                    if !exceptional {
                        result.push_str("no issues found.\n");
                    }
                }
                Err(cause) => {
                    result.push_str("exception during request:\n");
                    result.push_str(&cause);
                    result.push('\n');
                }
            }
        }
        Some(config) => {
            result.push_str("not using broker.\n");
            broker_response = Some(session::BrokerResponse {
                id: "custom".into(),
                host: config.relay_host,
                port: config.relay_port,
            });
        }
        None => result.push_str("no session config available.\n"),
    }
    result.push_str("broker response:\n");
    match &broker_response {
        None => result.push_str("none successfully received.\n"),
        Some(response) => result.push_str(&format!(
            "relay id is {}, host is {}, port is {}.\n",
            response.id, response.host, response.port
        )),
    }
    result.push_str("relay HTTP test results:\n");
    match &broker_response {
        None => result.push_str("no broker response.\n"),
        Some(response) if !response.host.ends_with(".e4mc.link") => {
            result.push_str("host is not standard. not attempting ping.\n")
        }
        Some(response) => match session::https_get(&format!("https://{}/ping", response.host)) {
            Ok((status, body)) => {
                let mut exceptional = false;
                if status != 200 {
                    exceptional = true;
                    result.push_str(&format!("status code was not 200, it was: {status}\n"));
                }
                if body != "OK" {
                    exceptional = true;
                    result.push_str(&format!("response was unexpected, got: {body}\n"));
                }
                if !exceptional {
                    result.push_str("no issues found.\n");
                }
            }
            Err(cause) => {
                result.push_str("exception during request:\n");
                result.push_str(&cause);
                result.push('\n');
            }
        },
    }
    result
}
