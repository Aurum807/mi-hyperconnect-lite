//! Lightweight cross-platform proximity stubs for LAN-only transport.
//! Linux BLE (`AF_BLUETOOTH` L2CAP) and Wi-Fi Direct (`nl80211`) adapters can be plugged in here.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleDevice {
    pub address: String,
    pub name: String,
    pub short_id: String,
    pub account_prefix: Vec<u8>,
    pub device_type: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiCapabilities {
    pub band_mask: u32,
    pub channel_width: u32,
    pub max_streams: u32,
}

impl WifiCapabilities {
    pub fn physical_proto(self) -> Vec<u8> {
        Vec::new()
    }

    pub fn supports_gc(self) -> bool {
        false
    }
}
