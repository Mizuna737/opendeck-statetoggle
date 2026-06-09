#![allow(non_snake_case)]

use async_trait::async_trait;
use base64::Engine as _;
use log::{debug, error, info, warn};
use openaction::{register_action, run, Action, Instance};
use serde::{Deserialize, Serialize};
use simplelog::{Config, LevelFilter, WriteLogger};
use std::collections::HashMap;
use std::fs::File;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

// ── Settings schema ──────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct StateDef {
    /// Substring matched against the stdout of readCommand.
    matchValue: String,
    /// Shell command executed on short press while in this state.
    writeCommand: String,
    /// Shell command executed on long press while in this state.
    longPressCommand: Option<String>,
    /// Optional path to a PNG icon (~ is expanded). Falls back to manifest slot.
    iconPath: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type")]
enum WatchConfig {
    Subscribe {
        command: String,
        triggers: Vec<String>,
    },
    Poll {
        intervalMs: u64,
    },
    None,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
struct StateToggleSettings {
    /// Shell command whose stdout is used to resolve the current state.
    readCommand: String,
    watch: WatchConfig,
    states: Vec<StateDef>,
    /// If set, key_up fires the action; presses >= this many ms run longPressCommand.
    longPressMs: Option<u64>,
}

impl Default for WatchConfig {
    fn default() -> Self {
        WatchConfig::None
    }
}

/// Returns true if this settings struct has enough data to be acted on.
fn isConfigured(settings: &StateToggleSettings) -> bool {
    !settings.readCommand.is_empty() && !settings.states.is_empty()
}

// ── Shared context + per-instance watch map ──────────────────────────────────

type ContextMap = Arc<Mutex<HashMap<String, StateToggleSettings>>>;
type WatchMap = Arc<Mutex<HashMap<String, JoinHandle<()>>>>;
type AppearMap = Arc<Mutex<HashMap<String, std::time::Instant>>>;
type KeyDownMap = Arc<Mutex<HashMap<String, std::time::Instant>>>;

/// Reference-counted shared subscribe registry. Multiple instances watching
/// the same command share one subprocess + broadcast channel.
type SubscribeRegistry = Arc<Mutex<HashMap<String, SharedSubscribe>>>;

/// instanceId -> command, so will_disappear can decrement the right refcount.
type WatchCommandMap = Arc<Mutex<HashMap<String, String>>>;

/// Grace period after will_appear during which key_down events are ignored.
/// Phantom keyDown events fired by opendeck during profile cycling storms
/// always arrive within a few hundred ms of will_appear.
const APPEAR_GRACE_MS: u64 = 500;

struct SharedSubscribe {
    refs: usize,
    handle: JoinHandle<()>,
    notify: tokio::sync::broadcast::Sender<Arc<String>>,
}

struct ToggleAction {
    contexts: ContextMap,
    watches: WatchMap,
    subscribes: SubscribeRegistry,
    watchCommands: WatchCommandMap,
    appearedAt: AppearMap,
    keyDownAt: KeyDownMap,
}

impl ToggleAction {
    fn new(
        contexts: ContextMap,
        watches: WatchMap,
        subscribes: SubscribeRegistry,
        watchCommands: WatchCommandMap,
        appearedAt: AppearMap,
        keyDownAt: KeyDownMap,
    ) -> Self {
        Self { contexts, watches, subscribes, watchCommands, appearedAt, keyDownAt }
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Expand a leading `~` to the home directory.
fn expandTilde(path: &str) -> String {
    if path.starts_with('~') {
        if let Ok(home) = std::env::var("HOME") {
            return format!("{}{}", home, &path[1..]);
        }
    }
    path.to_string()
}

/// Run `sh -c <cmd>`, return trimmed stdout or None on failure.
async fn runShell(cmd: &str) -> Option<String> {
    let out = tokio::process::Command::new("sh")
        .args(["-c", cmd])
        .output()
        .await
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        None
    }
}

/// Resolve current state index by running readCommand and matching substrings.
/// Returns None if readCommand fails or no state matches.
async fn resolveState(settings: &StateToggleSettings) -> Option<usize> {
    if settings.readCommand.is_empty() || settings.states.is_empty() {
        return None;
    }
    let stdout = runShell(&settings.readCommand).await?;
    for (i, s) in settings.states.iter().enumerate() {
        if stdout.contains(&s.matchValue) {
            return Some(i);
        }
    }
    warn!(
        "resolveState: no state matched stdout {:?} for readCommand {:?}",
        stdout, settings.readCommand
    );
    None
}

/// Build a data-URL from the iconPath of a StateDef, or return None.
async fn iconDataUrl(stateDef: &StateDef) -> Option<String> {
    let raw = stateDef.iconPath.as_deref()?;
    let expanded = expandTilde(raw);
    let bytes = tokio::fs::read(&expanded).await.ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:image/png;base64,{}", b64))
}

/// Push state + optional image to one instance.
async fn pushState(instance: &Instance, settings: &StateToggleSettings, idx: usize) {
    if let Err(e) = instance.set_state(idx as u16).await {
        warn!("set_state({}) failed for {}: {}", idx, instance.instance_id, e);
        return;
    }
    if let Some(stateDef) = settings.states.get(idx) {
        match iconDataUrl(stateDef).await {
            Some(url) => {
                if let Err(e) = instance.set_image(Some(&url), None).await {
                    warn!("set_image failed for {}: {}", instance.instance_id, e);
                }
            }
            None => {
                if stateDef.iconPath.is_some() {
                    warn!(
                        "iconPath {:?} could not be read for state {}; using manifest default",
                        stateDef.iconPath, idx
                    );
                }
            }
        }
    }
}

/// Re-resolve and push state to every visible instance.
async fn pushStateToAll(contexts: &ContextMap) {
    let snapshot: Vec<(String, StateToggleSettings)> = contexts
        .lock()
        .await
        .iter()
        .map(|(id, s)| (id.clone(), s.clone()))
        .collect();

    for (id, settings) in snapshot {
        if let Some(idx) = resolveState(&settings).await {
            if let Some(instance) = openaction::get_instance(id.clone()).await {
                pushState(&instance, &settings, idx).await;
            }
        }
    }
}

// ── Watch loops ──────────────────────────────────────────────────────────────

/// Shared subscribe loop: one per unique command. Spawned with refs=1 when
/// the first instance requests it; aborted when refs drops to 0.
///
/// Exponential backoff on respawn: 3s → 6s → 12s → 30s → 60s cap.
/// Resets to 3s after a clean uptime of >30s.
async fn sharedSubscribeLoop(
    command: String,
    notify: tokio::sync::broadcast::Sender<Arc<String>>,
) {
    use std::time::Duration;
    const BACKOFF_STEPS_SEC: &[u64] = &[3, 6, 12, 30, 60];
    const CLEAN_UPTIME_RESET_SEC: u64 = 30;

    let mut backoffIdx: usize = 0;

    loop {
        let startedAt = std::time::Instant::now();

        let child = tokio::process::Command::new("sh")
            .args(["-c", &command])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn();

        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                error!("sharedSubscribe[{:?}]: failed to spawn: {}", command, e);
                let delay = BACKOFF_STEPS_SEC[backoffIdx.min(BACKOFF_STEPS_SEC.len() - 1)];
                backoffIdx = (backoffIdx + 1).min(BACKOFF_STEPS_SEC.len() - 1);
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }
        };

        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                error!("sharedSubscribe[{:?}]: no stdout", command);
                let _ = child.kill().await;
                let delay = BACKOFF_STEPS_SEC[backoffIdx.min(BACKOFF_STEPS_SEC.len() - 1)];
                backoffIdx = (backoffIdx + 1).min(BACKOFF_STEPS_SEC.len() - 1);
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }
        };

        let mut lines = BufReader::new(stdout).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    let _ = notify.send(Arc::new(line.trim_end().to_string()));
                }
                Ok(None) => {
                    warn!("sharedSubscribe[{:?}]: process exited", command);
                    break;
                }
                Err(e) => {
                    error!("sharedSubscribe[{:?}]: read error: {}", command, e);
                    break;
                }
            }
        }

        let _ = child.kill().await;

        if startedAt.elapsed() >= Duration::from_secs(CLEAN_UPTIME_RESET_SEC) {
            backoffIdx = 0;
        }
        let delay = BACKOFF_STEPS_SEC[backoffIdx.min(BACKOFF_STEPS_SEC.len() - 1)];
        warn!("sharedSubscribe[{:?}]: restarting in {}s", command, delay);
        backoffIdx = (backoffIdx + 1).min(BACKOFF_STEPS_SEC.len() - 1);
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}

