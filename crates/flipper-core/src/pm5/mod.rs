//! Clean-room MIT implementation of the Proxmark 5 binary NG protocol and
//! transports (USB, BLE BWM, Wi-Fi TCP, Flipper Zero CEP bridge).

pub mod client;
pub mod flipper_bridge;
pub mod frame;
pub mod tcp;
pub mod types;

pub use client::Pm5Client;
pub use flipper_bridge::{Pm5FlipperTransport, PM5_BRIDGE_APP_PATH};
pub use frame::{crc14443a, encode_ng_command, Pm5Decoder, Pm5Response, MAX_NG_DATA_SIZE};
pub use tcp::Pm5TcpTransport;
pub use types::*;
