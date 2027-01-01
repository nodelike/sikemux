use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::android::is_android;
use crate::claims::Claim;
use crate::load::Wait;
use crate::{pause, remaining, Queued, SimulatorManager};

use super::screen::{read_screen, settled_state, Report};
use super::{
    ATTACHED_EVENT, BOOT_MARGIN, SCREEN_READY_READS, SCREEN_READY_STEP, SETTLE_MARGIN,
    SHOWN_ON_DESK, WAIT_STEP,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Device {
    pub udid: String,
    pub serial: Option<String>,
    pub name: String,
    pub os: String,
    pub booted: bool,
    /// Booting or shutting down.
    pub busy: bool,
    /// Booted now or before, so it starts without a first boot.
    pub warm: bool,
    /// Width and height in points, upright, known once the device is booted.
    pub screen: Option<(f64, f64)>,
}

pub(crate) async fn list_devices(manager: &SimulatorManager) -> Result<Vec<Device>, String> {
    let reply = manager.request("devices", json!({})).await?;
    Ok(reply
        .get("devices")
        .and_then(Value::as_array)
        .map(|devices| devices.iter().filter_map(device_from).collect())
        .unwrap_or_default())
}

fn device_from(value: &Value) -> Option<Device> {
    let udid = value.get("udid")?.as_str()?.to_owned();
    let state = value.get("state").and_then(Value::as_str);
    let booted = state == Some("booted");
    Some(Device {
        warm: booted || is_android(&udid) || crate::load::booted_before(&udid),
        serial: value
            .get("serial")
            .and_then(Value::as_str)
            .map(str::to_owned),
        name: value.get("name")?.as_str()?.to_owned(),
        os: value
            .get("runtime")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        booted,
        busy: state == Some("busy"),
        screen: None,
        udid,
    })
}

pub(super) fn holder_text(claim: &Claim) -> String {
    format!("another agent in {}", claim.project_name())
}

pub(crate) fn in_use(device: &Device, claim: &Claim) -> String {
    format!(
        "{} is in use by {} until its turn ends; leave out device for a free one, or pick another from sim devices",
        device.name,
        holder_text(claim)
    )
}

pub(crate) fn project_device_name(project: &str) -> String {
    let folder = Path::new(project)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project");
    format!("Sikemux · {folder}")
}

#[derive(Debug, PartialEq)]
pub(crate) enum Pick<'a> {
    Use(&'a Device),
    Create,
}

/// The device for an agent that named none: the one the person picked on its
/// desk, else the one its project used before, else the warmest free one of
/// the device Sikemux made for the project and the iPhones booted now or
/// before, else a new one. A running iPhone Sikemux did not boot, such as one
/// the person runs from Xcode, comes after the project's own once that was booted before.
pub(crate) fn pick_device<'a>(
    devices: &'a [Device],
    held: &HashMap<String, Claim>,
    desk: Option<&str>,
    remembered: Option<&str>,
    project_device: &str,
    booted_by_sikemux: &HashSet<String>,
) -> Pick<'a> {
    let free = |device: &&Device| !held.contains_key(&device.udid);
    let by_udid = |udid: Option<&str>| {
        udid.and_then(|udid| {
            devices
                .iter()
                .filter(free)
                .find(|device| device.udid == udid)
        })
    };
    if let Some(device) = by_udid(desk).or_else(|| by_udid(remembered)) {
        return Pick::Use(device);
    }
    let ours = |device: &Device| device.name == project_device;
    let warmth = |device: &Device| {
        (
            device.booted && booted_by_sikemux.contains(&device.udid),
            ours(device) && device.warm,
            device.booted,
            device.warm,
            ours(device),
            os_version(&device.os),
        )
    };
    devices
        .iter()
        .filter(free)
        .filter(|device| ours(device) || (device.warm && device.name.starts_with("iPhone")))
        .max_by(|a, b| {
            warmth(a)
                .partial_cmp(&warmth(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(Pick::Create, Pick::Use)
}

/// A named device by udid, running ADB serial, or name, newest OS first when a name repeats,
/// a booted one before one that is not.
pub(crate) fn choose_device<'a>(devices: &'a [Device], wanted: &str) -> Result<&'a Device, String> {
    let wanted_serial = wanted.strip_prefix("adb:").unwrap_or(wanted);
    devices
        .iter()
        .find(|device| device.udid == wanted)
        .or_else(|| {
            devices.iter().find(|device| {
                device.serial.as_deref() == Some(wanted_serial)
                    || device.udid.strip_prefix("adb:") == Some(wanted_serial)
            })
        })
        .or_else(|| {
            devices
                .iter()
                .filter(|device| device.name == wanted)
                .max_by(|a, b| {
                    (a.booted, os_version(&a.os))
                        .partial_cmp(&(b.booted, os_version(&b.os)))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })
        .ok_or_else(|| {
            format!(
                "no device is named {wanted}; sim devices lists them. Xcode's Devices and Simulators window adds iOS simulators, Android Studio's Device Manager adds Android ones"
            )
        })
}

fn os_version(os: &str) -> Vec<u32> {
    os.rsplit(' ')
        .next()
        .unwrap_or_default()
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect()
}

pub(super) async fn attach(
    manager: &SimulatorManager,
    agent_id: &str,
    project: &str,
    wanted: Option<&str>,
    fresh: bool,
) -> Result<Value, String> {
    let line = InLine { manager, agent_id };
    let mut reclaimed = HashSet::new();
    let (mut device, mut starting) = loop {
        let devices = list_devices(manager).await?;
        let chosen = choose_for(manager, agent_id, project, wanted, fresh, &devices)?;
        if let Some(device) = chosen
            .as_ref()
            .filter(|device| device.booted || device.busy)
        {
            break (device.clone(), None);
        }
        let cold = chosen.as_ref().is_none_or(|device| !device.warm);
        let target_udid = chosen.as_ref().map(|device| device.udid.as_str());
        match manager.room(agent_id, &devices, cold, target_udid) {
            Ok(starting) => match chosen {
                Some(device) => break (device, Some(starting)),
                None => {
                    break (
                        create_device(manager, project, &devices).await?,
                        Some(starting),
                    );
                }
            },
            Err(queued @ (Queued::TooLong { .. } | Queued::Blocked { .. })) => {
                return Err(queued_text(&queued));
            }
            Err(
                ref queued @ Queued::Waiting {
                    place: 0,
                    wait: Some(Wait::Full { .. }),
                    ..
                },
            ) => {
                if let Some((idle, was_mine)) =
                    manager.reclaim_candidate(agent_id, target_udid, &devices, &reclaimed)
                {
                    reclaimed.insert(idle.udid.clone());
                    if was_mine {
                        manager.release(agent_id);
                    }
                    if manager
                        .request("shutdown", json!({ "udid": idle.udid }))
                        .await
                        .is_ok()
                    {
                        manager.forget_booted(&idle.udid);
                    }
                    continue;
                }
                if near_deadline() {
                    line.keep_place();
                    return Err(queued_text(queued));
                }
                pause(WAIT_STEP).await?;
            }
            Err(queued) if near_deadline() => {
                line.keep_place();
                return Err(queued_text(&queued));
            }
            Err(_) => pause(WAIT_STEP).await?,
        }
    };
    drop(line);
    let already_held = manager
        .attached(agent_id)
        .is_some_and(|current| current.udid == device.udid);
    manager.hold(agent_id, project, &device)?;
    if !device.booted {
        manager.note_booted(&device.udid);
        if let Some(starting) = starting.as_mut() {
            starting.boots(&device.udid);
        }
        let budget = remaining()
            .unwrap_or(Duration::from_secs(180))
            .saturating_sub(BOOT_MARGIN);
        match manager
            .request_within("boot", json!({ "udid": device.udid }), budget)
            .await
        {
            Ok(_) => {}
            Err(error) if error.contains("in time") => {
                return Err(format!(
                    "{} is still booting; call sim attach again in a moment",
                    device.name
                ));
            }
            Err(error) => {
                manager.release(agent_id);
                return Err(error);
            }
        }
    } else if !crate::android::is_phone(&device.udid) {
        manager.note_adopted_headless(&device.udid);
    }
    drop(starting);
    let attach_note = if is_android(&device.udid) {
        let note = manager
            .android()
            .prepare_attach(&device.udid, !already_held)
            .await?;
        if device.serial.is_none() {
            device.serial = manager.android().serial_of(&device.udid);
        }
        note
    } else {
        None
    };
    let screen = manager
        .request("screen", json!({ "udid": device.udid }))
        .await?;
    let side = |name: &str| screen.get(name).and_then(Value::as_f64);
    device.screen = side("width").zip(side("height"));
    manager.set_device(agent_id, &device);
    let _ = manager
        .request("logs", json!({ "udid": device.udid, "limit": 1 }))
        .await;
    for _ in 0..SCREEN_READY_READS {
        if near_deadline() || read_screen(manager, &device).await.is_ok() {
            break;
        }
        pause(SCREEN_READY_STEP).await?;
    }
    manager.emit(
        ATTACHED_EVENT,
        json!({ "agentId": agent_id, "udid": device.udid, "name": device.name }),
    );
    let mut state = settled_state(manager, agent_id, None, Report::Full).await?;
    if let Some(state) = state.as_object_mut() {
        state.insert("shown".to_owned(), SHOWN_ON_DESK.into());
        if let Some(serial) = &device.serial {
            state.insert("serial".to_owned(), serial.clone().into());
        }
        if let Some(note) = attach_note {
            state.insert("note".to_owned(), note.into());
        }
        if is_android(&device.udid) {
            if let Some(warning) = manager.android().low_storage_warning(&device.udid).await {
                state.insert("warning".to_owned(), warning.into());
            }
        }
    }
    Ok(state)
}

/// Takes the agent out of the line for a simulator however its attach ends.
struct InLine<'a> {
    manager: &'a SimulatorManager,
    agent_id: &'a str,
}

impl InLine<'_> {
    /// The agent stays in line, to come back for its turn.
    fn keep_place(self) {
        std::mem::forget(self);
    }
}

impl Drop for InLine<'_> {
    fn drop(&mut self) {
        self.manager.leave_line(self.agent_id);
    }
}

