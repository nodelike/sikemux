//! Android emulators and phones, driven through the SDK's `adb` and a small
//! program Sikemux runs on the device itself. It answers the same requests the
//! iOS helper does, in the same shapes and in device points (Android's dp), so the
//! agents' `sim` tool and the desk drive both alike.

mod actions;
mod apps;
mod grpc;
pub mod install;
mod logcat;
pub mod pair;
mod parse;
pub(crate) mod sdk;

use sikemux_process::command::Stdio;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use sikemux_process::sync::Locked;

use crate::helper::{Program, SimManager};
use crate::SimResult;
use logcat::Logcat;
use parse::{
    android_version, classify_device_state, combine_adb_error, combine_shell_output,
    emulator_stopped_error, is_dead_session_error, is_runtime_restart_error, low_data_restart_hint,
    not_ready_error, parse_runtime_probe, runtime_restarted_error, runtime_restarted_warning,
    runtime_restarting_error, DataSpace, DeviceState, RuntimeProbe,
};
#[cfg(all(test, unix))]
use {parse::*, std::path::Path};

const DEVICE_PROGRAM: &[u8] = include_bytes!("../../../../helpers/android/sikemux-device.jar");
const DEVICE_JAR: &str = "/data/local/tmp/sikemux-device.jar";
const VIRTUAL: &str = "avd:";
const PLUGGED: &str = "adb:";
const BOOT_POLL: Duration = Duration::from_secs(1);
const SERIAL_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const SERIAL_READY_STEP: Duration = Duration::from_millis(250);
const AVD_READY_WAIT: Duration = Duration::from_secs(6);
const PHONE_READY_WAIT: Duration = Duration::from_secs(3);
const PACKAGE_SETTLE_TRIES: usize = 20;
const PACKAGE_SETTLE_STEP: Duration = Duration::from_millis(250);
const LAUNCH_ATTEMPTS: usize = 3;
const LAUNCH_PID_WAIT: Duration = Duration::from_secs(5);
const LAUNCH_PID_POLL_STEP: Duration = Duration::from_millis(150);
const LAUNCH_RETRY_STEP: Duration = Duration::from_secs(1);
const EMPTY_TREE_RETRIES: usize = 4;
const EMPTY_TREE_STEP: Duration = Duration::from_millis(150);
const RUNTIME_RESTART_WAIT: Duration = Duration::from_secs(15);
const RUNTIME_RESTART_STEP: Duration = Duration::from_millis(500);
const RUNTIME_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const HELPER_RECONNECT_RETRIES: usize = 3;
const LOGCAT_READY_WAIT: Duration = Duration::from_millis(500);
const LOW_DATA_MB: u64 = 500;
const LOW_DATA_KB: u64 = LOW_DATA_MB * 1024;
const MAX_REPORTED_PACKAGES: usize = 5;
const MAX_WARNING_PACKAGES: usize = 3;
const STORAGE_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
const PIDOF_TIMEOUT: Duration = Duration::from_secs(3);
const PACKAGE_SIZES_TIMEOUT: Duration = Duration::from_secs(10);
const LOW_WARNING_PACKAGES_TIMEOUT: Duration = Duration::from_secs(4);
const PACKAGE_SIZES_CMD: &str = r#"pm list packages -3 -f | while IFS= read -r line; do p=${line#package:}; [ "$p" = "$line" ] && continue; pkg=${p##*=}; apk=${p%=*}; dir=${apk%/*}; set -- $(du -sk "$dir" 2>/dev/null); kb=$1; if [ -z "$kb" ]; then set -- $(du -sk "$apk" 2>/dev/null); kb=$1; fi; printf '%s %s\n' "${kb:-0}" "$pkg"; done"#;
const DISPLAY_PROBE_CMD: &str = "wm size; echo '---'; wm density";
const ATTACH_PROBE_CMD: &str = "wm size; echo '---'; wm density; echo '---'; settings get system font_scale; echo '---'; getprop sys.boot_completed; echo '---'; pidof system_server; echo '---'; service check package; echo '---'; pm path android; true";
const BOOT_READY_PROBE_CMD: &str = "getprop sys.boot_completed; echo '---'; service check package; echo '---'; service check activity; echo '---'; pm path android; true";
const PACKAGE_READY_PROBE_CMD: &str = "getprop sys.boot_completed; echo '---'; service check package; echo '---'; service check activity; echo '---'; pm path android; true";
const RUNTIME_PROBE_CMD: &str = "pidof system_server; echo '---'; service check window; echo '---'; service check activity; echo '---'; df -k /data; echo '---'; service check accessibility; echo '---'; service check package";
const SWIPE_STEP: f64 = 1.0 / 60.0;

