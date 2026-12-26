use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use kuku_proto::EntitlementPolicy;
use kuku_remote::client::{PortForwardMode, TunnelOrigin};
use kuku_remote::{KrpRemoteClient, LocalPortForwardInfo, now_epoch_ms};
use serde::{Deserialize, Serialize};
use crate::ui_port::UiPort;

const RULES_FILE_NAME: &str = "port_mapping_rules.json";
const MAX_TOMBSTONES: usize = 128;
const MAX_EXPORT_SNAPSHOT_BYTES: usize = 28 * 1024;
const EVENT_NAME_STATE_CHANGED: &str = "port-mapping-state-changed";
const EVENT_THROTTLE_WINDOW: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PortMappingMode {
    #[default]
    Tcp,
    Socks5,
}

impl PortMappingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Socks5 => "socks5",
        }
    }

    pub fn to_forward_mode(self) -> PortForwardMode {
        match self {
            Self::Tcp => PortForwardMode::Tcp,
            Self::Socks5 => PortForwardMode::Socks5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PortMappingRuntimeStatus {
    #[default]
    Disabled,
    WaitingConnection,
    Connecting,
    Active,
    Degraded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMappingRule {
    pub rule_id: String,
    pub device_id: String,
    pub name: String,
    pub mode: PortMappingMode,
    pub bind_ip: String,
    pub local_port: u16,
    pub target_host: String,
    pub target_port: u16,
    pub enabled: bool,
    pub auto_start: bool,
    pub max_streams: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_tag: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMappingFailureDetail {
    pub code: String,
    pub message: String,
    pub occurred_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMappingRuleRuntimeView {
    pub rule: PortMappingRule,
    pub status: PortMappingRuntimeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_id: Option<String>,
    pub active_streams: usize,
    pub total_connections: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub tx_bps: u64,
    pub rx_bps: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_latency_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<PortMappingFailureDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMappingUpsertInput {
    #[serde(default)]
    pub rule_id: Option<String>,
    pub device_id: String,
    pub name: String,
    pub mode: PortMappingMode,
    pub bind_ip: String,
    pub local_port: u16,
    pub target_host: String,
    pub target_port: u16,
    pub enabled: bool,
    pub auto_start: bool,
    #[serde(default)]
    pub max_streams: Option<u16>,
    #[serde(default)]
    pub preset_tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMappingProbeResult {
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_addr: Option<String>,
    pub latency_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PortMappingSyncSnapshot {
    #[serde(default)]
    pub rules: Vec<PortMappingRule>,
    #[serde(default)]
    pub deleted_ids: HashMap<String, u64>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMappingCloudMergeResult {
    pub snapshot: PortMappingSyncSnapshot,
    #[serde(rename = "changedLocal")]
    pub changed_local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EphemeralTunnelInfo {
    pub tunnel_id: String,
    pub host_id: String,
    pub target_id: String,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub mode: String,
    pub origin: String,
    pub active_streams: usize,
    pub total_connections: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct PersistedStore {
    rules: Vec<PortMappingRule>,
    deleted_ids: HashMap<String, u64>,
    updated_at_ms: u64,
}

#[derive(Debug, Clone)]
struct RateSample {
    tunnel_id: String,
    last_bytes_tx: u64,
    last_bytes_rx: u64,
    last_at: Instant,
    tx_bps: u64,
    rx_bps: u64,
}

#[derive(Debug, Default)]
struct EmitThrottleState {
    last_emit_at: HashMap<String, Instant>,
    pending_hosts: HashSet<String>,
}

type ClientsMap = Arc<Mutex<HashMap<String, Arc<KrpRemoteClient>>>>;
type ProbeCacheMap = HashMap<(String, String, u16), (bool, u32)>;

pub struct PortMappingCoordinator {
    store_path: PathBuf,
    store: RwLock<PersistedStore>,
    clients_map: Option<ClientsMap>,
    reconcile_lock: tokio::sync::Mutex<()>,
    runtime_failures: Mutex<HashMap<String, PortMappingFailureDetail>>,
    rate_samples: Mutex<HashMap<String, RateSample>>,
    probe_cache: Mutex<ProbeCacheMap>,
    session_manual_starts: Mutex<HashSet<(String, String)>>,
    emit_throttle: Arc<Mutex<EmitThrottleState>>,
}

impl PortMappingCoordinator {
    pub fn load(data_dir: &Path) -> Self {
        Self::load_with_clients(data_dir, None)
    }

    pub fn load_with_clients(data_dir: &Path, clients_map: Option<ClientsMap>) -> Self {
        let store_path = data_dir.join(RULES_FILE_NAME);
        let loaded = load_store_from_disk(&store_path);
        Self {
            store_path,
            store: RwLock::new(loaded),
            clients_map,
            reconcile_lock: tokio::sync::Mutex::new(()),
            runtime_failures: Mutex::new(HashMap::new()),
            rate_samples: Mutex::new(HashMap::new()),
            probe_cache: Mutex::new(HashMap::new()),
            session_manual_starts: Mutex::new(HashSet::new()),
            emit_throttle: Arc::new(Mutex::new(EmitThrottleState::default())),
        }
    }

    /// Evicts stale runtime failure entries, old rate samples, aged emit throttle entries,
    /// and bounds `probe_cache` so 7×24h uptime never accumulates unbounded map growth.
    pub fn sweep_stale_caches(&self) {
        let now = Instant::now();
        let active_rule_ids: Option<HashSet<String>> = self
            .store
            .read()
            .ok()
            .map(|g| g.rules.iter().map(|r| r.rule_id.clone()).collect());

        if let Ok(mut failures) = self.runtime_failures.lock() {
            if let Some(ref ids) = active_rule_ids {
                failures.retain(|k, _| ids.contains(k));
            }
            if failures.len() > 512 {
                failures.clear();
            }
        }

        if let Ok(mut samples) = self.rate_samples.lock() {
            samples.retain(|_, s| now.saturating_duration_since(s.last_at) < Duration::from_secs(300));
            if samples.len() > 512 {
                samples.clear();
            }
        }

        if let Ok(mut probes) = self.probe_cache.lock()
            && probes.len() > 256
        {
            probes.clear();
        }

        if let Ok(mut throttle) = self.emit_throttle.lock() {
            throttle
                .last_emit_at
                .retain(|_, ts| now.saturating_duration_since(*ts) < Duration::from_secs(300));
        }
    }

    pub fn upsert_rule(&self, input: PortMappingUpsertInput) -> Result<PortMappingRule, String> {
        let mut normalized = normalize_and_validate_input(input)?;
        let now_ms = now_epoch_ms();

        let saved = {
            let mut guard = self
                .store
                .write()
                .map_err(|_| "port mapping store lock poisoned".to_owned())?;

            let existing_idx = normalized
                .rule_id
                .as_deref()
                .and_then(|rid| guard.rules.iter().position(|r| r.rule_id == rid));

            let (rule_id, sort_order, created_at_ms) = if let Some(idx) = existing_idx {
                let existing = &guard.rules[idx];
                (
                    existing.rule_id.clone(),
                    existing.sort_order,
                    existing.created_at_ms,
                )
            } else {
                let rid = normalized
                    .rule_id
                    .take()
                    .unwrap_or_else(|| format!("pm-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]));
                let next_order = guard
                    .rules
                    .iter()
                    .filter(|r| r.device_id == normalized.device_id)
                    .map(|r| r.sort_order)
                    .max()
                    .map_or(0, |m| m.saturating_add(1));
                (rid, next_order, now_ms)
            };

            if normalized.enabled
                && let Some(conflict) = guard.rules.iter().find(|other| {
                    other.enabled
                        && other.rule_id != rule_id
                        && other.bind_ip == normalized.bind_ip
                        && other.local_port == normalized.local_port
                })
            {
                return Err(format!(
                    "LOCAL_PORT_OCCUPIED: local port {}:{} is already used by enabled rule '{}'",
                    normalized.bind_ip, normalized.local_port, conflict.name
                ));
            }

            let rule = PortMappingRule {
                rule_id: rule_id.clone(),
                device_id: normalized.device_id,
                name: normalized.name,
                mode: normalized.mode,
                bind_ip: normalized.bind_ip,
                local_port: normalized.local_port,
                target_host: normalized.target_host,
                target_port: normalized.target_port,
                enabled: normalized.enabled,
                auto_start: normalized.auto_start,
                max_streams: normalized.max_streams,
                preset_tag: normalized.preset_tag,
                sort_order,
                created_at_ms,
                updated_at_ms: now_ms,
            };

            if let Some(idx) = existing_idx {
                guard.rules[idx] = rule.clone();
            } else {
                guard.rules.push(rule.clone());
            }
            guard.deleted_ids.remove(&rule_id);
            guard.updated_at_ms = guard.updated_at_ms.max(now_ms);
            sort_rules_in_place(&mut guard.rules);
            persist_store_atomic(&self.store_path, &guard)?;
            rule
        };

        if !saved.enabled {
            self.clear_rule_failure(&saved.rule_id);
            self.clear_rule_manual_start(&saved.device_id, &saved.rule_id);
        }
        Ok(saved)
    }

    pub fn delete_rule(&self, rule_id: &str) -> Result<Option<String>, String> {
        let rid = rule_id.trim();
        if rid.is_empty() {
            return Err("INVALID_ARGUMENT: rule_id is required".to_owned());
        }
        let now_ms = now_epoch_ms();
        let removed_device_id = {
            let mut guard = self
                .store
                .write()
                .map_err(|_| "port mapping store lock poisoned".to_owned())?;
            let Some(pos) = guard.rules.iter().position(|r| r.rule_id == rid) else {
                return Ok(None);
            };
            let removed = guard.rules.remove(pos);
            guard.deleted_ids.insert(rid.to_owned(), now_ms);
            cap_tombstones(&mut guard.deleted_ids, MAX_TOMBSTONES);
            guard.updated_at_ms = guard.updated_at_ms.max(now_ms);
            persist_store_atomic(&self.store_path, &guard)?;
            Some(removed.device_id)
        };

        self.clear_rule_failure(rid);
        if let Some(ref did) = removed_device_id {
            self.clear_rule_manual_start(did, rid);
        }
        if let Ok(mut samples) = self.rate_samples.lock() {
            samples.remove(rid);
        }
        Ok(removed_device_id)
    }

    pub fn toggle_rule(&self, rule_id: &str, enabled: bool) -> Result<PortMappingRule, String> {
        let rid = rule_id.trim();
        if rid.is_empty() {
            return Err("INVALID_ARGUMENT: rule_id is required".to_owned());
        }
        let now_ms = now_epoch_ms();
        let updated = {
            let mut guard = self
                .store
                .write()
                .map_err(|_| "port mapping store lock poisoned".to_owned())?;
            let Some(idx) = guard.rules.iter().position(|r| r.rule_id == rid) else {
                return Err(format!("NOT_FOUND: port mapping rule '{rid}' not found"));
            };
            let target_bind = guard.rules[idx].bind_ip.clone();
            let target_port = guard.rules[idx].local_port;
            if enabled
                && let Some(conflict) = guard.rules.iter().find(|other| {
                    other.enabled
                        && other.rule_id != rid
                        && other.bind_ip == target_bind
                        && other.local_port == target_port
                })
            {
                return Err(format!(
                    "LOCAL_PORT_OCCUPIED: local port {}:{} is already used by enabled rule '{}'",
                    target_bind, target_port, conflict.name
                ));
            }
            guard.rules[idx].enabled = enabled;
            guard.rules[idx].updated_at_ms = now_ms;
            guard.updated_at_ms = guard.updated_at_ms.max(now_ms);
            let cloned = guard.rules[idx].clone();
            persist_store_atomic(&self.store_path, &guard)?;
            cloned
        };

        if !enabled {
            self.clear_rule_failure(rid);
            self.clear_rule_manual_start(&updated.device_id, rid);
        }
        Ok(updated)
    }

    pub fn reorder_rules(
        &self,
        device_id: &str,
        rule_ids: &[String],
    ) -> Result<Vec<PortMappingRule>, String> {
        let did = device_id.trim();
        if did.is_empty() {
            return Err("INVALID_ARGUMENT: device_id is required".to_owned());
        }
        let now_ms = now_epoch_ms();
        let mut guard = self
            .store
            .write()
            .map_err(|_| "port mapping store lock poisoned".to_owned())?;

        let mut order_map: HashMap<&str, i32> = HashMap::new();
        let mut next_order = 0i32;
        for raw_id in rule_ids {
            let clean = raw_id.trim();
            if !clean.is_empty() && !order_map.contains_key(clean) {
                order_map.insert(clean, next_order);
                next_order = next_order.saturating_add(1);
            }
        }

        let mut changed = false;
        let mut tail_order = next_order;
        for rule in guard.rules.iter_mut().filter(|r| r.device_id == did) {
            let assigned = if let Some(&ord) = order_map.get(rule.rule_id.as_str()) {
                ord
            } else {
                let cur = tail_order;
                tail_order = tail_order.saturating_add(1);
                cur
            };
            if rule.sort_order != assigned {
                rule.sort_order = assigned;
                rule.updated_at_ms = now_ms;
                changed = true;
            }
        }
        if changed {
            guard.updated_at_ms = guard.updated_at_ms.max(now_ms);
            sort_rules_in_place(&mut guard.rules);
            persist_store_atomic(&self.store_path, &guard)?;
        }

        Ok(guard
            .rules
            .iter()
            .filter(|r| r.device_id == did)
            .cloned()
            .collect())
    }

    pub fn get_rule_device_id(&self, rule_id: &str) -> Option<String> {
        let rid = rule_id.trim();
        self.store
            .read()
            .ok()
            .and_then(|g| g.rules.iter().find(|r| r.rule_id == rid).map(|r| r.device_id.clone()))
    }

    pub fn list_device_ids_with_rules(&self) -> Vec<String> {
        let Ok(guard) = self.store.read() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for rule in &guard.rules {
            if seen.insert(rule.device_id.clone()) {
                out.push(rule.device_id.clone());
            }
        }
        out
    }

    pub fn mark_rule_manually_started(&self, host_id: &str, rule_id: &str) {
        let hid = host_id.trim();
        let rid = rule_id.trim();
        if hid.is_empty() || rid.is_empty() {
            return;
        }
        if let Ok(mut manual) = self.session_manual_starts.lock() {
            manual.insert((hid.to_owned(), rid.to_owned()));
        }
    }

    pub fn clear_rule_manual_start(&self, host_id: &str, rule_id: &str) {
        let hid = host_id.trim();
        let rid = rule_id.trim();
        if hid.is_empty() || rid.is_empty() {
            return;
        }
        if let Ok(mut manual) = self.session_manual_starts.lock() {
            manual.remove(&(hid.to_owned(), rid.to_owned()));
        }
    }

    pub fn mark_all_host_rules_manually_started(&self, host_id: &str) {
        let hid = host_id.trim();
        if hid.is_empty() {
            return;
        }
        let enabled_rule_ids: Vec<String> = self
            .store
            .read()
            .map(|g| {
                g.rules
                    .iter()
                    .filter(|r| r.device_id == hid && r.enabled)
                    .map(|r| r.rule_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(mut manual) = self.session_manual_starts.lock() {
            for rid in enabled_rule_ids {
                manual.insert((hid.to_owned(), rid));
            }
        }
    }

    pub async fn reconcile_host(
        &self,
        host_id: &str,
        client: Option<Arc<KrpRemoteClient>>,
        policy: &EntitlementPolicy,
        ui: Option<&Arc<dyn UiPort>>,
    ) -> Vec<PortMappingRuleRuntimeView> {
        self.reconcile_host_with_trigger(host_id, client, policy, ui, false)
            .await
    }

    pub async fn reconcile_host_with_trigger(
        &self,
        host_id: &str,
        client: Option<Arc<KrpRemoteClient>>,
        policy: &EntitlementPolicy,
        ui: Option<&Arc<dyn UiPort>>,
        is_auto_connect: bool,
    ) -> Vec<PortMappingRuleRuntimeView> {
        let hid = host_id.trim().to_owned();
        let _reconcile_guard = self.reconcile_lock.lock().await;

        let (host_rules, all_rules_snapshot) = match self.store.read() {
            Ok(g) => {
                let mut hrs: Vec<PortMappingRule> = g
                    .rules
                    .iter()
                    .filter(|r| r.device_id == hid)
                    .cloned()
                    .collect();
                sort_rules_in_place(&mut hrs);
                (hrs, g.rules.clone())
            }
            Err(_) => return Vec::new(),
        };

        let active_client = client.filter(|c| c.is_connected());
        let Some(cli) = active_client else {
            self.clear_host_failures(&host_rules);
            let all_clients = self.snapshot_clients(None);
            if let Some(u) = ui {
                self.emit_state_changed_immediate(u, &hid);
            }
            return self.list_runtime_views(Some(&hid), &all_clients);
        };

        let all_clients = self.snapshot_clients(Some(&cli));
        let existing_forwards = cli.list_local_port_forwards();

        // Remove any `user_rule` forwards that are orphaned, disabled, or misconfigured.
        let mut kept_forward_by_rule: HashMap<String, LocalPortForwardInfo> = HashMap::new();
        let cap_resolution = resolve_host_port_mapping_capability(&cli.cached_targets());

        for fwd in &existing_forwards {
            if fwd.origin != "user_rule" {
                continue;
            }
            let Some(ref rid) = fwd.rule_id else {
                let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                continue;
            };
            let Some(rule) = host_rules.iter().find(|r| &r.rule_id == rid) else {
                let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                continue;
            };
            if !rule.enabled
                || !policy.allow_port_mapping
                || !cap_resolution.supported
                || kept_forward_by_rule.contains_key(rid)
            {
                let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                continue;
            }
            let eff_max_streams = effective_max_streams(
                rule.max_streams,
                policy.max_port_mapping_streams_per_host,
                cap_resolution.max_concurrent_streams,
            );
            let target_still_capable = cap_resolution
                .capable_target_ids
                .iter()
                .any(|id| id == &fwd.target_id);
            let scope_blocks = rule.mode == PortMappingMode::Tcp
                && ((cap_resolution.scope == "loopback_only"
                    && is_non_loopback_literal_ip(&rule.target_host))
                    || (cap_resolution.scope == "lan_private_only"
                        && is_public_wan_literal_ip(&rule.target_host)));

            if !target_still_capable
                || scope_blocks
                || !forward_matches_rule(fwd, rule, eff_max_streams)
            {
                let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                continue;
            }
            kept_forward_by_rule.insert(rid.clone(), fwd.clone());
        }

        // Check host-level / policy-level blocks first.
        if !cap_resolution.supported {
            let (code, message) = match cap_resolution.reject_reason {
                HostRejectReason::GuestBlocked => (
                    "HOST_GUEST_BLOCKED",
                    "HOST_GUEST_BLOCKED: cross-account guest sessions cannot use port mapping",
                ),
                HostRejectReason::PolicyDisabled => (
                    "HOST_POLICY_DISABLED",
                    "HOST_POLICY_DISABLED: port mapping is disabled on this host",
                ),
                HostRejectReason::VersionUnsupported => (
                    "HOST_VERSION_UNSUPPORTED",
                    "HOST_VERSION_UNSUPPORTED: connected host does not support port mapping",
                ),
            };
            for rule in &host_rules {
                if rule.enabled {
                    self.set_rule_failure(&rule.rule_id, code, message);
                } else {
                    self.clear_rule_failure(&rule.rule_id);
                }
            }
            if let Some(u) = ui {
                self.emit_state_changed_immediate(u, &hid);
            }
            return self.list_runtime_views(Some(&hid), &all_clients);
        }

        if !policy.allow_port_mapping {
            for rule in &host_rules {
                if rule.enabled {
                    self.set_rule_failure(
                        &rule.rule_id,
                        "HOST_POLICY_DISABLED",
                        "HOST_POLICY_DISABLED: current account plan does not allow port mapping",
                    );
                } else {
                    self.clear_rule_failure(&rule.rule_id);
                }
            }
            if let Some(u) = ui {
                self.emit_state_changed_immediate(u, &hid);
            }
            return self.list_runtime_views(Some(&hid), &all_clients);
        }

        let max_rules = policy.max_port_mapping_rules as usize;
        let mut enabled_ordinal = 0usize;

        for rule in &host_rules {
            if !rule.enabled {
                self.clear_rule_failure(&rule.rule_id);
                continue;
            }
            let is_manually_started = self
                .session_manual_starts
                .lock()
                .map(|manual| manual.contains(&(hid.clone(), rule.rule_id.clone())))
                .unwrap_or(false);
            if !rule.auto_start && is_auto_connect && !is_manually_started {
                if let Some(fwd) = kept_forward_by_rule.remove(&rule.rule_id) {
                    let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                }
                self.clear_rule_failure(&rule.rule_id);
                continue;
            }
            if !rule.auto_start && !is_auto_connect {
                self.mark_rule_manually_started(&hid, &rule.rule_id);
            }
            enabled_ordinal += 1;
            if enabled_ordinal > max_rules {
                if let Some(fwd) = kept_forward_by_rule.remove(&rule.rule_id) {
                    let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                }
                self.set_rule_failure(
                    &rule.rule_id,
                    "RULE_LIMIT_REACHED",
                    &format!(
                        "RULE_LIMIT_REACHED: plan allows at most {max_rules} active port mapping rules"
                    ),
                );
                continue;
            }

            if cap_resolution.scope == "loopback_only"
                && rule.mode == PortMappingMode::Tcp
                && is_non_loopback_literal_ip(&rule.target_host)
            {
                if let Some(fwd) = kept_forward_by_rule.remove(&rule.rule_id) {
                    let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                }
                self.set_rule_failure(
                    &rule.rule_id,
                    "HOST_SCOPE_LOOPBACK_ONLY",
                    "HOST_SCOPE_LOOPBACK_ONLY: host policy restricts TCP targets to loopback (127.0.0.1 / ::1)",
                );
                continue;
            }
            if cap_resolution.scope == "lan_private_only"
                && rule.mode == PortMappingMode::Tcp
                && is_public_wan_literal_ip(&rule.target_host)
            {
                if let Some(fwd) = kept_forward_by_rule.remove(&rule.rule_id) {
                    let _ = cli.close_local_port_forward(Some(&fwd.tunnel_id));
                }
                self.set_rule_failure(
                    &rule.rule_id,
                    "PERM_TUNNEL_TARGET_BLOCKED",
                    "PERM_TUNNEL_TARGET_BLOCKED: session policy restricts TCP targets to loopback and private LAN addresses",
                );
                continue;
            }

            if kept_forward_by_rule.contains_key(&rule.rule_id) {
                self.clear_rule_failure(&rule.rule_id);
                continue;
            }

            // Intra-app local port conflict check across ALL active forwards and earlier enabled rules.
            if let Some(conflict_msg) = find_intra_app_port_conflict(
                rule,
                &hid,
                &all_clients,
                &all_rules_snapshot,
                &host_rules,
            ) {
                self.set_rule_failure(&rule.rule_id, "LOCAL_PORT_OCCUPIED", &conflict_msg);
                continue;
            }

            let eff_max_streams = effective_max_streams(
                rule.max_streams,
                policy.max_port_mapping_streams_per_host,
                cap_resolution.max_concurrent_streams,
            );
            let on_state_change = self.build_state_change_callback(ui.cloned(), hid.clone());
            let target_id = cap_resolution
                .primary_target_id
                .as_deref()
                .unwrap_or("primary");

            let mut open_res = cli
                .open_local_port_forward_ext(
                    target_id,
                    &rule.bind_ip,
                    rule.local_port,
                    &rule.target_host,
                    rule.target_port,
                    Some(rule.name.clone()),
                    None,
                    rule.mode.to_forward_mode(),
                    TunnelOrigin::UserRule(rule.rule_id.clone()),
                    eff_max_streams,
                    on_state_change.clone(),
                )
                .await;

            // Brief OS listener teardown grace when hot-swapping clients (silent upgrade / rule edit).
            if let Err(ref err) = open_res
                && err.starts_with("LOCAL_PORT_OCCUPIED:")
            {
                tokio::time::sleep(Duration::from_millis(45)).await;
                open_res = cli
                    .open_local_port_forward_ext(
                        target_id,
                        &rule.bind_ip,
                        rule.local_port,
                        &rule.target_host,
                        rule.target_port,
                        Some(rule.name.clone()),
                        None,
                        rule.mode.to_forward_mode(),
                        TunnelOrigin::UserRule(rule.rule_id.clone()),
                        eff_max_streams,
                        on_state_change,
                    )
                    .await;
            }

            match open_res {
                Ok(fwd) => {
                    self.clear_rule_failure(&rule.rule_id);
                    kept_forward_by_rule.insert(rule.rule_id.clone(), fwd);
                }
                Err(err) => {
                    let (code, message) = classify_bind_error(&err);
                    self.set_rule_failure(&rule.rule_id, &code, &message);
                }
            }
        }

        if let Some(u) = ui {
            self.emit_state_changed_immediate(u, &hid);
        }
        let refreshed_clients = self.snapshot_clients(Some(&cli));
        self.list_runtime_views(Some(&hid), &refreshed_clients)
    }

    pub fn list_runtime_views(
        &self,
        device_id: Option<&str>,
        clients: &[Arc<KrpRemoteClient>],
    ) -> Vec<PortMappingRuleRuntimeView> {
        let filter_did = device_id.map(str::trim).filter(|s| !s.is_empty());
        let mut rules: Vec<PortMappingRule> = match self.store.read() {
            Ok(g) => g
                .rules
                .iter()
                .filter(|r| filter_did.is_none_or(|d| r.device_id == d))
                .cloned()
                .collect(),
            Err(_) => return Vec::new(),
        };
        sort_rules_in_place(&mut rules);

        let mut connected_hosts: HashSet<String> = HashSet::new();
        let mut forwards_by_rule: HashMap<String, LocalPortForwardInfo> = HashMap::new();
        for c in clients {
            if !c.is_connected() {
                continue;
            }
            connected_hosts.insert(c.host_id.clone());
            for fwd in c.list_local_port_forwards() {
                if fwd.origin == "user_rule"
                    && let Some(ref rid) = fwd.rule_id
                {
                    forwards_by_rule.insert(rid.clone(), fwd);
                }
            }
        }

        let now = Instant::now();
        let failures_snapshot = self
            .runtime_failures
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let probe_snapshot = self
            .probe_cache
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let manual_starts_snapshot = self
            .session_manual_starts
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut samples = self.rate_samples.lock().ok();
        let active_rule_ids: HashSet<String> = forwards_by_rule.keys().cloned().collect();
        if let Some(ref mut smp) = samples {
            smp.retain(|rid, _| active_rule_ids.contains(rid));
        }

        rules
            .into_iter()
            .map(|rule| {
                let probe = if rule.mode == PortMappingMode::Tcp {
                    probe_snapshot
                        .get(&(
                            rule.device_id.clone(),
                            rule.target_host.clone(),
                            rule.target_port,
                        ))
                        .copied()
                } else {
                    None
                };

                if !rule.enabled {
                    return PortMappingRuleRuntimeView {
                        rule,
                        status: PortMappingRuntimeStatus::Disabled,
                        tunnel_id: None,
                        active_streams: 0,
                        total_connections: 0,
                        bytes_tx: 0,
                        bytes_rx: 0,
                        tx_bps: 0,
                        rx_bps: 0,
                        last_probe_ok: probe.map(|p| p.0),
                        last_probe_latency_ms: probe.map(|p| p.1),
                        failure: None,
                    };
                }

                if let Some(fwd) = forwards_by_rule.get(&rule.rule_id) {
                    let (tx_bps, rx_bps) = if let Some(ref mut smp) = samples {
                        compute_rate_bps(
                            smp,
                            &rule.rule_id,
                            &fwd.tunnel_id,
                            fwd.bytes_tx,
                            fwd.bytes_rx,
                            now,
                        )
                    } else {
                        (0, 0)
                    };
                    let live_failure = fwd.last_error_code.as_ref().map(|code| {
                        PortMappingFailureDetail {
                            code: code.clone(),
                            message: fwd
                                .last_error_message
                                .clone()
                                .unwrap_or_else(|| code.clone()),
                            occurred_at_ms: fwd.last_error_at_ms.unwrap_or_else(now_epoch_ms),
                        }
                    });
                    let status = if live_failure.is_some() {
                        PortMappingRuntimeStatus::Degraded
                    } else {
                        PortMappingRuntimeStatus::Active
                    };
                    return PortMappingRuleRuntimeView {
                        rule,
                        status,
                        tunnel_id: Some(fwd.tunnel_id.clone()),
                        active_streams: fwd.active_streams,
                        total_connections: fwd.total_connections,
                        bytes_tx: fwd.bytes_tx,
                        bytes_rx: fwd.bytes_rx,
                        tx_bps,
                        rx_bps,
                        last_probe_ok: probe.map(|p| p.0),
                        last_probe_latency_ms: probe.map(|p| p.1),
                        failure: live_failure,
                    };
                }

                let host_connected = connected_hosts.contains(&rule.device_id);
                let failure = failures_snapshot.get(&rule.rule_id).cloned();
                let waiting_manual_start = !rule.auto_start
                    && !manual_starts_snapshot.contains(&(rule.device_id.clone(), rule.rule_id.clone()));
                let status = if !host_connected {
                    PortMappingRuntimeStatus::WaitingConnection
                } else if failure.is_some() {
                    PortMappingRuntimeStatus::Failed
                } else if waiting_manual_start {
                    PortMappingRuntimeStatus::WaitingConnection
                } else {
                    PortMappingRuntimeStatus::Connecting
                };

                PortMappingRuleRuntimeView {
                    rule,
                    status,
                    tunnel_id: None,
                    active_streams: 0,
                    total_connections: 0,
                    bytes_tx: 0,
                    bytes_rx: 0,
                    tx_bps: 0,
                    rx_bps: 0,
                    last_probe_ok: probe.map(|p| p.0),
                    last_probe_latency_ms: probe.map(|p| p.1),
                    failure,
                }
            })
            .collect()
    }

    pub fn on_host_disconnected(&self, host_id: &str, ui: Option<&Arc<dyn UiPort>>) {
        let hid = host_id.trim();
        if hid.is_empty() {
            return;
        }
        let host_rule_ids: Vec<String> = self
            .store
            .read()
            .map(|g| {
                g.rules
                    .iter()
                    .filter(|r| r.device_id == hid)
                    .map(|r| r.rule_id.clone())
                    .collect()
            })
            .unwrap_or_default();

        if let Ok(mut failures) = self.runtime_failures.lock() {
            for rid in &host_rule_ids {
                failures.remove(rid);
            }
        }
        if let Ok(mut samples) = self.rate_samples.lock() {
            for rid in &host_rule_ids {
                samples.remove(rid);
            }
        }
        if let Ok(mut manual) = self.session_manual_starts.lock() {
            manual.retain(|(h, _)| h != hid);
        }
        if let Some(u) = ui {
            self.emit_state_changed_immediate(u, hid);
        }
    }

    pub fn on_all_hosts_disconnected(&self) {
        if let Ok(mut failures) = self.runtime_failures.lock() {
            failures.clear();
        }
        if let Ok(mut samples) = self.rate_samples.lock() {
            samples.clear();
        }
        if let Ok(mut manual) = self.session_manual_starts.lock() {
            manual.clear();
        }
    }

    pub fn record_probe_outcome(
        &self,
        host_id: &str,
        remote_host: &str,
        remote_port: u16,
        reachable: bool,
        latency_ms: u32,
    ) {
        if let Ok(mut cache) = self.probe_cache.lock() {
            if cache.len() > 256 {
                cache.clear();
            }
            cache.insert(
                (
                    host_id.trim().to_owned(),
                    remote_host.trim().to_owned(),
                    remote_port,
                ),
                (reachable, latency_ms),
            );
        }
    }

    pub fn export_sync_snapshot(&self) -> PortMappingSyncSnapshot {
        let Ok(guard) = self.store.read() else {
            return PortMappingSyncSnapshot::default();
        };
        let mut snap = PortMappingSyncSnapshot {
            rules: guard.rules.clone(),
            deleted_ids: guard.deleted_ids.clone(),
            updated_at_ms: guard.updated_at_ms,
        };
        sort_rules_in_place(&mut snap.rules);
        cap_tombstones(&mut snap.deleted_ids, MAX_TOMBSTONES);
        trim_snapshot_tombstones_to_byte_budget(&mut snap, MAX_EXPORT_SNAPSHOT_BYTES);
        snap
    }

    pub fn merge_from_cloud(
        &self,
        remote: PortMappingSyncSnapshot,
    ) -> Result<PortMappingCloudMergeResult, String> {
        let mut guard = self
            .store
            .write()
            .map_err(|_| "port mapping store lock poisoned".to_owned())?;

        let orig_rules_by_id: HashMap<String, PortMappingRule> = guard
            .rules
            .iter()
            .map(|r| (r.rule_id.clone(), r.clone()))
            .collect();
        let orig_deleted = guard.deleted_ids.clone();

        let mut remote_rules_by_id: HashMap<String, PortMappingRule> = HashMap::new();
        for raw_rule in remote.rules {
            if let Ok(clean) = normalize_existing_rule(raw_rule) {
                let entry = remote_rules_by_id.entry(clean.rule_id.clone());
                entry
                    .and_modify(|cur| {
                        if clean.updated_at_ms > cur.updated_at_ms {
                            *cur = clean.clone();
                        }
                    })
                    .or_insert(clean);
            }
        }

        let mut all_ids: HashSet<String> = HashSet::new();
        all_ids.extend(orig_rules_by_id.keys().cloned());
        all_ids.extend(orig_deleted.keys().cloned());
        all_ids.extend(remote_rules_by_id.keys().cloned());
        all_ids.extend(remote.deleted_ids.keys().cloned());

        let mut merged_rules: Vec<PortMappingRule> = Vec::new();
        let mut merged_deleted: HashMap<String, u64> = HashMap::new();
        let mut changed_local = false;

        for id in all_ids {
            let l_rule = orig_rules_by_id.get(&id);
            let r_rule = remote_rules_by_id.get(&id);
            let l_del = orig_deleted.get(&id).copied();
            let r_del = remote.deleted_ids.get(&id).copied();

            let best_del = match (l_del, r_del) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };

            let (winning_rule, rule_from_remote) = match (l_rule, r_rule) {
                (Some(l), Some(r)) => {
                    if r.updated_at_ms > l.updated_at_ms {
                        (Some(r.clone()), true)
                    } else {
                        (Some(l.clone()), false)
                    }
                }
                (Some(l), None) => (Some(l.clone()), false),
                (None, Some(r)) => (Some(r.clone()), true),
                (None, None) => (None, false),
            };

            match (winning_rule, best_del) {
                (Some(rule), Some(del_ts)) if del_ts >= rule.updated_at_ms => {
                    merged_deleted.insert(id.clone(), del_ts);
                    if l_rule.is_some() || l_del != Some(del_ts) {
                        changed_local = true;
                    }
                }
                (Some(rule), _) => {
                    if l_del.is_some() || l_rule.is_none() || rule_from_remote && l_rule != Some(&rule) {
                        changed_local = true;
                    }
                    merged_rules.push(rule);
                }
                (None, Some(del_ts)) => {
                    merged_deleted.insert(id.clone(), del_ts);
                    if l_del != Some(del_ts) {
                        changed_local = true;
                    }
                }
                (None, None) => {}
            }
        }

        sort_rules_in_place(&mut merged_rules);
        cap_tombstones(&mut merged_deleted, MAX_TOMBSTONES);

        if changed_local {
            let next_updated = guard
                .updated_at_ms
                .max(remote.updated_at_ms)
                .max(now_epoch_ms());
            guard.rules = merged_rules;
            guard.deleted_ids = merged_deleted;
            guard.updated_at_ms = next_updated;
            persist_store_atomic(&self.store_path, &guard)?;
        }

        let mut snapshot = PortMappingSyncSnapshot {
            rules: guard.rules.clone(),
            deleted_ids: guard.deleted_ids.clone(),
            updated_at_ms: guard.updated_at_ms,
        };
        trim_snapshot_tombstones_to_byte_budget(&mut snapshot, MAX_EXPORT_SNAPSHOT_BYTES);

        Ok(PortMappingCloudMergeResult {
            snapshot,
            changed_local,
        })
    }

    pub fn pick_free_local_port(
        bind_ip: Option<&str>,
        preferred_port: Option<u16>,
    ) -> Result<u16, String> {
        let ip = parse_strict_loopback_bind_ip(bind_ip.unwrap_or("127.0.0.1"))?;
        if let Some(pref) = preferred_port.filter(|&p| p > 0) {
            for offset in 0..=20u16 {
                let Some(cand) = pref.checked_add(offset) else {
                    break;
                };
                if cand == 0 {
                    continue;
                }
                if let Ok(listener) = TcpListener::bind(SocketAddr::new(ip, cand)) {
                    return Ok(listener.local_addr().map(|a| a.port()).unwrap_or(cand));
                }
            }
        }
        let listener = TcpListener::bind(SocketAddr::new(ip, 0))
            .map_err(|e| format!("IO_ERROR: failed to pick free local port on {ip}: {e}"))?;
        listener
            .local_addr()
            .map(|a| a.port())
            .map_err(|e| format!("IO_ERROR: failed to read picked local port: {e}"))
    }

    pub fn pick_free_local_port_avoiding_enabled_rules(
        &self,
        bind_ip: Option<&str>,
        preferred_port: Option<u16>,
    ) -> Result<u16, String> {
        let norm_bind = normalize_bind_ip_string(bind_ip.unwrap_or("127.0.0.1"))?;
        let claimed_ports: HashSet<u16> = self
            .store
            .read()
            .map(|g| {
                g.rules
                    .iter()
                    .filter(|r| r.enabled && r.bind_ip == norm_bind)
                    .map(|r| r.local_port)
                    .collect()
            })
            .unwrap_or_default();

        let ip = parse_strict_loopback_bind_ip(&norm_bind)?;
        if let Some(pref) = preferred_port.filter(|&p| p > 0) {
            for offset in 0..=20u16 {
                let Some(cand) = pref.checked_add(offset) else {
                    break;
                };
                if cand == 0 || claimed_ports.contains(&cand) {
                    continue;
                }
                if let Ok(listener) = TcpListener::bind(SocketAddr::new(ip, cand)) {
                    return Ok(listener.local_addr().map(|a| a.port()).unwrap_or(cand));
                }
            }
        }
        for _ in 0..8 {
            let port = Self::pick_free_local_port(Some(&norm_bind), None)?;
            if !claimed_ports.contains(&port) {
                return Ok(port);
            }
        }
        Self::pick_free_local_port(Some(&norm_bind), None)
    }

    pub fn list_ephemeral_tunnels(
        host_id: Option<&str>,
        clients: &[Arc<KrpRemoteClient>],
    ) -> Vec<EphemeralTunnelInfo> {
        let filter_hid = host_id.map(str::trim).filter(|s| !s.is_empty());
        let mut out = Vec::new();
        for c in clients {
            if !c.is_connected() {
                continue;
            }
            if filter_hid.is_some_and(|h| c.host_id != h) {
                continue;
            }
            for fwd in c.list_local_port_forwards() {
                if fwd.origin == "user_rule" {
                    continue;
                }
                out.push(EphemeralTunnelInfo {
                    tunnel_id: fwd.tunnel_id,
                    host_id: fwd.host_id,
                    target_id: fwd.target_id,
                    local_addr: fwd.local_addr,
                    local_port: fwd.local_port,
                    remote_host: fwd.remote_host,
                    remote_port: fwd.remote_port,
                    label: fwd.label,
                    mode: fwd.mode,
                    origin: fwd.origin,
                    active_streams: fwd.active_streams,
                    total_connections: fwd.total_connections,
                    bytes_tx: fwd.bytes_tx,
                    bytes_rx: fwd.bytes_rx,
                    created_at_ms: fwd.created_at_ms,
                    expires_at_ms: fwd.expires_at_ms,
                });
            }
        }
        out.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.tunnel_id.cmp(&b.tunnel_id))
        });
        out
    }

    pub fn emit_state_changed_immediate(&self, ui: &Arc<dyn UiPort>, host_id: &str) {
        if let Ok(mut st) = self.emit_throttle.lock() {
            st.last_emit_at.insert(host_id.to_owned(), Instant::now());
            st.pending_hosts.remove(host_id);
        }
        ui.emit_json(
            EVENT_NAME_STATE_CHANGED,
            serde_json::json!({ "host_id": host_id }),
        );
    }

    fn build_state_change_callback(
        &self,
        ui: Option<Arc<dyn UiPort>>,
        host_id: String,
    ) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let ui_handle = ui?;
        let throttle = Arc::clone(&self.emit_throttle);
        Some(Arc::new(move || {
            let now = Instant::now();
            let mut should_emit_now = false;
            let mut should_spawn_trailing = false;
            if let Ok(mut st) = throttle.lock() {
                let elapsed = st
                    .last_emit_at
                    .get(&host_id)
                    .map_or(EVENT_THROTTLE_WINDOW, |last| now.saturating_duration_since(*last));
                if elapsed >= EVENT_THROTTLE_WINDOW {
                    st.last_emit_at.insert(host_id.clone(), now);
                    st.pending_hosts.remove(&host_id);
                    should_emit_now = true;
                } else if st.pending_hosts.insert(host_id.clone()) {
                    should_spawn_trailing = true;
                }
            }
            if should_emit_now {
                ui_handle.emit_json(
                    EVENT_NAME_STATE_CHANGED,
                    serde_json::json!({ "host_id": host_id }),
                );
            } else if should_spawn_trailing {
                let ui_trailing = Arc::clone(&ui_handle);
                let hid_trailing = host_id.clone();
                let throttle_trailing = Arc::clone(&throttle);
                crate::spawn_bg(async move {
                    tokio::time::sleep(EVENT_THROTTLE_WINDOW).await;
                    let emit = if let Ok(mut st) = throttle_trailing.lock() {
                        if st.pending_hosts.remove(&hid_trailing) {
                            st.last_emit_at.insert(hid_trailing.clone(), Instant::now());
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if emit {
                        ui_trailing.emit_json(
                            EVENT_NAME_STATE_CHANGED,
                            serde_json::json!({ "host_id": hid_trailing }),
                        );
                    }
                });
            }
        }))
    }

    fn snapshot_clients(&self, extra_client: Option<&Arc<KrpRemoteClient>>) -> Vec<Arc<KrpRemoteClient>> {
        let mut list: Vec<Arc<KrpRemoteClient>> = self
            .clients_map
            .as_ref()
            .and_then(|m| m.lock().ok())
            .map(|m| m.values().filter(|c| c.is_connected()).cloned().collect())
            .unwrap_or_default();
        if let Some(extra) = extra_client
            && extra.is_connected()
            && !list.iter().any(|c| Arc::ptr_eq(c, extra))
        {
            list.push(Arc::clone(extra));
        }
        list
    }

    fn set_rule_failure(&self, rule_id: &str, code: &str, message: &str) {
        if let Ok(mut failures) = self.runtime_failures.lock() {
            failures.insert(
                rule_id.to_owned(),
                PortMappingFailureDetail {
                    code: code.to_owned(),
                    message: message.to_owned(),
                    occurred_at_ms: now_epoch_ms(),
                },
            );
        }
    }

    fn clear_rule_failure(&self, rule_id: &str) {
        if let Ok(mut failures) = self.runtime_failures.lock() {
            failures.remove(rule_id);
        }
    }

    fn clear_host_failures(&self, host_rules: &[PortMappingRule]) {
        if let Ok(mut failures) = self.runtime_failures.lock() {
            for r in host_rules {
                failures.remove(&r.rule_id);
            }
        }
    }
}

struct NormalizedUpsertFields {
    rule_id: Option<String>,
    device_id: String,
    name: String,
    mode: PortMappingMode,
    bind_ip: String,
    local_port: u16,
    target_host: String,
    target_port: u16,
    enabled: bool,
    auto_start: bool,
    max_streams: u16,
    preset_tag: Option<String>,
}

fn normalize_and_validate_input(
    input: PortMappingUpsertInput,
) -> Result<NormalizedUpsertFields, String> {
    let device_id = input.device_id.trim().to_owned();
    if device_id.is_empty() {
        return Err("INVALID_ARGUMENT: device_id is required".to_owned());
    }
    let name = input.name.trim().to_owned();
    let name_chars = name.chars().count();
    if name_chars == 0 || name_chars > 40 {
        return Err("INVALID_ARGUMENT: rule name must be 1..=40 characters".to_owned());
    }
    let bind_ip = normalize_bind_ip_string(&input.bind_ip)?;
    if input.local_port == 0 {
        return Err("INVALID_ARGUMENT: local_port must be in 1..=65535".to_owned());
    }
    let (target_host, target_port) = match input.mode {
        PortMappingMode::Tcp => {
            let th = input.target_host.trim().to_owned();
            if th.is_empty() {
                return Err(
                    "INVALID_ARGUMENT: target_host is required for TCP port mapping".to_owned(),
                );
            }
            if input.target_port == 0 {
                return Err(
                    "INVALID_ARGUMENT: target_port must be in 1..=65535 for TCP port mapping"
                        .to_owned(),
                );
            }
            (th, input.target_port)
        }
        PortMappingMode::Socks5 => ("socks5-dynamic".to_owned(), 0),
    };

    let max_streams = input.max_streams.unwrap_or(32).clamp(1, 64);
    let preset_tag = input
        .preset_tag
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let rule_id = input
        .rule_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    Ok(NormalizedUpsertFields {
        rule_id,
        device_id,
        name,
        mode: input.mode,
        bind_ip,
        local_port: input.local_port,
        target_host,
        target_port,
        enabled: input.enabled,
        auto_start: input.auto_start,
        max_streams,
        preset_tag,
    })
}

fn normalize_existing_rule(mut rule: PortMappingRule) -> Result<PortMappingRule, String> {
    let rid = rule.rule_id.trim().to_owned();
    if rid.is_empty() {
        return Err("INVALID_ARGUMENT: rule_id is empty".to_owned());
    }
    let norm = normalize_and_validate_input(PortMappingUpsertInput {
        rule_id: Some(rid.clone()),
        device_id: rule.device_id,
        name: rule.name,
        mode: rule.mode,
        bind_ip: rule.bind_ip,
        local_port: rule.local_port,
        target_host: rule.target_host,
        target_port: rule.target_port,
        enabled: rule.enabled,
        auto_start: rule.auto_start,
        max_streams: Some(rule.max_streams),
        preset_tag: rule.preset_tag,
    })?;
    rule.rule_id = rid;
    rule.device_id = norm.device_id;
    rule.name = norm.name;
    rule.mode = norm.mode;
    rule.bind_ip = norm.bind_ip;
    rule.local_port = norm.local_port;
    rule.target_host = norm.target_host;
    rule.target_port = norm.target_port;
    rule.enabled = norm.enabled;
    rule.auto_start = norm.auto_start;
    rule.max_streams = norm.max_streams;
    rule.preset_tag = norm.preset_tag;
    Ok(rule)
}

fn parse_strict_loopback_bind_ip(raw: &str) -> Result<IpAddr, String> {
    const ERR_MSG: &str =
        "INVALID_ARGUMENT: bind_ip must be a loopback address (127.0.0.1 or ::1)";
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    if stripped.contains('[') || stripped.contains(']') {
        return Err(ERR_MSG.to_owned());
    }
    let ip = if stripped.is_empty() || stripped.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        stripped.parse::<IpAddr>().map_err(|_| ERR_MSG.to_owned())?
    };
    let canonical = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        other => other,
    };
    if canonical == IpAddr::V4(Ipv4Addr::LOCALHOST) || canonical == IpAddr::V6(Ipv6Addr::LOCALHOST) {
        Ok(canonical)
    } else {
        Err(ERR_MSG.to_owned())
    }
}

fn normalize_bind_ip_string(raw: &str) -> Result<String, String> {
    Ok(parse_strict_loopback_bind_ip(raw)?.to_string())
}

fn is_non_loopback_literal_ip(target_host: &str) -> bool {
    let trimmed = target_host.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    let Ok(ip) = stripped.parse::<IpAddr>() else {
        return false;
    };
    let canonical = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        other => other,
    };
    !canonical.is_loopback()
}

fn is_public_wan_literal_ip(target_host: &str) -> bool {
    let trimmed = target_host.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    let Ok(ip) = stripped.parse::<IpAddr>() else {
        return false;
    };
    !kuku_proto::is_lan_private_or_loopback_ip(ip)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostRejectReason {
    VersionUnsupported,
    GuestBlocked,
    PolicyDisabled,
}

struct ResolvedHostCapabilities {
    supported: bool,
    scope: String,
    max_concurrent_streams: u32,
    primary_target_id: Option<String>,
    capable_target_ids: Vec<String>,
    reject_reason: HostRejectReason,
}

fn resolve_host_port_mapping_capability(
    targets: &[kuku_proto::RemoteTargetSummary],
) -> ResolvedHostCapabilities {
    let mut capable: Vec<(String, String, u32)> = Vec::new();
    let mut saw_guest_blocked = false;
    let mut saw_policy_disabled = false;

    for t in targets {
        if let Some(ref pm) = t.capabilities.port_mapping {
            if pm.guest_blocked {
                saw_guest_blocked = true;
            } else if pm.scope == "disabled" {
                saw_policy_disabled = true;
            } else if pm.supported {
                capable.push((t.id.clone(), pm.scope.clone(), pm.max_concurrent_streams));
            } else {
                saw_policy_disabled = true;
            }
        } else if let Some(ref term) = t.capabilities.terminal {
            if term.supports_tcp_tunnel && term.tcp_tunnel_scope != "disabled" {
                capable.push((t.id.clone(), term.tcp_tunnel_scope.clone(), 0));
            } else if term.tcp_tunnel_scope == "disabled" {
                saw_policy_disabled = true;
            }
        }
    }

    if capable.is_empty() {
        let reject_reason = if saw_guest_blocked {
            HostRejectReason::GuestBlocked
        } else if saw_policy_disabled {
            HostRejectReason::PolicyDisabled
        } else {
            HostRejectReason::VersionUnsupported
        };
        return ResolvedHostCapabilities {
            supported: false,
            scope: "disabled".to_owned(),
            max_concurrent_streams: 0,
            primary_target_id: None,
            capable_target_ids: Vec::new(),
            reject_reason,
        };
    }

    // Prefer `"routable"` > `"lan_private_only"` > `"loopback_only"`.
    let best_idx = capable
        .iter()
        .enumerate()
        .max_by_key(|(_, (_, scope, _))| kuku_proto::port_mapping_scope_rank(scope))
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    let primary_target_id = Some(capable[best_idx].0.clone());
    let scope = capable[best_idx].1.clone();
    let max_concurrent_streams = capable[best_idx].2;
    let capable_target_ids = capable.into_iter().map(|(id, _, _)| id).collect();

    ResolvedHostCapabilities {
        supported: true,
        scope,
        max_concurrent_streams,
        primary_target_id,
        capable_target_ids,
        reject_reason: HostRejectReason::VersionUnsupported,
    }
}

fn effective_max_streams(
    rule_max_streams: u16,
    policy_max_per_host: u32,
    target_max: u32,
) -> usize {
    let mut cap = usize::from(rule_max_streams.clamp(1, 64));
    if policy_max_per_host > 0 {
        cap = cap.min(policy_max_per_host as usize);
    }
    if target_max > 0 {
        cap = cap.min(target_max as usize);
    }
    cap.max(1)
}

fn forward_matches_rule(
    fwd: &LocalPortForwardInfo,
    rule: &PortMappingRule,
    eff_max_streams: usize,
) -> bool {
    let fwd_bind_ip = fwd
        .local_addr
        .parse::<SocketAddr>()
        .map(|sa| sa.ip().to_string())
        .unwrap_or_default();
    if fwd_bind_ip != rule.bind_ip || fwd.local_port != rule.local_port {
        return false;
    }
    if fwd.mode != rule.mode.as_str() || fwd.max_streams != eff_max_streams {
        return false;
    }
    match rule.mode {
        PortMappingMode::Tcp => {
            fwd.remote_host == rule.target_host && fwd.remote_port == rule.target_port
        }
        PortMappingMode::Socks5 => fwd.remote_port == 0,
    }
}

fn find_intra_app_port_conflict(
    rule: &PortMappingRule,
    host_id: &str,
    all_clients: &[Arc<KrpRemoteClient>],
    all_rules: &[PortMappingRule],
    host_rules: &[PortMappingRule],
) -> Option<String> {
    for cli in all_clients {
        if !cli.is_connected() {
            continue;
        }
        for fwd in cli.list_local_port_forwards() {
            if fwd.host_id == host_id
                && fwd.origin == "user_rule"
                && fwd.rule_id.as_deref() == Some(rule.rule_id.as_str())
            {
                continue;
            }
            let fwd_bind_ip = fwd
                .local_addr
                .parse::<SocketAddr>()
                .map(|sa| sa.ip().to_string())
                .unwrap_or_default();
            if fwd_bind_ip == rule.bind_ip && fwd.local_port == rule.local_port {
                let owner_name = fwd
                    .rule_id
                    .as_deref()
                    .and_then(|rid| all_rules.iter().find(|r| r.rule_id == rid))
                    .map(|r| r.name.clone())
                    .or_else(|| fwd.label.clone())
                    .unwrap_or_else(|| format!("{} ({})", fwd.tunnel_id, fwd.origin));
                return Some(format!(
                    "LOCAL_PORT_OCCUPIED: local port {}:{} is already in use by '{}'",
                    rule.bind_ip, rule.local_port, owner_name
                ));
            }
        }
    }

    // Also check earlier enabled rules on the same host (or other rules) so duplicate enabled
    // rules synced from cloud report deterministic conflict on the later rule.
    for other in host_rules {
        if other.rule_id == rule.rule_id {
            break;
        }
        if other.enabled
            && other.bind_ip == rule.bind_ip
            && other.local_port == rule.local_port
        {
            return Some(format!(
                "LOCAL_PORT_OCCUPIED: local port {}:{} conflicts with enabled rule '{}'",
                rule.bind_ip, rule.local_port, other.name
            ));
        }
    }

    None
}

fn classify_bind_error(err: &str) -> (String, String) {
    let trimmed = err.trim();
    if let Some((prefix, _)) = trimmed.split_once(':') {
        let code = prefix.trim();
        if !code.is_empty()
            && code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return (code.to_owned(), trimmed.to_owned());
        }
    }
    ("LOCAL_BIND_FAILED".to_owned(), trimmed.to_owned())
}

fn compute_rate_bps(
    samples: &mut HashMap<String, RateSample>,
    rule_id: &str,
    tunnel_id: &str,
    bytes_tx: u64,
    bytes_rx: u64,
    now: Instant,
) -> (u64, u64) {
    if let Some(sample) = samples.get_mut(rule_id)
        && sample.tunnel_id == tunnel_id
    {
        let elapsed_ms = now.saturating_duration_since(sample.last_at).as_millis() as u64;
        if elapsed_ms >= 250 {
            let delta_tx = bytes_tx.saturating_sub(sample.last_bytes_tx);
            let delta_rx = bytes_rx.saturating_sub(sample.last_bytes_rx);
            sample.tx_bps = delta_tx.saturating_mul(1000) / elapsed_ms;
            sample.rx_bps = delta_rx.saturating_mul(1000) / elapsed_ms;
            sample.last_bytes_tx = bytes_tx;
            sample.last_bytes_rx = bytes_rx;
            sample.last_at = now;
        }
        return (sample.tx_bps, sample.rx_bps);
    }

    samples.insert(
        rule_id.to_owned(),
        RateSample {
            tunnel_id: tunnel_id.to_owned(),
            last_bytes_tx: bytes_tx,
            last_bytes_rx: bytes_rx,
            last_at: now,
            tx_bps: 0,
            rx_bps: 0,
        },
    );
    (0, 0)
}

fn sort_rules_in_place(rules: &mut [PortMappingRule]) {
    rules.sort_by(|a, b| {
        a.sort_order
            .cmp(&b.sort_order)
            .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });
}

fn cap_tombstones(deleted_ids: &mut HashMap<String, u64>, max_entries: usize) {
    if deleted_ids.len() <= max_entries {
        return;
    }
    let mut entries: Vec<(String, u64)> = deleted_ids.drain().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries.truncate(max_entries);
    for (k, v) in entries {
        deleted_ids.insert(k, v);
    }
}

fn trim_snapshot_tombstones_to_byte_budget(
    snapshot: &mut PortMappingSyncSnapshot,
    max_bytes: usize,
) {
    while !snapshot.deleted_ids.is_empty() {
        let Ok(encoded) = serde_json::to_vec(snapshot) else {
            break;
        };
        if encoded.len() <= max_bytes {
            break;
        }
        let oldest_key = snapshot
            .deleted_ids
            .iter()
            .min_by(|a, b| a.1.cmp(b.1).then_with(|| a.0.cmp(b.0)))
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest_key {
            snapshot.deleted_ids.remove(&k);
        } else {
            break;
        }
    }
}

fn load_store_from_disk(path: &Path) -> PersistedStore {
    let Ok(raw) = fs::read_to_string(path) else {
        return PersistedStore::default();
    };
    let Ok(snap) = serde_json::from_str::<PortMappingSyncSnapshot>(&raw) else {
        tracing::warn!(path = %path.display(), "corrupt port_mapping_rules.json; starting clean");
        return PersistedStore::default();
    };
    let mut rules: Vec<PortMappingRule> = snap
        .rules
        .into_iter()
        .filter_map(|r| normalize_existing_rule(r).ok())
        .collect();
    sort_rules_in_place(&mut rules);
    let mut deleted_ids = snap.deleted_ids;
    cap_tombstones(&mut deleted_ids, MAX_TOMBSTONES);
    PersistedStore {
        rules,
        deleted_ids,
        updated_at_ms: snap.updated_at_ms,
    }
}

fn persist_store_atomic(path: &Path, store: &PersistedStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("IO_ERROR: failed to create port mapping dir: {e}"))?;
    }
    let snap = PortMappingSyncSnapshot {
        rules: store.rules.clone(),
        deleted_ids: store.deleted_ids.clone(),
        updated_at_ms: store.updated_at_ms,
    };
    let json = serde_json::to_string_pretty(&snap)
        .map_err(|e| format!("SERIALIZE_ERROR: failed to serialize port mapping rules: {e}"))?;
    let tmp_path = path.with_extension(format!("json.tmp.{}", std::process::id()));
    {
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| format!("IO_ERROR: failed to create temp file: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
        }
        file.write_all(json.as_bytes())
            .map_err(|e| format!("IO_ERROR: failed to write temp file: {e}"))?;
        let _ = file.sync_all();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "IO_ERROR: failed to atomically replace {}: {err}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kuku-pm-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tcp_input(device_id: &str, name: &str, local_port: u16) -> PortMappingUpsertInput {
        PortMappingUpsertInput {
            rule_id: None,
            device_id: device_id.to_owned(),
            name: name.to_owned(),
            mode: PortMappingMode::Tcp,
            bind_ip: "localhost".to_owned(),
            local_port,
            target_host: "127.0.0.1".to_owned(),
            target_port: 3306,
            enabled: true,
            auto_start: true,
            max_streams: Some(120),
            preset_tag: Some("  mysql ".to_owned()),
        }
    }

    #[test]
    fn validation_normalizes_loopback_socks5_and_rejects_invalid_inputs() {
        let dir = temp_dir("validate");
        let coord = PortMappingCoordinator::load(&dir);

        // Non-loopback bind_ip rejected
        let mut bad_bind = tcp_input("dev-1", "BadBind", 13306);
        bad_bind.bind_ip = "0.0.0.0".to_owned();
        assert!(coord.upsert_rule(bad_bind).is_err());

        // Empty or >40 char name rejected
        let mut bad_name = tcp_input("dev-1", "   ", 13306);
        assert!(coord.upsert_rule(bad_name.clone()).is_err());
        bad_name.name = "x".repeat(41);
        assert!(coord.upsert_rule(bad_name).is_err());

        // Port 0 rejected for local_port and tcp target_port
        let mut bad_port = tcp_input("dev-1", "ZeroLocal", 0);
        assert!(coord.upsert_rule(bad_port.clone()).is_err());
        bad_port.local_port = 13306;
        bad_port.target_port = 0;
        assert!(coord.upsert_rule(bad_port).is_err());

        // Valid TCP input normalizes bind_ip, clamps max_streams to 64, trims preset_tag
        let saved_tcp = coord
            .upsert_rule(tcp_input("dev-1", "MySQL", 13306))
            .expect("valid tcp rule");
        assert_eq!(saved_tcp.bind_ip, "127.0.0.1");
        assert_eq!(saved_tcp.max_streams, 64);
        assert_eq!(saved_tcp.preset_tag.as_deref(), Some("mysql"));

        // SOCKS5 normalizes target_host/target_port and accepts ::1
        let saved_socks = coord
            .upsert_rule(PortMappingUpsertInput {
                rule_id: None,
                device_id: "dev-1".to_owned(),
                name: "Intranet SOCKS5".to_owned(),
                mode: PortMappingMode::Socks5,
                bind_ip: "[::1]".to_owned(),
                local_port: 11080,
                target_host: "ignored.example".to_owned(),
                target_port: 9999,
                enabled: true,
                auto_start: true,
                max_streams: None,
                preset_tag: None,
            })
            .expect("valid socks5 rule");
        assert_eq!(saved_socks.bind_ip, "::1");
        assert_eq!(saved_socks.target_host, "socks5-dynamic");
        assert_eq!(saved_socks.target_port, 0);
        assert_eq!(saved_socks.max_streams, 32);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_persistence_and_tombstone_cap_survive_reload() {
        let dir = temp_dir("persist");
        let coord = PortMappingCoordinator::load(&dir);

        let r1 = coord
            .upsert_rule(tcp_input("dev-1", "Rule One", 23306))
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(dir.join(RULES_FILE_NAME))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Create and delete 140 rules to verify tombstone cap = 128
        for idx in 0..140u16 {
            let mut inp = tcp_input("dev-1", &format!("Temp-{idx}"), 30000 + idx);
            inp.enabled = false;
            let saved = coord.upsert_rule(inp).unwrap();
            coord.delete_rule(&saved.rule_id).unwrap();
        }

        let reloaded = PortMappingCoordinator::load(&dir);
        let snap = reloaded.export_sync_snapshot();
        assert_eq!(snap.rules.len(), 1);
        assert_eq!(snap.rules[0].rule_id, r1.rule_id);
        assert_eq!(snap.deleted_ids.len(), MAX_TOMBSTONES);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crdt_merge_with_tombstones_respects_last_write_wins() {
        let dir = temp_dir("crdt");
        let coord = PortMappingCoordinator::load(&dir);

        let _ = coord
            .upsert_rule(tcp_input("dev-1", "Local A", 24001))
            .unwrap();
        // Force predictable timestamps for deterministic LWW test
        let local_a = {
            let mut g = coord.store.write().unwrap();
            g.rules[0].updated_at_ms = 1_000;
            g.deleted_ids.insert("rule-deleted-older".to_owned(), 500);
            let out = g.rules[0].clone();
            persist_store_atomic(&coord.store_path, &g).unwrap();
            out
        };

        let mut remote_a_newer = local_a.clone();
        remote_a_newer.name = "Remote A Updated".to_owned();
        remote_a_newer.updated_at_ms = 2_000;

        let remote_b_resurrected = PortMappingRule {
            rule_id: "rule-deleted-older".to_owned(),
            device_id: "dev-1".to_owned(),
            name: "Re-created B".to_owned(),
            mode: PortMappingMode::Tcp,
            bind_ip: "127.0.0.1".to_owned(),
            local_port: 24002,
            target_host: "127.0.0.1".to_owned(),
            target_port: 6379,
            enabled: true,
            auto_start: true,
            max_streams: 16,
            preset_tag: None,
            sort_order: 1,
            created_at_ms: 900,
            updated_at_ms: 1_500,
        };

        let remote_c_deleted_on_remote = PortMappingRule {
            rule_id: "rule-c".to_owned(),
            device_id: "dev-2".to_owned(),
            name: "Rule C".to_owned(),
            mode: PortMappingMode::Tcp,
            bind_ip: "127.0.0.1".to_owned(),
            local_port: 24003,
            target_host: "127.0.0.1".to_owned(),
            target_port: 5432,
            enabled: true,
            auto_start: true,
            max_streams: 16,
            preset_tag: None,
            sort_order: 0,
            created_at_ms: 100,
            updated_at_ms: 1_000,
        };

        let mut deleted_ids = HashMap::new();
        deleted_ids.insert("rule-c".to_owned(), 1_800);

        let res = coord
            .merge_from_cloud(PortMappingSyncSnapshot {
                rules: vec![remote_a_newer, remote_b_resurrected, remote_c_deleted_on_remote],
                deleted_ids,
                updated_at_ms: 2_000,
            })
            .unwrap();
        assert!(res.changed_local);
        assert_eq!(res.snapshot.rules.len(), 2);
        assert_eq!(
            res.snapshot
                .rules
                .iter()
                .find(|r| r.rule_id == local_a.rule_id)
                .unwrap()
                .name,
            "Remote A Updated"
        );
        assert!(
            res.snapshot
                .rules
                .iter()
                .any(|r| r.rule_id == "rule-deleted-older")
        );
        assert!(!res.snapshot.deleted_ids.contains_key("rule-deleted-older"));
        assert_eq!(res.snapshot.deleted_ids.get("rule-c"), Some(&1_800));

        // Idempotent second merge of identical snapshot produces changed_local = false
        let res2 = coord.merge_from_cloud(res.snapshot.clone()).unwrap();
        assert!(!res2.changed_local);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_enabled_port_detection_rejects_conflict_and_allows_disabled_or_different_bind() {
        let dir = temp_dir("dup");
        let coord = PortMappingCoordinator::load(&dir);

        let r1 = coord
            .upsert_rule(tcp_input("dev-1", "Primary DB", 25001))
            .unwrap();

        // Another enabled rule on same (127.0.0.1, 25001) on another device must fail
        let dup_err = coord
            .upsert_rule(tcp_input("dev-2", "Secondary DB", 25001))
            .expect_err("duplicate enabled local port must fail");
        assert!(dup_err.starts_with("LOCAL_PORT_OCCUPIED:"));
        assert!(dup_err.contains("Primary DB"));

        // Disabled rule on same port is allowed until enabled
        let mut disabled_dup = tcp_input("dev-2", "Standby DB", 25001);
        disabled_dup.enabled = false;
        let r2 = coord.upsert_rule(disabled_dup).unwrap();
        let toggle_err = coord
            .toggle_rule(&r2.rule_id, true)
            .expect_err("enabling conflicting rule must fail");
        assert!(toggle_err.starts_with("LOCAL_PORT_OCCUPIED:"));

        // Disabling r1 allows enabling r2
        coord.toggle_rule(&r1.rule_id, false).unwrap();
        let r2_on = coord.toggle_rule(&r2.rule_id, true).unwrap();
        assert!(r2_on.enabled);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pick_free_local_port_skips_occupied_preferred_port() {
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let busy_port = occupied.local_addr().unwrap().port();

        let picked = PortMappingCoordinator::pick_free_local_port(Some("127.0.0.1"), Some(busy_port))
            .expect("pick_free_local_port must find an available port");
        assert_ne!(picked, 0);
        assert_ne!(picked, busy_port);

        drop(occupied);
        let picked_any =
            PortMappingCoordinator::pick_free_local_port(None, None).expect("fallback :0 port");
        assert_ne!(picked_any, 0);
    }

    #[tokio::test]
    async fn auto_start_false_skips_auto_connect_and_rule_limit_reports_quota_code() {
        let dir = temp_dir("auto-start-and-limit");
        let host_dir = temp_dir("auto-start-host");
        let host_id = "pm-host-auto-test";
        let backend = Arc::new(crate::agent_host::LocalAgentHostBackend::new(
            host_id.to_owned(),
            "PM Test Mac".to_owned(),
            "macos".to_owned(),
            host_dir.clone(),
            None,
        ));
        let krp_port = backend.start_lan_listener(0);
        let dyn_token = backend
            .status_view()
            .dynamic_token
            .expect("dynamic token should be generated");
        let cli = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{krp_port}"),
            "PM Controller",
            "macos",
            Some(dyn_token),
            None,
            Some("owner-pm".to_owned()),
        )
        .await
        .expect("controller should connect to test host");

        let coord = PortMappingCoordinator::load(&dir);
        let p_manual = PortMappingCoordinator::pick_free_local_port(Some("127.0.0.1"), None).unwrap();
        let mut r_manual_in = tcp_input(host_id, "Manual Only", p_manual);
        r_manual_in.auto_start = false;
        let r_manual = coord.upsert_rule(r_manual_in).unwrap();

        let p_auto1 = PortMappingCoordinator::pick_free_local_port(Some("127.0.0.1"), Some(p_manual + 1)).unwrap();
        let r_auto1 = coord
            .upsert_rule(tcp_input(host_id, "Auto First", p_auto1))
            .unwrap();

        let p_auto2 = PortMappingCoordinator::pick_free_local_port(Some("127.0.0.1"), Some(p_auto1 + 1)).unwrap();
        let r_auto2 = coord
            .upsert_rule(tcp_input(host_id, "Auto Second Over Limit", p_auto2))
            .unwrap();

        let mut policy = EntitlementPolicy::pioneer_free();
        policy.allow_port_mapping = true;
        policy.max_port_mapping_rules = 1;

        // 1. On auto-connect, `auto_start == false` is NOT started and does NOT consume the 1-rule quota,
        // so `r_auto1` starts cleanly while `r_auto2` hits `RULE_LIMIT_REACHED`.
        let views1 = coord
            .reconcile_host_with_trigger(host_id, Some(Arc::clone(&cli)), &policy, None, true)
            .await;
        let v_manual1 = views1.iter().find(|v| v.rule.rule_id == r_manual.rule_id).unwrap();
        let v_auto1 = views1.iter().find(|v| v.rule.rule_id == r_auto1.rule_id).unwrap();
        let v_auto2 = views1.iter().find(|v| v.rule.rule_id == r_auto2.rule_id).unwrap();
        assert_eq!(v_manual1.status, PortMappingRuntimeStatus::WaitingConnection);
        assert!(v_manual1.tunnel_id.is_none());
        assert_eq!(v_auto1.status, PortMappingRuntimeStatus::Active);
        assert_eq!(v_auto2.status, PortMappingRuntimeStatus::Failed);
        assert_eq!(
            v_auto2.failure.as_ref().map(|f| f.code.as_str()),
            Some("RULE_LIMIT_REACHED")
        );

        // 2. Raising quota and marking `r_manual` manually started starts it even on auto-reconcile,
        // and `on_host_disconnected` clears manual-start memory so next auto-connect waits again.
        policy.max_port_mapping_rules = 3;
        coord.mark_rule_manually_started(host_id, &r_manual.rule_id);
        let views2 = coord
            .reconcile_host_with_trigger(host_id, Some(Arc::clone(&cli)), &policy, None, true)
            .await;
        assert_eq!(
            views2.iter().find(|v| v.rule.rule_id == r_manual.rule_id).unwrap().status,
            PortMappingRuntimeStatus::Active
        );

        coord.on_host_disconnected(host_id, None);
        let views3 = coord
            .reconcile_host_with_trigger(host_id, Some(Arc::clone(&cli)), &policy, None, true)
            .await;
        let v_manual3 = views3.iter().find(|v| v.rule.rule_id == r_manual.rule_id).unwrap();
        assert_eq!(v_manual3.status, PortMappingRuntimeStatus::WaitingConnection);
        assert!(v_manual3.tunnel_id.is_none());

        // 3. Explicit manual reconcile (`is_auto_connect = false`) starts `auto_start == false` rules.
        let views4 = coord
            .reconcile_host(host_id, Some(Arc::clone(&cli)), &policy, None)
            .await;
        assert_eq!(
            views4.iter().find(|v| v.rule.rule_id == r_manual.rule_id).unwrap().status,
            PortMappingRuntimeStatus::Active
        );

        cli.disconnect();
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&host_dir);
    }

    #[test]
    fn port_mapping_rules_json_persists_tcp_and_socks5_and_recovers_from_corruption() {
        let dir = temp_dir("persist-roundtrip");
        let rules_path = dir.join(RULES_FILE_NAME);
        fs::write(&rules_path, b"{broken-json").unwrap();

        // Corrupt port_mapping_rules.json falls back cleanly to an empty store.
        let coord = PortMappingCoordinator::load(&dir);
        assert!(coord.list_device_ids_with_rules().is_empty());

        let tcp_rule = coord
            .upsert_rule(tcp_input("dev-alpha", "SSH Tunnel", 22022))
            .unwrap();
        let socks_rule = coord
            .upsert_rule(PortMappingUpsertInput {
                rule_id: None,
                device_id: "dev-alpha".to_owned(),
                name: "SOCKS5 Proxy".to_owned(),
                mode: PortMappingMode::Socks5,
                bind_ip: "127.0.0.1".to_owned(),
                local_port: 10808,
                target_host: "127.0.0.1".to_owned(),
                target_port: 1080,
                enabled: true,
                auto_start: true,
                max_streams: Some(32),
                preset_tag: Some("socks5".to_owned()),
            })
            .unwrap();

        assert!(rules_path.is_file());
        let raw = fs::read_to_string(&rules_path).unwrap();
        assert!(raw.contains(r#""mode": "tcp""#));
        assert!(raw.contains(r#""mode": "socks5""#));

        // Reloading from disk preserves both rules and tombstones on deletion.
        let reloaded = PortMappingCoordinator::load(&dir);
        assert_eq!(reloaded.list_device_ids_with_rules(), vec!["dev-alpha".to_owned()]);
        reloaded.delete_rule(&tcp_rule.rule_id).unwrap();

        let reloaded2 = PortMappingCoordinator::load(&dir);
        let snap = reloaded2.export_sync_snapshot();
        assert_eq!(snap.rules.len(), 1);
        assert_eq!(snap.rules[0].rule_id, socks_rule.rule_id);
        assert_eq!(snap.rules[0].mode, PortMappingMode::Socks5);
        assert!(snap.deleted_ids.contains_key(&tcp_rule.rule_id));

        let _ = fs::remove_dir_all(&dir);
    }
}
