use sikemux_process::command::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use sikemux_process::sync::Locked;

use crate::SimResult;

use super::parse::{
    button_code, display_from_value, is_package_manager_unavailable_error,
    is_runtime_restart_error, key_code, orientation_name, parse_attach_probe,
    parse_boot_ready_probe, parse_display_probe, quoted, rotation_of, runtime_restarting_error,
    save_screenshot, tree, tree_has_elements, turned, DisplayState,
};
use super::{
    grpc, is_phone, sdk, terminate_emulator_pid, watch_emulator, Android, Display,
    ATTACH_PROBE_CMD, BOOT_READY_PROBE_CMD, DISPLAY_PROBE_CMD, EMPTY_TREE_RETRIES,
    LOGCAT_READY_WAIT, NO_SDK, SERIAL_PROBE_TIMEOUT, SWIPE_STEP, VIRTUAL,
};

impl Android {
    pub(super) fn record_display(&self, serial: &str, display: Display, rotation: Option<u8>) {
        self.displays.locked().insert(serial.to_owned(), display);
        if let Some(rotation) = rotation {
            self.rotations.locked().insert(serial.to_owned(), rotation);
        }
    }

    fn record_panel(&self, serial: &str, state: &DisplayState) {
        if let Some(panel) = state.physical_size {
            self.panels.locked().insert(serial.to_owned(), panel);
        }
    }

    pub(super) async fn display(&self, serial: &str) -> SimResult<Display> {
        if let Some(known) = self.displays.locked().get(serial) {
            return Ok(*known);
        }
        self.refresh_display(serial).await
    }

    pub(super) async fn refresh_display(&self, serial: &str) -> SimResult<Display> {
        let probed = self.shell(serial, DISPLAY_PROBE_CMD).await;
        let restart_hit = match &probed {
            Ok(output) => {
                let state = parse_display_probe(output);
                self.record_panel(serial, &state);
                if let Some(display) = state.effective_display() {
                    self.record_display(serial, display, None);
                    return Ok(display);
                }
                is_runtime_restart_error(output)
            }
            Err(error) => is_runtime_restart_error(error),
        };
        if !restart_hit {
            probed?;
            return Err("the device did not say how large its screen is".into());
        }
        self.drain_session(serial);
        self.reset_session_caches(serial);
        let previous_pid = self.system_server_pids.locked().get(serial).copied();
        let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
        let (ready, probe) = self
            .wait_for_runtime_ready(serial, wait, previous_pid.is_some())
            .await;
        let space = probe.and_then(|probe| probe.data_space);
        if !ready {
            return Err(runtime_restarting_error(serial, space));
        }
        self.note_runtime_warning(serial, space);
        let output = match self.shell(serial, DISPLAY_PROBE_CMD).await {
            Ok(output) => output,
            Err(error) if is_runtime_restart_error(&error) => {
                return Err(runtime_restarting_error(serial, space));
            }
            Err(error) => return Err(error),
        };
        let state = parse_display_probe(&output);
        self.record_panel(serial, &state);
        let display = state.effective_display().ok_or_else(|| {
            if is_runtime_restart_error(&output) {
                runtime_restarting_error(serial, space)
            } else {
                "the device did not say how large its screen is".to_owned()
            }
        })?;
        self.record_display(serial, display, None);
        Ok(display)
    }

