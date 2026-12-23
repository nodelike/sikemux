//! What the operating system says of the whole computer: what it is, how busy its cores are,
//! and how full its memory and disks are.

use std::path::Path;

/// What a computer is, read once.
#[derive(Clone, Debug, Default)]
pub struct About {
    /// What its maker calls it, such as "MacBook Pro (14-inch, M5)" or "Hetzner vServer".
    pub model: Option<String>,
    /// Its system and version, such as "macOS 26.1" or "Ubuntu 24.04".
    pub system: String,
    /// Who made the machine as its firmware says, such as "Hetzner" or "DigitalOcean".
    pub vendor: Option<String>,
    /// The Linux distribution's id, such as "ubuntu".
    pub distribution: Option<String>,
    /// Its NVIDIA cards, such as "1× H100 80GB HBM3".
    pub gpu: Option<String>,
    pub cores: u32,
    pub memory_total: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub swap_used: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Disk {
    pub total: u64,
    /// What is no longer free for this user to write.
    pub used: u64,
}

impl Disk {
    pub fn free(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }
}

pub fn about() -> About {
    let mut about = system::about();
    about.cores = std::thread::available_parallelism().map_or(1, |cores| cores.get()) as u32;
    if about.memory_total == 0 {
        about.memory_total = memory().map_or(0, |memory| memory.total);
    }
    about
}

pub fn memory() -> Option<Memory> {
    system::memory()
}

pub fn native_arch() -> &'static str {
    static ARCH: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    ARCH.get_or_init(system::native_arch)
}

pub fn is_laptop() -> bool {
    static LAPTOP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LAPTOP.get_or_init(system::is_laptop)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PsiAvgs {
    pub some_avg10: f32,
    pub full_avg10: Option<f32>,
}

pub fn linux_psi(resource: &str) -> Option<PsiAvgs> {
    system::psi(resource)
}

fn normalize_arch(raw: &str) -> &'static str {
    match raw {
        "arm64" | "aarch64" => "arm64",
        "x86_64" | "amd64" => "x86_64",
        "x86" | "i386" | "i686" => "x86",
        _ => std::env::consts::ARCH,
    }
}

/// Past this many runnable threads per core, the computer is overloaded and agents' heavy work waits.
pub const OVERLOADED_PER_CORE: f64 = 1.5;

/// The one-minute load average: how many threads were running or waiting to run.
#[cfg(unix)]
pub fn load_average() -> Option<f64> {
    let mut loads = [0f64; 3];
    // SAFETY: the buffer holds the one sample asked for.
    let read = unsafe { libc::getloadavg(loads.as_mut_ptr(), 1) };
    (read == 1).then_some(loads[0])
}

#[cfg(not(unix))]
pub fn load_average() -> Option<f64> {
    None
}

/// Whether the load average is past what `cores` take.
pub fn overloaded(load: Option<f64>, cores: usize) -> bool {
    load.is_some_and(|load| load > cores as f64 * OVERLOADED_PER_CORE)
}

/// Whether `/tmp` is held in memory, so what is left there takes memory that builds need.
pub fn tmp_in_memory() -> bool {
    static IN_MEMORY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IN_MEMORY.get_or_init(|| path_in_memory("/tmp"))
}

/// Whether `/var/tmp` exists and is backed by disk rather than an in-memory filesystem.
pub fn var_tmp_on_disk() -> bool {
    static ON_DISK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON_DISK.get_or_init(|| Path::new("/var/tmp").is_dir() && !path_in_memory("/var/tmp"))
}

fn path_in_memory(target: &str) -> bool {
    std::fs::read_to_string("/proc/self/mounts")
        .is_ok_and(|mounts| mount_kind_for(&mounts, target) == Some("tmpfs"))
}

