//! Controller-side transfers are scoped to their originating webview. The UI
//! transfer ID remains independent from per-file KRP upload/download IDs.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kuku_remote::KrpRemoteClient;
use kuku_remote::file_transfer::{CANCELLED, TransferAction, TransferControl};
use tauri::{Manager, State, WebviewWindow};

use crate::{RemoteAppState, get_client};

#[derive(Default)]
pub(crate) struct TransferRegistry {
    active: Mutex<HashMap<(String, String), Arc<TransferControl>>>,
    staged: Mutex<HashMap<(String, String), PathBuf>>,
}

pub(crate) struct TransferRegistration<'a> {
    registry: State<'a, TransferRegistry>,
    key: (String, String),
    pub control: Arc<TransferControl>,
    cancelled: bool,
}

impl<'a> TransferRegistration<'a> {
    pub fn start(
        window: &'a WebviewWindow,
        transfer_id: &str,
        client: &KrpRemoteClient,
    ) -> Result<Self, String> {
        let registry = window.state::<TransferRegistry>();
        let key = (window.label().to_owned(), transfer_id.to_owned());
        let control = Arc::new(TransferControl::new(client.subscribe_disconnect()));
        {
            let mut active = registry.active.lock().map_err(|e| e.to_string())?;
            if active.contains_key(&key) {
                return Err("file transfer ID already active".into());
            }
            active.insert(key.clone(), control.clone());
        }
        Ok(Self {
            registry,
            key,
            control,
            cancelled: false,
        })
    }

    /// Signal a cancellation only after the worker confirmed cleanup. All other
    /// exits (including a lost connection) settle through the original command.
    pub fn check<T>(&mut self, result: Result<T, String>) -> Result<T, String> {
        self.cancelled = matches!(&result, Err(e) if e == CANCELLED);
        result
    }
}

impl Drop for TransferRegistration<'_> {
    fn drop(&mut self) {
        self.control.finish(self.cancelled);
        let mut active = self
            .registry
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        active.remove(&self.key);
    }
}

impl TransferRegistry {
    pub fn window_closed(&self, label: &str) {
        let mut workers = Vec::new();
        {
            let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            for ((owner, _), control) in active.iter() {
                if owner == label {
                    control.owner_closed();
                    workers.push(control.clone());
                }
            }
        }
        let mut files = Vec::new();
        {
            let mut staged = self.staged.lock().unwrap_or_else(|e| e.into_inner());
            staged.retain(|(owner, _), path| {
                if owner == label {
                    files.push(path.clone());
                    return false;
                }
                true
            });
        }
        if !files.is_empty() {
            tauri::async_runtime::spawn(async move {
                for control in workers {
                    control.wait_for_finish().await;
                }
                for path in files {
                    let _ = remove_staged(&path);
                }
            });
        }
    }

    /// Only files explicitly staged by the queue may be discarded. The client
    /// provides a logical ID, never the directory name used on disk.
    pub fn stage_chunk(
        &self,
        key: (String, String),
        data_dir: &Path,
        file_name: &str,
        chunk: &[u8],
        reset: bool,
    ) -> Result<String, String> {
        let (path, created_dir) = if reset {
            let root = data_dir.join("transfer-staging");
            let dir = root.join(uuid::Uuid::new_v4().to_string());
            let candidate = dir.join(file_name);
            if candidate.file_name().and_then(|s| s.to_str()) != Some(file_name) {
                return Err("unknown transfer staging file".into());
            }
            {
                let mut staged = self.staged.lock().map_err(|e| e.to_string())?;
                if staged.contains_key(&key) {
                    return Err("staging ID already active".into());
                }
                staged.insert(key.clone(), candidate.clone());
            }
            (candidate, Some((root, dir)))
        } else {
            let staged = self.staged.lock().map_err(|e| e.to_string())?;
            let path = staged
                .get(&key)
                .filter(|path| path.file_name().and_then(|s| s.to_str()) == Some(file_name))
                .cloned()
                .ok_or("unknown transfer staging file")?;
            (path, None)
        };

        let write = (|| -> std::io::Result<()> {
            if let Some((root, dir)) = &created_dir {
                fs::create_dir_all(root)?;
                fs::create_dir(dir)?;
            }
            let mut file = fs::OpenOptions::new()
                .create_new(reset)
                .append(true)
                .open(&path)?;
            file.write_all(chunk)
        })();
        if let Err(e) = write {
            let removed = {
                let mut staged = self.staged.lock().unwrap_or_else(|err| err.into_inner());
                staged.remove(&key)
            };
            let _ = remove_staged(removed.as_deref().unwrap_or(&path));
            return Err(e.to_string());
        }
        Ok(path.to_string_lossy().into_owned())
    }

