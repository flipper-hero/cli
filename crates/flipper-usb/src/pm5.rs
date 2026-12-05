//! USB CDC-ACM transport for the Proxmark 5 (`0x9AC4:0x4B8F`).
//!
//! Unlike the Flipper Zero, the Proxmark 5 speaks binary NG frames directly over
//! its CDC-ACM port without an ASCII console handshake.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use flipper_core::error::{Error, Result};
use flipper_core::Transport;
use serialport::SerialPort as _;
use tokio::sync::mpsc;

use crate::UsbError;

/// Proxmark 5 USB CDC-ACM vendor/product IDs (`proxmark.org`).
pub const PM5_USB_VID: u16 = 0x9AC4;
pub const PM5_USB_PID: u16 = 0x4B8F;

/// A Proxmark 5 discovered on a USB serial port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPm5 {
    pub port: String,
    pub serial: Option<String>,
}

/// Lists USB serial ports matching the Proxmark 5 (`0x9AC4:0x4B8F`).
/// On macOS `/dev/cu.*` ports are ordered ahead of `/dev/tty.*`.
pub fn list_pm5_ports() -> std::result::Result<Vec<UsbPm5>, UsbError> {
    let ports =
        serialport::available_ports().map_err(|error| UsbError::Serial(error.to_string()))?;
    let mut found: Vec<UsbPm5> = ports
        .into_iter()
        .filter_map(|port| match port.port_type {
            serialport::SerialPortType::UsbPort(info)
                if info.vid == PM5_USB_VID && info.pid == PM5_USB_PID =>
            {
                Some(UsbPm5 {
                    port: port.port_name,
                    serial: info.serial_number,
                })
            }
            _ => None,
        })
        .collect();

    found.sort_by_key(|entry| (!entry.port.starts_with("/dev/cu."), entry.port.clone()));
    Ok(found)
}

/// Resolves `--pm5-port` or picks the first Proxmark 5 USB port.
pub fn find_pm5_port(explicit: Option<&str>) -> std::result::Result<String, UsbError> {
    if let Some(path) = explicit {
        return Ok(path.to_owned());
    }
    list_pm5_ports()?
        .into_iter()
        .next()
        .map(|pm5| pm5.port)
        .ok_or_else(|| {
            UsbError::Serial(
                "no proxmark 5 found over USB (is the button-side port connected?)".into(),
            )
        })
}

/// Raw binary USB CDC-ACM byte pipe to a Proxmark 5.
pub struct Pm5UsbTransport {
    write_half: Arc<std::sync::Mutex<Box<dyn serialport::SerialPort>>>,
    rx: mpsc::Receiver<Vec<u8>>,
    closed: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Pm5UsbTransport {
    /// Opens `explicit` or the first detected Proxmark 5 USB port.
    pub fn open(explicit: Option<&str>) -> std::result::Result<Self, UsbError> {
        let path = find_pm5_port(explicit)?;
        Self::open_path(&path)
    }

    pub fn open_path(path: &str) -> std::result::Result<Self, UsbError> {
        let mut port = serialport::new(path, 115_200)
            .timeout(Duration::from_millis(500))
            .open_native()
            .map_err(|error| UsbError::Open(path.to_owned(), error.to_string()))?;
        let _ = port.write_request_to_send(true);
        let _ = port.write_data_terminal_ready(true);

        // Drain any stale buffered bytes left by an earlier session.
        let deadline = std::time::Instant::now() + Duration::from_millis(60);
        let mut scratch = [0u8; 512];
        while std::time::Instant::now() < deadline {
            match port.read(&mut scratch) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    break;
                }
                Err(_) => break,
            }
        }

        let (tx, rx) = mpsc::channel::<Vec<u8>>(64);
        let write_half: Arc<std::sync::Mutex<Box<dyn serialport::SerialPort>>> =
            Arc::new(std::sync::Mutex::new(
                port.try_clone()
                    .map_err(|error| UsbError::Serial(error.to_string()))?,
            ));
        let closed = Arc::new(AtomicBool::new(false));
        let reader_closed = Arc::clone(&closed);

        let reader = std::thread::Builder::new()
            .name("pm5-usb-read".into())
            .spawn(move || {
                let mut buffer = [0u8; 4096];
                loop {
                    if reader_closed.load(Ordering::Relaxed) {
                        break;
                    }
                    match port.read(&mut buffer) {
                        Ok(0) => std::thread::sleep(Duration::from_millis(5)),
                        Ok(n) => {
                            if tx.blocking_send(buffer[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                            ) => {}
                        Err(_) => break,
                    }
                }
            })
            .map_err(|error| UsbError::Serial(error.to_string()))?;

        Ok(Self {
            write_half,
            rx,
            closed,
            reader: Some(reader),
        })
    }
}

impl Drop for Pm5UsbTransport {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Transport for Pm5UsbTransport {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        self.rx.recv().await.ok_or(Error::NotConnected)
    }

    async fn send(&mut self, data: &[u8]) -> Result<()> {
        let write_half = Arc::clone(&self.write_half);
        let data = data.to_vec();
        tokio::task::spawn_blocking(move || {
            let mut guard = write_half
                .lock()
                .map_err(|_| Error::Transport("pm5 usb write lock poisoned".into()))?;
            guard
                .write_all(&data)
                .and_then(|()| guard.flush())
                .map_err(|error| Error::Transport(error.to_string()))
        })
        .await
        .map_err(|error| Error::Transport(error.to_string()))?
    }

    async fn close(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = reader.join();
            })
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pm5_usb_vid_pid_are_distinct_from_flipper() {
        assert_ne!(PM5_USB_VID, crate::USB_VID);
        assert_ne!(PM5_USB_PID, crate::USB_PID);
        let _ = list_pm5_ports();
    }
}
