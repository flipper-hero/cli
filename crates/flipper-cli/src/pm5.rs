//! Proxmark 5 CLI commands over USB, BWM BLE, BWM Wi-Fi TCP, and Flipper Zero CEP bridge.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use clap::{Args, Subcommand, ValueEnum};
use flipper_core::client::Transport;
use flipper_core::pm5::{Iso14aCard, Pm5Client, Pm5FlipperTransport, Pm5TcpTransport};
use flipper_core::FlipperPath;
use flipper_usb::Pm5UsbTransport;

use crate::connect::{ConnectOptions, Link};
use crate::output::{emit, EXIT_OK};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Pm5TransportChoice {
    /// `--host` TCP if given, else PM5 USB, then PM5 BLE, then Flipper CEP bridge.
    Auto,
    /// Force USB CDC-ACM (`0x9AC4:0x4B8F`).
    Usb,
    /// Force BWM Bluetooth LE (`0xAE86`/`0xAE88`).
    Ble,
    /// Force BWM Wi-Fi TCP (`--host <IP_OR_HOST[:PORT]>`).
    Tcp,
    /// Bridge through a connected Flipper Zero running `/ext/apps/GPIO/pm5_bridge.fap`.
    Flipper,
}

#[derive(Args)]
pub struct Pm5Args {
    /// PM5 transport to use (`auto` picks `--host` TCP, else USB, then BLE, then Flipper bridge).
    #[arg(long, value_enum, default_value = "auto", global = true)]
    pub pm5_transport: Pm5TransportChoice,

    /// PM5 USB serial port path (e.g. /dev/cu.usbmodem101).
    #[arg(long, global = true)]
    pub pm5_port: Option<String>,

    /// PM5 BLE device id or advertised name from `flipper pm5 scan`.
    #[arg(long, global = true)]
    pub pm5_device: Option<String>,

    /// PM5 BWM Wi-Fi TCP host[:port] (default port 18888).
    #[arg(long, global = true)]
    pub host: Option<String>,

    #[command(subcommand)]
    pub action: Pm5Action,
}