fn mount_kind_for<'a>(mounts: &'a str, target: &str) -> Option<&'a str> {
    let mut best: Option<(usize, &'a str)> = None;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace().skip(1);
        let (Some(place), Some(kind)) = (fields.next(), fields.next()) else {
            continue;
        };
        let matches = place == target
            || place == "/"
            || target
                .strip_prefix(place)
                .is_some_and(|rest| rest.starts_with('/'));
        if matches && best.is_none_or(|(len, _)| place.len() >= len) {
            best = Some((place.len(), kind));
        }
    }
    best.map(|(_, kind)| kind)
}

/// How full the volume `path` is on.
#[cfg(unix)]
// statvfs's fields are of different widths on each system.
#[allow(clippy::unnecessary_cast)]
pub fn disk(path: &Path) -> Option<Disk> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is NUL-terminated and `stats` is a writable statvfs.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs filled it when it answered 0.
    let stats = unsafe { stats.assume_init() };
    let block = stats.f_frsize as u64;
    let total = stats.f_blocks as u64 * block;
    let free = stats.f_bavail as u64 * block;
    Some(Disk {
        total,
        used: total.saturating_sub(free.max(purgeable_free(&path).unwrap_or(0))),
    })
}

/// What Finder counts as free on the volume `path` is on: the free space with what macOS
/// would delete to make room, such as caches and local snapshots, which statvfs leaves out.
#[cfg(target_os = "macos")]
fn purgeable_free(path: &std::ffi::CStr) -> Option<u64> {
    use std::ffi::c_void;
    type Ref = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFURLVolumeAvailableCapacityForImportantUsageKey: Ref;
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: Ref,
            buffer: *const u8,
            length: isize,
            directory: u8,
        ) -> Ref;
        fn CFURLCopyResourcePropertyForKey(
            url: Ref,
            key: Ref,
            value: *mut Ref,
            error: *mut Ref,
        ) -> u8;
        fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> u8;
        fn CFRelease(object: Ref);
    }
    const SINT64: isize = 4;
    let bytes = path.to_bytes();
    // SAFETY: each object created here is released before returning, the key is a constant
    // CoreFoundation owns, and the number is read into an i64, which kCFNumberSInt64Type fills.
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as isize,
            1,
        );
        if url.is_null() {
            return None;
        }
        let mut value: Ref = std::ptr::null();
        let found = CFURLCopyResourcePropertyForKey(
            url,
            kCFURLVolumeAvailableCapacityForImportantUsageKey,
            &mut value,
            std::ptr::null_mut(),
        ) != 0;
        CFRelease(url);
        if !found || value.is_null() {
            return None;
        }
        let mut free: i64 = 0;
        let read = CFNumberGetValue(value, SINT64, (&raw mut free).cast()) != 0;
        CFRelease(value);
        (read && free > 0).then_some(free as u64)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn purgeable_free(_path: &std::ffi::CStr) -> Option<u64> {
    None
}

#[cfg(not(unix))]
pub fn disk(_path: &Path) -> Option<Disk> {
    None
}

/// The share of every core's time spent busy between one look and the next.
#[derive(Default)]
pub struct CpuMeter {
    last: Option<system::Ticks>,
}

