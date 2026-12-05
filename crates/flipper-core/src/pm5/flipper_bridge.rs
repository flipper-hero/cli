//! Proxmark 5 CEP transport bridged through a connected Flipper Zero running
//! `/ext/apps/GPIO/pm5_bridge.fap` over Flipper RPC (`AppDataExchangeRequest`).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::client::{Client, Transport};
use crate::error::{Error, Result};
use crate::pb;
use crate::pb::main::Content;

/// On-device Flipper application bridging Flipper RPC to the PM5 CEP port.
pub const PM5_BRIDGE_APP_PATH: &str = "/ext/apps/GPIO/pm5_bridge.fap";

/// Bidirectional byte transport for one Proxmark 5 over the Flipper CEP bridge.
pub struct Pm5FlipperTransport<T: Transport + Sync> {
    flipper: Arc<Client<T>>,
    rx: mpsc::Receiver<Vec<u8>>,
    reader_task: Option<JoinHandle<()>>,
    closed: bool,
}

impl<T: Transport + Sync> Pm5FlipperTransport<T> {
    /// Launches [`PM5_BRIDGE_APP_PATH`] on `flipper`, awaits the PM5 CEP
    /// handshake (`AppStarted`), and returns a [`Transport`] carrying PM5 NG frames.
    pub async fn connect(flipper: Arc<Client<T>>, startup_timeout: Duration) -> Result<Self> {
        let mut incoming = flipper.unsolicited();
        for attempt in 0..6 {
            match flipper.start_app(PM5_BRIDGE_APP_PATH, "RPC").await {
                Ok(()) => break,
                Err(Error::Rpc(status)) if status.contains("APP_SYSTEM_LOCKED") && attempt < 5 => {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                Err(err) => return Err(err),
            }
        }

        let started = timeout(
            startup_timeout,
            wait_for_bridge_start(&flipper, &mut incoming),
        )
        .await;
        match started {
            Ok(Ok(())) => {}
            Ok(Err(WaitStartError::Closed(msg))) => return Err(Error::Transport(msg)),
            Ok(Err(WaitStartError::Other(err))) => {
                let _ = flipper.exit_app().await;
                return Err(err);
            }
            Err(_) => {
                let _ = flipper.exit_app().await;
                return Err(Error::Transport(format!(
                    "PM5 bridge ({PM5_BRIDGE_APP_PATH}) did not report readiness in time"
                )));
            }
        }

        let (tx, rx) = mpsc::channel::<Vec<u8>>(64);
        let reader_task = tokio::spawn(async move {
            while let Ok(message) = incoming.recv().await {
                match message.content {
                    Some(Content::AppDataExchangeRequest(packet)) if !packet.data.is_empty() => {
                        if tx.send(packet.data).await.is_err() {
                            break;
                        }
                    }
                    Some(Content::AppStateResponse(state))
                        if state.state == pb::app::AppState::AppClosed as i32 =>
                    {
                        break;
                    }
                    _ => {}
                }
            }
        });

        Ok(Self {
            flipper,
            rx,
            reader_task: Some(reader_task),
            closed: false,
        })
    }
}

enum WaitStartError {
    Closed(String),
    Other(Error),
}

async fn wait_for_bridge_start<T: Transport + Sync>(
    flipper: &Client<T>,
    incoming: &mut broadcast::Receiver<pb::Main>,
) -> std::result::Result<(), WaitStartError> {
    loop {
        match incoming.recv().await {
            Ok(message) => {
                if let Some(Content::AppStateResponse(state)) = message.content {
                    if state.state == pb::app::AppState::AppStarted as i32 {
                        return Ok(());
                    }
                    if state.state == pb::app::AppState::AppClosed as i32 {
                        let detail = flipper
                            .app_error()
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| {
                                "Proxmark 5 CEP bridge closed before starting (check adapter orientation and side CEP cable)".to_owned()
                            });
                        return Err(WaitStartError::Closed(detail));
                    }
                }
            }
            Err(broadcast::error::RecvError::Closed) => {
                return Err(WaitStartError::Other(Error::NotConnected));
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
        }
    }
}

impl<T: Transport + Sync> Drop for Pm5FlipperTransport<T> {
    fn drop(&mut self) {
        if let Some(task) = self.reader_task.take() {
            task.abort();
        }
    }
}

impl<T: Transport + Sync> Transport for Pm5FlipperTransport<T> {
    async fn recv(&mut self) -> Result<Vec<u8>> {
        self.rx.recv().await.ok_or(Error::NotConnected)
    }

    async fn send(&mut self, data: &[u8]) -> Result<()> {
        if self.closed {
            return Err(Error::NotConnected);
        }
        self.flipper
            .call(vec![Content::AppDataExchangeRequest(
                pb::app::DataExchangeRequest {
                    data: data.to_vec(),
                },
            )])
            .await
            .map(|_| ())
    }

    async fn close(&mut self) {
        if let Some(task) = self.reader_task.take() {
            task.abort();
        }
        if !self.closed {
            self.closed = true;
            let mut incoming = self.flipper.unsolicited();
            if self.flipper.exit_app().await.is_ok() {
                let _ = timeout(Duration::from_secs(2), async {
                    loop {
                        match incoming.recv().await {
                            Ok(message) => {
                                if matches!(
                                    message.content,
                                    Some(Content::AppStateResponse(ref state))
                                        if state.state == pb::app::AppState::AppClosed as i32
                                ) {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        }
                    }
                })
                .await;
            }
        }
    }
}
