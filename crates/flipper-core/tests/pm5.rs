use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use flipper_core::client::{Client, Transport};
use flipper_core::error::Error;
use flipper_core::frame::{encode as encode_rpc, Decoder as RpcDecoder};
use flipper_core::pb::{app, main::Content, CommandStatus, Empty, Main};
use flipper_core::pm5::frame::{RESP_MAGIC, RESP_POSTAMBLE_MAGIC};
use flipper_core::pm5::tcp::normalize_tcp_target;
use flipper_core::pm5::{
    crc14443a, encode_ng_command, strip_ansi, Iso14aCard, Pm5Client, Pm5Decoder,
    Pm5FlipperTransport, Pm5Response, Pm5TcpTransport, BWM_AUTOOFF_ACTION_GET,
    BWM_AUTOOFF_ACTION_SET, BWM_AUTOOFF_KEEP_U32, BWM_AUTOOFF_KEEP_U8, BWM_BLE_ACTION_KEY,
    BWM_BLE_ACTION_PAIRING, BWM_BLE_ACTION_STATUS, BWM_WIFI_ACTION_START, BWM_WIFI_ACTION_STATUS,
    BWM_WIFI_ACTION_STOP, CMD_CAPABILITIES, CMD_CEP_STATUS, CMD_DEBUG_PRINT_STRING,
    CMD_HF_ISO14443A_READER, CMD_MEASURE_ANTENNA_TUNING, CMD_PING, CMD_PM5_BWM_AUTOOFF,
    CMD_PM5_BWM_BLE, CMD_PM5_BWM_GET_BATTERY, CMD_PM5_BWM_WIFI, CMD_VERSION, PM3_SUCCESS,
    PM5_BRIDGE_APP_PATH,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

fn encode_ng_response(cmd: u16, status: i8, reason: i8, payload: &[u8], use_crc: bool) -> Vec<u8> {
    let len_ng = ((payload.len() as u16) & 0x7FFF) | 0x8000;
    let mut frame = Vec::with_capacity(10 + payload.len() + 2);
    frame.extend_from_slice(&RESP_MAGIC.to_le_bytes());
    frame.extend_from_slice(&len_ng.to_le_bytes());
    frame.push(status as u8);
    frame.push(reason as u8);
    frame.extend_from_slice(&cmd.to_le_bytes());
    frame.extend_from_slice(payload);
    let post = if use_crc {
        crc14443a(&frame).to_be_bytes()
    } else {
        RESP_POSTAMBLE_MAGIC.to_le_bytes()
    };
    frame.extend_from_slice(&post);
    frame
}

fn battery_bytes() -> [u8; 19] {
    let mut out = [0u8; 19];
    out[0] = 1; // bwm_present
    out[1] = 1; // gauge_ok
    out[2..4].copy_from_slice(&99u16.to_le_bytes());
    out[4..6].copy_from_slice(&4190u16.to_le_bytes());
    out[6..8].copy_from_slice(&(-120i16).to_le_bytes());
    out[8..10].copy_from_slice(&495u16.to_le_bytes());
    out[10..12].copy_from_slice(&500u16.to_le_bytes());
    out[12..14].copy_from_slice(&500u16.to_le_bytes());
    out[14..16].copy_from_slice(&265i16.to_le_bytes());
    out[16] = 0; // charger_fault
    out[17] = 3; // done
    out[18] = 94; // health_pct
    out
}

#[derive(Clone)]
struct SimState {
    card_present: Arc<AtomicBool>,
    pairing_enabled: Arc<StdMutex<bool>>,
    passkey: Arc<StdMutex<[u8; 6]>>,
    autooff_enabled: Arc<StdMutex<bool>>,
    autooff_idle_s: Arc<StdMutex<u32>>,
    autooff_unplug: Arc<StdMutex<bool>>,
}

impl Default for SimState {
    fn default() -> Self {
        Self {
            card_present: Arc::new(AtomicBool::new(true)),
            pairing_enabled: Arc::new(StdMutex::new(false)),
            passkey: Arc::new(StdMutex::new(*b"000000")),
            autooff_enabled: Arc::new(StdMutex::new(true)),
            autooff_idle_s: Arc::new(StdMutex::new(300)),
            autooff_unplug: Arc::new(StdMutex::new(true)),
        }
    }
}

impl SimState {
    fn handle_command(&self, cmd: u16, payload: &[u8]) -> Vec<Vec<u8>> {
        match cmd {
            CMD_PING => vec![encode_ng_response(CMD_PING, PM3_SUCCESS, 0, payload, true)],
            CMD_CAPABILITIES => {
                let mut data = vec![0u8; 18];
                data[0] = 4;
                data[1..5].copy_from_slice(&115_200u32.to_le_bytes());
                data[5..9].copy_from_slice(&40_960u32.to_le_bytes());
                let bits = (1u32 << 1) | (1u32 << 26) | (1u32 << 27) | (1u32 << 28) | (1u32 << 29);
                data[9..13].copy_from_slice(&bits.to_le_bytes());
                data[13..15].copy_from_slice(&2048u16.to_le_bytes());
                data[15..17].copy_from_slice(&256u16.to_le_bytes());
                data[17] = 0b0000_0111; // em_allocated + compiled_with_bwm + compiled_with_cep
                vec![encode_ng_response(
                    CMD_CAPABILITIES,
                    PM3_SUCCESS,
                    0,
                    &data,
                    true,
                )]
            }
            CMD_VERSION => {
                let text = b"\x1b[32mBootrom.... v4.21611\r\nOS......... v4.21611-pm5\r\nUsercode... 0x0000FF8F ( ok )\x1b[0m\0";
                let mut data = Vec::new();
                data.extend_from_slice(&0x289B_0960u32.to_le_bytes());
                data.extend_from_slice(&512u32.to_le_bytes());
                data.extend_from_slice(&(text.len() as u32).to_le_bytes());
                data.extend_from_slice(text);
                data.extend_from_slice(&524_288u32.to_le_bytes());
                vec![encode_ng_response(CMD_VERSION, PM3_SUCCESS, 0, &data, true)]
            }
            CMD_PM5_BWM_GET_BATTERY => vec![encode_ng_response(
                CMD_PM5_BWM_GET_BATTERY,
                PM3_SUCCESS,
                0,
                &battery_bytes(),
                true,
            )],
            CMD_CEP_STATUS => {
                let mut data = [0u8; 44];
                data[0] = 0;
                data[1..20].copy_from_slice(&battery_bytes());
                data[20..22].copy_from_slice(b"V5");
                vec![encode_ng_response(
                    CMD_CEP_STATUS,
                    PM3_SUCCESS,
                    0,
                    &data,
                    true,
                )]
            }
            CMD_PM5_BWM_BLE => {
                let action = payload.first().copied().unwrap_or(BWM_BLE_ACTION_STATUS);
                if action == BWM_BLE_ACTION_KEY && payload.len() >= 7 {
                    let mut pk = self.passkey.lock().unwrap();
                    pk.copy_from_slice(&payload[1..7]);
                } else if action == BWM_BLE_ACTION_PAIRING && payload.len() >= 2 {
                    *self.pairing_enabled.lock().unwrap() = payload[1] != 0;
                }
                let mut data = [0u8; 34];
                data[0] = 1; // enabled
                data[1] = 1; // advertising
                data[2] = u8::from(*self.pairing_enabled.lock().unwrap());
                data[3..9].copy_from_slice(&*self.passkey.lock().unwrap());
                data[9] = 11; // 9 dBm
                data[10] = 11;
                data[11..17].copy_from_slice(&[0xF0, 0x16, 0x1D, 0xE8, 0xD1, 0x16]);
                data[17..26].copy_from_slice(b"Proxmark5");
                data[33] = 0;
                vec![encode_ng_response(
                    CMD_PM5_BWM_BLE,
                    PM3_SUCCESS,
                    0,
                    &data,
                    true,
                )]
            }
            CMD_PM5_BWM_WIFI => match payload.first().copied().unwrap_or(BWM_WIFI_ACTION_STATUS) {
                BWM_WIFI_ACTION_STATUS => {
                    let data = [0xFF, 0, 0, 0, 0];
                    vec![encode_ng_response(
                        CMD_PM5_BWM_WIFI,
                        PM3_SUCCESS,
                        0,
                        &data,
                        true,
                    )]
                }
                BWM_WIFI_ACTION_START => {
                    let data = [192, 168, 1, 55];
                    vec![encode_ng_response(
                        CMD_PM5_BWM_WIFI,
                        PM3_SUCCESS,
                        0,
                        &data,
                        true,
                    )]
                }
                BWM_WIFI_ACTION_STOP => {
                    vec![encode_ng_response(
                        CMD_PM5_BWM_WIFI,
                        PM3_SUCCESS,
                        0,
                        &[],
                        true,
                    )]
                }
                _ => vec![encode_ng_response(CMD_PM5_BWM_WIFI, -1, 0, &[], true)],
            },
            CMD_PM5_BWM_AUTOOFF => {
                let action = payload.first().copied().unwrap_or(BWM_AUTOOFF_ACTION_GET);
                if action == BWM_AUTOOFF_ACTION_SET && payload.len() >= 6 {
                    if payload[1] != BWM_AUTOOFF_KEEP_U8 {
                        *self.autooff_enabled.lock().unwrap() = payload[1] != 0;
                    }
                    let idle = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]);
                    if idle != BWM_AUTOOFF_KEEP_U32 {
                        *self.autooff_idle_s.lock().unwrap() = idle;
                    }
                    if let Some(&unplug) = payload.get(6) {
                        *self.autooff_unplug.lock().unwrap() = unplug != 0;
                    }
                }
                let mut data = [0u8; 15];
                data[0] = u8::from(*self.autooff_enabled.lock().unwrap());
                data[1..5].copy_from_slice(&self.autooff_idle_s.lock().unwrap().to_le_bytes());
                data[5..9].copy_from_slice(&12u32.to_le_bytes());
                data[9] = 1;
                data[10] = 0;
                data[11] = 1;
                data[12] = 1;
                data[13] = 1;
                data[14] = u8::from(*self.autooff_unplug.lock().unwrap());
                vec![encode_ng_response(
                    CMD_PM5_BWM_AUTOOFF,
                    PM3_SUCCESS,
                    0,
                    &data,
                    true,
                )]
            }
            CMD_MEASURE_ANTENNA_TUNING => {
                let mut data = vec![0u8; 284];
                data[0..4].copy_from_slice(&21_920u32.to_le_bytes());
                data[4..8].copy_from_slice(&22_620u32.to_le_bytes());
                data[8..12].copy_from_slice(&22_620u32.to_le_bytes());
                data[12..16].copy_from_slice(&40_220u32.to_le_bytes());
                data[16..20].copy_from_slice(&23_600u32.to_le_bytes());
                data[20..24].copy_from_slice(&99u32.to_le_bytes()); // 12000 / 100 = 120.0 kHz
                data[24..28].copy_from_slice(&95i32.to_le_bytes());
                data[28..284].fill(0x55);
                vec![encode_ng_response(
                    CMD_MEASURE_ANTENNA_TUNING,
                    PM3_SUCCESS,
                    0,
                    &data,
                    true,
                )]
            }
            CMD_HF_ISO14443A_READER => {
                let mut dbg_payload = vec![0x00, 0x00];
                dbg_payload.extend_from_slice(b"\x1b[36m[+] ISO14A scan\x1b[0m");
                let dbg_frame =
                    encode_ng_response(CMD_DEBUG_PRINT_STRING, PM3_SUCCESS, 0, &dbg_payload, true);

                let resp_payload = if self.card_present.load(Ordering::SeqCst) {
                    let mut p = vec![0u8; 4 + 271];
                    p[2] = 1; // select_status != 0
                    let card = &mut p[4..];
                    card[0..7].copy_from_slice(&[0x04, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
                    card[10] = 7; // uid_len
                    card[11..13].copy_from_slice(&[0x44, 0x00]); // ATQA wire LE
                    card[13] = 0x08; // SAK
                    card[14] = 2; // ats_len
                    card[15..17].copy_from_slice(&[0x75, 0x77]);
                    p
                } else {
                    vec![0u8; 4]
                };
                let resp_frame = encode_ng_response(
                    CMD_HF_ISO14443A_READER,
                    PM3_SUCCESS,
                    0,
                    &resp_payload,
                    true,
                );
                vec![dbg_frame, resp_frame]
            }
            _ => vec![encode_ng_response(cmd, -1, 0, &[], true)],
        }
    }
}

struct SimulatedTransport {
    state: SimState,
    rx_queue: Arc<StdMutex<VecDeque<u8>>>,
    notify: Arc<Notify>,
    closed: Arc<AtomicBool>,
}

impl SimulatedTransport {
    fn new(state: SimState) -> Self {
        Self {
            state,
            rx_queue: Arc::new(StdMutex::new(VecDeque::new())),
            notify: Arc::new(Notify::new()),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Transport for SimulatedTransport {
    async fn recv(&mut self) -> flipper_core::error::Result<Vec<u8>> {
        loop {
            if let Some(bytes) = {
                let mut guard = self.rx_queue.lock().unwrap();
                if guard.is_empty() {
                    None
                } else {
                    let take = guard.len().min(7);
                    Some(guard.drain(..take).collect::<Vec<_>>())
                }
            } {
                return Ok(bytes);
            }
            if self.closed.load(Ordering::SeqCst) {
                return Err(Error::NotConnected);
            }
            self.notify.notified().await;
        }
    }

    async fn send(&mut self, data: &[u8]) -> flipper_core::error::Result<()> {
        if data.len() < 10 || &data[0..4] != b"PM3a" {
            return Err(Error::Encode("invalid NG command preamble".into()));
        }
        let len_ng = u16::from_le_bytes([data[4], data[5]]);
        let len = usize::from(len_ng & 0x7FFF);
        let cmd = u16::from_le_bytes([data[6], data[7]]);
        let payload = &data[8..8 + len];
        let responses = self.state.handle_command(cmd, payload);
        {
            let mut guard = self.rx_queue.lock().unwrap();
            for frame in responses {
                guard.extend(frame);
            }
        }
        self.notify.notify_waiters();
        Ok(())
    }

    async fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

#[test]
fn crc14443a_and_command_encoding_match_pm5_wire_format() {
    let header_and_payload = hex_bytes("504d33610480090148454c4f");
    let crc = crc14443a(&header_and_payload);
    assert_eq!(crc, 0x639D);
    assert_eq!(crc.to_be_bytes(), [0x63, 0x9D]);

    let with_crc = encode_ng_command(CMD_PING, b"HELO", true).unwrap();
    assert_eq!(with_crc, hex_bytes("504d33610480090148454c4f639d"));

    let no_crc = encode_ng_command(CMD_PING, b"HELO", false).unwrap();
    assert_eq!(no_crc, hex_bytes("504d33610480090148454c4f6133"));
}

#[test]
fn decoder_resynchronizes_across_junk_and_one_byte_chunks() {
    let mut decoder = Pm5Decoder::new();
    let frame_crc = encode_ng_response(CMD_PING, PM3_SUCCESS, 0, b"HELO", true);
    let frame_placeholder = encode_ng_response(CMD_PING, PM3_SUCCESS, 0, b"B3", false);

    // Prepend random junk + false "PM3b" magic with oversized length + corrupted CRC frame
    let mut stream = vec![0x00, 0xFF, 0x13, 0x37];
    stream.extend_from_slice(b"PM3b");
    stream.extend_from_slice(&0xFFFFu16.to_le_bytes()); // oversized length -> resync
    stream.extend_from_slice(&[0x00, 0x00, 0x09, 0x01]);
    stream.extend_from_slice(b"PM3b");
    stream.extend_from_slice(&0x8001u16.to_le_bytes());
    stream.extend_from_slice(&[0x00, 0x00, 0x09, 0x01, 0xAA, 0x00, 0x00]); // bad CRC
    stream.extend_from_slice(&frame_crc);
    stream.extend_from_slice(&frame_placeholder);

    let mut decoded = Vec::new();
    for byte in stream {
        decoded.extend(decoder.push(&[byte]).unwrap());
    }
    assert_eq!(decoder.buffered(), 0);
    assert_eq!(
        decoded,
        vec![
            Pm5Response {
                cmd: CMD_PING,
                ng: true,
                status: PM3_SUCCESS,
                reason: 0,
                data: b"HELO".to_vec(),
            },
            Pm5Response {
                cmd: CMD_PING,
                ng: true,
                status: PM3_SUCCESS,
                reason: 0,
                data: b"B3".to_vec(),
            },
        ]
    );
}

#[test]
fn decoder_rejects_buffer_overflow() {
    let mut decoder = Pm5Decoder::new();
    let oversized = vec![0xAA; 64 * 1024 + 1];
    let err = decoder.push(&oversized).unwrap_err();
    assert!(matches!(err, Error::FrameTooLarge(_)));
    assert_eq!(decoder.buffered(), 0);
}

#[tokio::test]
async fn client_handles_all_simulated_pm5_commands_and_flipper_nfc_export() {
    let state = SimState::default();
    let client = Pm5Client::start(
        SimulatedTransport::new(state.clone()),
        Duration::from_secs(2),
        true,
    );

    assert_eq!(client.ping(b"HELO").await.unwrap(), b"HELO");

    let info = client.info().await.unwrap();
    assert!(info.capabilities.is_pm5);
    assert!(info.capabilities.compiled_with_bwm);
    assert!(info.capabilities.compiled_with_cep);
    assert_eq!(info.version.bootrom.as_deref(), Some("v4.21611"));
    assert_eq!(info.version.os.as_deref(), Some("v4.21611-pm5"));
    assert_eq!(
        info.version.fpga_usercode.as_deref(),
        Some("0x0000FF8F ( ok )")
    );
    assert_eq!(info.battery.as_ref().unwrap().soc_pct, 99);
    assert_eq!(info.battery.as_ref().unwrap().voltage_mv, 4190);
    assert_eq!(info.cep.as_ref().unwrap().fw_version, "V5");
    assert_eq!(
        info.ble.as_ref().unwrap().address.as_deref(),
        Some("F0:16:1D:E8:D1:16")
    );
    assert_eq!(info.ble.as_ref().unwrap().name, "Proxmark5");
    assert_eq!(info.wifi.as_ref().unwrap().state_name, "off");

    let paired = client.ble_set_pairing(true, Some("123456")).await.unwrap();
    assert_eq!(paired.bonding, Some(true));
    assert_eq!(paired.passkey.as_deref(), Some("123456"));

    let started = client
        .wifi_start("TestAP", "secret", "Proxmark5", 18888)
        .await
        .unwrap();
    assert!(started.connected);
    assert_eq!(started.ip.as_deref(), Some("192.168.1.55"));
    client.wifi_stop().await.unwrap();

    let autooff = client
        .autooff_set(Some(false), Some(600), Some(false))
        .await
        .unwrap();
    assert!(!autooff.enabled);
    assert_eq!(autooff.idle_s, 600);
    assert!(!autooff.unplug_enabled);

    let tune = client.tune().await.unwrap();
    assert_eq!(tune.lf_125_mv, 22_620);
    assert_eq!(tune.hf_mv, 40_220);
    assert!((tune.peak_khz - 120.0).abs() < 0.01);
    assert_eq!(tune.sweep.len(), 256);
    assert!(tune.lf_ok && tune.hf_ok);

    // Interleaved debug print line + valid ISO14A card -> Flipper `.nfc` v4 MSB ATQA check
    let card: Iso14aCard = client.hf_14a_read().await.unwrap().expect("expected card");
    assert_eq!(card.uid_hex, "04 11 22 33 44 55 66");
    assert_eq!(card.atqa_hex, "00 44");
    assert_eq!(card.sak_hex, "08");
    assert_eq!(card.ats_hex.as_deref(), Some("75 77"));
    let nfc = card.to_flipper_nfc();
    assert!(nfc.contains("Version: 4\n"));
    assert!(nfc.contains("Device type: ISO14443-3A\n"));
    assert!(nfc.contains("UID: 04 11 22 33 44 55 66\n"));
    assert!(nfc.contains("ATQA: 00 44\n"));
    assert!(nfc.contains("SAK: 08\n"));

    // No card in field returns Ok(None)
    state.card_present.store(false, Ordering::SeqCst);
    assert!(client.hf_14a_read().await.unwrap().is_none());

    assert_eq!(strip_ansi("\x1b[32mok\x1b[0m\r\n"), "ok\n");
    client.stop().await;
}

#[tokio::test]
async fn tcp_transport_loopback_roundtrip_and_target_normalization() {
    assert_eq!(normalize_tcp_target("10.0.0.5").unwrap(), "10.0.0.5:18888");
    assert_eq!(
        normalize_tcp_target("tcp:10.0.0.5:19999").unwrap(),
        "10.0.0.5:19999"
    );
    assert_eq!(normalize_tcp_target("[::1]").unwrap(), "[::1]:18888");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = SimState::default();

    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 512];
        loop {
            let n = socket.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            while buf.len() >= 10 && &buf[0..4] == b"PM3a" {
                let len = usize::from(u16::from_le_bytes([buf[4], buf[5]]) & 0x7FFF);
                if buf.len() < 10 + len {
                    break;
                }
                let cmd = u16::from_le_bytes([buf[6], buf[7]]);
                let payload = buf[8..8 + len].to_vec();
                buf.drain(..10 + len);
                for resp in state.handle_command(cmd, &payload) {
                    socket.write_all(&resp).await.unwrap();
                }
                socket.flush().await.unwrap();
            }
        }
    });

    let transport = Pm5TcpTransport::connect(&addr.to_string(), Duration::from_secs(2))
        .await
        .unwrap();
    let client = Pm5Client::start(transport, Duration::from_secs(2), true);
    assert_eq!(client.ping(b"TCP1").await.unwrap(), b"TCP1");
    assert_eq!(client.battery().await.unwrap().soc_pct, 99);
    client.stop().await;
    let _ = server.await;
}

struct MockFlipperBridgeTransport {
    state: SimState,
    rpc_decoder: RpcDecoder,
    rx_queue: Arc<StdMutex<VecDeque<u8>>>,
    notify: Arc<Notify>,
    closed: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
}

impl MockFlipperBridgeTransport {
    fn new(state: SimState, exited: Arc<AtomicBool>) -> Self {
        Self {
            state,
            rpc_decoder: RpcDecoder::new(),
            rx_queue: Arc::new(StdMutex::new(VecDeque::new())),
            notify: Arc::new(Notify::new()),
            closed: Arc::new(AtomicBool::new(false)),
            exited,
        }
    }

    fn push_frame(&self, message: Main) {
        let mut guard = self.rx_queue.lock().unwrap();
        guard.extend(encode_rpc(&message));
        self.notify.notify_waiters();
    }
}

impl Transport for MockFlipperBridgeTransport {
    async fn recv(&mut self) -> flipper_core::error::Result<Vec<u8>> {
        loop {
            if let Some(chunk) = {
                let mut guard = self.rx_queue.lock().unwrap();
                if guard.is_empty() {
                    None
                } else {
                    Some(guard.drain(..).collect::<Vec<_>>())
                }
            } {
                return Ok(chunk);
            }
            if self.closed.load(Ordering::SeqCst) {
                return Err(Error::NotConnected);
            }
            self.notify.notified().await;
        }
    }

    async fn send(&mut self, data: &[u8]) -> flipper_core::error::Result<()> {
        for message in self.rpc_decoder.push(data)? {
            let id = message.command_id;
            match message.content {
                Some(Content::AppStartRequest(req)) => {
                    assert_eq!(req.name, PM5_BRIDGE_APP_PATH);
                    assert_eq!(req.args, "RPC");
                    self.push_frame(Main {
                        command_id: id,
                        command_status: CommandStatus::Ok as i32,
                        has_next: false,
                        content: Some(Content::Empty(Empty {})),
                    });
                    self.push_frame(Main {
                        command_id: 0,
                        command_status: CommandStatus::Ok as i32,
                        has_next: false,
                        content: Some(Content::AppStateResponse(app::AppStateResponse {
                            state: app::AppState::AppStarted as i32,
                        })),
                    });
                }
                Some(Content::AppDataExchangeRequest(exchange)) => {
                    self.push_frame(Main {
                        command_id: id,
                        command_status: CommandStatus::Ok as i32,
                        has_next: false,
                        content: Some(Content::Empty(Empty {})),
                    });
                    let frame = &exchange.data;
                    assert!(frame.len() >= 10 && &frame[0..4] == b"PM3a");
                    let len = usize::from(u16::from_le_bytes([frame[4], frame[5]]) & 0x7FFF);
                    let cmd = u16::from_le_bytes([frame[6], frame[7]]);
                    let payload = &frame[8..8 + len];
                    for reply in self.state.handle_command(cmd, payload) {
                        for chunk in reply.chunks(5) {
                            self.push_frame(Main {
                                command_id: 0,
                                command_status: CommandStatus::Ok as i32,
                                has_next: false,
                                content: Some(Content::AppDataExchangeRequest(
                                    app::DataExchangeRequest {
                                        data: chunk.to_vec(),
                                    },
                                )),
                            });
                        }
                    }
                }
                Some(Content::AppExitRequest(_)) => {
                    self.exited.store(true, Ordering::SeqCst);
                    self.push_frame(Main {
                        command_id: id,
                        command_status: CommandStatus::Ok as i32,
                        has_next: false,
                        content: Some(Content::Empty(Empty {})),
                    });
                    self.push_frame(Main {
                        command_id: 0,
                        command_status: CommandStatus::Ok as i32,
                        has_next: false,
                        content: Some(Content::AppStateResponse(app::AppStateResponse {
                            state: app::AppState::AppClosed as i32,
                        })),
                    });
                }
                _ => {
                    self.push_frame(Main {
                        command_id: id,
                        command_status: CommandStatus::Ok as i32,
                        has_next: false,
                        content: Some(Content::Empty(Empty {})),
                    });
                }
            }
        }
        Ok(())
    }

    async fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

#[tokio::test]
async fn flipper_bridge_transport_roundtrips_pm5_ping_and_exits_app() {
    let exited = Arc::new(AtomicBool::new(false));
    let flipper = Arc::new(Client::start(
        MockFlipperBridgeTransport::new(SimState::default(), Arc::clone(&exited)),
        Duration::from_secs(2),
    ));
    let transport = Pm5FlipperTransport::connect(Arc::clone(&flipper), Duration::from_secs(2))
        .await
        .unwrap();
    let pm5 = Pm5Client::start(transport, Duration::from_secs(2), true);
    assert_eq!(pm5.ping(b"CEP1").await.unwrap(), b"CEP1");
    assert_eq!(pm5.battery().await.unwrap().soc_pct, 99);
    pm5.stop().await;
    assert!(exited.load(Ordering::SeqCst));
    Arc::try_unwrap(flipper).ok().unwrap().stop().await;
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}
