//! USB hardware integration tests against a physically connected Proxmark 5.
//!
//! Run manually with:
//! `cargo test -p flipper-cli --test pm5_hardware -- --ignored --nocapture --test-threads=1`

use std::time::Duration;

use flipper_core::pm5::Pm5Client;
use flipper_usb::Pm5UsbTransport;
use tokio::sync::{Mutex, MutexGuard};

static USB_LOCK: Mutex<()> = Mutex::const_new(());

async fn open_pm5(use_crc: bool) -> (MutexGuard<'static, ()>, Pm5Client<Pm5UsbTransport>) {
    let guard = USB_LOCK.lock().await;
    let transport = match tokio::task::spawn_blocking(|| Pm5UsbTransport::open(None))
        .await
        .expect("spawn_blocking join")
    {
        Ok(transport) => transport,
        Err(_) => {
            tokio::time::sleep(Duration::from_millis(300)).await;
            tokio::task::spawn_blocking(|| Pm5UsbTransport::open(None))
                .await
                .expect("spawn_blocking join")
                .expect("open Proxmark 5 USB transport")
        }
    };
    let client = Pm5Client::start(transport, Duration::from_secs(10), use_crc);
    (guard, client)
}

#[tokio::test]
#[ignore = "needs a real Proxmark 5 over USB"]
async fn usb_ping_without_and_with_crc() {
    {
        let (_guard, client) = open_pm5(false).await;
        let echoed = client.ping(b"NOCRC").await.expect("ping without CRC");
        assert_eq!(echoed, b"NOCRC");
        client.stop().await;
    }

    tokio::time::sleep(Duration::from_millis(150)).await;

    {
        let (_guard, client) = open_pm5(true).await;
        let echoed = client.ping(b"HELO").await.expect("ping with CRC");
        assert_eq!(echoed, b"HELO");
        client.stop().await;
    }
}

#[tokio::test]
#[ignore = "needs a real Proxmark 5 over USB"]
async fn usb_capabilities_version_and_bwm_status() {
    let (_guard, client) = open_pm5(true).await;

    let caps = client.capabilities().await.expect("capabilities");
    assert!(caps.is_pm5, "expected is_pm5=true");
    assert!(caps.compiled_with_bwm, "expected compiled_with_bwm=true");
    assert!(caps.compiled_with_cep, "expected compiled_with_cep=true");

    let version = client.version().await.expect("version");
    assert!(!version.arm_text.is_empty(), "expected non-empty arm_text");
    assert!(
        version.fpga_usercode.is_some(),
        "expected fpga_usercode in version output"
    );

    let battery = client.battery().await.expect("battery");
    assert!(battery.bwm_present, "expected bwm_present=true");
    assert!(battery.gauge_ok, "expected gauge_ok=true");
    assert!(
        battery.voltage_mv > 3000,
        "expected battery voltage > 3000 mV, got {}",
        battery.voltage_mv
    );

    let cep = client.cep_status().await.expect("cep_status");
    assert!(
        !cep.fw_version.is_empty(),
        "expected non-empty CEP/BWM fw_version"
    );

    let ble = client.ble_status().await.expect("ble_status");
    assert!(!ble.name.is_empty(), "expected non-empty BLE name");
    assert!(ble.address.is_some(), "expected BLE address");

    let wifi = client.wifi_status().await.expect("wifi_status");
    assert!(!wifi.state_name.is_empty());

    let autooff = client.autooff_status().await.expect("autooff_status");
    assert!(autooff.usb, "expected autooff.usb=true over USB");
    assert!(
        autooff.idle_s <= 7 * 24 * 3600,
        "unexpected idle_s={}",
        autooff.idle_s
    );

    client.stop().await;
}

#[tokio::test]
#[ignore = "needs a real Proxmark 5 over USB"]
async fn usb_antenna_tune_hf14a_and_rgb_cycle() {
    let (_guard, client) = open_pm5(true).await;

    let tune = client.tune().await.expect("antenna tune");
    assert!(tune.lf_ok, "expected lf_ok=true");
    assert!(tune.hf_ok, "expected hf_ok=true");
    assert_eq!(tune.sweep.len(), 256);

    let card = client.hf_14a_read().await.expect("hf_14a_read ok");
    eprintln!("hf_14a_read result: {card:?}");

    client.rgb_set(0, 255, 0).await.expect("rgb_set green");
    tokio::time::sleep(Duration::from_millis(120)).await;
    client.rgb_set(0, 0, 0).await.expect("rgb_set restore");

    client.stop().await;
}
