use sikemux_process::command::Stdio;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use crate::SimResult;

use super::logcat::Logcat;
use super::parse::{
    classify_am_start_output, install_args, install_unavailable_error, insufficient_storage_error,
    is_blank_install_error, is_insufficient_storage, is_package_manager_unavailable_error,
    is_retryable_install_error, is_runtime_restart_error, is_transient_adb_error,
    is_transient_post_install_am_error, launch_command, low_storage_warning_for, parse_df_k,
    parse_launcher_activities, parse_package_ready_probe, parse_package_sizes,
    pick_primary_launcher_activity, quoted, reinstall_refused_storage_error,
    runtime_restarting_error, AmStartOutcome, DataSpace, ReinstallSpaceCheck, RuntimeProbe,
};
use super::{
    is_phone, Android, AVD_READY_WAIT, LAUNCH_ATTEMPTS, LOW_DATA_KB, LOW_WARNING_PACKAGES_TIMEOUT,
    PACKAGE_READY_PROBE_CMD, PACKAGE_SETTLE_TRIES, PACKAGE_SIZES_CMD, PACKAGE_SIZES_TIMEOUT,
    PHONE_READY_WAIT, PIDOF_TIMEOUT, RUNTIME_PROBE_TIMEOUT, SERIAL_PROBE_TIMEOUT,
    SERIAL_READY_STEP, STORAGE_CHECK_TIMEOUT,
};

impl Android {
    async fn run_install(&self, args: &[&str]) -> SimResult<String> {
        let output = self.adb(args, Duration::from_secs(180)).await?;
        if output.contains("Failure") {
            return Err(output.trim().to_owned());
        }
        Ok(output)
    }