/// The device `sim attach` takes, or none when the project needs one made.
fn choose_for(
    manager: &SimulatorManager,
    agent_id: &str,
    project: &str,
    wanted: Option<&str>,
    fresh: bool,
    devices: &[Device],
) -> Result<Option<Device>, String> {
    let held = manager.held_by_others(agent_id);
    let current = manager
        .attached(agent_id)
        .and_then(|current| devices.iter().find(|device| device.udid == current.udid));
    match (wanted, current) {
        (Some(wanted), _) => {
            let device = choose_device(devices, wanted)?;
            if let Some(claim) = held.get(&device.udid) {
                return Err(in_use(device, claim));
            }
            if !device.warm && !fresh {
                let warm = devices.iter().find(|other| {
                    other.warm
                        && other.name.starts_with("iPhone")
                        && !held.contains_key(&other.udid)
                });
                if let Some(warm) = warm {
                    return Err(format!(
                        "{} was never booted, and a first boot is the heaviest work a simulator does. {} is ready; attach it, or pass fresh: true if you need this model or iOS version",
                        device.name, warm.name
                    ));
                }
            }
            Ok(Some(device.clone()))
        }
        (None, Some(current)) => Ok(Some(current.clone())),
        (None, None) => {
            let (desk, remembered) = (
                manager.desk_device(agent_id),
                manager.project_device(project),
            );
            let chosen = [&desk, &remembered].into_iter().flatten().any(|udid| {
                devices
                    .iter()
                    .any(|device| &device.udid == udid && !held.contains_key(udid))
            });
            let android = !crate::capable();
            if android && !chosen && manager.android().sdk().is_none() {
                return Err(crate::android::NO_SDK.into());
            }
            let candidates: Vec<Device> = devices
                .iter()
                .filter(|device| chosen || is_android(&device.udid) == android)
                .cloned()
                .collect();
            let all_held = manager.all_held_by_others(agent_id);
            let project_name = project_device_name(project);
            let booted = manager.booted_by_sikemux();
            let picked = match pick_device(
                &candidates,
                &all_held,
                desk.as_deref(),
                remembered.as_deref(),
                &project_name,
                &booted,
            ) {
                Pick::Use(device) => Pick::Use(device),
                Pick::Create if all_held.len() > held.len() => pick_device(
                    &candidates,
                    &held,
                    desk.as_deref(),
                    remembered.as_deref(),
                    &project_name,
                    &booted,
                ),
                Pick::Create => Pick::Create,
            };
            match picked {
                Pick::Use(device) => Ok(Some(device.clone())),
                Pick::Create if android => any_android(&candidates, &all_held)
                    .or_else(|_| any_android(&candidates, &held))
                    .map(Some),
                Pick::Create => Ok(None),
            }
        }
    }
}