impl CpuMeter {
    /// The busy share since the last look, in thousandths; none on the first.
    pub fn look(&mut self) -> Option<u16> {
        let now = system::ticks()?;
        let share = self.last.map(|last| now.busy_share_since(&last));
        self.last = Some(now);
        share.flatten()
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct LinuxHostSignals {
    chassis_type: Option<u32>,
    has_battery: bool,
    has_lid: bool,
    vendor: Option<String>,
    model: Option<String>,
    on_omarchy: bool,
    has_desktop_session: bool,
}

#[cfg(any(target_os = "linux", test))]
fn is_linux_laptop(signals: &LinuxHostSignals) -> bool {
    // SMBIOS server chassis types: Main Server, Rack Mount, Multi-system, Blade, Blade Enclosure.
    if matches!(signals.chassis_type, Some(17 | 23 | 25 | 28 | 29)) {
        return false;
    }
    // SMBIOS portable chassis types: Portable, Laptop, Notebook, Hand Held, Sub Notebook,
    // Tablet, Convertible, Detachable.
    let portable_chassis = matches!(
        signals.chassis_type,
        Some(8 | 9 | 10 | 11 | 14 | 30 | 31 | 32)
    );
    let portable_model = signals.model.as_deref().is_some_and(|model| {
        let lower = model.to_ascii_lowercase();
        lower.contains("book") || lower.contains("laptop") || lower.contains("notebook")
    });
    if portable_chassis || signals.has_battery || signals.has_lid || portable_model {
        return true;
    }
    if is_cloud_or_vm(signals.vendor.as_deref()) || is_cloud_or_vm(signals.model.as_deref()) {
        return false;
    }
    signals.on_omarchy || signals.has_desktop_session
}

#[cfg(any(target_os = "linux", test))]
fn is_cloud_or_vm(text: Option<&str>) -> bool {
    const MARKERS: &[&str] = &[
        "amazon",
        "ec2",
        "hetzner",
        "digitalocean",
        "google compute",
        "oracle",
        "linode",
        "vultr",
        "ovh",
        "scaleway",
        "qemu",
        "kvm",
        "xen",
        "bochs",
        "hyper-v",
        "virtual machine",
        "vmware",
        "virtualbox",
        "proxmox",
        "openstack",
    ];
    text.is_some_and(|text| {
        let lower = text.to_ascii_lowercase();
        MARKERS.iter().any(|marker| lower.contains(marker))
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::{c_char, c_void, CStr};
    use std::mem::size_of;
    use std::sync::LazyLock;

    use super::{non_empty, About, Memory};

    const HOST_CPU_LOAD_INFO: i32 = 3;
    const HOST_VM_INFO64: i32 = 4;
    const UTF8: u32 = 0x0800_0100;

    extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
        fn host_statistics64(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IORegistryEntryFromPath(main_port: u32, path: *const c_char) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const c_void,
            allocator: *const c_void,
            options: u32,
        ) -> *const c_void;
        fn IOObjectRelease(object: u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFGetTypeID(object: *const c_void) -> usize;
        fn CFDataGetTypeID() -> usize;
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFRelease(object: *const c_void);
    }

    static HOST: LazyLock<u32> = LazyLock::new(|| {
        // SAFETY: takes no arguments; the port it gives is kept for the life of the process.
        unsafe { mach_host_self() }
    });

    /// The leading fields of `vm_statistics64`, as many as the kernel is asked for.
    #[repr(C, align(8))]
    #[derive(Default)]
    struct VmStatistics {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        counters: [u64; 9],
        purgeable_count: u32,
        speculative_count: u32,
        compressor_counters: [u64; 4],
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    #[derive(Clone, Copy)]
    pub(super) struct Ticks([u32; 4]);

    impl Ticks {
        pub(super) fn busy_share_since(&self, last: &Ticks) -> Option<u16> {
            let [user, system, idle, nice] = self.0;
            let [last_user, last_system, last_idle, last_nice] = last.0;
            let since = |now: u32, then: u32| u64::from(now.wrapping_sub(then));
            let (user, system, idle, nice) = (
                since(user, last_user),
                since(system, last_system),
                since(idle, last_idle),
                since(nice, last_nice),
            );
            let busy = user + system + nice;
            let total = busy + idle;
            (total > 0).then(|| (busy * 1_000 / total) as u16)
        }
    }

    pub(super) fn ticks() -> Option<Ticks> {
        let mut ticks = [0u32; 4];
        let mut count = 4u32;
        // SAFETY: `ticks` holds the four counters `count` says, which the kernel fills.
        let status = unsafe {
            host_statistics(
                *HOST,
                HOST_CPU_LOAD_INFO,
                ticks.as_mut_ptr().cast(),
                &mut count,
            )
        };
        (status == 0).then_some(Ticks(ticks))
    }

    /// A sysctl value of plain data, which any bit pattern of its size makes.
    fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
        let mut value = std::mem::MaybeUninit::<T>::zeroed();
        let mut size = size_of::<T>();
        // SAFETY: the name is NUL-terminated and `value` has `size` writable bytes.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: the kernel wrote all of it, and callers only ask for plain data.
        (status == 0 && size == size_of::<T>()).then(|| unsafe { value.assume_init() })
    }

    fn sysctl_text(name: &CStr) -> Option<String> {
        let mut buffer = [0u8; 256];
        let mut size = buffer.len();
        // SAFETY: the name is NUL-terminated and `buffer` has `size` writable bytes.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if status != 0 {
            return None;
        }
        let text = CStr::from_bytes_until_nul(buffer.get(..size.min(buffer.len()))?).ok()?;
        non_empty(&text.to_string_lossy())
    }

    pub(super) fn memory() -> Option<Memory> {
        let mut stats = VmStatistics::default();
        let mut count = (size_of::<VmStatistics>() / size_of::<i32>()) as u32;
        // SAFETY: `stats` has room for the `count` ints the kernel is asked to fill.
        let status = unsafe {
            host_statistics64(*HOST, HOST_VM_INFO64, (&raw mut stats).cast(), &mut count)
        };
        if status != 0 {
            return None;
        }
        // SAFETY: sysconf only reads the system's configuration.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0) as u64;
        let app = stats
            .internal_page_count
            .saturating_sub(stats.purgeable_count);
        let pages =
            u64::from(app) + u64::from(stats.wire_count) + u64::from(stats.compressor_page_count);
        let swap = sysctl::<libc::xsw_usage>(c"vm.swapusage");
        Some(Memory {
            total: sysctl::<u64>(c"hw.memsize").unwrap_or(0),
            used: pages * page,
            swap_used: swap.map_or(0, |swap| swap.xsu_used),
        })
    }

    /// What the device tree calls the product, such as "Mac mini (2023)", which only
    /// System Information otherwise knows.
    fn product_name() -> Option<String> {
        // SAFETY: each object made here is released before returning, and the data is only read
        // while it is held.
        unsafe {
            let entry = IORegistryEntryFromPath(0, c"IODeviceTree:/product".as_ptr());
            if entry == 0 {
                return None;
            }
            let key = CFStringCreateWithCString(std::ptr::null(), c"product-name".as_ptr(), UTF8);
            let value = if key.is_null() {
                std::ptr::null()
            } else {
                IORegistryEntryCreateCFProperty(entry, key, std::ptr::null(), 0)
            };
            let mut name = None;
            if !value.is_null() && CFGetTypeID(value) == CFDataGetTypeID() {
                let length = CFDataGetLength(value).max(0) as usize;
                let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(value), length);
                let bytes = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
                name = non_empty(&String::from_utf8_lossy(bytes));
            }
            if !value.is_null() {
                CFRelease(value);
            }
            if !key.is_null() {
                CFRelease(key);
            }
            IOObjectRelease(entry);
            name
        }
    }

    pub(super) fn native_arch() -> &'static str {
        if sysctl::<i32>(c"sysctl.proc_translated") == Some(1)
            || sysctl::<i32>(c"hw.optional.arm64") == Some(1)
        {
            return "arm64";
        }
        super::normalize_arch(std::env::consts::ARCH)
    }

    pub(super) fn psi(_resource: &str) -> Option<super::PsiAvgs> {
        None
    }

    pub(super) fn is_laptop() -> bool {
        product_name()
            .or_else(|| sysctl_text(c"hw.model"))
            .is_some_and(|model| model.to_ascii_lowercase().contains("book"))
    }

    pub(super) fn about() -> About {
        let chip = sysctl_text(c"machdep.cpu.brand_string")
            .map(|chip| chip.trim_start_matches("Apple ").to_owned());
        let model = match (product_name(), chip) {
            (Some(name), Some(chip)) if !name.contains(&chip) => Some(format!("{name}, {chip}")),
            (Some(name), _) => Some(name),
            (None, chip) => sysctl_text(c"hw.model").or(chip),
        };
        let version = sysctl_text(c"kern.osproductversion");
        About {
            model,
            system: version
                .map_or_else(|| "macOS".to_owned(), |version| format!("macOS {version}")),
            vendor: Some("Apple".to_owned()),
            memory_total: sysctl::<u64>(c"hw.memsize").unwrap_or(0),
            ..About::default()
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::collections::BTreeMap;
    use std::fs;

    use super::{non_empty, About, Memory};

    #[derive(Clone, Copy)]
    pub(super) struct Ticks {
        busy: u64,
        total: u64,
    }

    impl Ticks {
        pub(super) fn busy_share_since(&self, last: &Ticks) -> Option<u16> {
            let busy = self.busy.saturating_sub(last.busy);
            let total = self.total.saturating_sub(last.total);
            (total > 0).then(|| (busy.min(total) * 1_000 / total) as u16)
        }
    }

    /// The first line of `/proc/stat`: user, nice, system, idle, iowait, irq, softirq, steal.
    pub(super) fn ticks() -> Option<Ticks> {
        let stat = fs::read_to_string("/proc/stat").ok()?;
        let line = stat.lines().next()?.strip_prefix("cpu ")?;
        let counts: Vec<u64> = line
            .split_whitespace()
            .take(8)
            .filter_map(|count| count.parse().ok())
            .collect();
        let [user, nice, system, idle, iowait, irq, softirq, steal] = counts[..] else {
            return None;
        };
        let busy = user + nice + system + irq + softirq + steal;
        Some(Ticks {
            busy,
            total: busy + idle + iowait,
        })
    }

    pub(super) fn memory() -> Option<Memory> {
        let info = fs::read_to_string("/proc/meminfo").ok()?;
        let field = |name: &str| -> Option<u64> {
            let line = info.lines().find(|line| line.starts_with(name))?;
            let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
            Some(kib * 1024)
        };
        let total = field("MemTotal:")?;
        Some(Memory {
            total,
            used: total.saturating_sub(field("MemAvailable:")?),
            swap_used: field("SwapTotal:")
                .unwrap_or(0)
                .saturating_sub(field("SwapFree:").unwrap_or(0)),
        })
    }

    fn read(path: &str) -> Option<String> {
        non_empty(fs::read_to_string(path).ok()?.trim_end_matches('\0'))
    }

    /// Firmware that was never filled in by the board maker reports these.
    fn is_placeholder(name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        [
            "to be filled",
            "system product name",
            "system manufacturer",
            "default string",
            "not specified",
            "o.e.m.",
        ]
        .iter()
        .any(|junk| name.contains(junk))
    }

    fn os_release_field<'a>(os_release: &'a str, key: &str) -> Option<&'a str> {
        os_release
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .map(|value| value.trim_matches(['"', '\'']))
            .filter(|value| !value.is_empty())
    }

    /// Each NVIDIA card the driver lists, counted by model.
    fn gpus() -> Option<String> {
        let mut models: BTreeMap<String, usize> = BTreeMap::new();
        for card in fs::read_dir("/proc/driver/nvidia/gpus").ok()?.flatten() {
            let Ok(information) = fs::read_to_string(card.path().join("information")) else {
                continue;
            };
            if let Some(model) = information
                .lines()
                .find_map(|line| line.strip_prefix("Model:"))
                .and_then(non_empty)
            {
                *models
                    .entry(model.trim_start_matches("NVIDIA ").to_owned())
                    .or_default() += 1;
            }
        }
        let named: Vec<String> = models
            .into_iter()
            .map(|(model, count)| format!("{count}× {model}"))
            .collect();
        (!named.is_empty()).then(|| named.join(", "))
    }

    pub(super) fn native_arch() -> &'static str {
        let mut info = std::mem::MaybeUninit::<libc::utsname>::zeroed();
        // SAFETY: `info` is a writable utsname buffer.
        if unsafe { libc::uname(info.as_mut_ptr()) } == 0 {
            // SAFETY: uname succeeded and initialized `info`.
            let info = unsafe { info.assume_init() };
            // SAFETY: uname NUL-terminates `info.machine`.
            let raw = unsafe { std::ffi::CStr::from_ptr(info.machine.as_ptr()) };
            if let Ok(text) = raw.to_str() {
                return super::normalize_arch(text);
            }
        }
        super::normalize_arch(std::env::consts::ARCH)
    }

