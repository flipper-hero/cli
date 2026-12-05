//! Async Proxmark 5 NG client layered over [`crate::Transport`].

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::client::Transport;
use crate::error::{Error, Result};

use super::frame::{encode_ng_command, Pm5Decoder, Pm5Response};
use super::types::*;

struct PendingExchange {
    expected_cmd: u16,
    debug_lines: Vec<String>,
    tx: oneshot::Sender<Result<(Pm5Response, Vec<String>)>>,
}

struct WriteRequest {
    data: Vec<u8>,
    done: oneshot::Sender<Result<()>>,
}

struct Shared {
    pending: StdMutex<Option<PendingExchange>>,
    shutdown: watch::Sender<bool>,
}

struct PendingReset<'a> {
    shared: &'a Shared,
    armed: bool,
}

impl Drop for PendingReset<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = None;
        }
    }
}

/// Async client driving one Proxmark 5 session over USB, BLE, or Wi-Fi TCP.
pub struct Pm5Client<T: Transport> {
    shared: Arc<Shared>,
    write_tx: mpsc::Sender<WriteRequest>,
    reader: Mutex<Option<JoinHandle<()>>>,
    default_timeout: Duration,
    use_crc: bool,
    call_lock: Mutex<()>,
    _transport: std::marker::PhantomData<T>,
}

impl<T: Transport> Pm5Client<T> {
    /// Starts the background reader task over `transport`.
    pub fn start(mut transport: T, default_timeout: Duration, use_crc: bool) -> Self {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared {
            pending: StdMutex::new(None),
            shutdown: shutdown_tx,
        });
        let (write_tx, mut write_rx) = mpsc::channel::<WriteRequest>(16);
        let reader_shared = Arc::clone(&shared);

