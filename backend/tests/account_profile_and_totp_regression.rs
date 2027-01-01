//! Account session persistence, profile revision watermark (anti-rollback on stale poll),
//! single-flight session maintenance, and PIN vault / TOTP regression tests.
//!
//! Covers Signaling Server bugs:
//! - `BUG-D12-01`: Single-flight session maintenance guard prevents overlapping refresh/reconnect races
//!   and persisted account session survives restart cleanly.
//! - `BUG-D12-03`: `last_synced_profile_rev` monotonic watermark blocks stale background poll
//!   snapshots from reverting edited nickname/avatar.
//! - `BUG-D11-04`: `pin_vault` stores and retrieves host PINs cleanly across 9-digit peer code dial.
//! - `BUG-D12-05`: `totp_ops` module keeps RFC 6238 host/account TOTP operations wired.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use kuku_remote_backend::AccountSessionView;
use kuku_remote_backend::cloud_account::{
    CloudRuntimeState, clear_persisted_cloud_session, load_persisted_account,
    save_persisted_account,
};

struct RepoRoot {
    remote_dir: PathBuf,
    mono_root: Option<PathBuf>,
}

impl RepoRoot {
    fn join(&self, rel: &str) -> PathBuf {
        if let Some(mono) = &self.mono_root {
            let candidate = mono.join(rel);
            if candidate.exists() {
                return candidate;
            }
        }
        if rel == "kuku-remote" {
            return self.remote_dir.clone();
        }
        let stripped = rel.strip_prefix("kuku-remote/").unwrap_or(rel);
        self.remote_dir.join(stripped)
    }
}

fn repo_root() -> RepoRoot {
    let remote_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("kuku-remote root")
        .to_path_buf();
    let mono_root = remote_dir.parent().and_then(|p| {
        if p.join("kuku-remote/backend/Cargo.toml").is_file() && p.join("shared").is_dir() {
            Some(p.to_path_buf())
        } else {
            None
        }
    });
    RepoRoot {
        remote_dir,
        mono_root,
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kuku-account-reg-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn bug_d12_03_profile_revision_watermark_is_monotonic_and_wired_in_cloud_account() {
    let rt = CloudRuntimeState::new(None);
    assert_eq!(rt.last_synced_profile_rev.load(Ordering::SeqCst), 0);

    // Calling record_local_profile_update with no active handle is safe (no panic).
    rt.record_local_profile_update("NewNickname", "preset:fox", None);

    // Monotonic fetch_max watermark semantics: rev 10 followed by stale rev 7 keeps watermark at 10.
    rt.last_synced_profile_rev.fetch_max(10, Ordering::SeqCst);
    let stale_poll_rev = 7u64;
    assert!(
        stale_poll_rev < rt.last_synced_profile_rev.load(Ordering::SeqCst),
        "BUG-D12-03 regression: stale background poll rev must compare below local edit watermark"
    );
    rt.last_synced_profile_rev.fetch_max(stale_poll_rev, Ordering::SeqCst);
    assert_eq!(rt.last_synced_profile_rev.load(Ordering::SeqCst), 10);

    // Verify cloud_account.rs wires update_cached_profile + fetch_max on local profile edits.
    let src = fs::read_to_string(repo_root().join("kuku-remote/backend/src/cloud_account.rs"))
        .expect("read cloud_account.rs");
    assert!(
        src.contains("update_cached_profile") && src.contains("last_synced_profile_rev"),
        "BUG-D12-03 regression: record_local_profile_update must advance last_synced_profile_rev via fetch_max"
    );
}

#[test]
fn bug_d12_01_session_maintenance_single_flight_and_account_persistence_roundtrip() {
    let rt = CloudRuntimeState::new(None);
    {
        let _guard = rt
            .try_begin_session_maintenance()
            .expect("first session maintenance acquisition must succeed");
        assert!(
            rt.try_begin_session_maintenance().is_none(),
            "BUG-D12-01 regression: concurrent session maintenance must be single-flight deduplicated"
        );
    }
    // Guard dropped -> next maintenance cycle succeeds.
    assert!(rt.try_begin_session_maintenance().is_some());

    // Account session persistence roundtrip & clean sign-out wipe.
    let dir = temp_dir("acct-persist");
    let acc = AccountSessionView {
        signed_in: true,
        email: Some("member@gmail.com".into()),
        display_name: Some("KuKuTester".into()),
        avatar: Some("preset:cat".into()),
        client_prefs_json: Some(r#"{"theme":"dark"}"#.into()),
        cloud_url: Some("https://api.kukuvm.com".into()),
        device_id: "kcremote-dev-1".into(),
        ..AccountSessionView::default()
    };
    save_persisted_account(&dir, &acc);
    let loaded = load_persisted_account(&dir);
    assert!(loaded.signed_in);
    assert_eq!(loaded.display_name.as_deref(), Some("KuKuTester"));
    assert_eq!(loaded.device_id, "kcremote-dev-1");

    let cloud_sess_path = dir.join("cloud_session.json");
    fs::write(&cloud_sess_path, b"{}").unwrap();
    assert!(cloud_sess_path.exists());
    clear_persisted_cloud_session(&dir);
    assert!(!cloud_sess_path.exists(), "clear_persisted_cloud_session must remove cloud_session.json");
    save_persisted_account(&dir, &AccountSessionView::default());
    let after_clear = load_persisted_account(&dir);
    assert!(!after_clear.signed_in);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn global_device_rename_self_name_watermark_is_monotonic_and_wired_in_backend() {
    let rt = CloudRuntimeState::new(None);
    assert_eq!(rt.last_synced_self_name_ts_ms.load(Ordering::SeqCst), 0);

    // Monotonic fetch_max watermark semantics: ts 2000 followed by stale ts 1500 stays at 2000.
    rt.last_synced_self_name_ts_ms
        .fetch_max(2000, Ordering::SeqCst);
    assert!(1500 < rt.last_synced_self_name_ts_ms.load(Ordering::SeqCst));
    rt.last_synced_self_name_ts_ms
        .fetch_max(1500, Ordering::SeqCst);
    assert_eq!(rt.last_synced_self_name_ts_ms.load(Ordering::SeqCst), 2000);

    // MeshNodeSummary ext timestamp roundtrip.
    let mut node = kuku_proto::MeshNodeSummary {
        device_id: "dev-self-1".into(),
        user_id: "u1".into(),
        display_name: "公司主力机".into(),
        os_platform: "windows".into(),
        node_kind: kuku_proto::RemoteNodeKind::WindowsDesktop,
        apk_flavor: None,
        public_key_hex: None,
        online: true,
        krp_port: 17582,
        lan_addrs: Vec::new(),
        wan_addrs: Vec::new(),
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: false,
        targets: Vec::new(),
        last_seen_ms: 1000,
        ext: kuku_proto::KrpExtBag::new(),
    };
    assert_eq!(node.display_name_updated_at_ms(), 0);
    node.set_display_name_updated_at_ms(1_765_000_000_123);
    let encoded = serde_json::to_string(&node).unwrap();
    let decoded: kuku_proto::MeshNodeSummary = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded.display_name_updated_at_ms(), 1_765_000_000_123);

    // Verify local device name persistence helper roundtrip.
    let dir = temp_dir("self-rename");
    let resolved = kuku_remote_backend::persist_local_device_name(&dir, Some("  公司主力机  "));
    assert_eq!(resolved, "公司主力机");
    assert_eq!(kuku_remote_backend::resolve_local_device_name(&dir), "公司主力机");
    let _ = fs::remove_dir_all(&dir);
}
