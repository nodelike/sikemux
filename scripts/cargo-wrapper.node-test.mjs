import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import test from "node:test";

const CARGO_WRAPPER = join(import.meta.dirname, "bin/cargo");

test(
  "scripts/bin/cargo caps jobs and runs on low-RAM hosts and parses Linux pressure",
  { skip: process.platform === "win32" },
  () => {
    const script = `
import importlib.machinery, importlib.util, sys
loader = importlib.machinery.SourceFileLoader("cargo_wrapper", sys.argv[1])
spec = importlib.util.spec_from_loader(loader.name, loader)
mod = importlib.util.module_from_spec(spec)
loader.exec_module(mod)

assert not mod.parse_linux_memory_psi("some avg10=0.00 avg60=0.00 avg300=0.00 total=0\\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\\n")
assert mod.parse_linux_memory_psi("some avg10=25.00 avg60=12.00 avg300=5.00 total=100\\nfull avg10=1.00 avg60=0.50 avg300=0.10 total=10\\n")
assert mod.parse_linux_memory_psi("some avg10=15.00 avg60=12.00 avg300=5.00 total=100\\nfull avg10=10.50 avg60=4.00 avg300=1.00 total=10\\n")
assert not mod.parse_linux_memory_psi("")

assert not mod.parse_linux_meminfo_pressure("MemTotal:        8000000 kB\\nMemAvailable:    4000000 kB\\n")
assert mod.parse_linux_meminfo_pressure("MemTotal:        8000000 kB\\nMemAvailable:    1000000 kB\\n")
assert mod.parse_linux_meminfo_pressure("MemTotal:        2000000 kB\\nMemAvailable:     400000 kB\\n")
assert not mod.parse_linux_meminfo_pressure("MemTotal:        0 kB\\n")

gib = 1024 ** 3
assert mod.compute_runs_allowed(0, int(7.34 * gib), 5 * gib, 8, False, None) == 1
assert mod.compute_runs_allowed(1, int(7.34 * gib), 5 * gib, 8, False, None) == 1
assert mod.compute_runs_allowed(0, 8 * gib, 6 * gib, 8, False, None) == 1
assert mod.compute_runs_allowed(0, 16 * gib, 9 * gib, 8, False, None) == 3
assert mod.compute_runs_allowed(0, 32 * gib, 24 * gib, 10, False, None) == 5
assert mod.compute_runs_allowed(1, 16 * gib, 9 * gib, 8, True, None) == 1
assert mod.compute_runs_allowed(0, int(7.34 * gib), 5 * gib, 8, False, 3) == 3

assert mod.admit_gap("check", True) == 5
assert mod.admit_gap("clippy", True) == 5
assert mod.admit_gap("test", True) == 10
assert mod.admit_gap("check", False) == 20
assert mod.admit_gap("test", False) == 20

assert not mod.has_shared_jobserver({})
assert not mod.has_shared_jobserver({"CARGO_MAKEFLAGS": "--jobserver-auth=fifo:/nonexistent-sikemux-fifo"})
assert mod.has_shared_jobserver({"CARGO_MAKEFLAGS": "--jobserver-auth=3,4"})

assert mod.default_build_jobs(8, 1, int(7.34 * gib)) == 1
assert mod.default_build_jobs(8, 1, 8 * gib) == 1
assert mod.default_build_jobs(8, 2, 16 * gib) == 4
assert mod.default_build_jobs(16, 2, 16 * gib) == 5
assert mod.default_build_jobs(12, 2, 32 * gib) == 6
assert mod.default_build_jobs(4, 1, None) == 4

assert mod.default_sccache_uds("darwin", 501, "/var/folders/x") is None
assert mod.default_sccache_uds("linux", 1000, "/run/user/1000") == "/run/user/1000/sccache-1000.sock"
assert mod.default_sccache_uds("linux", 1000, None) == "/tmp/sccache-1000.sock"
assert mod.default_sccache_uds("linux", 1000, "/" + "a" * 85) == "/tmp/sccache-1000.sock"

long_tmpdir = "/home/nodelike/.local/share/com.nodelike.sikemux/temp/agent-1aae33b717124d8983f5603c8ebda2b2"
assert mod.short_linux_tmpdir("darwin", long_tmpdir, True) is None
assert mod.short_linux_tmpdir("linux", None, True) is None
assert mod.short_linux_tmpdir("linux", "/tmp", True) is None
assert mod.short_linux_tmpdir("linux", "/var/tmp/smx-1000/agent-1aae33b717124d8983f5603c8ebda2b2", True) is None
assert mod.short_linux_tmpdir("linux", long_tmpdir, True) == "/var/tmp"
assert mod.short_linux_tmpdir("linux", long_tmpdir, False) == "/tmp"

kache_env = {"RUSTC_WRAPPER": "/opt/homebrew/bin/kache"}
assert mod.configure_cache_env(kache_env, "darwin", 501, None) == "kache"
assert kache_env["KACHE_ADAPTIVE_INCREMENTAL"] == "1"
assert kache_env["KACHE_CACHE_EXECUTABLES"] == "1"
assert kache_env["CARGO_PROFILE_DEV_DEBUG"] == "0"

kache_win_env = {"RUSTC_WRAPPER": "kache"}
assert mod.configure_cache_env(kache_win_env, "win32", None, None) == "kache"
assert kache_win_env["KACHE_ADAPTIVE_INCREMENTAL"] == "1"
assert "KACHE_CACHE_EXECUTABLES" not in kache_win_env
assert kache_win_env["CARGO_PROFILE_DEV_DEBUG"] == "0"

override_env = {
    "RUSTC_WRAPPER": "/usr/local/bin/kache",
    "KACHE_ADAPTIVE_INCREMENTAL": "0",
    "KACHE_CACHE_EXECUTABLES": "0",
    "CARGO_PROFILE_DEV_DEBUG": "line-tables-only",
}
assert mod.configure_cache_env(override_env, "linux", 1000, "/run/user/1000") == "kache"
assert override_env["KACHE_ADAPTIVE_INCREMENTAL"] == "0"
assert override_env["KACHE_CACHE_EXECUTABLES"] == "0"
assert override_env["CARGO_PROFILE_DEV_DEBUG"] == "line-tables-only"

sccache_env = {"RUSTC_WRAPPER": "/usr/bin/sccache"}
assert mod.configure_cache_env(sccache_env, "linux", 1000, "/run/user/1000") == "sccache"
assert sccache_env["CARGO_INCREMENTAL"] == "0"
assert sccache_env["SCCACHE_SERVER_UDS"] == "/run/user/1000/sccache-1000.sock"
assert sccache_env["CARGO_PROFILE_DEV_DEBUG"] == "0"

# Queue slot directory resolution: macOS uses Darwin user temp dir so Seatbelt WorkspaceWrite
# and normal shells share the same private queue without punching write holes in ~/.cache.
assert mod.default_slots_dir(
    platform="darwin",
    env={},
    home="/Users/alex",
    uid=501,
    darwin_tmp="/var/folders/aa/bb/T",
) == "/var/folders/aa/bb/T/sikemux-cargo"
assert mod.default_slots_dir(
    platform="darwin",
    env={"SIKEMUX_CARGO_SLOTS": "/custom/slots"},
    home="/Users/alex",
    uid=501,
    darwin_tmp="/var/folders/aa/bb/T",
) == "/custom/slots"
assert mod.default_slots_dir(
    platform="linux",
    env={},
    home="/home/alex",
    uid=1000,
) == "/home/alex/.cache/sikemux-cargo"
assert mod.default_slots_dir(
    platform="linux",
    env={"XDG_CACHE_HOME": "/home/alex/.xdg-cache"},
    home="/home/alex",
    uid=1000,
) == "/home/alex/.xdg-cache/sikemux-cargo"

# Child-process tree detection works without spawning setuid ps and handles build steps vs tests.
tree_compiling = {10: [(11, "cargo"), (12, "rustc"), (13, "build-script-build")]}
assert not mod._program_started_from_children(10, lambda pid: tree_compiling.get(pid, ()))
tree_testing = {10: [(11, "cargo"), (12, "rustc")], 11: [(14, "sikemux_core-abc123")]}
assert mod._program_started_from_children(10, lambda pid: tree_testing.get(pid, ()))
tree_cycle = {10: [(11, "cargo")], 11: [(10, "cargo")]}
assert not mod._program_started_from_children(10, lambda pid: tree_cycle.get(pid, ()))

# Denied/missing ps fallback returns False cleanly instead of raising PermissionError.
import tempfile, os, stat, subprocess
with tempfile.TemporaryDirectory() as td:
    # Symlinked primary slots dir is rejected and falls back cleanly.
    decoy = os.path.join(td, "decoy")
    os.makedirs(decoy)
    sym_slots = os.path.join(td, "sym-slots")
    os.symlink(decoy, sym_slots)
    resolved = mod.resolve_slots_dir({"SIKEMUX_CARGO_SLOTS": sym_slots})
    assert resolved and resolved != sym_slots and os.path.isdir(resolved)

    # Jobserver FIFO accessibility + sanitization.
    fifo = os.path.join(td, "jobs")
    os.mkfifo(fifo, 0o600)
    assert mod.fifo_accessible(fifo)
    env_ok = {"CARGO_MAKEFLAGS": f"-j --jobserver-auth=fifo:{fifo}"}
    mod.sanitize_jobserver_env(env_ok)
    assert "CARGO_MAKEFLAGS" in env_ok
    assert mod.has_shared_jobserver(env_ok)

    env_bad = {"CARGO_MAKEFLAGS": f"-j --jobserver-auth=fifo:{os.path.join(td, 'missing-fifo')}"}
    mod.sanitize_jobserver_env(env_bad)
    assert "CARGO_MAKEFLAGS" not in env_bad
    assert not mod.has_shared_jobserver(env_bad)

    # Auto-sccache cache writability check.
    ro_dir = os.path.join(td, "ro-cache")
    os.makedirs(ro_dir)
    os.chmod(ro_dir, 0o500)
    try:
        assert not mod.can_use_auto_sccache({"SCCACHE_DIR": ro_dir}, sys.platform)
    finally:
        os.chmod(ro_dir, 0o700)
    rw_dir = os.path.join(td, "rw-cache")
    os.makedirs(rw_dir)
    assert mod.can_use_auto_sccache({"SCCACHE_DIR": rw_dir}, sys.platform)

    # Live child detection on macOS uses libproc (works even with empty PATH / no ps).
    if sys.platform == "darwin":
        sleeper = subprocess.Popen(["/bin/sleep", "5"])
        try:
            old_path = os.environ.get("PATH", "")
            os.environ["PATH"] = ""
            try:
                assert mod.program_started(os.getpid())
            finally:
                os.environ["PATH"] = old_path
        finally:
            sleeper.terminate()
            sleeper.wait()
`;
    const result = spawnSync("python3", ["-c", script, CARGO_WRAPPER], {
      encoding: "utf8",
      env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" },
    });
    assert.equal(result.status, 0, result.stderr || result.stdout);
  },
);