/// Whether `udid` names an Android device rather than an iOS simulator.
pub fn is_android(udid: &str) -> bool {
    udid.starts_with(VIRTUAL) || udid.starts_with(PLUGGED)
}

/// Whether `udid` names a phone plugged in over adb, whose screen streams as H.264, rather than an emulator.
pub fn is_phone(udid: &str) -> bool {
    udid.starts_with(PLUGGED)
}

/// A device's screen as it sits upright, and how many pixels make a point.
#[derive(Clone, Copy, Debug)]
struct Display {
    width: f64,
    height: f64,
    scale: f64,
}

#[derive(Default)]
pub struct Android {
    data_dir: Option<PathBuf>,
    #[cfg(all(test, unix))]
    sdk_override: Option<Option<PathBuf>>,
    #[cfg(all(test, unix))]
    avds_override: Option<Vec<sdk::Avd>>,
    #[cfg(all(test, unix))]
    running_override: Option<Vec<sdk::Running>>,
    sessions: Mutex<HashMap<String, SimManager>>,
    displays: Mutex<HashMap<String, Display>>,
    /// Each screen's own size in pixels, whatever `wm size` says it is.
    panels: Mutex<HashMap<String, (f64, f64)>>,
    launchers: Mutex<HashMap<String, Option<String>>>,
    rotations: Mutex<HashMap<String, u8>>,
    pids: Mutex<HashMap<(String, String), i64>>,
    system_server_pids: Mutex<HashMap<String, i64>>,
    runtime_warnings: Mutex<HashMap<String, String>>,
    logs: Mutex<HashMap<String, Arc<Logcat>>>,
    releases: Mutex<HashMap<String, String>>,
}

/// What a request is about: a device that may be off, or one adb can reach now.
struct Target {
    serial: Option<String>,
    avd: Option<String>,
    grpc: Option<(u16, String)>,
    pid: Option<u32>,
}

impl Android {
    pub fn new(data_dir: Option<PathBuf>) -> Self {
        Self {
            data_dir,
            ..Self::default()
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn isolated() -> Self {
        Self {
            sdk_override: Some(None),
            avds_override: Some(Vec::new()),
            running_override: Some(Vec::new()),
            ..Self::default()
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn with_sdk(sdk_root: PathBuf) -> Self {
        Self {
            sdk_override: Some(Some(sdk_root)),
            avds_override: Some(Vec::new()),
            running_override: Some(Vec::new()),
            ..Self::default()
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn with_test_devices(
        sdk_root: PathBuf,
        avds: Vec<sdk::Avd>,
        running: Vec<sdk::Running>,
    ) -> Self {
        Self {
            sdk_override: Some(Some(sdk_root)),
            avds_override: Some(avds),
            running_override: Some(running),
            ..Self::default()
        }
    }

    fn empty_tree_step(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(10);
        }
        EMPTY_TREE_STEP
    }

    fn runtime_restart_step(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(10);
        }
        RUNTIME_RESTART_STEP
    }

    fn runtime_restart_wait(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(200);
        }
        RUNTIME_RESTART_WAIT
    }

    fn package_settle_step(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(10);
        }
        PACKAGE_SETTLE_STEP
    }

    fn install_retry_step(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(10);
        }
        SERIAL_READY_STEP
    }

    fn launch_pid_wait(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(150);
        }
        LAUNCH_PID_WAIT
    }