/// What an agent waiting for a simulator is told.
pub(crate) fn queued_text(queued: &Queued) -> String {
    let reason = |wait: &Option<Wait>, machine: &crate::load::Machine, slots: &[String]| {
        let holders = if slots.is_empty() {
            String::new()
        } else {
            format!(": {}", slots.join(", "))
        };
        match wait {
            Some(Wait::Full { running, limit }) if machine.busy() => format!(
                "{} is busy (load {:.0} on {} cores) and already runs {running} simulator{} (limit {limit}{holders})",
                this_computer(),
                machine.load.unwrap_or_default(),
                machine.cores,
                if *running == 1 { "" } else { "s" },
            ),
            Some(Wait::Full { running, limit }) => format!(
                "{} runs {running} simulator{}, as many as its cores and memory take now (limit {limit}{holders})",
                this_computer(),
                if *running == 1 { "" } else { "s" },
            ),
            Some(Wait::Starting) => {
                format!("another simulator is starting, and a first boot goes alone{holders}")
            }
            None => format!("agents ahead of you start theirs first{holders}"),
        }
    };
    match queued {
        Queued::TooLong {
            wait,
            machine,
            slots,
        } => format!(
            "you waited {} minutes and no simulator freed up: {}. Ask the person which to shut down; never boot one with simctl or Xcode yourself",
            crate::MOST_WAIT.as_secs() / 60,
            reason(wait, machine, slots),
        ),
        Queued::Blocked {
            wait,
            machine,
            slots,
        } => format!(
            "no simulator slot is available: {}. Ask the person to shut down an unused simulator; never boot one with simctl or Xcode yourself",
            reason(wait, machine, slots),
        ),
        Queued::Waiting {
            place,
            wait,
            machine,
            slots,
        } => {
            let line = match *place {
                0 => "you are next in line".to_owned(),
                ahead => format!(
                    "{ahead} agent{} ahead of you",
                    if ahead == 1 { " is" } else { "s are" }
                ),
            };
            format!(
                "waiting for a simulator: {line}, as {}. Call sim attach again within a minute to keep your place; never boot one with simctl or Xcode yourself",
                reason(wait, machine, slots),
            )
        }
    }
}