    pub(crate) async fn prepare_attach(
        &self,
        udid: &str,
        reset_overrides: bool,
    ) -> SimResult<Option<String>> {
        let mut serial = self.serial(udid).await?;
        let mut output = match self.shell_combined(&serial, ATTACH_PROBE_CMD).await {
            Ok(output) => output,
            Err(error)
                if is_runtime_restart_error(&error)
                    || is_package_manager_unavailable_error(&error) =>
            {
                self.drain_session(&serial);
                self.reset_session_caches(&serial);
                let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
                let (ready, probe) = self.wait_for_package_manager_ready_on(&serial, wait).await;
                if !ready {
                    return Err(runtime_restarting_error(
                        &serial,
                        probe.and_then(|probe| probe.data_space),
                    ));
                }
                self.shell_combined(&serial, ATTACH_PROBE_CMD).await?
            }
            Err(error) => return Err(error),
        };
        let mut parsed = parse_attach_probe(&output);
        let needs_boot = !is_phone(udid) && parsed.boot_completed.is_some_and(|done| !done);
        let needs_runtime = is_runtime_restart_error(&output)
            || is_package_manager_unavailable_error(&output)
            || parsed.package_ready == Some(false);
        if needs_boot {
            let budget = crate::remaining().unwrap_or(Duration::from_secs(60));
            self.boot(udid, budget).await?;
            serial = self.serial(udid).await?;
            output = self.shell_combined(&serial, ATTACH_PROBE_CMD).await?;
            parsed = parse_attach_probe(&output);
        } else if needs_runtime {
            self.drain_session(&serial);
            self.reset_session_caches(&serial);
            let wait = crate::remaining().unwrap_or_else(|| self.runtime_restart_wait());
            let (ready, probe) = self.wait_for_package_manager_ready_on(&serial, wait).await;
            if !ready {
                return Err(runtime_restarting_error(
                    &serial,
                    probe.and_then(|probe| probe.data_space),
                ));
            }
            output = self.shell_combined(&serial, ATTACH_PROBE_CMD).await?;
            parsed = parse_attach_probe(&output);
        }
        self.record_system_server_pid(&serial, parsed.system_server_pid);
        let state = parsed.display;
        self.record_panel(&serial, &state);
        if let Some(display) = state.effective_display() {
            self.record_display(&serial, display, None);
        }
        if !state.has_overrides() {
            return Ok(None);
        }
        if reset_overrides && !is_phone(udid) {
            let (commands, changes) = state.reset_plan();
            if !commands.is_empty() {
                self.shell(&serial, &commands.join("; ")).await?;
                self.displays.locked().remove(&serial);
                return Ok(Some(format!(
                    "Reset display overrides from an earlier session ({}).",
                    changes.join(", ")
                )));
            }
        }
        let active = state.describe_overrides();
        Ok((!active.is_empty()).then(|| {
            format!(
                "Non-default display overrides active ({}).",
                active.join(", ")
            )
        }))
    }

    /// The screen's corner radius as a share of its short side, as Android rounds the corners
    /// it draws over the picture.
    pub(super) async fn corner(&self, udid: &str) -> Option<f64> {
        let serial = self.serial(udid).await.ok()?;
        let display = self.display(&serial).await.ok()?;
        let dump = self.shell(&serial, "dumpsys display").await.ok()?;
        let radius: f64 = dump
            .split("RoundedCorner{")
            .nth(1)?
            .split("radius=")
            .nth(1)?
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()?;
        Some(radius / display.width.min(display.height))
    }

    pub(super) async fn launcher(&self, serial: &str) -> Option<String> {
        if let Some(known) = self.launchers.locked().get(serial) {
            return known.clone();
        }
        let found = self
            .shell(serial, "cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.HOME")
            .await
            .ok()
            .and_then(|text| text.lines().last().and_then(|line| line.split('/').next()).map(str::to_owned))
            .filter(|package| package.contains('.'));
        self.launchers
            .locked()
            .insert(serial.to_owned(), found.clone());
        found
    }