    pub(super) fn psi(resource: &str) -> Option<super::PsiAvgs> {
        let content = fs::read_to_string(format!("/proc/pressure/{resource}")).ok()?;
        let parse_avg10 = |prefix: &str| -> Option<f32> {
            let line = content.lines().find(|line| line.starts_with(prefix))?;
            line.split_whitespace()
                .find_map(|tok| tok.strip_prefix("avg10="))?
                .parse()
                .ok()
        };
        let some_avg10 = parse_avg10("some ")?;
        let full_avg10 = parse_avg10("full ");
        Some(super::PsiAvgs {
            some_avg10,
            full_avg10,
        })
    }

    fn has_system_battery() -> bool {
        let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let kind = fs::read_to_string(path.join("type")).ok();
            if kind.as_deref().map(str::trim) != Some("Battery") {
                continue;
            }
            let scope = fs::read_to_string(path.join("scope")).ok();
            if scope.as_deref().map(str::trim) == Some("Device") {
                continue;
            }
            return true;
        }
        false
    }

    fn has_lid_switch() -> bool {
        fs::read_dir("/proc/acpi/button/lid")
            .ok()
            .is_some_and(|mut entries| entries.next().is_some())
    }

    fn on_omarchy() -> bool {
        std::env::var_os("HOME").is_some_and(|home| {
            let home = std::path::Path::new(&home);
            home.join(".local/state/omarchy").exists() || home.join(".config/omarchy").exists()
        })
    }

    fn has_desktop_session() -> bool {
        let non_empty_env = |name: &str| {
            std::env::var(name)
                .ok()
                .is_some_and(|value| !value.trim().is_empty())
        };
        if non_empty_env("WAYLAND_DISPLAY")
            || non_empty_env("DESKTOP_SESSION")
            || non_empty_env("XDG_CURRENT_DESKTOP")
        {
            return true;
        }
        std::env::var("XDG_SESSION_TYPE")
            .ok()
            .is_some_and(|kind| matches!(kind.trim(), "wayland" | "x11"))
    }

    pub(super) fn is_laptop() -> bool {
        let vendor = read("/sys/class/dmi/id/sys_vendor").filter(|vendor| !is_placeholder(vendor));
        let model = read("/sys/class/dmi/id/product_name")
            .filter(|product| !is_placeholder(product))
            .or_else(|| read("/proc/device-tree/model"));
        let signals = super::LinuxHostSignals {
            chassis_type: read("/sys/class/dmi/id/chassis_type")
                .and_then(|raw| raw.parse::<u32>().ok()),
            has_battery: has_system_battery(),
            has_lid: has_lid_switch(),
            vendor,
            model,
            on_omarchy: on_omarchy(),
            has_desktop_session: has_desktop_session(),
        };
        super::is_linux_laptop(&signals)
    }

    pub(super) fn about() -> About {
        let vendor = read("/sys/class/dmi/id/sys_vendor").filter(|vendor| !is_placeholder(vendor));
        let product =
            read("/sys/class/dmi/id/product_name").filter(|product| !is_placeholder(product));
        let model = match (&vendor, product) {
            (Some(vendor), Some(product)) if !product.starts_with(vendor.as_str()) => {
                Some(format!("{vendor} {product}"))
            }
            (_, Some(product)) => Some(product),
            (_, None) => read("/proc/device-tree/model"),
        };
        let os_release = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let system = match (
            os_release_field(&os_release, "NAME"),
            os_release_field(&os_release, "VERSION_ID"),
        ) {
            (Some(name), Some(version)) => format!("{name} {version}"),
            _ => os_release_field(&os_release, "PRETTY_NAME")
                .unwrap_or("Linux")
                .to_owned(),
        };
        About {
            model,
            system,
            vendor,
            distribution: os_release_field(&os_release, "ID").map(str::to_owned),
            gpu: gpus(),
            ..About::default()
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use super::{About, Memory};

    #[derive(Clone, Copy)]
    pub(super) struct Ticks;

    impl Ticks {
        pub(super) fn busy_share_since(&self, _last: &Ticks) -> Option<u16> {
            None
        }
    }

    pub(super) fn ticks() -> Option<Ticks> {
        None
    }

    pub(super) fn memory() -> Option<Memory> {
        None
    }

    pub(super) fn native_arch() -> &'static str {
        super::normalize_arch(std::env::consts::ARCH)
    }

    pub(super) fn psi(_resource: &str) -> Option<super::PsiAvgs> {
        None
    }

    pub(super) fn is_laptop() -> bool {
        cfg!(target_os = "windows")
    }

    pub(super) fn about() -> About {
        About {
            system: std::env::consts::OS.to_owned(),
            ..About::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_linux_laptop, mount_kind_for, LinuxHostSignals};

    #[test]
    fn mount_kind_picks_most_specific_mount_point() {
        let mounts = "\
/dev/nvme0n1p2 / btrfs rw,relatime 0 0
tmpfs /tmp tmpfs rw,nosuid,nodev 0 0
/dev/nvme0n1p3 /var ext4 rw,relatime 0 0
tmpfs /var/run tmpfs rw,nosuid,nodev 0 0
";
        assert_eq!(mount_kind_for(mounts, "/tmp"), Some("tmpfs"));
        assert_eq!(mount_kind_for(mounts, "/var/tmp"), Some("ext4"));
        assert_eq!(mount_kind_for(mounts, "/var/run"), Some("tmpfs"));
        assert_eq!(mount_kind_for(mounts, "/var2/tmp"), Some("btrfs"));
    }

    #[test]
    fn linux_laptops_classify_as_laptop_even_headless() {
        let asahi_omarchy_macbook = LinuxHostSignals {
            has_battery: true,
            model: Some("Apple MacBook Pro (14-inch, M1 Pro, 2021)".into()),
            on_omarchy: true,
            ..Default::default()
        };
        assert!(is_linux_laptop(&asahi_omarchy_macbook));

        let intel_omarchy_laptop_bogus_desktop_chassis = LinuxHostSignals {
            chassis_type: Some(3),
            has_battery: true,
            has_lid: true,
            vendor: Some("LENOVO".into()),
            model: Some("ThinkPad X1 Carbon".into()),
            on_omarchy: true,
            ..Default::default()
        };
        assert!(is_linux_laptop(&intel_omarchy_laptop_bogus_desktop_chassis));

        let omarchy_desktop = LinuxHostSignals {
            chassis_type: Some(3),
            on_omarchy: true,
            has_desktop_session: true,
            ..Default::default()
        };
        assert!(is_linux_laptop(&omarchy_desktop));
    }

    #[test]
    fn linux_servers_and_cloud_vms_classify_as_server() {
        let rack_server = LinuxHostSignals {
            chassis_type: Some(23),
            vendor: Some("Dell Inc.".into()),
            model: Some("PowerEdge R650".into()),
            ..Default::default()
        };
        assert!(!is_linux_laptop(&rack_server));

        let headless_box = LinuxHostSignals {
            chassis_type: Some(3),
            vendor: Some("Supermicro".into()),
            model: Some("SYS-5019S".into()),
            ..Default::default()
        };
        assert!(!is_linux_laptop(&headless_box));

        let hetzner_vps = LinuxHostSignals {
            vendor: Some("Hetzner".into()),
            model: Some("vServer".into()),
            has_desktop_session: true,
            ..Default::default()
        };
        assert!(!is_linux_laptop(&hetzner_vps));

        let ec2_instance = LinuxHostSignals {
            vendor: Some("Amazon EC2".into()),
            model: Some("c7g.xlarge".into()),
            on_omarchy: true,
            ..Default::default()
        };
        assert!(!is_linux_laptop(&ec2_instance));
    }
}