test(
  "scripts/bin/cargo runs test subcommand inside macOS Seatbelt sandbox without ~/.cache writes or ps",
  { skip: process.platform !== "darwin" },
  () => {
    const script = `
import os, stat, subprocess, sys, tempfile

wrapper = sys.argv[1]
home = os.path.expanduser("~")
with tempfile.TemporaryDirectory() as ws:
    fake_cargo_home = os.path.join(ws, "cargo-home")
    fake_bin = os.path.join(fake_cargo_home, "bin")
    os.makedirs(fake_bin)
    fake_cargo = os.path.join(fake_bin, "cargo")
    # Simulate 'cargo test' spawning a test binary and staying alive >1.5s so scripts/bin/cargo
    # exercises BOTH take_slot() and program_started() inside Seatbelt (where /bin/ps is EPERM).
    with open(fake_cargo, "w") as f:
        f.write("""#!/usr/bin/env python3
import os, subprocess, sys, time
assert "CARGO_MAKEFLAGS" not in os.environ, f"denied jobserver fifo leaked: {os.environ.get('CARGO_MAKEFLAGS')}"
child = subprocess.Popen(["/bin/sleep", "1.6"])
child.wait()
print("FAKE_CARGO_SANDBOX_OK", flush=True)
""")
    os.chmod(fake_cargo, 0o755)

    # Place a denied FIFO inside a realpath-denied dir so Seatbelt blocks O_RDWR (matching ~/.config/sikemux/jobs).
    real_ws = os.path.realpath(ws)
    denied_dir = os.path.join(real_ws, "denied-cfg")
    os.makedirs(denied_dir)
    denied_fifo = os.path.join(denied_dir, "jobs")
    os.mkfifo(denied_fifo, 0o600)

    sbpl = f'''(version 1)
(allow default)
(deny file-write*)
(allow file-write* (literal "/dev/null") (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow file-write* (subpath "{real_ws}"))
(allow file-write* (subpath "/tmp"))
(allow file-write* (subpath "/private/tmp"))
(allow file-write* (subpath "/var/folders"))
(allow file-write* (subpath "/private/var/folders"))
(deny file-write* (subpath "{denied_dir}") (literal "{denied_dir}"))
(deny network-outbound)
(deny network-inbound)
(deny network-bind)
(allow network-bind (local tcp "localhost:*"))
(allow network-inbound (local tcp "localhost:*"))
(allow network-bind (local unix-socket))
(allow network-inbound (local unix-socket))
(allow network-outbound (remote unix-socket))
'''

    env = dict(os.environ)
    env["CARGO_HOME"] = fake_cargo_home
    env["CARGO_MAKEFLAGS"] = f"-j --jobserver-auth=fifo:{denied_fifo}"
    env.pop("CI", None)
    env.pop("SIKEMUX_CARGO_SLOTS", None)
    env.pop("RUSTC_WRAPPER", None)

    res = subprocess.run(
        ["/usr/bin/sandbox-exec", "-p", sbpl, "--", wrapper, "test"],
        cwd=ws,
        env=env,
        capture_output=True,
        text=True,
    )
    assert res.returncode == 0, f"wrapper failed under Seatbelt (rc={res.returncode}):\\nSTDOUT:{res.stdout}\\nSTDERR:{res.stderr}"
    assert "FAKE_CARGO_SANDBOX_OK" in res.stdout, f"missing marker:\\nSTDOUT:{res.stdout}\\nSTDERR:{res.stderr}"
`;
    const result = spawnSync("python3", ["-c", script, CARGO_WRAPPER], {
      encoding: "utf8",
      env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" },
    });
    assert.equal(result.status, 0, result.stderr || result.stdout);
  },
);
