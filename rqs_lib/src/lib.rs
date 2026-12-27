//! Quick Share transfer protocol, trimmed for androp. What changed and why: ANDROP.md.
//! Finding phones (Bluetooth, mDNS) is not here: androp does that itself in `phone.rs`.
#[macro_use]
extern crate log;

use std::path::PathBuf;
use std::sync::RwLock;

use once_cell::sync::Lazy;

pub mod channel;
pub mod errors;
pub mod hdl;
pub mod utils;

pub use hdl::{OutboundPayload, TextPayloadType, TransferState};
pub use utils::DeviceType;

pub mod sharing_nearby {
    include!(concat!(env!("OUT_DIR"), "/sharing.nearby.rs"));
}

pub mod securemessage {
    include!(concat!(env!("OUT_DIR"), "/securemessage.rs"));
}

pub mod securegcm {
    include!(concat!(env!("OUT_DIR"), "/securegcm.rs"));
}

pub mod location_nearby_connections {
    include!(concat!(env!("OUT_DIR"), "/location.nearby.connections.rs"));
}

/// Where the receiving half puts files. androp uses that half only as the fake phone in its tests.
pub static CUSTOM_DOWNLOAD: Lazy<RwLock<Option<PathBuf>>> = Lazy::new(|| RwLock::new(None));

/// The name the phone shows for this PC.
static DEVICE_NAME: Lazy<RwLock<String>> = Lazy::new(|| {
    RwLock::new(
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "Linux PC".into()),
    )
});
