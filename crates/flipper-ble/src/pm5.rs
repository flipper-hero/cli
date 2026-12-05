//! Bluetooth LE GATT transport for the Proxmark 5 BWM (`0xAE86` / `0xAE88`).

use std::time::Duration;

use btleplug::api::{Central, CharPropFlags, Manager as _, Peripheral as _, ScanFilter, WriteType};
use btleplug::platform::{Adapter, Manager, Peripheral};
use flipper_core::error::{Error, Result};
use flipper_core::Transport;
use futures::StreamExt;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::BleError;

/// GATT service and combined RX/TX SPP characteristic exposed by the PM5 BWM ESP32-C2.
pub mod pm5_uuids {
    use uuid::Uuid;

    pub const SERVICE: &str = "0000ae86-0000-1000-8000-00805f9b34fb";
    pub const DATA_CHAR: &str = "0000ae88-0000-1000-8000-00805f9b34fb";

    pub fn service() -> Uuid {
        Uuid::parse_str(SERVICE).expect("constant UUID must parse")
    }

    pub fn data_char() -> Uuid {
        Uuid::parse_str(DATA_CHAR).expect("constant UUID must parse")
    }
}

/// A Proxmark 5 seen during a BLE scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPm5 {
    pub id: String,
    pub name: String,
    pub rssi: i16,
}

fn is_pm5_properties(properties: &btleplug::api::PeripheralProperties) -> bool {
    let service = pm5_uuids::service();
    properties.services.contains(&service)
        || properties
            .local_name
            .as_deref()
            .is_some_and(|name| name.to_ascii_lowercase().contains("proxmark"))
}

async fn pm5_name_of(peripheral: &Peripheral) -> String {
    peripheral
        .properties()
        .await
        .ok()
        .flatten()
        .and_then(|props| props.local_name)
        .unwrap_or_else(|| "Proxmark5".to_owned())
}

async fn scan_pm5_peripherals(
    adapter: &Adapter,
    duration: Duration,
) -> std::result::Result<Vec<(Peripheral, DiscoveredPm5)>, BleError> {
    adapter
        .start_scan(ScanFilter::default())
        .await
        .map_err(|error| BleError::Btleplug(error.to_string()))?;
    tokio::time::sleep(duration).await;

    let peripherals_result = adapter.peripherals().await;
    let _ = adapter.stop_scan().await;
    let peripherals = peripherals_result.map_err(|error| BleError::Btleplug(error.to_string()))?;

    let mut found = Vec::new();
    for peripheral in peripherals {
        let Ok(Some(properties)) = peripheral.properties().await else {
            continue;
        };
        if !is_pm5_properties(&properties) {
            continue;
        }
        let discovered = DiscoveredPm5 {
            id: format!("{:?}", peripheral.id()),
            name: properties
                .local_name
                .unwrap_or_else(|| "Proxmark5".to_owned()),
            rssi: properties.rssi.unwrap_or(i16::MIN),
        };
        found.push((peripheral, discovered));
    }
    found.sort_by_key(|(_, dev)| std::cmp::Reverse(dev.rssi));
    Ok(found)
}

/// Scans for Proxmark 5 BWM peripherals over BLE, sorted by RSSI descending.
pub async fn scan_pm5(
    adapter: &Adapter,
    duration: Duration,
) -> std::result::Result<Vec<DiscoveredPm5>, BleError> {
    scan_pm5_peripherals(adapter, duration)
        .await
        .map(|found| found.into_iter().map(|(_, dev)| dev).collect())
}

async fn find_pm5_by_id(
    adapter: &Adapter,
    target: &str,
) -> std::result::Result<Peripheral, BleError> {
    let matches = scan_pm5_peripherals(adapter, Duration::from_millis(1800)).await?;
    for (peripheral, dev) in matches {
        if dev.id == target || dev.name.eq_ignore_ascii_case(target) {
            return Ok(peripheral);
        }
    }
    Err(BleError::Btleplug(format!(
        "no proxmark 5 found matching '{target}'"
    )))
}