/// Per-instance forwarder: receives shared-loop notifications and triggers
/// a re-resolve across all instances that share the same context map.
///
/// NOTE: the per-instance `triggers` list is no longer used as a stdout
/// filter — the shared loop fires on every output line. This is a behavior
/// simplification: triggers were always advisory (pushStateToAll re-reads
/// readCommand on every notification, so functional behavior is preserved).
async fn watchSubscribeForwarder(
    contexts: ContextMap,
    mut rx: tokio::sync::broadcast::Receiver<Arc<String>>,
    triggers: Vec<String>,
) {
    loop {
        match rx.recv().await {
            Ok(line) => {
                let should_fire = triggers.is_empty()
                    || triggers.iter().any(|t| line.contains(t.as_str()));
                if should_fire {
                    pushStateToAll(&contexts).await;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// Increment refcount; spawn the shared loop if this is the first subscriber.
async fn acquireSharedSubscribe(
    subscribes: &SubscribeRegistry,
    command: &str,
) -> tokio::sync::broadcast::Receiver<Arc<String>> {
    let mut map = subscribes.lock().await;
    if let Some(entry) = map.get_mut(command) {
        entry.refs += 1;
        return entry.notify.subscribe();
    }
    let (tx, _) = tokio::sync::broadcast::channel(64);
    let handle = tokio::spawn(sharedSubscribeLoop(command.to_string(), tx.clone()));
    let rx = tx.subscribe();
    map.insert(command.to_string(), SharedSubscribe { refs: 1, handle, notify: tx });
    rx
}

/// Decrement refcount; abort the shared loop if it hits zero.
async fn releaseSharedSubscribe(subscribes: &SubscribeRegistry, command: &str) {
    let mut map = subscribes.lock().await;
    let shouldDrop = match map.get_mut(command) {
        Some(entry) => {
            entry.refs = entry.refs.saturating_sub(1);
            entry.refs == 0
        }
        None => return,
    };
    if shouldDrop {
        if let Some(entry) = map.remove(command) {
            entry.handle.abort();
            info!("sharedSubscribe[{:?}]: aborted (refcount → 0)", command);
        }
    }
}

/// Poll watch: re-resolve on a fixed interval.
async fn watchPoll(contexts: ContextMap, intervalMs: u64) {
    let dur = std::time::Duration::from_millis(intervalMs.max(100));
    let mut interval = tokio::time::interval(dur);
    loop {
        interval.tick().await;
        pushStateToAll(&contexts).await;
    }
}

/// Spawn (or replace) the per-instance watch task.
/// Aborts any existing task for `instanceId` before spawning a new one.
/// Subscribe-mode watches share a single subprocess per unique command via
/// the SubscribeRegistry.
async fn spawnWatch(
    watches: &WatchMap,
    contexts: &ContextMap,
    subscribes: &SubscribeRegistry,
    watchCommands: &WatchCommandMap,
    instanceId: &str,
    settings: &StateToggleSettings,
) {
    // Release any previous shared subscription this instance held.
    if let Some(prevCommand) = watchCommands.lock().await.remove(instanceId) {
        releaseSharedSubscribe(subscribes, &prevCommand).await;
    }

    // Abort any previous per-instance task (forwarder or Poll).
    if let Some(handle) = watches.lock().await.remove(instanceId) {
        handle.abort();
    }

    let ctxClone = Arc::clone(contexts);
    let handle = match settings.watch.clone() {
        WatchConfig::Subscribe { command, triggers } => {
            info!("watch[{}]: subscribing to shared {:?}", instanceId, command);
            let rx = acquireSharedSubscribe(subscribes, &command).await;
            watchCommands.lock().await.insert(instanceId.to_string(), command);
            tokio::spawn(watchSubscribeForwarder(ctxClone, rx, triggers))
        }
        WatchConfig::Poll { intervalMs } => {
            info!(
                "watch[{}]: spawning Poll every {}ms",
                instanceId, intervalMs
            );
            tokio::spawn(watchPoll(ctxClone, intervalMs))
        }
        WatchConfig::None => {
            info!("watch[{}]: None — no background task", instanceId);
            return;
        }
    };

    watches.lock().await.insert(instanceId.to_string(), handle);
}

// ── Action impl ──────────────────────────────────────────────────────────────

impl ToggleAction {
    /// Execute a short or long press in the current state.
    async fn executePress(
        &self,
        instance: &Instance,
        settings: &StateToggleSettings,
        isLong: bool,
    ) -> openaction::OpenActionResult<()> {
        if settings.states.len() < 2 {
            warn!("executePress: need at least 2 states configured");
            return Ok(());
        }

        let currentIdx = resolveState(settings).await.unwrap_or(0);
        let currentState = &settings.states[currentIdx];

        let cmd = if isLong {
            match &currentState.longPressCommand {
                Some(c) => c.clone(),
                None => {
                    info!(
                        "executePress[{}]: long press but no longPressCommand configured",
                        instance.instance_id
                    );
                    return Ok(());
                }
            }
        } else {
            currentState.writeCommand.clone()
        };

        info!(
            "executePress[{}]: state {} — running {:?} (long={})",
            instance.instance_id, currentIdx, cmd, isLong
        );

        match runShell(&cmd).await {
            Some(_) => info!("command succeeded"),
            None => warn!("command {:?} failed or returned non-zero", cmd),
        }

        // If no watch loop will confirm, push state immediately.
        if matches!(settings.watch, WatchConfig::None) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let Some(confirmedIdx) = resolveState(settings).await {
                pushState(instance, settings, confirmedIdx).await;
            } else if !isLong {
                let nextIdx = (currentIdx + 1) % settings.states.len();
                pushState(instance, settings, nextIdx).await;
            }
        }

        Ok(())
    }
}

#[async_trait]
impl Action for ToggleAction {
    const UUID: &'static str = "com.hef.statetoggle.toggle";
    type Settings = StateToggleSettings;

    async fn will_appear(
        &self,
        instance: &Instance,
        settings: &Self::Settings,
    ) -> openaction::OpenActionResult<()> {
        if !isConfigured(settings) {
            debug!(
                "will_appear[{}]: settings not yet configured, skipping",
                instance.instance_id
            );
            return Ok(());
        }

        self.appearedAt
            .lock()
            .await
            .insert(instance.instance_id.clone(), std::time::Instant::now());

        self.contexts
            .lock()
            .await
            .insert(instance.instance_id.clone(), settings.clone());

        spawnWatch(
            &self.watches,
            &self.contexts,
            &self.subscribes,
            &self.watchCommands,
            &instance.instance_id,
            settings,
        ).await;

        if let Some(idx) = resolveState(settings).await {
            pushState(instance, settings, idx).await;
        }
        Ok(())
    }

    async fn will_disappear(
        &self,
        instance: &Instance,
        _settings: &Self::Settings,
    ) -> openaction::OpenActionResult<()> {
        self.appearedAt.lock().await.remove(&instance.instance_id);
        self.contexts.lock().await.remove(&instance.instance_id);

        // Release any shared subscription this instance held.
        if let Some(command) = self.watchCommands.lock().await.remove(&instance.instance_id) {
            releaseSharedSubscribe(&self.subscribes, &command).await;
        }

        // Abort and remove this instance's forwarder/poll task.
        if let Some(handle) = self.watches.lock().await.remove(&instance.instance_id) {
            handle.abort();
            info!("watch[{}]: aborted on will_disappear", instance.instance_id);
        }

        Ok(())
    }

    async fn key_down(
        &self,
        instance: &Instance,
        settings: &Self::Settings,
    ) -> openaction::OpenActionResult<()> {
        // Reject phantom key_down events that arrive within the grace period
        // after will_appear — opendeck fires these during profile cycling storms.
        if let Some(appeared) = self.appearedAt.lock().await.get(&instance.instance_id) {
            let elapsed = appeared.elapsed();
            if elapsed < std::time::Duration::from_millis(APPEAR_GRACE_MS) {
                warn!(
                    "key_down[{}]: suppressed ({}ms after will_appear, grace={}ms)",
                    instance.instance_id,
                    elapsed.as_millis(),
                    APPEAR_GRACE_MS
                );
                return Ok(());
            }
        }

        if settings.longPressMs.is_some() {
            // Defer action to key_up so we can measure hold duration.
            self.keyDownAt
                .lock()
                .await
                .insert(instance.instance_id.clone(), std::time::Instant::now());
            return Ok(());
        }

        self.executePress(instance, settings, false).await
    }

    async fn key_up(
        &self,
        instance: &Instance,
        settings: &Self::Settings,
    ) -> openaction::OpenActionResult<()> {
        let threshold = match settings.longPressMs {
            Some(ms) => ms,
            None => return Ok(()),
        };

        let keyDown = self.keyDownAt.lock().await.remove(&instance.instance_id);
        let elapsed = match keyDown {
            Some(t) => t.elapsed().as_millis() as u64,
            // key_down was suppressed by grace period — ignore.
            None => return Ok(()),
        };

        let isLong = elapsed >= threshold;
        info!(
            "key_up[{}]: {}ms held → {} press",
            instance.instance_id,
            elapsed,
            if isLong { "long" } else { "short" }
        );

        self.executePress(instance, settings, isLong).await
    }

    async fn did_receive_settings(
        &self,
        instance: &Instance,
        settings: &Self::Settings,
    ) -> openaction::OpenActionResult<()> {
        if !isConfigured(settings) {
            debug!(
                "did_receive_settings[{}]: settings not yet configured, skipping",
                instance.instance_id
            );
            return Ok(());
        }

        self.contexts
            .lock()
            .await
            .insert(instance.instance_id.clone(), settings.clone());

        // Spawn (or replace) the watch — this is the primary path when settings
        // arrive after a late setSettings event at startup.
        spawnWatch(
            &self.watches,
            &self.contexts,
            &self.subscribes,
            &self.watchCommands,
            &instance.instance_id,
            settings,
        ).await;

        if let Some(idx) = resolveState(settings).await {
            pushState(instance, settings, idx).await;
        }
        Ok(())
    }
}

// ── Entry point ──────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() {
    let _ = WriteLogger::init(
        LevelFilter::Info,
        Config::default(),
        File::create("/tmp/statetoggle.log").expect("cannot open log file"),
    );

    let contexts: ContextMap = Arc::new(Mutex::new(HashMap::new()));
    let watches: WatchMap = Arc::new(Mutex::new(HashMap::new()));
    let subscribes: SubscribeRegistry = Arc::new(Mutex::new(HashMap::new()));
    let watchCommands: WatchCommandMap = Arc::new(Mutex::new(HashMap::new()));
    let appearedAt: AppearMap = Arc::new(Mutex::new(HashMap::new()));
    let keyDownAt: KeyDownMap = Arc::new(Mutex::new(HashMap::new()));

    register_action(ToggleAction::new(
        Arc::clone(&contexts),
        Arc::clone(&watches),
        Arc::clone(&subscribes),
        Arc::clone(&watchCommands),
        Arc::clone(&appearedAt),
        Arc::clone(&keyDownAt),
    )).await;

    if let Err(e) = run(std::env::args().collect()).await {
        error!("plugin run loop exited with error: {}", e);
    }
}