fn this_computer() -> &'static str {
    if cfg!(target_os = "macos") {
        "this Mac"
    } else {
        "this computer"
    }
}

/// A free Android device for an agent that named none: one already running, else the virtual
/// device on the newest Android.
fn any_android(devices: &[Device], held: &HashMap<String, Claim>) -> Result<Device, String> {
    devices
        .iter()
        .filter(|device| !held.contains_key(&device.udid))
        .max_by(|a, b| {
            (a.booted, os_version(&a.os))
                .partial_cmp(&(b.booted, os_version(&b.os)))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
        .ok_or_else(|| {
            if devices.is_empty() {
                crate::android::NO_DEVICE.to_owned()
            } else {
                "every Android device is in use by another agent; ask the person".to_owned()
            }
        })
}

/// Makes the project its own iPhone, of the newest kind on the newest iOS installed.
async fn create_device(
    manager: &SimulatorManager,
    project: &str,
    devices: &[Device],
) -> Result<Device, String> {
    let base = project_device_name(project);
    let name = (1..)
        .map(|n| {
            if n == 1 {
                base.clone()
            } else {
                format!("{base} {n}")
            }
        })
        .find(|name| devices.iter().all(|device| &device.name != name))
        .unwrap_or(base);
    let udid = sikemux_base::runtime::spawn_blocking(move || {
        let dir = crate::developer_dir().ok_or("the iOS Simulator needs Xcode")?;
        let runtimes = crate::simctl(&dir, &["list", "runtimes", "--json"])
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .ok_or("could not list Xcode's iOS runtimes")?;
        let (kind, runtime) = newest_iphone(&runtimes)
            .ok_or("no iOS runtime is installed; add one in Xcode's Settings, under Components")?;
        crate::simctl(&dir, &["create", &name, &kind, &runtime])
            .filter(|udid| !udid.is_empty())
            .ok_or_else(|| format!("Xcode could not make a simulator named {name}"))
    })
    .await
    .map_err(|error| error.to_string())??;
    list_devices(manager)
        .await?
        .into_iter()
        .find(|device| device.udid == udid)
        .ok_or_else(|| format!("the new simulator {udid} did not appear"))
}

/// The newest iOS runtime installed, and the newest iPhone it runs, which
/// `simctl` lists first, as `simctl create` takes them.
pub(crate) fn newest_iphone(runtimes: &Value) -> Option<(String, String)> {
    let runtime = runtimes["runtimes"]
        .as_array()?
        .iter()
        .filter(|runtime| runtime["isAvailable"].as_bool() == Some(true))
        .filter(|runtime| runtime["platform"].as_str() == Some("iOS"))
        .filter(|runtime| {
            runtime["supportedDeviceTypes"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind["productFamily"] == "iPhone"))
        })
        .max_by_key(|runtime| os_version(runtime["version"].as_str().unwrap_or_default()))?;
    let kind = runtime["supportedDeviceTypes"]
        .as_array()?
        .iter()
        .find(|kind| kind["productFamily"] == "iPhone")?;
    Some((
        kind["identifier"].as_str()?.to_owned(),
        runtime["identifier"].as_str()?.to_owned(),
    ))
}

pub(super) fn attached(manager: &SimulatorManager, agent_id: &str) -> Result<Device, String> {
    manager
        .attached(agent_id)
        .ok_or_else(|| manager.no_attachment_error(agent_id))
}

pub(super) fn near_deadline() -> bool {
    remaining().is_some_and(|left| left < SETTLE_MARGIN)
}