        let reader = tokio::spawn(async move {
            let mut decoder = Pm5Decoder::new();
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => break,
                    write = write_rx.recv() => match write {
                        Some(request) => {
                            let result = transport.send(&request.data).await;
                            let failed = result.is_err();
                            let _ = request.done.send(result);
                            if failed {
                                break;
                            }
                        }
                        None => break,
                    },
                    chunk = transport.recv() => match chunk {
                        Ok(bytes) => match decoder.push(&bytes) {
                            Ok(frames) => {
                                for frame in frames {
                                    Self::dispatch(&reader_shared, frame);
                                }
                            }
                            Err(_) => break,
                        },
                        Err(_) => break,
                    },
                }
            }
            let _ = reader_shared.shutdown.send(true);
            {
                let mut guard = reader_shared
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(pending) = guard.take() {
                    let _ = pending.tx.send(Err(Error::NotConnected));
                }
            }
            transport.close().await;
        });

        Self {
            shared,
            write_tx,
            reader: Mutex::new(Some(reader)),
            default_timeout,
            use_crc,
            call_lock: Mutex::new(()),
            _transport: std::marker::PhantomData,
        }
    }

    fn dispatch(shared: &Shared, frame: Pm5Response) {
        let mut guard = shared
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(pending) = guard.as_mut() else {
            return;
        };
        if frame.cmd == CMD_DEBUG_PRINT_STRING {
            let text = if frame.data.len() >= 2 {
                String::from_utf8_lossy(&frame.data[2..]).into_owned()
            } else {
                String::new()
            };
            pending.debug_lines.push(strip_ansi(&text));
            return;
        }
        if frame.cmd == pending.expected_cmd {
            if let Some(done) = guard.take() {
                let _ = done.tx.send(Ok((frame, done.debug_lines)));
            }
        }
    }

    /// Sends one NG command and waits for its matching response frame.
    pub async fn exchange(
        &self,
        cmd: u16,
        payload: &[u8],
        call_timeout: Option<Duration>,
    ) -> Result<(Pm5Response, Vec<String>)> {
        let _call = self.call_lock.lock().await;
        let encoded = encode_ng_command(cmd, payload, self.use_crc)?;

        let (rx_tx, rx_rx) = oneshot::channel();
        let mut reset_guard = PendingReset {
            shared: &self.shared,
            armed: false,
        };
        {
            let mut guard = self
                .shared
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some(PendingExchange {
                expected_cmd: cmd,
                debug_lines: Vec::new(),
                tx: rx_tx,
            });
            reset_guard.armed = true;
        }

        let (write_tx, write_rx) = oneshot::channel();
        self.write_tx
            .send(WriteRequest {
                data: encoded,
                done: write_tx,
            })
            .await
            .map_err(|_| Error::NotConnected)?;
        write_rx.await.map_err(|_| Error::NotConnected)??;

        let effective = call_timeout.unwrap_or(self.default_timeout);
        let result = match timeout(effective, rx_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(Error::NotConnected),
            Err(_) => Err(Error::Timeout),
        };
        reset_guard.armed = false;
        result
    }

    async fn call_checked(
        &self,
        cmd: u16,
        payload: &[u8],
        call_timeout: Option<Duration>,
    ) -> Result<Pm5Response> {
        let (resp, _dbg) = self.exchange(cmd, payload, call_timeout).await?;
        if resp.status != PM3_SUCCESS {
            return Err(Error::Rpc(format!(
                "PM5 command 0x{cmd:04X} failed with status {}",
                resp.status
            )));
        }
        Ok(resp)
    }

    pub async fn ping(&self, token: &[u8]) -> Result<Vec<u8>> {
        let resp = self.call_checked(CMD_PING, token, None).await?;
        Ok(resp.data)
    }

    pub async fn version(&self) -> Result<Pm5Version> {
        let resp = self.call_checked(CMD_VERSION, &[], None).await?;
        Pm5Version::parse(&resp.data)
    }

    pub async fn capabilities(&self) -> Result<Pm5Capabilities> {
        let resp = self.call_checked(CMD_CAPABILITIES, &[], None).await?;
        Pm5Capabilities::parse(&resp.data)
    }

    pub async fn battery(&self) -> Result<Pm5Battery> {
        let resp = self
            .call_checked(CMD_PM5_BWM_GET_BATTERY, &[], None)
            .await?;
        Pm5Battery::parse(&resp.data)
    }

    pub async fn cep_status(&self) -> Result<Pm5CepStatus> {
        let resp = self.call_checked(CMD_CEP_STATUS, &[], None).await?;
        Pm5CepStatus::parse(&resp.data)
    }

    pub async fn ble_status(&self) -> Result<Pm5BleStatus> {
        let resp = self
            .call_checked(CMD_PM5_BWM_BLE, &[BWM_BLE_ACTION_STATUS], None)
            .await?;
        Pm5BleStatus::parse(&resp.data)
    }

    pub async fn ble_get_name(&self) -> Result<String> {
        let resp = self
            .call_checked(CMD_PM5_BWM_BLE_NAME, &[BWM_BLE_NAME_ACTION_GET], None)
            .await?;
        let end = resp
            .data
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(resp.data.len());
        Ok(String::from_utf8_lossy(&resp.data[..end]).into_owned())
    }

    pub async fn ble_set_name(&self, name: &str) -> Result<()> {
        if name.is_empty() || name.len() > BWM_BLE_NAME_MAX_LEN {
            return Err(Error::Encode(format!(
                "BLE name must be 1..={BWM_BLE_NAME_MAX_LEN} bytes"
            )));
        }
        let mut payload = Vec::with_capacity(1 + name.len());
        payload.push(BWM_BLE_NAME_ACTION_SET);
        payload.extend_from_slice(name.as_bytes());
        self.call_checked(CMD_PM5_BWM_BLE_NAME, &payload, None)
            .await?;
        Ok(())
    }

    pub async fn ble_set_pairing(
        &self,
        enabled: bool,
        passkey: Option<&str>,
    ) -> Result<Pm5BleStatus> {
        if let Some(key) = passkey {
            if key.len() != 6 || !key.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::Encode(
                    "BLE pairing passkey must be 6 ASCII digits".into(),
                ));
            }
            let mut payload = Vec::with_capacity(7);
            payload.push(BWM_BLE_ACTION_KEY);
            payload.extend_from_slice(key.as_bytes());
            self.call_checked(CMD_PM5_BWM_BLE, &payload, None).await?;
        }
        let resp = self
            .call_checked(
                CMD_PM5_BWM_BLE,
                &[BWM_BLE_ACTION_PAIRING, u8::from(enabled)],
                None,
            )
            .await?;
        Pm5BleStatus::parse(&resp.data)
    }

    pub async fn wifi_status(&self) -> Result<Pm5WifiStatus> {
        let resp = self
            .call_checked(CMD_PM5_BWM_WIFI, &[BWM_WIFI_ACTION_STATUS], None)
            .await?;
        Pm5WifiStatus::parse_status(&resp.data)
    }

    pub async fn wifi_start(
        &self,
        ssid: &str,
        password: &str,
        hostname: &str,
        port: u16,
    ) -> Result<Pm5WifiStatus> {
        if ssid.is_empty() {
            return Err(Error::Encode("Wi-Fi SSID cannot be empty".into()));
        }
        let mut payload = Vec::with_capacity(6 + ssid.len() + password.len() + hostname.len());
        payload.push(BWM_WIFI_ACTION_START);
        payload.extend_from_slice(&port.to_le_bytes());
        payload.extend_from_slice(ssid.as_bytes());
        payload.push(0);
        payload.extend_from_slice(password.as_bytes());
        payload.push(0);
        payload.extend_from_slice(hostname.as_bytes());
        payload.push(0);

        let resp = self
            .call_checked(CMD_PM5_BWM_WIFI, &payload, Some(Duration::from_secs(30)))
            .await?;
        if resp.data.len() < 4 {
            return Err(Error::UnexpectedResponse);
        }
        let ip = format!(
            "{}.{}.{}.{}",
            resp.data[0], resp.data[1], resp.data[2], resp.data[3]
        );
        Ok(Pm5WifiStatus {
            connected: ip != "0.0.0.0",
            state: 2,
            state_name: "connected".into(),
            ip: if ip == "0.0.0.0" { None } else { Some(ip) },
        })
    }

    pub async fn wifi_stop(&self) -> Result<()> {
        self.call_checked(
            CMD_PM5_BWM_WIFI,
            &[BWM_WIFI_ACTION_STOP],
            Some(Duration::from_secs(20)),
        )
        .await?;
        Ok(())
    }

    pub async fn autooff_status(&self) -> Result<Pm5AutoOffStatus> {
        let resp = self
            .call_checked(CMD_PM5_BWM_AUTOOFF, &[BWM_AUTOOFF_ACTION_GET], None)
            .await?;
        Pm5AutoOffStatus::parse(&resp.data)
    }

    pub async fn autooff_set(
        &self,
        enabled: Option<bool>,
        idle_s: Option<u32>,
        unplug_enabled: Option<bool>,
    ) -> Result<Pm5AutoOffStatus> {
        let mut payload = Vec::with_capacity(7);
        payload.push(BWM_AUTOOFF_ACTION_SET);
        payload.push(enabled.map(u8::from).unwrap_or(BWM_AUTOOFF_KEEP_U8));
        payload.extend_from_slice(&idle_s.unwrap_or(BWM_AUTOOFF_KEEP_U32).to_le_bytes());
        if let Some(unplug) = unplug_enabled {
            payload.push(u8::from(unplug));
        }
        let resp = self
            .call_checked(CMD_PM5_BWM_AUTOOFF, &payload, None)
            .await?;
        Pm5AutoOffStatus::parse(&resp.data)
    }

    pub async fn powersave_status(&self) -> Result<bool> {
        let resp = self
            .call_checked(CMD_PM5_BWM_POWERSAVE, &[BWM_POWERSAVE_ACTION_GET], None)
            .await?;
        Ok(resp.data.first().copied().unwrap_or(0) != 0)
    }

    pub async fn powersave_set(&self, enabled: bool) -> Result<bool> {
        let resp = self
            .call_checked(
                CMD_PM5_BWM_POWERSAVE,
                &[BWM_POWERSAVE_ACTION_SET, u8::from(enabled)],
                None,
            )
            .await?;
        Ok(resp.data.first().copied().unwrap_or(0) != 0)
    }

    pub async fn rgb_set(&self, r: u8, g: u8, b: u8) -> Result<()> {
        self.call_checked(CMD_PM5_RGB_SET, &[r, g, b], None).await?;
        Ok(())
    }

    pub async fn rtttl(&self, tune: &str) -> Result<()> {
        if tune.is_empty() || tune.len() > 2047 {
            return Err(Error::Encode("RTTTL tune must be 1..=2047 bytes".into()));
        }
        let mut payload = Vec::with_capacity(tune.len() + 1);
        payload.extend_from_slice(tune.as_bytes());
        payload.push(0);
        self.call_checked(CMD_PM5_RTTTL, &payload, Some(Duration::from_secs(20)))
            .await?;
        Ok(())
    }

    pub async fn tune(&self) -> Result<Pm5AntennaTuning> {
        // Firmware sweeps LF divisors and measures HF voltage (~10-12 s).
        let resp = self
            .call_checked(
                CMD_MEASURE_ANTENNA_TUNING,
                &[],
                Some(Duration::from_secs(25)),
            )
            .await?;
        Pm5AntennaTuning::parse(&resp.data)
    }

    /// Reads one ISO 14443-A tag in the field (`Ok(None)` when no tag is present).
    pub async fn hf_14a_read(&self) -> Result<Option<Iso14aCard>> {
        // iso14a_raw_cmd_t: flags(4) + timeout(4) + wait_us(4) + len(2) + lenbits(2)
        let flags = ISO14A_CONNECT | ISO14A_CLEARTRACE;
        let mut payload = Vec::with_capacity(16);
        payload.extend_from_slice(&flags.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&0u16.to_le_bytes());
        payload.extend_from_slice(&0u16.to_le_bytes());
        let resp = self
            .call_checked(CMD_HF_ISO14443A_READER, &payload, None)
            .await?;
        Iso14aCard::parse_reader_reply(&resp.data)
    }

    /// Collects core, battery, CEP, BLE, and Wi-Fi status in one pass.
    pub async fn info(&self) -> Result<Pm5Info> {
        let version = self.version().await?;
        let capabilities = self.capabilities().await?;
        let battery = if capabilities.compiled_with_bwm {
            self.battery().await.ok()
        } else {
            None
        };
        let cep = if capabilities.compiled_with_cep {
            self.cep_status().await.ok()
        } else {
            None
        };
        let ble = if capabilities.compiled_with_bwm {
            self.ble_status().await.ok()
        } else {
            None
        };
        let wifi = if capabilities.compiled_with_bwm {
            self.wifi_status().await.ok()
        } else {
            None
        };
        Ok(Pm5Info {
            version,
            capabilities,
            battery,
            cep,
            ble,
            wifi,
        })
    }

    pub async fn stop(&self) {
        let _ = self.shared.shutdown.send(true);
        if let Some(handle) = self.reader.lock().await.take() {
            let _ = handle.await;
        }
    }
}