/// Returns the first system Bluetooth adapter (or an explanatory error).
pub async fn pm5_adapter() -> std::result::Result<Adapter, BleError> {
    let manager = Manager::new()
        .await
        .map_err(|error| BleError::Btleplug(error.to_string()))?;
    let mut adapters = tokio::time::timeout(Duration::from_secs(6), manager.adapters())
        .await
        .map_err(|_| BleError::NoAdapter)?
        .map_err(|error| BleError::Btleplug(error.to_string()))?;
    adapters.pop().ok_or(BleError::NoAdapter)
}

/// One connected Proxmark 5 over the BWM BLE SPP service (`0xAE86` / `0xAE88`).
pub struct Pm5BleTransport {
    peripheral: Peripheral,
    data_char: btleplug::api::Characteristic,
    write_type: WriteType,
    write_limit: usize,
    rx: mpsc::Receiver<Vec<u8>>,
    notify_task: Option<tokio::task::JoinHandle<()>>,
}

impl Pm5BleTransport {
    /// Connects to `target` (ID or advertised name) or the strongest nearby Proxmark 5.
    pub async fn connect(
        adapter: &Adapter,
        target: Option<&str>,
    ) -> std::result::Result<Self, BleError> {
        let peripheral = match target {
            Some(id) => find_pm5_by_id(adapter, id).await?,
            None => scan_pm5_peripherals(adapter, Duration::from_secs(4))
                .await?
                .into_iter()
                .next()
                .map(|(peripheral, _)| peripheral)
                .ok_or_else(|| {
                    BleError::Btleplug(
                        "no proxmark 5 found over Bluetooth (is it powered on and advertising?)"
                            .to_owned(),
                    )
                })?,
        };

        peripheral
            .connect()
            .await
            .map_err(|error| BleError::Btleplug(error.to_string()))?;
        peripheral
            .discover_services()
            .await
            .map_err(|error| BleError::Btleplug(error.to_string()))?;

        let service_uuid: Uuid = pm5_uuids::service();
        let char_uuid: Uuid = pm5_uuids::data_char();

        let data_char = peripheral
            .services()
            .iter()
            .find(|svc| svc.uuid == service_uuid)
            .and_then(|svc| svc.characteristics.iter().find(|c| c.uuid == char_uuid))
            .cloned()
            .or_else(|| {
                peripheral
                    .characteristics()
                    .into_iter()
                    .find(|c| c.uuid == char_uuid)
            });

        let Some(data_char) = data_char else {
            let name = pm5_name_of(&peripheral).await;
            let _ = peripheral.disconnect().await;
            return Err(BleError::Btleplug(format!(
                "'{name}' does not expose Proxmark 5 BWM characteristic 0xAE88"
            )));
        };

        if let Err(error) = peripheral.subscribe(&data_char).await {
            let _ = peripheral.disconnect().await;
            return Err(BleError::Btleplug(error.to_string()));
        }

        let write_type = if data_char
            .properties
            .contains(CharPropFlags::WRITE_WITHOUT_RESPONSE)
        {
            WriteType::WithoutResponse
        } else {
            WriteType::WithResponse
        };

        let mtu = peripheral.mtu() as usize;
        let write_limit = mtu.saturating_sub(3).clamp(20, 240);

        let (tx, rx) = mpsc::channel::<Vec<u8>>(64);
        let mut notifications = peripheral
            .notifications()
            .await
            .map_err(|error| BleError::Btleplug(error.to_string()))?;

        let notify_task = tokio::spawn(async move {
            while let Some(notification) = notifications.next().await {
                if notification.uuid == char_uuid && tx.send(notification.value).await.is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            peripheral,
            data_char,
            write_type,
            write_limit,
            rx,
            notify_task: Some(notify_task),
        })
    }
}

impl Drop for Pm5BleTransport {
    fn drop(&mut self) {
        if let Some(task) = self.notify_task.take() {
            task.abort();
        }
    }
}

impl Transport for Pm5BleTransport {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        self.rx.recv().await.ok_or(Error::NotConnected)
    }

    async fn send(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(self.write_limit) {
            self.peripheral
                .write(&self.data_char, chunk, self.write_type)
                .await
                .map_err(|error| Error::Transport(error.to_string()))?;
            if matches!(self.write_type, WriteType::WithoutResponse)
                && data.len() > self.write_limit
            {
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        }
        Ok(())
    }

    async fn close(&mut self) {
        if let Some(task) = self.notify_task.take() {
            task.abort();
        }
        let _ = self.peripheral.disconnect().await;
    }
}
