//! Cooperative control for one transfer, including all children of a directory pull.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

pub(crate) const CONTROL_SCHEMA: &str = "krp.file.transfer.v1";
pub const CANCELLED: &str = "file_transfer_cancelled";

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum TransferRequest {
    Capabilities,
    AbortUpload { upload_id: String },
}

/// A tree entry uses the already reserved destination. Only the last item
/// closes the cancellation window for the entire directory.
pub enum DownloadDestination<'a> {
    Directory(&'a Path),
    TreeEntry { path: &'a Path, last: bool },
}

pub(crate) async fn hash_file(
    path: &Path,
    control: Option<&TransferControl>,
) -> Result<String, String> {
    let Some(control) = control else {
        let path = path.to_owned();
        return tokio::task::spawn_blocking(move || kuku_apk::sha256_file_hex(&path))
            .await
            .map_err(|e| format!("hashing task failed: {e}"))?
            .map_err(|e| format!("unable to read file: {e}"));
    };

    // Read in chunks so a paused hash does not occupy a blocking thread.
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; kuku_proto::APK_UPLOAD_CHUNK_BYTES];
    let mut sha = Sha256::new();
    loop {
        control.checkpoint().await?;
        let read = file.read(&mut buf).await.map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(format!("{:x}", sha.finalize()));
        }
        sha.update(&buf[..read]);
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferAction {
    Pause,
    Resume,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Pausing,
    Paused,
    Cancelling,
    Committing,
    Finished,
    Cancelled,
}

struct Status {
    phase: Phase,
    can_cancel: bool,
}

/// The worker owns the file handles and KRP IDs. Commands can only change its intent.
/// Acknowledgments come from the worker after a safe point or completed cleanup.
pub struct TransferControl {
    status: watch::Sender<Status>,
    disconnected: watch::Receiver<bool>,
}

impl TransferControl {
    pub fn new(disconnected: watch::Receiver<bool>) -> Self {
        let (status, _) = watch::channel(Status {
            phase: Phase::Running,
            can_cancel: true,
        });
        Self {
            status,
            disconnected,
        }
    }

    pub async fn request(&self, action: TransferAction) -> &'static str {
        let mut unsupported = false;
        self.status.send_modify(|state| {
            state.phase = match (state.phase, action) {
                (Phase::Running, TransferAction::Pause) => Phase::Pausing,
                (Phase::Pausing | Phase::Paused, TransferAction::Resume) => Phase::Running,
                (Phase::Running | Phase::Pausing | Phase::Paused, TransferAction::Cancel) => {
                    if state.can_cancel {
                        Phase::Cancelling
                    } else {
                        unsupported = true;
                        state.phase
                    }
                }
                (phase, _) => phase,
            };
        });
        if unsupported {
            return "unsupported";
        }
        let mut rx = self.status.subscribe();
        let result = rx
            .wait_for(|state| !matches!(state.phase, Phase::Pausing | Phase::Cancelling))
            .await;
        match result.as_deref().map(|state| state.phase) {
            Ok(Phase::Running) => "running",
            Ok(Phase::Paused) => "paused",
            Ok(Phase::Cancelled) => "cancelled",
            _ => "finished",
        }
    }

    // Once an old peer has an active upload, only it can remove the staging file.
    // Keep a cancellation requested during capability negotiation effective.
    pub(crate) fn set_upload_abort_supported(&self, supported: bool) {
        self.status
            .send_modify(|state| state.can_cancel = supported);
    }

    pub async fn checkpoint(&self) -> Result<(), String> {
        loop {
            let phase = self.status.borrow().phase;
            match phase {
                Phase::Running => return Ok(()),
                Phase::Cancelling | Phase::Cancelled => return Err(CANCELLED.to_owned()),
                Phase::Pausing | Phase::Paused => {
                    let mut rx = self.status.subscribe();
                    self.status.send_if_modified(|state| {
                        if state.phase != Phase::Pausing {
                            return false;
                        }
                        state.phase = Phase::Paused;
                        true
                    });
                    let mut dead = self.disconnected.clone();
                    tokio::select! {
                        _ = rx.wait_for(|state| state.phase != Phase::Paused) => {}
                        _ = dead.wait_for(|value| *value) => {
                            return Err("remote peer disconnected".into());
                        }
                    }
                }
                Phase::Committing | Phase::Finished => return Ok(()),
            }
        }
    }

    /// Claim the irreversible step atomically with respect to pause/cancel.
    pub async fn begin_commit(&self) -> Result<(), String> {
        loop {
            self.checkpoint().await?;
            if self.status.send_if_modified(|state| {
                if matches!(
                    state.phase,
                    Phase::Pausing | Phase::Cancelling | Phase::Cancelled
                ) {
                    return false;
                }
                state.phase = Phase::Committing;
                true
            }) {
                return Ok(());
            }
        }
    }

    pub fn finish(&self, cancelled: bool) {
        self.status.send_modify(|state| {
            state.phase = if cancelled {
                Phase::Cancelled
            } else {
                Phase::Finished
            };
        });
    }

    pub async fn wait_for_finish(&self) {
        let mut rx = self.status.subscribe();
        let _ = rx
            .wait_for(|state| matches!(state.phase, Phase::Cancelled | Phase::Finished))
            .await;
    }

    /// Release a paused worker when its owning webview goes away. A legacy peer
    /// needs its upload to run to completion to release the remote slot.
    pub fn owner_closed(&self) {
        self.status.send_modify(|state| {
            if matches!(state.phase, Phase::Pausing | Phase::Paused) {
                state.phase = if state.can_cancel {
                    Phase::Cancelling
                } else {
                    Phase::Running
                };
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pause_awaits_worker_and_resume_preserves_same_operation() {
        let (_tx, rx) = watch::channel(false);
        let control = TransferControl::new(rx);
        let mut pause = std::pin::pin!(control.request(TransferAction::Pause));
        // Poll the request before starting the worker. Pausing must not be
        // acknowledged merely because an IPC command was accepted.
        tokio::select! {
            biased;
            _ = &mut pause => panic!("early acknowledgment"),
            _ = std::future::ready(()) => {}
        }
        let (result, ()) = tokio::join!(control.checkpoint(), async {
            assert_eq!(pause.await, "paused");
            assert_eq!(control.request(TransferAction::Resume).await, "running");
        });
        result.unwrap();
        control.begin_commit().await.unwrap();
        assert_eq!(control.request(TransferAction::Cancel).await, "finished");
        assert_eq!(control.request(TransferAction::Pause).await, "finished");
    }

    #[tokio::test]
    async fn legacy_upload_still_pauses_and_disconnect_wakes_it() {
        let (tx, rx) = watch::channel(false);
        let control = TransferControl::new(rx);
        control.set_upload_abort_supported(false);
        assert_eq!(control.request(TransferAction::Cancel).await, "unsupported");
        let ((), result) = tokio::join!(
            biased;
            async {
                assert_eq!(control.request(TransferAction::Pause).await, "paused");
                assert_eq!(control.request(TransferAction::Cancel).await, "unsupported");
                tx.send(true).unwrap();
            },
            control.checkpoint()
        );
        assert_eq!(result.unwrap_err(), "remote peer disconnected");
    }
}
