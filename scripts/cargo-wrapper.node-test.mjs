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
`;
    const result = spawnSync("python3", ["-c", script, CARGO_WRAPPER], {
      encoding: "utf8",
      env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" },
    });
    assert.equal(result.status, 0, result.stderr || result.stdout);
  },
);