    fn launch_pid_poll_step(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(15);
        }
        LAUNCH_PID_POLL_STEP
    }

    fn launch_retry_step(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(20);
        }
        LAUNCH_RETRY_STEP
    }

    fn boot_poll(&self) -> Duration {
        #[cfg(all(test, unix))]
        if self.sdk_override.is_some() {
            return Duration::from_millis(10);
        }
        BOOT_POLL
    }

    fn list_running(&self) -> Vec<sdk::Running> {
        #[cfg(all(test, unix))]
        if let Some(running) = &self.running_override {
            return running.clone();
        }
        sdk::running()
    }

    fn emulator_running(&self, serial: &str) -> bool {
        self.list_running()
            .iter()
            .any(|running| running.serial == serial)
    }

    pub fn sdk(&self) -> Option<PathBuf> {
        #[cfg(all(test, unix))]
        if let Some(root) = &self.sdk_override {
            return root.clone();
        }
        sdk::root(self.data_dir.as_deref())
    }

    fn adb_path(&self) -> SimResult<PathBuf> {
        let root = self.sdk().ok_or(NO_SDK)?;
        let adb = sdk::adb(&root);
        adb.is_file().then_some(adb).ok_or_else(|| {
            format!(
                "the Android SDK at {} has no platform-tools",
                root.display()
            )
        })
    }

    async fn adb_raw(&self, args: &[&str], limit: Duration) -> SimResult<std::process::Output> {
        let adb = self.adb_path()?;
        let mut command = sikemux_process::command::Command::into_async(
            sikemux_process::user_environment::command(adb),
        );
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        tokio::time::timeout(limit, command.output())
            .await
            .map_err(|_| format!("adb {} did not answer in time", args.join(" ")))?
            .map_err(|error| format!("could not run adb: {error}"))
    }

    async fn adb(&self, args: &[&str], limit: Duration) -> SimResult<String> {
        let output = self.adb_raw(args, limit).await?;
        let text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr)
                .replace('\r', "")
                .trim()
                .to_owned();
            return Err(combine_adb_error(&error, &text));
        }
        Ok(text)
    }

    async fn shell(&self, serial: &str, command: &str) -> SimResult<String> {
        self.adb(&["-s", serial, "shell", command], Duration::from_secs(30))
            .await
    }

    async fn shell_combined_within(
        &self,
        serial: &str,
        command: &str,
        limit: Duration,
    ) -> SimResult<String> {
        let output = self
            .adb_raw(&["-s", serial, "shell", command], limit)
            .await?;
        let stdout = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        let stderr = String::from_utf8_lossy(&output.stderr).replace('\r', "");
        if !output.status.success() {
            return Err(combine_adb_error(stderr.trim(), &stdout));
        }
        Ok(combine_shell_output(&stdout, &stderr))
    }

    async fn shell_combined(&self, serial: &str, command: &str) -> SimResult<String> {
        self.shell_combined_within(serial, command, Duration::from_secs(30))
            .await
    }

    /// The devices adb can see: serial, state and model.
    async fn plugged(&self) -> Vec<(String, String, String)> {
        let Ok(listed) = self.adb(&["devices", "-l"], Duration::from_secs(15)).await else {
            return Vec::new();
        };
        listed
            .lines()
            .skip(1)
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let serial = words.next()?.to_owned();
                let state = words.next()?.to_owned();
                let model = words
                    .find_map(|word| word.strip_prefix("model:"))
                    .map(|model| model.replace('_', " "))
                    .unwrap_or_else(|| serial.clone());
                Some((serial, state, model))
            })
            .collect()
    }

    async fn release(&self, serial: &str) -> String {
        if let Some(known) = self.releases.locked().get(serial) {
            return known.clone();
        }
        let release = self
            .shell(serial, "getprop ro.build.version.release")
            .await
            .map(|text| text.trim().to_owned())
            .unwrap_or_default();
        let os = format!("Android {release}").trim().to_owned();
        self.releases.locked().insert(serial.to_owned(), os.clone());
        os
    }

    /// Every Android device: the virtual ones, on or off, then phones adb reaches.
    pub async fn devices(&self) -> Vec<Value> {
        if self.sdk().is_none() {
            return Vec::new();
        }
        let running = {
            #[cfg(all(test, unix))]
            if let Some(running) = &self.running_override {
                running.clone()
            } else {
                sikemux_base::runtime::spawn_blocking(sdk::running)
                    .await
                    .unwrap_or_default()
            }
            #[cfg(not(all(test, unix)))]
            {
                sikemux_base::runtime::spawn_blocking(sdk::running)
                    .await
                    .unwrap_or_default()
            }
        };
        let avds = {
            #[cfg(all(test, unix))]
            if let Some(avds) = &self.avds_override {
                avds.clone()
            } else {
                sikemux_base::runtime::spawn_blocking(sdk::avds)
                    .await
                    .unwrap_or_default()
            }
            #[cfg(not(all(test, unix)))]
            {
                sikemux_base::runtime::spawn_blocking(sdk::avds)
                    .await
                    .unwrap_or_default()
            }
        };
        let plugged = self.plugged().await;
        let mut devices = Vec::new();
        for avd in avds {
            let live = running.iter().find(|running| running.avd == avd.id);
            let booted = live.is_some_and(|live| {
                plugged
                    .iter()
                    .any(|(serial, state, _)| *serial == live.serial && state == "device")
            });
            let mut entry = json!({
                "udid": format!("{VIRTUAL}{}", avd.id),
                "name": avd.name,
                "runtime": avd.api.as_deref().map_or("Android".into(), android_version),
                "state": if booted { "booted" } else { "shutdown" },
                "platform": "android",
            });
            if let (Some(live), Some(map)) = (live, entry.as_object_mut()) {
                map.insert("serial".into(), live.serial.clone().into());
            }
            devices.push(entry);
        }
        for (serial, state, model) in plugged {
            if serial.starts_with("emulator-") {
                continue;
            }
            let runtime = match state.as_str() {
                "device" => self.release(&serial).await,
                _ => "Android".into(),
            };
            devices.push(json!({
                "udid": format!("{PLUGGED}{serial}"),
                "serial": serial,
                "name": model,
                "runtime": runtime,
                "state": if state == "device" { "booted" } else { state.as_str() },
                "platform": "android",
            }));
        }
        devices
    }

    fn target(&self, udid: &str) -> Target {
        if let Some(serial) = udid.strip_prefix(PLUGGED) {
            return Target {
                serial: Some(serial.to_owned()),
                avd: None,
                grpc: None,
                pid: None,
            };
        }
        let avd = udid.strip_prefix(VIRTUAL).unwrap_or(udid).to_owned();
        let running = self
            .list_running()
            .into_iter()
            .find(|running| running.avd == avd);
        Target {
            serial: running.as_ref().map(|running| running.serial.clone()),
            pid: running.as_ref().and_then(|running| running.pid),
            grpc: running.and_then(|running| running.grpc),
            avd: Some(avd),
        }
    }

    pub(crate) fn serial_of(&self, udid: &str) -> Option<String> {
        self.target(udid).serial
    }

    async fn serial(&self, udid: &str) -> SimResult<String> {
        let target = self.target(udid);
        let is_avd = target.avd.is_some();
        let label = target.avd.as_deref().unwrap_or(udid);
        let serial = target.serial.ok_or_else(|| {
            format!("{label} is not running. Call sim attach to start it, or ask the person.")
        })?;
        self.wait_for_serial_ready(serial, is_avd, || self.target(udid).serial, label)
            .await
    }

    async fn wait_for_serial_ready(
        &self,
        mut serial: String,
        is_avd: bool,
        mut refresh: impl FnMut() -> Option<String>,
        missing_label: &str,
    ) -> SimResult<String> {
        let wait = if is_avd {
            AVD_READY_WAIT
        } else {
            PHONE_READY_WAIT
        };
        let mut deadline = None;
        loop {
            let state = classify_device_state(
                self.adb(&["-s", &serial, "get-state"], SERIAL_PROBE_TIMEOUT)
                    .await,
            );
            match state {
                DeviceState::Ready => return Ok(serial),
                DeviceState::Unauthorized => {
                    return Err(format!(
                        "{serial} has not allowed USB debugging from this computer; ask the person to accept the prompt on the phone"
                    ));
                }
                DeviceState::NotFound(detail) if !is_avd => {
                    return Err(not_ready_error(&serial, &detail));
                }
                DeviceState::NotFound(detail) | DeviceState::Transient(detail) => {
                    if is_avd {
                        match refresh() {
                            Some(current) => serial = current,
                            None => {
                                return Err(format!(
                                    "{missing_label} is not running. Call sim attach to start it, or ask the person."
                                ));
                            }
                        }
                    }
                    let until = *deadline.get_or_insert_with(|| Instant::now() + wait);
                    if Instant::now() >= until {
                        return Err(not_ready_error(&serial, &detail));
                    }
                    crate::pause(SERIAL_READY_STEP).await?;
                }
            }
        }
    }

    /// The program on the device that reads its screen and moves its fingers, started on first use.
    async fn session(&self, serial: &str) -> SimResult<(SimManager, Program)> {
        let program = Program {
            path: self.adb_path()?,
            args: [
                "-s",
                serial,
                "shell",
                &format!("CLASSPATH={DEVICE_JAR} exec app_process / com.sikemux.device.Main"),
            ]
            .map(Into::into)
            .to_vec(),
        };
        let existing = self.sessions.locked().get(serial).cloned();
        if let Some(session) = existing {
            return Ok((session, program));
        }
        self.push_program(serial).await?;
        let session = SimManager::default();
        self.sessions
            .locked()
            .insert(serial.to_owned(), session.clone());
        Ok((session, program))
    }

    async fn push_program(&self, serial: &str) -> SimResult<()> {
        use tokio::io::AsyncWriteExt;
        let adb = self.adb_path()?;
        let mut child = sikemux_process::command::Command::into_async(
            sikemux_process::user_environment::command(adb),
        )
        .args(["-s", serial, "exec-in", &format!("cat > {DEVICE_JAR}")])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("could not run adb: {error}"))?;
        let mut stdin = child.stdin.take().ok_or("adb took no input")?;
        stdin
            .write_all(DEVICE_PROGRAM)
            .await
            .map_err(|error| format!("could not copy Sikemux's program to the device: {error}"))?;
        drop(stdin);
        child.wait().await.map_err(|error| error.to_string())?;
        Ok(())
    }

    fn reset_session_caches(&self, serial: &str) {
        self.displays.locked().remove(serial);
        self.panels.locked().remove(serial);
        self.rotations.locked().remove(serial);
        self.launchers.locked().remove(serial);
        self.pids.locked().retain(|(s, _), _| s != serial);
    }

    fn drain_session(&self, serial: &str) {
        if let Some(session) = self.sessions.locked().get(serial).cloned() {
            session.drain();
        }
    }

    fn record_system_server_pid(&self, serial: &str, pid: Option<i64>) {
        if let Some(pid) = pid {
            self.system_server_pids
                .locked()
                .insert(serial.to_owned(), pid);
        }
    }

    fn note_runtime_warning(&self, serial: &str, space: Option<DataSpace>) {
        self.runtime_warnings
            .locked()
            .insert(serial.to_owned(), runtime_restarted_warning(serial, space));
    }

    pub(crate) fn take_runtime_warning(&self, udid: &str) -> Option<String> {
        let serial = self.target(udid).serial?;
        self.runtime_warnings.locked().remove(&serial)
    }

    async fn probe_runtime(&self, serial: &str) -> Option<RuntimeProbe> {
        let output = self
            .adb(
                &["-s", serial, "shell", RUNTIME_PROBE_CMD],
                RUNTIME_PROBE_TIMEOUT,
            )
            .await
            .ok()?;
        Some(parse_runtime_probe(&output))
    }

    async fn wait_for_runtime_ready(
        &self,
        serial: &str,
        limit: Duration,
        had_pid: bool,
    ) -> (bool, Option<RuntimeProbe>) {
        let wait = limit.min(self.runtime_restart_wait());
        let deadline = Instant::now() + wait;
        let step = self.runtime_restart_step();
        let mut last = None;
        loop {
            let probe = self.probe_runtime(serial).await;
            let ready = probe.as_ref().is_some_and(|probe| {
                !probe.services_missing() && (!had_pid || probe.system_server_pid.is_some())
            });
            if let Some(probe) = &probe {
                last = Some(probe.clone());
            }
            if ready {
                if let Some(probe) = &last {
                    self.record_system_server_pid(serial, probe.system_server_pid);
                }
                return (true, last);
            }
            if Instant::now() >= deadline || crate::pause(step).await.is_err() {
                return (false, last);
            }
        }
    }

    /// Asks the program on the device, reconnecting once if the helper stopped or its Binder
    /// connection to `system_server` died. Drains the session on timeout, cancellation, or dead
    /// Binder errors so a hung or stale reader never wedges later calls.
    async fn device(
        &self,
        serial: &str,
        kind: &str,
        mut fields: Map<String, Value>,
        limit: Duration,
    ) -> SimResult<Value> {
        struct DrainOnDrop<'a> {
            session: &'a SimManager,
            armed: bool,
        }
        impl Drop for DrainOnDrop<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.session.drain();
                }
            }
        }
        let started = Instant::now();
        fields.insert("type".into(), kind.into());
        let (session, program) = self.session(serial).await?;
        let mut guard = DrainOnDrop {
            session: &session,
            armed: true,
        };
        let answer = match session
            .call_within(program.clone(), fields.clone(), limit)
            .await
        {
            Err(error) if is_dead_session_error(&error) || is_runtime_restart_error(&error) => {
                session.drain();
                self.reset_session_caches(serial);
                let previous_pid = self.system_server_pids.locked().get(serial).copied();
                let probe = self.probe_runtime(serial).await;
                if probe.is_none()
                    && serial.starts_with("emulator-")
                    && !self.emulator_running(serial)
                {
                    guard.armed = false;
                    self.forget(serial);
                    return Err(emulator_stopped_error(serial, kind));
                }
                let services_down = probe.as_ref().is_some_and(RuntimeProbe::services_missing);
                let pid_changed = previous_pid.is_some()
                    && probe
                        .as_ref()
                        .is_some_and(|probe| probe.system_server_pid != previous_pid);
                let mut space = probe.as_ref().and_then(|probe| probe.data_space);
                let need_wait = services_down
                    || (pid_changed
                        && probe
                            .as_ref()
                            .is_some_and(|probe| probe.system_server_pid.is_none()));
                if need_wait {
                    let left = limit.saturating_sub(started.elapsed());
                    let (ready, settled) = self
                        .wait_for_runtime_ready(serial, left, previous_pid.is_some())
                        .await;
                    space = settled
                        .as_ref()
                        .and_then(|probe| probe.data_space)
                        .or(space);
                    if !ready {
                        return Err(runtime_restarting_error(serial, space));
                    }
                } else if pid_changed {
                    self.record_system_server_pid(
                        serial,
                        probe.as_ref().and_then(|probe| probe.system_server_pid),
                    );
                }
                let runtime_restarted = services_down || pid_changed;
                if error.contains("helper stopped") {
                    self.push_program(serial).await?;
                }
                if runtime_restarted && !matches!(kind, "tree" | "screenshot") {
                    guard.armed = false;
                    return Err(runtime_restarted_error(serial, kind, space));
                }
                let left = limit.saturating_sub(started.elapsed());
                let mut retry = session
                    .call_within(program.clone(), fields.clone(), left)
                    .await;
                let step = self.runtime_restart_step();
                for attempt in 0..HELPER_RECONNECT_RETRIES {
                    let retryable = retry.as_ref().is_err_and(|err| {
                        is_dead_session_error(err) || is_runtime_restart_error(err)
                    });
                    if !retryable {
                        break;
                    }
                    session.drain();
                    let backoff = step.saturating_mul(1u32 << attempt);
                    let left = limit.saturating_sub(started.elapsed());
                    if left <= backoff || crate::pause(backoff).await.is_err() {
                        break;
                    }
                    let left = limit.saturating_sub(started.elapsed());
                    retry = session
                        .call_within(program.clone(), fields.clone(), left)
                        .await;
                }
                match retry {
                    Ok(value) => {
                        if runtime_restarted {
                            self.note_runtime_warning(serial, space);
                        }
                        Ok(value)
                    }
                    Err(retry_err)
                        if is_dead_session_error(&retry_err)
                            || is_runtime_restart_error(&retry_err) =>
                    {
                        let after = self.probe_runtime(serial).await;
                        if after.is_none()
                            && serial.starts_with("emulator-")
                            && !self.emulator_running(serial)
                        {
                            self.forget(serial);
                            return Err(emulator_stopped_error(serial, kind));
                        }
                        let after_down = after.as_ref().is_some_and(RuntimeProbe::services_missing);
                        let after_changed = previous_pid.is_some()
                            && after
                                .as_ref()
                                .is_some_and(|probe| probe.system_server_pid != previous_pid);
                        let after_space =
                            after.as_ref().and_then(|probe| probe.data_space).or(space);
                        if after_down {
                            Err(runtime_restarting_error(serial, after_space))
                        } else if runtime_restarted
                            || after_changed
                            || is_runtime_restart_error(&retry_err)
                        {
                            self.record_system_server_pid(
                                serial,
                                after.as_ref().and_then(|probe| probe.system_server_pid),
                            );
                            Err(runtime_restarted_error(serial, kind, after_space))
                        } else if after_space.is_some_and(|s| s.available_kb < LOW_DATA_KB) {
                            Err(format!(
                                "{retry_err}.{}",
                                low_data_restart_hint(after_space)
                            ))
                        } else {
                            Err(retry_err)
                        }
                    }
                    Err(retry_err) => Err(retry_err),
                }
            }
            answer => answer,
        };
        if !answer.as_ref().is_err_and(|error| {
            error.contains("in time")
                || is_dead_session_error(error)
                || is_runtime_restart_error(error)
        }) {
            guard.armed = false;
        }
        answer
    }

    /// Lets go of every device as Sikemux quits.
    pub fn drain(&self) {
        for (_, session) in self.sessions.locked().drain() {
            session.drain();
        }
        self.logs.locked().clear();
    }

    /// Shuts down the emulators named, as Sikemux quits; phones stay as they are.
    pub fn shut_down(&self, udids: &[String]) {
        let adb = self.adb_path().ok();
        for udid in udids {
            if !udid.starts_with(VIRTUAL) {
                continue;
            }
            let target = self.target(udid);
            if let (Some(adb), Some(serial)) = (&adb, target.serial) {
                let _ = sikemux_process::user_environment::command(adb)
                    .args(["-s", &serial, "emu", "kill"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            } else if let Some(pid) = target.pid.filter(|pid| crate::claims::alive(*pid)) {
                sikemux_process::terminate_tree(pid, false);
            }
        }
    }
}

async fn terminate_emulator_pid(pid: u32) {
    sikemux_process::terminate_tree(pid, false);
    for _ in 0..10 {
        if !crate::claims::alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if crate::claims::alive(pid) {
        sikemux_process::terminate_tree(pid, true);
    }
}

/// Waits for an emulator to exit, reading its stderr all the while so it never blocks on a
/// full pipe, and says how it ended with the last of what it wrote.
async fn watch_emulator(mut child: sikemux_process::command::AsyncChild) -> String {
    use tokio::io::AsyncReadExt;
    const TAIL: usize = 2048;
    enum Event {
        Exited(std::io::Result<std::process::ExitStatus>),
        Read(Option<usize>),
    }
    let mut stderr = child.stderr.take();
    let mut tail = Vec::new();
    let mut chunk = [0; 1024];
    let status = loop {
        let event = tokio::select! {
            status = child.wait() => Event::Exited(status),
            read = async { stderr.as_mut()?.read(&mut chunk).await.ok() }, if stderr.is_some() => Event::Read(read),
        };
        match event {
            Event::Exited(status) => break status,
            Event::Read(Some(read @ 1..)) => {
                tail.extend_from_slice(chunk.get(..read).unwrap_or_default());
            }
            Event::Read(_) => stderr = None,
        }
        tail.drain(..tail.len().saturating_sub(TAIL));
    };
    if let Some(mut stderr) = stderr {
        let _ = tokio::time::timeout(Duration::from_secs(1), stderr.read_to_end(&mut tail)).await;
    }
    let status = status.map_or_else(|error| error.to_string(), |status| status.to_string());
    let written = String::from_utf8_lossy(
        tail.get(tail.len().saturating_sub(TAIL)..)
            .unwrap_or_default(),
    );
    match written.trim() {
        "" => status,
        written => format!("{status}\n{written}"),
    }
}

pub(crate) const NO_SDK: &str = "The Android emulator is not set up on this computer. Ask the person to set it up from the desk's device menu or in Settings, under Android Emulator.";

pub(crate) const NO_DEVICE: &str = "this computer has no Android device yet: no virtual device, and no phone plugged in with USB debugging on. Ask the person to set up the Android Emulator from the desk's device menu, or to plug in a phone.";

#[cfg(test)]
#[cfg(unix)]
mod tests;