    fn discard(&self, owner: &str, path: &str) -> Result<(), String> {
        let mut staged = self.staged.lock().map_err(|e| e.to_string())?;
        let (key, registered) = staged
            .iter()
            .find(|((label, _), file)| label == owner && file.to_string_lossy() == path)
            .ok_or("unknown transfer staging file")?;
        let key = key.clone();
        remove_staged(registered).map_err(|e| e.to_string())?;
        staged.remove(&key);
        Ok(())
    }
}

/// Removes orphaned `transfer-staging/` directories left behind by a prior crash or forced exit.
/// Called asynchronously on app startup so leftover chunks do not accumulate on disk.
pub fn sweep_stale_transfer_staging_dir(data_dir: &Path) {
    let root = data_dir.join("transfer-staging");
    if let Err(e) = fs::remove_dir_all(&root)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            path = %root.display(),
            error = %e,
            "failed to sweep stale transfer-staging directory on startup"
        );
    }
}

fn remove_staged(path: &Path) -> std::io::Result<()> {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e);
    }
    if let Some(dir) = path.parent() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn discard_staged_file(window: WebviewWindow, path: String) -> Result<(), String> {
    window
        .state::<TransferRegistry>()
        .discard(window.label(), &path)
}

// Keep the WebviewWindow off the Android IPC thread's inline command future.
#[tauri::command(async)]
pub(crate) fn control_file_transfer(
    window: WebviewWindow,
    transfer_id: String,
    action: TransferAction,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<&'static str, String>> + Send>> {
    Box::pin(async move {
        let key = (window.label().to_owned(), transfer_id.trim().to_owned());
        let registry = window.state::<TransferRegistry>();
        let control = registry
            .active
            .lock()
            .map_err(|e| e.to_string())?
            .get(&key)
            .cloned();
        match control {
            Some(control) => Ok(control.request(action).await),
            None => Ok("not_found"),
        }
    })
}

#[tauri::command]
pub(crate) async fn file_transfer_capabilities(
    state: State<'_, RemoteAppState>,
    host_id: String,
) -> Result<serde_json::Value, String> {
    let client = get_client(&state, &host_id)?;
    let supported = Box::pin(client.supports_upload_abort()).await;
    Ok(serde_json::json!({ "cancelUpload": supported }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discard_only_accepts_registered_files_from_the_same_window() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let registry = TransferRegistry::default();
        let key = ("main".to_owned(), "abc".to_owned());
        let path = registry
            .stage_chunk(key.clone(), &root, "test.bin", b"one", true)
            .unwrap();
        registry
            .stage_chunk(key, &root, "test.bin", b"two", false)
            .unwrap();
        assert!(registry.discard("other", &path).is_err());
        let sibling = Path::new(&path).with_file_name("unrelated.bin");
        fs::write(&sibling, b"safe").unwrap();
        assert!(
            registry
                .discard("main", &sibling.to_string_lossy())
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"onetwo");
        registry.discard("main", &path).unwrap();
        assert!(!Path::new(&path).exists());
        assert!(registry.discard("main", &path).is_err());
        assert_eq!(fs::read(&sibling).unwrap(), b"safe");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sweep_stale_transfer_staging_dir_removes_orphans_without_touching_siblings() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let orphan_dir = root.join("transfer-staging").join("orphan-uuid");
        fs::create_dir_all(&orphan_dir).unwrap();
        let orphan_file = orphan_dir.join("partial.bin");
        fs::write(&orphan_file, b"stale-bytes").unwrap();
        let sibling_file = root.join("settings.json");
        fs::write(&sibling_file, b"{\"ok\":true}").unwrap();
        let sibling_dir = root.join("logs");
        fs::create_dir_all(&sibling_dir).unwrap();
        let sibling_log = sibling_dir.join("app.log");
        fs::write(&sibling_log, b"keep").unwrap();

        sweep_stale_transfer_staging_dir(&root);

        assert!(!root.join("transfer-staging").exists());
        assert_eq!(fs::read(&sibling_file).unwrap(), b"{\"ok\":true}");
        assert_eq!(fs::read(&sibling_log).unwrap(), b"keep");

        // Second sweep when transfer-staging does not exist is a silent no-op.
        sweep_stale_transfer_staging_dir(&root);
        assert_eq!(fs::read(&sibling_file).unwrap(), b"{\"ok\":true}");

        fs::remove_dir_all(root).unwrap();
    }
}