    /// Answers one request, as the iOS helper would answer it.
    pub async fn request(
        &self,
        kind: &str,
        fields: Map<String, Value>,
        limit: Duration,
    ) -> SimResult<Value> {
        let udid = fields
            .get("udid")
            .and_then(Value::as_str)
            .ok_or("an Android request needs a device")?
            .to_owned();
        let text = |key: &str| fields.get(key).and_then(Value::as_str);
        let number = |key: &str| fields.get(key).and_then(Value::as_f64);
        match kind {
            "boot" => self.boot(&udid, limit).await,
            "shutdown" => {
                let target = self.target(&udid);
                let serial = self.serial(&udid).await;
                match serial {
                    Ok(serial) => {
                        self.forget(&serial);
                        if serial.starts_with("emulator-") {
                            self.flush_emulator_disk(&serial).await;
                            if let Err(error) = self
                                .adb(&["-s", &serial, "emu", "kill"], Duration::from_secs(30))
                                .await
                            {
                                if let Some(pid) =
                                    target.pid.filter(|pid| crate::claims::alive(*pid))
                                {
                                    terminate_emulator_pid(pid).await;
                                } else {
                                    return Err(error);
                                }
                            }
                        }
                        Ok(json!({}))
                    }
                    Err(error) => {
                        if udid.starts_with(VIRTUAL) {
                            if let Some(pid) = target.pid.filter(|pid| crate::claims::alive(*pid)) {
                                terminate_emulator_pid(pid).await;
                                return Ok(json!({}));
                            }
                        }
                        Err(error)
                    }
                }
            }
            "chrome" => Ok(json!({ "chrome": null })),
            "mask" => Ok(json!({ "mask": null, "corner": self.corner(&udid).await })),
            "screen" => {
                let serial = self.serial(&udid).await?;
                let display = self.refresh_display(&serial).await?;
                let orientation = self.orientation_now(&serial).await;
                let (width, height) = turned(display, &orientation);
                Ok(json!({
                    "width": (width / display.scale).round(),
                    "height": (height / display.scale).round(),
                    "scale": display.scale,
                    "orientation": orientation,
                }))
            }
            "tree" => {
                let serial = self.serial(&udid).await?;
                self.read_tree(&serial, limit).await
            }
            "tap" => {
                let serial = self.serial(&udid).await?;
                let scale = self.display(&serial).await?.scale;
                let at = [
                    number("x").unwrap_or(0.) * scale,
                    number("y").unwrap_or(0.) * scale,
                ];
                let held = number("duration").unwrap_or(0.05).max(0.02);
                let frames = json!([{ "t": 0, "pointers": [at] }, { "t": held, "pointers": [at] }]);
                self.gesture(&serial, frames, limit).await
            }
            "swipe" => {
                let serial = self.serial(&udid).await?;
                let scale = self.display(&serial).await?.scale;
                let from = (number("x").unwrap_or(0.), number("y").unwrap_or(0.));
                let to = (
                    number("toX").unwrap_or(from.0),
                    number("toY").unwrap_or(from.1),
                );
                let duration = number("duration").unwrap_or(0.3).max(SWIPE_STEP);
                let steps = (duration / SWIPE_STEP).ceil() as usize;
                let frames: Vec<Value> = (0..=steps)
                    .map(|step| {
                        let share = step as f64 / steps as f64;
                        let x = (from.0 + (to.0 - from.0) * share) * scale;
                        let y = (from.1 + (to.1 - from.1) * share) * scale;
                        json!({ "t": duration * share, "pointers": [[x, y]] })
                    })
                    .collect();
                self.gesture(&serial, frames.into(), limit).await
            }
            "touchPath" | "touch2Path" => {
                let serial = self.serial(&udid).await?;
                let scale = self.display(&serial).await?.scale;
                let frames: Vec<Value> = fields
                    .get("points")
                    .and_then(Value::as_array)
                    .ok_or("points is required")?
                    .iter()
                    .map(|point| {
                        let finger = |x: &str, y: &str| {
                            json!([
                                point[x].as_f64().unwrap_or(0.) * scale,
                                point[y].as_f64().unwrap_or(0.) * scale
                            ])
                        };
                        let mut pointers = vec![finger("x", "y")];
                        if kind == "touch2Path" {
                            pointers.push(finger("x2", "y2"));
                        }
                        json!({ "t": point["t"].as_f64().unwrap_or(0.), "pointers": pointers })
                    })
                    .collect();
                self.gesture(&serial, frames.into(), limit).await
            }
            "touch" => {
                let serial = self.serial(&udid).await?;
                let scale = self.display(&serial).await?.scale;
                let mut asked = Map::new();
                asked.insert("phase".into(), text("phase").unwrap_or("down").into());
                asked.insert("x".into(), (number("x").unwrap_or(0.) * scale).into());
                asked.insert("y".into(), (number("y").unwrap_or(0.) * scale).into());
                self.device(&serial, "touch", asked, limit).await
            }
            "text" => {
                let serial = self.serial(&udid).await?;
                let mut asked = Map::new();
                asked.insert("text".into(), text("text").unwrap_or_default().into());
                self.device(&serial, "text", asked, limit).await
            }
            "key" => {
                let serial = self.serial(&udid).await?;
                match key_code(text("key").unwrap_or_default()) {
                    Some(code) => self.key(&serial, code, "press", limit).await,
                    None => Ok(json!({})),
                }
            }
            "button" => {
                let serial = self.serial(&udid).await?;
                let button = text("button").ok_or("button is required")?;
                let code = button_code(button).ok_or_else(|| {
                    format!("Android has no {button} button; use home, back, lock, volumeUp or volumeDown")
                })?;
                self.key(&serial, code, text("phase").unwrap_or("press"), limit)
                    .await
            }
            "screenshot" => {
                let serial = self.serial(&udid).await?;
                let display = self.display(&serial).await?;
                let saving = text("path").map(str::to_owned);
                let jpeg = saving.is_none() && text("format") == Some("jpeg");
                let point_size = fields.get("pointSize").and_then(Value::as_bool) == Some(true);
                let mut asked = Map::new();
                asked.insert("format".into(), if jpeg { "jpeg" } else { "png" }.into());
                asked.insert("pointSize".into(), point_size.into());
                asked.insert(
                    "scale".into(),
                    if point_size { 1. / display.scale } else { 1. }.into(),
                );
                let mut shot = self.device(&serial, "screenshot", asked, limit).await?;
                if let Some((fresh, rotation)) = shot.get("display").and_then(display_from_value) {
                    self.record_display(&serial, fresh, rotation);
                }
                if let Some(object) = shot.as_object_mut() {
                    object.remove("display");
                }
                match saving {
                    Some(path) => save_screenshot(&shot, &path),
                    None => Ok(shot),
                }
            }
            "orientation" => {
                let serial = self.serial(&udid).await?;
                match text("orientation") {
                    Some(name) => {
                        let rotation = rotation_of(name)
                            .ok_or_else(|| format!("no orientation is called {name}"))?;
                        let mut asked = Map::new();
                        asked.insert("rotation".into(), rotation.into());
                        self.device(&serial, "rotate", asked, limit).await?;
                        self.rotations.locked().insert(serial, rotation);
                        Ok(json!({ "orientation": name }))
                    }
                    None => Ok(json!({ "orientation": self.orientation_now(&serial).await })),
                }
            }
            "launch" => {
                let serial = self.serial(&udid).await?;
                let package = text("bundleId").ok_or("bundleId is required")?;
                self.launch(&serial, package, fields.get("arguments")).await
            }
            "terminate" => {
                let serial = self.serial(&udid).await?;
                let package = text("bundleId").ok_or("bundleId is required")?;
                self.shell(&serial, &format!("am force-stop {}", quoted(package)))
                    .await?;
                self.pids.locked().remove(&(serial, package.to_owned()));
                Ok(json!({}))
            }
            "install" => {
                let path = text("path").ok_or("path is required")?;
                self.install(&udid, path).await
            }
            "uninstall" => {
                let serial = self.serial(&udid).await?;
                let package = text("bundleId").ok_or("bundleId is required")?;
                let output = self
                    .adb(
                        &["-s", &serial, "uninstall", package],
                        Duration::from_secs(60),
                    )
                    .await?;
                if output.contains("Failure") {
                    return Err(output.trim().to_owned());
                }
                self.pids.locked().remove(&(serial, package.to_owned()));
                Ok(json!({ "uninstalled": package }))
            }
            "openUrl" => {
                let serial = self.serial(&udid).await?;
                let url = text("url").ok_or("url is required")?;
                self.shell(
                    &serial,
                    &format!("am start -a android.intent.action.VIEW -d {}", quoted(url)),
                )
                .await?;
                Ok(json!({}))
            }
            "logs" => {
                let (serial, tail) = self.live_logcat(&udid).await?;
                if let Err(error) = tail.wait_ready(LOGCAT_READY_WAIT).await {
                    let mut logs = self.logs.locked();
                    if logs
                        .get(&serial)
                        .is_some_and(|current| Arc::ptr_eq(current, &tail))
                    {
                        logs.remove(&serial);
                    }
                    return Err(error);
                }
                let pids = match text("process") {
                    Some(package) => Some(self.pids_for_logs(&serial, package).await),
                    None => None,
                };
                let limit = fields.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
                let after = fields.get("after").and_then(Value::as_u64).unwrap_or(0);
                let generation = fields.get("generation").and_then(Value::as_i64);
                let filter = crate::tools::LogFilter::from_params(&Value::Object(fields))?;
                Ok(tail.read(
                    pids.as_deref(),
                    after,
                    limit.clamp(1, 2000),
                    generation,
                    &filter,
                    Some(crate::tools::MAX_LOG_BYTES),
                ))
            }
            "stopLogs" => {
                if let Some(serial) = self.target(&udid).serial {
                    self.logs.locked().remove(&serial);
                }
                Ok(json!({}))
            }
            other => Err(format!("Android devices cannot {other} yet")),
        }
    }