#[derive(Subcommand)]
pub enum Pm5Action {
    /// List USB serial ports that look like a Proxmark 5.
    Ports,
    /// Scan for Proxmark 5 BWM peripherals over Bluetooth LE.
    Scan {
        #[arg(short, long, default_value_t = 4)]
        duration: u64,
    },
    /// Firmware, capabilities, battery, CEP, BLE and Wi-Fi status in one shot.
    Info,
    /// BWM battery fuel-gauge telemetry.
    Battery,
    /// Measure LF and HF antenna tuning voltages and peak resonance.
    Tune,
    /// Flash the PM5 RGB LED and play a short RTTTL chime so it can be found.
    Alert,
    /// Set the PM5 antenna RGB LED color (0 0 0 releases it back to power indicator).
    Rgb { r: u8, g: u8, b: u8 },
    /// Manage the BWM (ESP32-C2) BLE, Wi-Fi, and power settings.
    Bwm {
        #[command(subcommand)]
        action: BwmAction,
    },
    /// Read one ISO 14443-A tag and optionally save a Flipper `.nfc` file.
    Hf14a {
        /// Write the detected tag directly onto a connected Flipper Zero (e.g. /ext/nfc/badge.nfc).
        #[arg(long)]
        save_to_flipper: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum BwmAction {
    /// Show BWM BLE status, address, pairing mode, and TX power.
    BleStatus,
    /// Get or set the BWM BLE advertising name (1..15 bytes; reboots BWM on set).
    Name {
        #[arg(long)]
        set: Option<String>,
    },
    /// Show BWM Wi-Fi STA and IP status.
    WifiStatus,
    /// Join a Wi-Fi AP and start the BWM TCP server.
    WifiUp {
        #[arg(long)]
        ssid: String,
        #[arg(long, default_value = "")]
        pwd: String,
        #[arg(long, default_value_t = 18888)]
        port: u16,
        #[arg(long, default_value = "Proxmark5")]
        hostname: String,
    },
    /// Stop Wi-Fi and return BWM to BLE-only mode.
    WifiStop,
    /// Show or configure PM5 automatic power-off (USB unplug / battery idle).
    Autooff {
        #[arg(long, conflicts_with = "off")]
        on: bool,
        #[arg(long)]
        off: bool,
        #[arg(long)]
        idle: Option<u32>,
        #[arg(long)]
        unplug: Option<String>,
    },
    /// Show or configure BWM ESP32-C2 power-saving mode.
    Powersave {
        #[arg(long, conflicts_with = "off")]
        on: bool,
        #[arg(long)]
        off: bool,
    },
}

enum Pm5Link {
    Usb(Pm5Client<Pm5UsbTransport>),
    #[cfg(feature = "ble")]
    Ble(Pm5Client<flipper_ble::Pm5BleTransport>),
    Tcp(Pm5Client<Pm5TcpTransport>),
    FlipperUsb(
        Pm5Client<Pm5FlipperTransport<flipper_usb::UsbTransport>>,
        Arc<flipper_core::Client<flipper_usb::UsbTransport>>,
    ),
    #[cfg(feature = "ble")]
    FlipperBle(
        Pm5Client<Pm5FlipperTransport<flipper_ble::BleTransport>>,
        Arc<flipper_core::Client<flipper_ble::BleTransport>>,
    ),
}

enum FlipperHandle {
    Usb(Arc<flipper_core::Client<flipper_usb::UsbTransport>>),
    #[cfg(feature = "ble")]
    Ble(Arc<flipper_core::Client<flipper_ble::BleTransport>>),
}

impl FlipperHandle {
    async fn save_nfc(&self, path: &str, data: &[u8]) -> anyhow::Result<()> {
        match self {
            Self::Usb(client) => save_nfc_to_flipper(client, path, data).await,
            #[cfg(feature = "ble")]
            Self::Ble(client) => save_nfc_to_flipper(client, path, data).await,
        }
    }

    async fn stop(self) {
        match self {
            Self::Usb(client) => {
                if let Ok(owned) = Arc::try_unwrap(client) {
                    owned.stop().await;
                }
            }
            #[cfg(feature = "ble")]
            Self::Ble(client) => {
                if let Ok(owned) = Arc::try_unwrap(client) {
                    owned.stop().await;
                }
            }
        }
    }
}

enum Outcome {
    Done(i32),
    SaveNfc { card: Iso14aCard, path: String },
}

impl Pm5Link {
    async fn open(
        args: &Pm5Args,
        flipper_options: &ConnectOptions,
        timeout: Duration,
    ) -> anyhow::Result<Self> {
        let choice = match args.pm5_transport {
            Pm5TransportChoice::Auto if args.host.is_some() => Pm5TransportChoice::Tcp,
            other => other,
        };
        match choice {
            Pm5TransportChoice::Usb => Ok(Self::Usb(Self::usb_retried(args, timeout).await?)),
            #[cfg(feature = "ble")]
            Pm5TransportChoice::Ble => Ok(Self::Ble(Self::ble_retried(args, timeout).await?)),
            #[cfg(not(feature = "ble"))]
            Pm5TransportChoice::Ble => {
                bail!(
                    "this build has no Bluetooth support; use USB, TCP (--host), or Flipper bridge"
                )
            }
            Pm5TransportChoice::Tcp => {
                let target = args
                    .host
                    .as_deref()
                    .context("--host <IP[:PORT]> is required for --pm5-transport tcp")?;
                let transport = Pm5TcpTransport::connect(target, timeout).await?;
                Ok(Self::Tcp(Pm5Client::start(transport, timeout, true)))
            }
            Pm5TransportChoice::Flipper => Self::flipper(flipper_options, timeout).await,
            Pm5TransportChoice::Auto => {
                let mut errors: Vec<String> = Vec::new();
                match flipper_usb::find_pm5_port(args.pm5_port.as_deref()) {
                    Ok(_) => match Self::usb_retried(args, timeout).await {
                        Ok(client) => return Ok(Self::Usb(client)),
                        Err(error) => {
                            eprintln!(
                                "pm5 usb connect failed ({error:#}); trying wireless / bridge"
                            );
                            errors.push(format!("usb: {error:#}"));
                        }
                    },
                    Err(error) => errors.push(format!("usb: {error}")),
                }
                #[cfg(feature = "ble")]
                match Self::ble_retried(args, timeout).await {
                    Ok(client) => return Ok(Self::Ble(client)),
                    Err(error) => errors.push(format!("ble: {error:#}")),
                }
                match Self::flipper(flipper_options, timeout).await {
                    Ok(link) => Ok(link),
                    Err(error) => {
                        errors.push(format!("flipper: {error:#}"));
                        bail!("no PM5 reachable ({})", errors.join("; "))
                    }
                }
            }
        }
    }

    async fn flipper(flipper_options: &ConnectOptions, timeout: Duration) -> anyhow::Result<Self> {
        let link = Link::open(flipper_options)
            .await
            .context("connecting to Flipper Zero for PM5 CEP bridge failed")?;
        let startup_timeout = timeout.max(Duration::from_secs(6));
        match link {
            Link::Usb(client) => {
                let flipper = Arc::new(client);
                match Pm5FlipperTransport::connect(Arc::clone(&flipper), startup_timeout).await {
                    Ok(transport) => Ok(Self::FlipperUsb(
                        Pm5Client::start(transport, timeout, true),
                        flipper,
                    )),
                    Err(error) => {
                        if let Ok(owned) = Arc::try_unwrap(flipper) {
                            owned.stop().await;
                        }
                        Err(anyhow::anyhow!("{error}"))
                    }
                }
            }
            #[cfg(feature = "ble")]
            Link::Ble(client) => {
                let flipper = Arc::new(client);
                match Pm5FlipperTransport::connect(Arc::clone(&flipper), startup_timeout).await {
                    Ok(transport) => Ok(Self::FlipperBle(
                        Pm5Client::start(transport, timeout, true),
                        flipper,
                    )),
                    Err(error) => {
                        if let Ok(owned) = Arc::try_unwrap(flipper) {
                            owned.stop().await;
                        }
                        Err(anyhow::anyhow!("{error}"))
                    }
                }
            }
        }
    }

    async fn usb_retried(
        args: &Pm5Args,
        timeout: Duration,
    ) -> anyhow::Result<Pm5Client<Pm5UsbTransport>> {
        match Self::usb(args, timeout).await {
            Ok(client) => Ok(client),
            Err(first) => {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Self::usb(args, timeout)
                    .await
                    .map_err(|second| anyhow::anyhow!("{first}; retry also failed: {second}"))
            }
        }
    }

    async fn usb(args: &Pm5Args, timeout: Duration) -> anyhow::Result<Pm5Client<Pm5UsbTransport>> {
        let port = args.pm5_port.clone();
        let transport = tokio::task::spawn_blocking(move || {
            Pm5UsbTransport::open(port.as_deref()).map_err(|error| anyhow::anyhow!("{error}"))
        })
        .await??;
        Ok(Pm5Client::start(transport, timeout, false))
    }

    #[cfg(feature = "ble")]
    async fn ble_retried(
        args: &Pm5Args,
        timeout: Duration,
    ) -> anyhow::Result<Pm5Client<flipper_ble::Pm5BleTransport>> {
        match Self::ble(args, timeout).await {
            Ok(client) => Ok(client),
            Err(first) => {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Self::ble(args, timeout)
                    .await
                    .map_err(|second| anyhow::anyhow!("{first}; retry also failed: {second}"))
            }
        }
    }

    #[cfg(feature = "ble")]
    async fn ble(
        args: &Pm5Args,
        timeout: Duration,
    ) -> anyhow::Result<Pm5Client<flipper_ble::Pm5BleTransport>> {
        let adapter = flipper_ble::pm5_adapter()
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let transport = flipper_ble::Pm5BleTransport::connect(&adapter, args.pm5_device.as_deref())
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(Pm5Client::start(transport, timeout, true))
    }
}

pub async fn run(
    args: &Pm5Args,
    flipper_options: &ConnectOptions,
    json: bool,
) -> anyhow::Result<i32> {
    match &args.action {
        Pm5Action::Ports => return ports(json),
        Pm5Action::Scan { duration } => return scan(Duration::from_secs(*duration), json).await,
        _ => {}
    }

    let link = Pm5Link::open(args, flipper_options, flipper_options.timeout)
        .await
        .context("connecting to the proxmark 5 failed")?;

    let (outcome, flipper_handle): (anyhow::Result<Outcome>, Option<FlipperHandle>) = match link {
        Pm5Link::Usb(client) => {
            let res = dispatch_connected(&client, &args.action, json).await;
            client.stop().await;
            (res, None)
        }
        #[cfg(feature = "ble")]
        Pm5Link::Ble(client) => {
            let res = dispatch_connected(&client, &args.action, json).await;
            client.stop().await;
            (res, None)
        }
        Pm5Link::Tcp(client) => {
            let res = dispatch_connected(&client, &args.action, json).await;
            client.stop().await;
            (res, None)
        }
        Pm5Link::FlipperUsb(client, flipper) => {
            let res = dispatch_connected(&client, &args.action, json).await;
            client.stop().await;
            (res, Some(FlipperHandle::Usb(flipper)))
        }
        #[cfg(feature = "ble")]
        Pm5Link::FlipperBle(client, flipper) => {
            let res = dispatch_connected(&client, &args.action, json).await;
            client.stop().await;
            (res, Some(FlipperHandle::Ble(flipper)))
        }
    };

    let final_res = finish_outcome(outcome, flipper_handle.as_ref(), flipper_options, json).await;
    if let Some(handle) = flipper_handle {
        handle.stop().await;
    }
    final_res
}

async fn finish_outcome(
    outcome: anyhow::Result<Outcome>,
    existing_flipper: Option<&FlipperHandle>,
    flipper_options: &ConnectOptions,
    json: bool,
) -> anyhow::Result<i32> {
    match outcome? {
        Outcome::Done(code) => Ok(code),
        Outcome::SaveNfc { card, path } => {
            let nfc_text = card.to_flipper_nfc();
            if let Some(handle) = existing_flipper {
                handle.save_nfc(&path, nfc_text.as_bytes()).await?;
            } else {
                let flip = Link::open(flipper_options)
                    .await
                    .context("connecting to Flipper Zero to save .nfc failed")?;
                let write_res = match flip {
                    Link::Usb(fc) => {
                        let r = save_nfc_to_flipper(&fc, &path, nfc_text.as_bytes()).await;
                        fc.stop().await;
                        r
                    }
                    #[cfg(feature = "ble")]
                    Link::Ble(fc) => {
                        let r = save_nfc_to_flipper(&fc, &path, nfc_text.as_bytes()).await;
                        fc.stop().await;
                        r
                    }
                };
                write_res?;
            }
            emit_hf14a(&card, &nfc_text, Some(&path), json);
            Ok(EXIT_OK)
        }
    }
}

fn ports(json: bool) -> anyhow::Result<i32> {
    let found = flipper_usb::list_pm5_ports().map_err(|error| anyhow::anyhow!("{error}"))?;
    let value = serde_json::json!(found
        .iter()
        .map(|p| serde_json::json!({ "port": p.port, "serial": p.serial }))
        .collect::<Vec<_>>());
    let human = found
        .iter()
        .map(|p| format!("{}  {}\n", p.port, p.serial.as_deref().unwrap_or("")))
        .collect::<String>()
        + if found.is_empty() {
            "no proxmark 5 over USB\n"
        } else {
            ""
        };
    emit(json, value, human);
    Ok(EXIT_OK)
}

#[cfg(feature = "ble")]
async fn scan(duration: Duration, json: bool) -> anyhow::Result<i32> {
    let adapter = flipper_ble::pm5_adapter()
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    eprintln!("scanning for Proxmark 5 for {}s...", duration.as_secs());
    let found = flipper_ble::scan_pm5(&adapter, duration)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let value = serde_json::json!(found
        .iter()
        .map(|p| serde_json::json!({ "id": p.id, "name": p.name, "rssi": p.rssi }))
        .collect::<Vec<_>>());
    let human = {
        let mut text = String::new();
        for p in &found {
            text.push_str(&format!("{:<40} {:>4} dBm  {}\n", p.name, p.rssi, p.id));
        }
        if found.is_empty() {
            text.push_str("no proxmark 5 found; is BWM BLE enabled and advertising?\n");
        }
        text
    };
    emit(json, value, human);
    Ok(EXIT_OK)
}

#[cfg(not(feature = "ble"))]
async fn scan(_duration: Duration, _json: bool) -> anyhow::Result<i32> {
    bail!("this build has no Bluetooth support; use USB or TCP (--host)")
}

async fn dispatch_connected<T: Transport>(
    client: &Pm5Client<T>,
    action: &Pm5Action,
    json: bool,
) -> anyhow::Result<Outcome> {
    match action {
        Pm5Action::Info => {
            let info = client.info().await.context("pm5 info failed")?;
            let value = serde_json::to_value(&info)?;
            let mut human = format!("{}\n", info.version.arm_text);
            human.push_str(&format!(
                "capabilities: pm5={} bwm={} cep={} bigbuf={} max_cmd={}\n",
                info.capabilities.is_pm5,
                info.capabilities.compiled_with_bwm,
                info.capabilities.compiled_with_cep,
                info.capabilities.bigbuf_size,
                info.capabilities.max_cmd_data_size,
            ));
            if let Some(bat) = &info.battery {
                human.push_str(&format!(
                    "battery: {}% ({} mV, {} mA, {}, {}/{} mAh, health {}%, {:.1} C)\n",
                    bat.soc_pct,
                    bat.voltage_mv,
                    bat.current_ma,
                    bat.charge_status,
                    bat.remaining_mah,
                    bat.full_charge_mah,
                    bat.health_pct,
                    bat.temp_c,
                ));
            }
            if let Some(ble) = &info.ble {
                human.push_str(&format!(
                    "ble: {} (name={}, addr={}, pairing={})\n",
                    ble.state,
                    ble.name,
                    ble.address.as_deref().unwrap_or("?"),
                    ble.bonding
                        .map(|b| if b { "on" } else { "off" })
                        .unwrap_or("?"),
                ));
            }
            if let Some(wifi) = &info.wifi {
                human.push_str(&format!(
                    "wifi: {} ({})\n",
                    wifi.state_name,
                    wifi.ip.as_deref().unwrap_or("no ip"),
                ));
            }
            emit(json, value, human);
            Ok(Outcome::Done(EXIT_OK))
        }
        Pm5Action::Battery => {
            let bat = client.battery().await.context("pm5 battery failed")?;
            let value = serde_json::to_value(&bat)?;
            let human = format!(
                "battery {}% ({} mV, {} mA, {}, health {}%, {:.1} C)\n",
                bat.soc_pct,
                bat.voltage_mv,
                bat.current_ma,
                bat.charge_status,
                bat.health_pct,
                bat.temp_c
            );
            emit(json, value, human);
            Ok(Outcome::Done(EXIT_OK))
        }
        Pm5Action::Tune => {
            eprintln!("measuring PM5 LF and HF antennas (~10s)...");
            let tune = client.tune().await.context("pm5 tune failed")?;
            let value = serde_json::to_value(&tune)?;
            let human = format!(
                "LF 125 kHz: {:.2} V\nLF 134 kHz: {:.2} V\nLF peak:    {:.2} V @ {:.2} kHz ({})\nHF 13.56M:  {:.2} V ({})\n",
                tune.lf_125_mv as f32 / 1000.0,
                tune.lf_134_mv as f32 / 1000.0,
                tune.peak_mv as f32 / 1000.0,
                tune.peak_khz,
                if tune.lf_ok { "ok" } else { "low" },
                tune.hf_mv as f32 / 1000.0,
                if tune.hf_ok { "ok" } else { "low" },
            );
            emit(json, value, human);
            Ok(Outcome::Done(EXIT_OK))
        }
        Pm5Action::Rgb { r, g, b } => {
            client.rgb_set(*r, *g, *b).await.context("pm5 rgb failed")?;
            emit(
                json,
                serde_json::json!({ "r": r, "g": g, "b": b }),
                format!("rgb set to ({r}, {g}, {b})\n"),
            );
            Ok(Outcome::Done(EXIT_OK))
        }
        Pm5Action::Alert => {
            client
                .rgb_set(255, 110, 0)
                .await
                .context("pm5 alert rgb failed")?;
            let rtttl_res = client.rtttl("fh:d=8,o=6,b=200:c,e,g").await;
            let _ = client.rgb_set(0, 0, 0).await;
            rtttl_res.context("pm5 alert buzzer failed")?;
            emit(json, serde_json::json!({}), "flashed RGB LED and beeped\n");
            Ok(Outcome::Done(EXIT_OK))
        }
        Pm5Action::Bwm { action } => {
            let code = handle_bwm(client, action, json).await?;
            Ok(Outcome::Done(code))
        }
        Pm5Action::Hf14a { save_to_flipper } => {
            let card = client
                .hf_14a_read()
                .await
                .context("pm5 hf-14a read failed")?;
            let Some(card) = card else {
                emit(
                    json,
                    serde_json::json!({ "found": false }),
                    "no ISO 14443-A tag found\n",
                );
                return Ok(Outcome::Done(EXIT_OK));
            };
            if let Some(target) = save_to_flipper {
                let normalized = FlipperPath::normalize(target).context("invalid Flipper path")?;
                return Ok(Outcome::SaveNfc {
                    card,
                    path: normalized,
                });
            }
            let nfc_text = card.to_flipper_nfc();
            emit_hf14a(&card, &nfc_text, None, json);
            Ok(Outcome::Done(EXIT_OK))
        }
        Pm5Action::Ports | Pm5Action::Scan { .. } => unreachable!("handled before connecting"),
    }
}

fn emit_hf14a(card: &Iso14aCard, nfc_text: &str, saved_path: Option<&str>, json: bool) {
    emit(
        json,
        serde_json::json!({
            "found": true,
            "card": card,
            "flipper_nfc": nfc_text,
            "saved_to_flipper": saved_path,
        }),
        format!(
            "UID:  {}\nATQA: {}\nSAK:  {}\n{}{}",
            card.uid_hex,
            card.atqa_hex,
            card.sak_hex,
            card.ats_hex
                .as_deref()
                .map(|a| format!("ATS:  {a}\n"))
                .unwrap_or_default(),
            saved_path
                .map(|p| format!("saved to Flipper: {p}\n"))
                .unwrap_or_default(),
        ),
    );
}

async fn save_nfc_to_flipper<T: Transport>(
    flipper: &flipper_core::Client<T>,
    path: &str,
    data: &[u8],
) -> anyhow::Result<()> {
    if let Some((parent, _)) = path.rsplit_once('/') {
        if !parent.is_empty() && parent != "/ext" {
            flipper
                .make_directories(parent)
                .await
                .with_context(|| format!("creating {parent} on Flipper failed"))?;
        }
    }
    flipper
        .write(path, data)
        .await
        .with_context(|| format!("writing {path} to Flipper failed"))
}

async fn handle_bwm<T: Transport>(
    client: &Pm5Client<T>,
    action: &BwmAction,
    json: bool,
) -> anyhow::Result<i32> {
    match action {
        BwmAction::BleStatus => {
            let status = client.ble_status().await.context("bwm ble status failed")?;
            emit(
                json,
                serde_json::to_value(&status)?,
                format!(
                    "BLE: {} (name={}, addr={}, pairing={}, bonded={})\n",
                    status.state,
                    status.name,
                    status.address.as_deref().unwrap_or("?"),
                    status
                        .bonding
                        .map(|b| if b { "on" } else { "off" })
                        .unwrap_or("?"),
                    status.bonded_count.unwrap_or(0),
                ),
            );
        }
        BwmAction::Name { set } => {
            if let Some(name) = set {
                client
                    .ble_set_name(name)
                    .await
                    .context("setting BLE name failed")?;
                emit(
                    json,
                    serde_json::json!({ "name": name, "rebooted_bwm": true }),
                    format!("BLE name set to '{name}' (BWM rebooted)\n"),
                );
            } else {
                let name = client
                    .ble_get_name()
                    .await
                    .context("reading BLE name failed")?;
                emit(
                    json,
                    serde_json::json!({ "name": name }),
                    format!("BLE name: {name}\n"),
                );
            }
        }
        BwmAction::WifiStatus => {
            let status = client
                .wifi_status()
                .await
                .context("bwm wifi status failed")?;
            emit(
                json,
                serde_json::to_value(&status)?,
                format!(
                    "WiFi: {} ({})\n",
                    status.state_name,
                    status.ip.as_deref().unwrap_or("no ip"),
                ),
            );
        }
        BwmAction::WifiUp {
            ssid,
            pwd,
            port,
            hostname,
        } => {
            let status = client
                .wifi_start(ssid, pwd, hostname, *port)
                .await
                .context("bwm wifi bring-up failed")?;
            emit(
                json,
                serde_json::json!({
                    "status": status,
                    "port": port,
                    "hostname": hostname,
                }),
                format!(
                    "WiFi connected: ip={} port={port} hostname={hostname}\n",
                    status.ip.as_deref().unwrap_or("unknown"),
                ),
            );
        }
        BwmAction::WifiStop => {
            client.wifi_stop().await.context("bwm wifi stop failed")?;
            emit(
                json,
                serde_json::json!({ "stopped": true }),
                "WiFi stopped (BLE only)\n",
            );
        }
        BwmAction::Autooff {
            on,
            off,
            idle,
            unplug,
        } => {
            let enabled = if *on {
                Some(true)
            } else if *off {
                Some(false)
            } else {
                None
            };
            let unplug_enabled = match unplug.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("on") | Some("true") | Some("1") => Some(true),
                Some("off") | Some("false") | Some("0") => Some(false),
                Some(other) => bail!("invalid --unplug value '{other}' (expected on|off)"),
                None => None,
            };
            let status = if enabled.is_some() || idle.is_some() || unplug_enabled.is_some() {
                client
                    .autooff_set(enabled, *idle, unplug_enabled)
                    .await
                    .context("bwm autooff update failed")?
            } else {
                client
                    .autooff_status()
                    .await
                    .context("bwm autooff status failed")?
            };
            emit(
                json,
                serde_json::to_value(&status)?,
                format!(
                    "autooff: enabled={}, idle={}s, unplug={}\n",
                    status.enabled, status.idle_s, status.unplug_enabled
                ),
            );
        }
        BwmAction::Powersave { on, off } => {
            let state = if *on {
                client.powersave_set(true).await?
            } else if *off {
                client.powersave_set(false).await?
            } else {
                client.powersave_status().await?
            };
            emit(
                json,
                serde_json::json!({ "powersave": state }),
                format!("BWM powersave: {}\n", if state { "on" } else { "off" }),
            );
        }
    }
    Ok(EXIT_OK)
}
