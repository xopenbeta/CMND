//! Anonymous, fire-and-forget usage statistics for daji.chat.
//!
//! Release builds report a small set of interaction counters. Debug builds
//! stay silent unless `CMND_TELEMETRY=1` is set for local verification.
//! `CMND_DISABLE_TELEMETRY=1` opts a release build out entirely.

use std::fs;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use serde_json::{json, Value};

use crate::settings::Preferences;

const DEFAULT_STATISTIC_URL: &str = "https://daji.chat/api/statistic";
const APP_ID: u32 = 4; // 已弃用，仅为兼容旧后端；实际用 APP_NAME
const APP_NAME: &str = "cmnd-macos";

pub const APP_OPEN: u32 = 1;
pub const SWITCH_METRIC: u32 = 8;
pub const OPEN_PROCESS: u32 = 9;
pub const END_PROCESS: u32 = 10;
pub const OPEN_SETTINGS: u32 = 11;
pub const SET_STYLE: u32 = 12;
pub const SET_GRAY_CELLS: u32 = 13;
pub const SET_SCALE_TO_USAGE: u32 = 14;
pub const SET_INTERVAL: u32 = 15;
pub const FEEDBACK: u32 = 16;
pub const UPDATE_AVAILABLE: u32 = 17;
pub const UPDATE_CLICK: u32 = 18;
pub const SET_GRAY_BACKGROUND: u32 = 19;
pub const SET_KILL_ENTIRE_APP: u32 = 20;

/// A background handle that queues events for the HTTP worker.
pub struct Telemetry {
    sender: Sender<Event>,
}

struct Event {
    operation: u32,
    extra: Option<Value>,
}

impl Telemetry {
    /// Starts the worker only if this build should report statistics.
    pub fn start() -> Option<Self> {
        if !enabled() {
            return None;
        }
        let device_id = device_id()?;
        let endpoint = std::env::var("CMND_STATISTIC_URL")
            .unwrap_or_else(|_| DEFAULT_STATISTIC_URL.to_string());
        let (sender, receiver) = mpsc::channel::<Event>();
        std::thread::Builder::new()
            .name("cmnd-telemetry".to_string())
            .spawn(move || {
                let agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(5))
                    .timeout(Duration::from_secs(10))
                    .user_agent(&format!("CMND/{}", env!("CARGO_PKG_VERSION")))
                    .build();
                for event in receiver {
                    let payload = payload(&device_id, event.operation, event.extra.as_ref());
                    let body = payload.to_string();
                    let _ = agent
                        .post(&endpoint)
                        .set("Content-Type", "application/json")
                        .send_string(&body);
                }
            })
            .ok()?;
        Some(Self { sender })
    }

    /// Queues an anonymous event. This never blocks the UI and never panics.
    pub fn track(&self, operation: u32, extra: Option<Value>) {
        let _ = self.sender.send(Event { operation, extra });
    }
}

fn enabled() -> bool {
    if cfg!(test) {
        return false;
    }
    if std::env::var_os("CMND_DISABLE_TELEMETRY").is_some() {
        return false;
    }
    !cfg!(debug_assertions) || std::env::var_os("CMND_TELEMETRY").is_some()
}

fn payload(device_id: &str, operation: u32, extra: Option<&Value>) -> Value {
    json!({
        "deviceid": device_id,
        "username": "",
        "operation": operation,
        "os": os_code(),
        "app": APP_ID,
        "appname": APP_NAME,
        "version": env!("CARGO_PKG_VERSION"),
        "extra": extra.map(Value::to_string).unwrap_or_default(),
    })
}

fn os_code() -> u32 {
    if cfg!(target_os = "macos") {
        2
    } else if cfg!(target_os = "windows") {
        1
    } else {
        3
    }
}

fn device_id() -> Option<String> {
    let path = Preferences::path()?.parent()?.join("deviceid");
    if let Ok(existing) = fs::read_to_string(&path) {
        let existing = existing.trim();
        if valid_device_id(existing) {
            return Some(existing.to_string());
        }
    }
    let id = random_id()?;
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&path, &id);
    Some(id)
}

fn valid_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn random_id() -> Option<String> {
    use std::fmt::Write as _;

    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let mut id = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut id, "{byte:02x}").ok()?;
    }
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_device_ids_are_stable_length_and_safe() {
        let id = random_id().expect("random id");
        assert_eq!(id.len(), 32);
        assert!(valid_device_id(&id));
    }

    #[test]
    fn payload_has_the_daji_contract_fields() {
        let open = payload("device-1", APP_OPEN, None);
        assert_eq!(open["deviceid"], "device-1");
        assert_eq!(open["username"], "");
        assert_eq!(open["operation"], 1);
        assert_eq!(open["os"], os_code());
        assert_eq!(open["app"], 4);
        assert_eq!(open["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(open["extra"], "");

        let extra = json!({"metric": "cpu"});
        let switched = payload("device-1", SWITCH_METRIC, Some(&extra));
        assert_eq!(switched["operation"], 8);
        assert_eq!(switched["extra"], "{\"metric\":\"cpu\"}");
    }

    #[test]
    fn tests_never_start_the_background_reporter() {
        assert!(!enabled());
    }
}