    pub(super) async fn read_tree(&self, serial: &str, limit: Duration) -> SimResult<Value> {
        let started = Instant::now();
        let mut launcher = self.launcher(serial).await;
        let step = self.empty_tree_step();
        let mut last_tree = None;
        let mut reconnected = false;
        for attempt in 0..=EMPTY_TREE_RETRIES {
            if attempt > 0 {
                let left = limit.saturating_sub(started.elapsed());
                if left <= step {
                    break;
                }
                crate::pause(step).await?;
            }
            let remaining = limit.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            let mut asked = Map::new();
            asked.insert("refresh".into(), true.into());
            let read = self.device(serial, "tree", asked, remaining).await?;
            let display = match read.get("display").and_then(display_from_value) {
                Some((display, rotation)) => {
                    self.record_display(serial, display, rotation);
                    display
                }
                None => self.display(serial).await?,
            };
            let package = read
                .get("package")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pid = self
                .pids
                .locked()
                .get(&(serial.to_owned(), package.to_owned()))
                .copied();
            let converted = tree(&read, display.scale, launcher.as_deref(), pid);
            if tree_has_elements(&converted) {
                return Ok(converted);
            }
            if package.is_empty() {
                if !reconnected {
                    reconnected = true;
                    if let Some(session) = self.sessions.locked().get(serial).cloned() {
                        session.drain();
                    }
                    self.reset_session_caches(serial);
                    launcher = self.launcher(serial).await;
                    last_tree = Some(converted);
                    continue;
                }
                return Ok(converted);
            }
            last_tree = Some(converted);
        }
        Ok(last_tree.unwrap_or_else(|| json!({ "elements": [] })))
    }