    async fn wait_for_transport_ready(&self, udid: &str) -> SimResult<String> {
        let wait = if is_phone(udid) {
            PHONE_READY_WAIT
        } else {
            AVD_READY_WAIT
        };
        let deadline = Instant::now() + wait;
        loop {
            let serial = self.serial(udid).await?;
            match self
                .adb(&["-s", &serial, "shell", "true"], SERIAL_PROBE_TIMEOUT)
                .await
            {
                Ok(_) => return Ok(serial),
                Err(error) if is_transient_adb_error(&error) && Instant::now() < deadline => {
                    crate::pause(SERIAL_READY_STEP).await?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub(super) async fn wait_for_package_manager_ready_on(
        &self,
        serial: &str,
        limit: Duration,
    ) -> (bool, Option<RuntimeProbe>) {
        let wait = limit.min(self.runtime_restart_wait());
        let deadline = Instant::now() + wait;
        let step = self.runtime_restart_step();
        loop {
            let ready = self
                .shell_combined_within(serial, PACKAGE_READY_PROBE_CMD, RUNTIME_PROBE_TIMEOUT)
                .await
                .is_ok_and(|out| parse_package_ready_probe(&out));
            if ready {
                return (true, None);
            }
            if Instant::now() >= deadline || crate::pause(step).await.is_err() {
                let probe = self.probe_runtime(serial).await;
                return (false, probe);
            }
        }
    }

    async fn enrich_install_error(
        &self,
        serial: &str,
        error: &str,
        probe: Option<RuntimeProbe>,
    ) -> String {
        if is_insufficient_storage(error) {
            return error.to_owned();
        }
        if !is_blank_install_error(error) && !is_package_manager_unavailable_error(error) {
            return error.to_owned();
        }
        let probe = match probe {
            Some(probe) => Some(probe),
            None => self.probe_runtime(serial).await,
        };
        install_unavailable_error(serial, error, probe.as_ref())
    }

    async fn run_install_with_retry(
        &self,
        udid: &str,
        serial: &mut String,
        flags: &[&str],
        path: &str,
    ) -> SimResult<String> {
        let args = install_args(serial, flags, path);
        match self.run_install(&args).await {
            Ok(output) => Ok(output),
            Err(error) if is_retryable_install_error(&error) => {
                if is_blank_install_error(&error) || is_package_manager_unavailable_error(&error) {
                    self.drain_session(serial);
                    self.reset_session_caches(serial);
                }
                crate::pause(self.install_retry_step()).await?;
                *serial = self.wait_for_transport_ready(udid).await?;
                let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
                let (pm_ready, probe) = self.wait_for_package_manager_ready_on(serial, wait).await;
                if !pm_ready {
                    return Err(self.enrich_install_error(serial, &error, probe).await);
                }
                let retry_args = install_args(serial, flags, path);
                match self.run_install(&retry_args).await {
                    Ok(output) => Ok(output),
                    Err(retry_err)
                        if is_blank_install_error(&retry_err)
                            && !flags.contains(&"--no-streaming") =>
                    {
                        crate::pause(self.install_retry_step()).await?;
                        let mut fallback_flags = Vec::with_capacity(flags.len() + 1);
                        fallback_flags.push("--no-streaming");
                        fallback_flags.extend_from_slice(flags);
                        let fallback_args = install_args(serial, &fallback_flags, path);
                        match self.run_install(&fallback_args).await {
                            Ok(output) => Ok(output),
                            Err(fallback_err) => {
                                Err(self.enrich_install_error(serial, &fallback_err, None).await)
                            }
                        }
                    }
                    Err(retry_err) => {
                        Err(self.enrich_install_error(serial, &retry_err, None).await)
                    }
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn package_installed(&self, serial: &str, package: &str) -> bool {
        self.shell_combined(serial, &format!("pm path {}", quoted(package)))
            .await
            .is_ok_and(|out| out.contains("package:"))
    }

    async fn package_installed_with_retry(&self, serial: &str, package: &str) -> SimResult<bool> {
        let cmd = format!("pm path {}", quoted(package));
        let check = self.shell_combined(serial, &cmd).await;
        let unavailable = match &check {
            Ok(out) => {
                if out.contains("package:") {
                    return Ok(true);
                }
                is_package_manager_unavailable_error(out) || is_transient_adb_error(out)
            }
            Err(error) => {
                is_package_manager_unavailable_error(error) || is_transient_adb_error(error)
            }
        };
        if !unavailable {
            return Ok(false);
        }
        let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
        let (ready, probe) = self.wait_for_package_manager_ready_on(serial, wait).await;
        if !ready {
            return Err(runtime_restarting_error(
                serial,
                probe.and_then(|probe| probe.data_space),
            ));
        }
        Ok(self
            .shell_combined(serial, &cmd)
            .await
            .is_ok_and(|out| out.contains("package:")))
    }

    async fn wait_for_package(&self, serial: &str, package: &str) -> bool {
        if self.package_installed(serial, package).await {
            return true;
        }
        let step = self.package_settle_step();
        for _ in 0..PACKAGE_SETTLE_TRIES {
            tokio::time::sleep(step).await;
            if self.package_installed(serial, package).await {
                return true;
            }
        }
        false
    }

    pub(super) async fn flush_emulator_disk(&self, serial: &str) {
        if serial.starts_with("emulator-") {
            let _ = self
                .adb(&["-s", serial, "shell", "sync"], Duration::from_secs(5))
                .await;
        }
    }

    pub(super) async fn data_space(&self, serial: &str) -> Option<DataSpace> {
        let output = self
            .adb(
                &["-s", serial, "shell", "df -k /data"],
                STORAGE_CHECK_TIMEOUT,
            )
            .await
            .ok()?;
        parse_df_k(&output)
    }

    async fn third_party_package_sizes(&self, serial: &str) -> Vec<(String, u64)> {
        self.third_party_package_sizes_within(serial, PACKAGE_SIZES_TIMEOUT)
            .await
    }

    async fn third_party_package_sizes_within(
        &self,
        serial: &str,
        timeout: Duration,
    ) -> Vec<(String, u64)> {
        let Ok(output) = self
            .adb(&["-s", serial, "shell", PACKAGE_SIZES_CMD], timeout)
            .await
        else {
            return Vec::new();
        };
        parse_package_sizes(&output)
    }

    pub(crate) async fn low_storage_warning(&self, udid: &str) -> Option<String> {
        let serial = self.target(udid).serial?;
        let space = self.data_space(&serial).await?;
        if space.available_kb >= LOW_DATA_KB {
            return None;
        }
        let packages = self
            .third_party_package_sizes_within(&serial, LOW_WARNING_PACKAGES_TIMEOUT)
            .await;
        low_storage_warning_for(space, &packages, Some(&serial))
    }

    async fn storage_error(&self, serial: &str, error: &str) -> String {
        if !is_insufficient_storage(error) {
            return error.to_owned();
        }
        let (space, packages) = tokio::join!(
            self.data_space(serial),
            self.third_party_package_sizes(serial)
        );
        insufficient_storage_error(error, space, &packages)
    }

    async fn finish_install(
        &self,
        udid: &str,
        serial: &mut String,
        path: &str,
        answer: String,
        package: Option<String>,
        allow_clean_reinstall: bool,
    ) -> SimResult<Value> {
        let Some(package) = package else {
            self.flush_emulator_disk(serial).await;
            return Ok(json!({ "installed": answer.trim(), "bundleId": Value::Null }));
        };
        self.pids
            .locked()
            .remove(&(serial.clone(), package.clone()));
        if self.wait_for_package(serial, &package).await {
            self.flush_emulator_disk(serial).await;
            return Ok(json!({ "installed": answer.trim(), "bundleId": package }));
        }
        if !allow_clean_reinstall {
            return Err(format!(
                "adb install reported success, but {package} is still not installed on the device"
            ));
        }
        let _ = self
            .adb(
                &["-s", serial, "uninstall", &package],
                Duration::from_secs(60),
            )
            .await;
        let fresh = self
            .run_install_with_retry(udid, serial, &["--no-streaming", "-t", "-g"], path)
            .await?;
        if !self.wait_for_package(serial, &package).await {
            return Err(format!(
                "adb install reported success, but {package} is still not installed on the device after clean reinstall"
            ));
        }
        self.flush_emulator_disk(serial).await;
        Ok(json!({
            "installed": fresh.trim(),
            "bundleId": package,
            "reinstalled": true,
            "note": format!(
                "Overwrite install reported success, but {package} was missing from PackageManager; uninstalled any leftover state and reinstalled cleanly."
            ),
        }))
    }

    pub(super) async fn install(&self, udid: &str, path: &str) -> SimResult<Value> {
        if !path.ends_with(".apk") {
            return Err("give an .apk, such as the one ./gradlew assembleDebug builds into app/build/outputs/apk/debug; an .aab is for the Play Store and cannot be installed directly".into());
        }
        let mut serial = self.serial(udid).await?;
        let overwrite = self
            .run_install_with_retry(udid, &mut serial, &["-r", "-t", "-g"], path)
            .await;
        match overwrite {
            Ok(answer) => {
                let package = apk_package(self.sdk().as_deref(), path).await;
                self.finish_install(udid, &mut serial, path, answer, package, true)
                    .await
            }
            Err(error) if is_insufficient_storage(&error) => {
                let _ = self.shell(&serial, "pm trim-caches 1G").await;
                let retry_error = match self
                    .run_install_with_retry(udid, &mut serial, &["-r", "-t", "-g"], path)
                    .await
                {
                    Ok(answer) => {
                        let package = apk_package(self.sdk().as_deref(), path).await;
                        return self
                            .finish_install(udid, &mut serial, path, answer, package, true)
                            .await;
                    }
                    Err(retry_err) if !is_insufficient_storage(&retry_err) => {
                        return Err(retry_err);
                    }
                    Err(retry_err) => retry_err,
                };
                let package = apk_package(self.sdk().as_deref(), path).await;
                let installed = match package.as_deref() {
                    Some(package) => self.package_installed(&serial, package).await,
                    None => false,
                };
                if let Some(package) = package.filter(|_| installed) {
                    let (space, packages) = tokio::join!(
                        self.data_space(&serial),
                        self.third_party_package_sizes(&serial)
                    );
                    let apk_kb = apk_size_kb(path);
                    let existing_pkg_kb = packages
                        .iter()
                        .find(|(pkg, _)| pkg == &package)
                        .map(|(_, kb)| *kb)
                        .unwrap_or(0);
                    let check = space.zip(apk_kb).map(|(space, apk_kb)| {
                        ReinstallSpaceCheck::evaluate(space, apk_kb, existing_pkg_kb)
                    });
                    if !check.is_some_and(ReinstallSpaceCheck::fits) {
                        return Err(reinstall_refused_storage_error(
                            &retry_error,
                            &package,
                            space,
                            check,
                            &packages,
                        ));
                    }
                    self.adb(
                        &["-s", &serial, "uninstall", &package],
                        Duration::from_secs(60),
                    )
                    .await?;
                    self.pids
                        .locked()
                        .remove(&(serial.clone(), package.clone()));
                    let answer = match self
                        .run_install_with_retry(udid, &mut serial, &["-t", "-g"], path)
                        .await
                    {
                        Ok(answer) => answer,
                        Err(fresh) => return Err(self.storage_error(&serial, &fresh).await),
                    };
                    if !self.wait_for_package(&serial, &package).await {
                        return Err(format!(
                            "adb install reported success, but {package} is still not installed on the device"
                        ));
                    }
                    self.flush_emulator_disk(&serial).await;
                    return Ok(json!({
                        "installed": answer.trim(),
                        "bundleId": package,
                        "reinstalled": true,
                        "note": format!(
                            "Overwrite install hit INSTALL_FAILED_INSUFFICIENT_STORAGE, so {package} was uninstalled first (clearing its app data) before reinstalling."
                        ),
                    }));
                }
                Err(self.storage_error(&serial, &retry_error).await)
            }
            Err(error) => Err(error),
        }
    }

    async fn resolve_launcher_activity(
        &self,
        serial: &str,
        package: &str,
    ) -> SimResult<Option<String>> {
        let resolved = self
            .shell_combined(
                serial,
                &format!(
                    "cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.LAUNCHER {}",
                    quoted(package)
                ),
            )
            .await?;
        if is_package_manager_unavailable_error(&resolved) {
            return Err(resolved);
        }
        let direct = parse_launcher_activities(&resolved, package);
        if let Some(activity) = pick_primary_launcher_activity(package, &direct) {
            return Ok(Some(activity));
        }
        // Multiple enabled LAUNCHER activities make resolve-activity return the system chooser
        // (e.g. android/com.android.internal.app.ResolverActivity); query all package activities.
        let ambiguous = resolved.lines().any(|line| {
            let line = line.trim();
            line.split_once('/')
                .is_some_and(|(pkg, cls)| !pkg.is_empty() && pkg != package && !cls.is_empty())
        });
        if !ambiguous {
            return Ok(None);
        }
        let queried = self
            .shell_combined(
                serial,
                &format!(
                    "cmd package query-activities --brief -a android.intent.action.MAIN -c android.intent.category.LAUNCHER {}",
                    quoted(package)
                ),
            )
            .await?;
        if is_package_manager_unavailable_error(&queried) {
            return Err(queried);
        }
        let candidates = parse_launcher_activities(&queried, package);
        Ok(pick_primary_launcher_activity(package, &candidates))
    }

    async fn resolve_launcher_activity_ready(
        &self,
        serial: &str,
        package: &str,
    ) -> SimResult<String> {
        let mut activity = match self.resolve_launcher_activity(serial, package).await {
            Ok(activity) => activity,
            Err(error)
                if is_package_manager_unavailable_error(&error)
                    || is_transient_adb_error(&error) =>
            {
                let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
                let (ready, probe) = self.wait_for_package_manager_ready_on(serial, wait).await;
                if !ready {
                    return Err(runtime_restarting_error(
                        serial,
                        probe.and_then(|probe| probe.data_space),
                    ));
                }
                self.resolve_launcher_activity(serial, package).await?
            }
            Err(error) => return Err(error),
        };
        if activity.is_none() {
            if !self.package_installed_with_retry(serial, package).await? {
                return Err(format!(
                    "{package} is not installed; sim install its .apk first"
                ));
            }
            let step = self.package_settle_step();
            for _ in 0..PACKAGE_SETTLE_TRIES {
                crate::pause(step).await?;
                activity = match self.resolve_launcher_activity(serial, package).await {
                    Ok(activity) => activity,
                    Err(error)
                        if is_package_manager_unavailable_error(&error)
                            || is_transient_adb_error(&error) =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                };
                if activity.is_some() {
                    break;
                }
            }
        }
        activity
            .ok_or_else(|| format!("{package} is installed, but has no launcher activity to open"))
    }

    pub(super) async fn launch(
        &self,
        serial: &str,
        package: &str,
        arguments: Option<&Value>,
    ) -> SimResult<Value> {
        let mut activity = self
            .resolve_launcher_activity_ready(serial, package)
            .await?;
        let initial_pids = self.pids_of(serial, package).await;
        let mut last_issue: Option<String> = None;

        for attempt in 0..LAUNCH_ATTEMPTS {
            if attempt > 0 {
                if last_issue.is_none() {
                    let now = self.pids_of(serial, package).await;
                    if let Some(fresh) = now.iter().copied().find(|pid| !initial_pids.contains(pid))
                    {
                        self.pids
                            .locked()
                            .insert((serial.to_owned(), package.to_owned()), fresh);
                        return Ok(json!({ "pid": fresh }));
                    }
                }
                if let Ok(Some(resolved)) = self.resolve_launcher_activity(serial, package).await {
                    activity = resolved;
                }
            }

            let previous = self.pids_of(serial, package).await;
            self.pids
                .locked()
                .remove(&(serial.to_owned(), package.to_owned()));
            let output = match self
                .shell_combined(serial, &launch_command(&activity, arguments))
                .await
            {
                Ok(output) => output,
                Err(error)
                    if is_runtime_restart_error(&error)
                        || is_package_manager_unavailable_error(&error)
                        || is_transient_adb_error(&error) =>
                {
                    last_issue = Some(error);
                    let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
                    let _ = self.wait_for_package_manager_ready_on(serial, wait).await;
                    if attempt + 1 < LAUNCH_ATTEMPTS {
                        crate::pause(self.launch_retry_step()).await?;
                        continue;
                    }
                    break;
                }
                Err(error) => return Err(error),
            };

            match classify_am_start_output(&output) {
                AmStartOutcome::Error(error) => {
                    if attempt + 1 < LAUNCH_ATTEMPTS
                        && is_transient_post_install_am_error(&error)
                        && self.package_installed(serial, package).await
                    {
                        last_issue = Some(error);
                        crate::pause(self.launch_retry_step()).await?;
                        continue;
                    }
                    return Err(format!("could not launch {package}: {error}"));
                }
                AmStartOutcome::Retryable(reason) => {
                    let needs_runtime = is_runtime_restart_error(&reason)
                        || is_package_manager_unavailable_error(&reason);
                    last_issue = Some(reason);
                    if needs_runtime {
                        let wait =
                            crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
                        let _ = self.wait_for_package_manager_ready_on(serial, wait).await;
                    }
                    if attempt + 1 < LAUNCH_ATTEMPTS {
                        crate::pause(self.launch_retry_step()).await?;
                        continue;
                    }
                    break;
                }
                AmStartOutcome::DeliveredToExisting => {
                    if let Some(pid) = self.pids_of(serial, package).await.into_iter().next() {
                        self.pids
                            .locked()
                            .insert((serial.to_owned(), package.to_owned()), pid);
                        return Ok(json!({ "pid": pid }));
                    }
                    last_issue = Some(
                        "am start reported the activity was already running, but no running process was found"
                            .to_owned(),
                    );
                    if attempt + 1 < LAUNCH_ATTEMPTS {
                        crate::pause(self.launch_retry_step()).await?;
                        continue;
                    }
                    break;
                }
                AmStartOutcome::Started => {
                    last_issue = None;
                    let base_wait = self.launch_pid_wait();
                    let pid_wait = crate::remaining().map_or(base_wait, |left| {
                        left.saturating_sub(Duration::from_secs(4)).min(base_wait)
                    });
                    let poll_step = self.launch_pid_poll_step();
                    let deadline = Instant::now() + pid_wait;
                    let pid = loop {
                        let now = self.pids_of(serial, package).await;
                        if let Some(fresh) = now.iter().copied().find(|pid| !previous.contains(pid))
                        {
                            break Some(fresh);
                        }
                        if Instant::now() >= deadline {
                            break now.first().copied();
                        }
                        crate::pause(poll_step).await?;
                    };
                    if let Some(pid) = pid {
                        self.pids
                            .locked()
                            .insert((serial.to_owned(), package.to_owned()), pid);
                        return Ok(json!({ "pid": pid }));
                    }
                    if self
                        .probe_runtime(serial)
                        .await
                        .is_some_and(|probe| probe.services_missing())
                    {
                        let wait =
                            crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
                        let _ = self.wait_for_package_manager_ready_on(serial, wait).await;
                    }
                    let retry_step = self.launch_retry_step();
                    let enough_budget = crate::remaining()
                        .is_none_or(|left| left > retry_step + Duration::from_secs(4));
                    if attempt + 1 < LAUNCH_ATTEMPTS && enough_budget {
                        crate::pause(retry_step).await?;
                        continue;
                    }
                    break;
                }
            }
        }

        let probe = self.probe_runtime(serial).await;
        if probe.as_ref().is_some_and(RuntimeProbe::services_missing) {
            return Err(runtime_restarting_error(
                serial,
                probe.and_then(|p| p.data_space),
            ));
        }
        if let Some(issue) = last_issue {
            return Err(format!("could not launch {package}: {issue}"));
        }
        Err(format!(
            "could not launch {package}: am start ({activity}) did not start a running process (the app may have crashed on startup or Android deferred the launch; check sim logs for {package})"
        ))
    }

    pub(crate) async fn is_launch_alive(
        &self,
        udid: &str,
        package: &str,
        expected_pid: Option<i64>,
    ) -> bool {
        let Some(serial) = self.target(udid).serial else {
            return false;
        };
        let pids = self.pids_of(&serial, package).await;
        match expected_pid {
            Some(pid) => pids.contains(&pid),
            None => !pids.is_empty(),
        }
    }

    async fn pids_of(&self, serial: &str, package: &str) -> Vec<i64> {
        self.shell(serial, &format!("pidof {}", quoted(package)))
            .await
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .collect()
    }

    pub(super) async fn pids_for_logs(&self, serial: &str, package: &str) -> Vec<i64> {
        let command = format!("pidof {}", quoted(package));
        match self
            .adb(&["-s", serial, "shell", &command], PIDOF_TIMEOUT)
            .await
        {
            Ok(output) => {
                let pids: Vec<i64> = output
                    .split_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .collect();
                if let Some(&pid) = pids.first() {
                    self.pids
                        .locked()
                        .insert((serial.to_owned(), package.to_owned()), pid);
                }
                pids
            }
            Err(error) if error.contains("in time") => self
                .pids
                .locked()
                .get(&(serial.to_owned(), package.to_owned()))
                .copied()
                .into_iter()
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub(super) async fn live_logcat(&self, udid: &str) -> SimResult<(String, Arc<Logcat>)> {
        if let Some(serial) = self.target(udid).serial {
            if let Some(tail) = self
                .logs
                .locked()
                .get(&serial)
                .filter(|tail| tail.is_alive())
                .cloned()
            {
                return Ok((serial, tail));
            }
        }
        let serial = self.serial(udid).await?;
        let tail = self.logcat(&serial)?;
        Ok((serial, tail))
    }

    pub(super) fn logcat(&self, serial: &str) -> SimResult<Arc<Logcat>> {
        if let Some(tail) = self
            .logs
            .locked()
            .get(serial)
            .filter(|tail| tail.is_alive())
            .cloned()
        {
            return Ok(tail);
        }
        let tail = Logcat::follow(&self.adb_path()?, serial)?;
        self.logs
            .locked()
            .insert(serial.to_owned(), Arc::clone(&tail));
        Ok(tail)
    }

    pub(super) fn forget(&self, serial: &str) {
        if let Some(session) = self.sessions.locked().remove(serial) {
            session.drain();
        }
        self.displays.locked().remove(serial);
        self.panels.locked().remove(serial);
        self.rotations.locked().remove(serial);
        self.system_server_pids.locked().remove(serial);
        self.runtime_warnings.locked().remove(serial);
        self.logs.locked().remove(serial);
    }
}

fn apk_size_kb(path: &str) -> Option<u64> {
    let bytes = std::fs::metadata(path).ok()?.len();
    (bytes > 0).then(|| bytes.div_ceil(1024))
}

/// The package an .apk installs, read with the SDK's aapt or aapt2 when present.
pub(super) async fn apk_package(root: Option<&Path>, apk: &str) -> Option<String> {
    let tools = root?.join("build-tools");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(tools)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    versions.sort();
    let binary = |name: &str| {
        let file = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        versions
            .iter()
            .rev()
            .map(|folder| folder.join(&file))
            .find(|path| path.is_file())
    };
    if let Some(aapt) = binary("aapt") {
        let output = sikemux_process::command::Command::into_async(
            sikemux_process::user_environment::command(aapt),
        )
        .args(["dump", "badging", apk])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(name) = text
            .lines()
            .find(|line| line.starts_with("package:"))
            .and_then(|line| line.split("name='").nth(1))
            .and_then(|rest| rest.split('\'').next())
            .filter(|name| !name.is_empty())
        {
            return Some(name.to_owned());
        }
    }
    let aapt2 = binary("aapt2")?;
    let output = sikemux_process::command::Command::into_async(
        sikemux_process::user_environment::command(aapt2),
    )
    .args(["dump", "packagename", apk])
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .output()
    .await
    .ok()?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!name.is_empty()).then_some(name)
}