    pub(super) async fn gesture(
        &self,
        serial: &str,
        frames: Value,
        limit: Duration,
    ) -> SimResult<Value> {
        let mut asked = Map::new();
        asked.insert("frames".into(), frames);
        self.device(serial, "gesture", asked, limit).await
    }

    pub(super) async fn key(
        &self,
        serial: &str,
        code: i64,
        phase: &str,
        limit: Duration,
    ) -> SimResult<Value> {
        let mut asked = Map::new();
        asked.insert("code".into(), code.into());
        asked.insert("phase".into(), phase.into());
        self.device(serial, "key", asked, limit).await
    }

    pub(super) async fn orientation_now(&self, serial: &str) -> String {
        let rotation = self.rotations.locked().get(serial).copied();
        let rotation = match rotation {
            Some(rotation) => rotation,
            None => self
                .shell(serial, "settings get system user_rotation")
                .await
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .unwrap_or(0),
        };
        orientation_name(rotation).to_owned()
    }

    /// Starts a virtual device with no window of its own, for the desk to show, and
    /// waits until Android has finished starting. A phone is already on.
    pub(super) async fn boot(&self, udid: &str, limit: Duration) -> SimResult<Value> {
        let target = self.target(udid);
        let Some(avd) = target.avd else {
            self.serial(udid).await?;
            return Ok(json!({}));
        };
        let started = Instant::now();
        let mut emulator_exit = None;
        if target.serial.is_none() {
            let root = self.sdk().ok_or(NO_SDK)?;
            let emulator = sdk::emulator(&root);
            if !emulator.is_file() {
                return Err(format!(
                    "the Android SDK at {} has no emulator",
                    root.display()
                ));
            }
            let mut command = sikemux_process::user_environment::command(emulator);
            command
                .args([
                    "-avd",
                    &avd,
                    "-no-window",
                    "-no-boot-anim",
                    "-grpc-use-token",
                    "-netdelay",
                    "none",
                    "-netspeed",
                    "full",
                ])
                .env("ANDROID_HOME", &root)
                .env("ANDROID_SDK_ROOT", &root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            #[cfg(unix)]
            command.process_group(0);
            let child = sikemux_process::command::Command::into_async(command)
                .spawn()
                .map_err(|error| format!("could not start the emulator: {error}"))?;
            let (exited, on_exit) = tokio::sync::oneshot::channel();
            sikemux_base::runtime::spawn_task(async move {
                let _ = exited.send(watch_emulator(child).await);
            });
            emulator_exit = Some(on_exit);
        }
        loop {
            if started.elapsed() >= limit {
                return Err(format!("{avd} did not finish starting in time"));
            }
            if let Some(Ok(why)) = emulator_exit.as_mut().map(|exit| exit.try_recv()) {
                return Err(format!(
                    "the emulator for {avd} stopped as it started: {why}"
                ));
            }
            if let Some(serial) = self.target(udid).serial {
                let ready = self
                    .adb(&["-s", &serial, "get-state"], SERIAL_PROBE_TIMEOUT)
                    .await
                    .is_ok_and(|state| state.trim() == "device");
                let booted = ready
                    && self
                        .shell_combined(&serial, BOOT_READY_PROBE_CMD)
                        .await
                        .is_ok_and(|text| parse_boot_ready_probe(&text));
                if booted {
                    return Ok(json!({}));
                }
            }
            tokio::time::sleep(self.boot_poll()).await;
        }
    }

    /// Streams the emulator's screen at twice its size in points, each picture handed to `on_frame` as its width and height, little-endian, then three bytes a pixel.
    pub async fn stream(
        &self,
        udid: &str,
        mut on_frame: impl FnMut(Vec<u8>) -> bool,
    ) -> SimResult<()> {
        let serial = self.serial(udid).await?;
        let mut display = self.display(&serial).await?;
        if is_phone(udid) {
            return self.record(udid, &serial, display, on_frame).await;
        }
        let mut panel = self.panels.locked().get(&serial).copied();
        if panel.is_none() {
            display = self.refresh_display(&serial).await?;
            panel = self.panels.locked().get(&serial).copied();
        }
        let longest = display.width.max(display.height);
        // Between black bars the display is only a part of the panel, so take all of the panel.
        let barred = panel.filter(|(width, height)| {
            (width * display.height - height * display.width).abs() > longest * 2.
        });
        let side = match barred {
            Some((width, height)) => width.max(height),
            None => (longest / display.scale * 2.).min(longest),
        } as u32;
        let target = self.target(udid);
        let (port, token) = target.grpc.ok_or(
            "this device's screen cannot stream to the desk yet: only emulators Sikemux starts, or that run with -grpc-use-token, can",
        )?;
        grpc::stream_screenshot(port, &token, side, side, |image| {
            let size =
                (self.displays.locked().get(&serial)).map(|shown| (shown.width, shown.height));
            on_frame(image.to_frame(panel.zip(size)))
        })
        .await
    }

    /// Streams a phone's screen as its own hardware encoder makes it, H.264 frames as the iOS
    /// helper sends them, at twice its size in points. `screenrecord` stops after three minutes,
    /// so it is started again until the phone goes away.
    pub(super) async fn record(
        &self,
        udid: &str,
        serial: &str,
        display: Display,
        mut on_frame: impl FnMut(Vec<u8>) -> bool,
    ) -> SimResult<()> {
        use tokio::io::AsyncReadExt;
        let shrink = (2. / display.scale).min(1.);
        let even = |side: f64| ((side * shrink) as u32) & !1;
        let size = format!("{}x{}", even(display.width), even(display.height));
        loop {
            let mut child = sikemux_process::command::Command::into_async(
                sikemux_process::user_environment::command(self.adb_path()?),
            )
            .args([
                "-s",
                serial,
                "exec-out",
                "screenrecord",
                "--output-format=h264",
            ])
            .args(["--size", &size, "--bit-rate", "8000000", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("could not record the phone's screen: {error}"))?;
            let mut output = child.stdout.take().ok_or("the recording has no output")?;
            let mut frames = Frames::default();
            let mut chunk = vec![0; 1 << 16];
            loop {
                let read = output
                    .read(&mut chunk)
                    .await
                    .map_err(|error| error.to_string())?;
                if read == 0 {
                    break;
                }
                for frame in frames.push(chunk.get(..read).unwrap_or_default()) {
                    if !on_frame(frame) {
                        return Ok(());
                    }
                }
            }
            if self.serial(udid).await.is_err() {
                return Err("the phone went away".into());
            }
        }
    }
}

/// Cuts an H.264 byte stream into frames, each the units up to and including one picture.
#[derive(Default)]
pub(super) struct Frames {
    buffer: Vec<u8>,
    scanned: usize,
    /// Where the unit being read starts, at its start code.
    unit: Option<usize>,
}

impl Frames {
    pub(super) fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut frames = Vec::new();
        let mut at = self.scanned;
        while at + 3 <= self.buffer.len() {
            if self.buffer.get(at..at + 3) != Some(&[0, 0, 1][..]) {
                at += 1;
                continue;
            }
            let start = match at.checked_sub(1) {
                Some(before) if self.buffer.get(before) == Some(&0) => before,
                _ => at,
            };
            if let Some(unit) = self.unit {
                let header = self
                    .buffer
                    .get(unit..)
                    .and_then(|rest| rest.iter().skip_while(|&&byte| byte != 1).nth(1))
                    .map(|byte| byte & 0x1f);
                if matches!(header, Some(1 | 5)) {
                    frames.push(self.buffer.drain(..start).collect());
                    at -= start;
                    self.unit = Some(0);
                    at += 3;
                    continue;
                }
            }
            self.unit = Some(start);
            at += 3;
        }
        self.scanned = at;
        frames
    }
}
