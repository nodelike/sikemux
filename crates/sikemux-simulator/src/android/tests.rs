use super::*;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

fn write_exec(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().expect("parent dir")).expect("create dir");
    std::fs::write(path, body).expect("write script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn fake_sdk(adb_script: &str) -> (TempDir, Android) {
    let dir = tempfile::tempdir().expect("temp dir");
    write_exec(&dir.path().join("platform-tools/adb"), adb_script);
    write_exec(
        &dir.path().join("build-tools/37.0.0/aapt"),
        "#!/bin/sh\necho \"package: name='com.example.academy' versionCode='1'\"\n",
    );
    let android = Android::with_sdk(dir.path().to_path_buf());
    (dir, android)
}

fn fields(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("json object")
}

#[tokio::test]
async fn timeout_drains_android_session_so_follow_up_calls_are_not_wedged() {
    let log_dir = tempfile::tempdir().unwrap();
    let hang_once = log_dir.path().join("hang-once");
    std::fs::write(&hang_once, "1").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  exec-in) cat >/dev/null ;;
  shell)
    shift
    case "$*" in
      "wm size") echo "Physical size: 1080x2400" ;;
      "wm density") echo "Physical density: 480" ;;
      *"wm size"*"wm density"*)
        echo "Physical size: 1080x2400"
        echo "---"
        echo "Physical density: 480"
        ;;
      *"resolve-activity"*"HOME"*) echo "com.android.launcher/.Launcher" ;;
      *"com.sikemux.device.Main"*)
        echo '{{"type":"ready"}}'
        while IFS= read -r line; do
          id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
          case "$line" in
            *'"type":"text"'*)
              if [ -e '{hang}' ]; then
                rm -f '{hang}'
                sleep 30
              fi
              echo "{{\"id\":$id,\"type\":\"result\"}}"
              ;;
            *'"type":"tree"'*)
              echo "{{\"id\":$id,\"type\":\"result\",\"package\":\"com.example.academy\",\"bounds\":[0,0,1080,2400],\"nodes\":[]}}"
              ;;
            *) echo "{{\"id\":$id,\"type\":\"result\"}}" ;;
          esac
        done
        ;;
    esac
    ;;
esac
"#,
        hang = hang_once.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let timed_out = android
        .request(
            "text",
            fields(json!({ "udid": "adb:pixel", "text": "hello" })),
            Duration::from_millis(120),
        )
        .await
        .unwrap_err();
    assert!(timed_out.contains("in time"), "{timed_out}");

    let started = Instant::now();
    let tree = android
        .request(
            "tree",
            fields(json!({ "udid": "adb:pixel" })),
            Duration::from_secs(3),
        )
        .await
        .expect("next call after timeout must not hang behind wedged session");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "follow-up tree took {:?}",
        started.elapsed()
    );
    assert_eq!(tree["elements"][0]["label"], json!("com.example.academy"));
    android.drain();
}

#[tokio::test]
async fn launch_force_stops_running_app_and_waits_for_fresh_pid() {
    let log_dir = tempfile::tempdir().unwrap();
    let log = log_dir.path().join("adb.log");
    let pid_state = log_dir.path().join("pid-step");
    std::fs::write(&pid_state, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"resolve-activity"*"LAUNCHER"*) echo "com.example.academy/.MainActivity" ;;
      *"pidof"*)
        step=$(cat '{step}')
        step=$((step + 1))
        printf '%s' "$step" > '{step}'
        if [ "$step" -le 2 ]; then
          echo "1001"
        else
          echo "2002"
        fi
        ;;
      *"am start"*) echo "Stopping: com.example.academy" ;;
    esac
    ;;
esac
"#,
        log = log.display(),
        step = pid_state.display(),
    );
    let (_sdk, android) = fake_sdk(&script);
    let launched = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect("launch");
    assert_eq!(launched["pid"], json!(2002));
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(
        ran.contains("am start -S -n 'com.example.academy/.MainActivity'"),
        "launch must pass -S to force-stop and relaunch: {ran}"
    );
}

#[tokio::test]
async fn install_trims_caches_then_uninstalls_only_on_insufficient_storage() {
    let log_dir = tempfile::tempdir().unwrap();
    let log = log_dir.path().join("adb.log");
    let state = log_dir.path().join("storage-mode");
    let df_mode = log_dir.path().join("df-mode");
    let apk = log_dir.path().join("app-debug.apk");
    let apk_file = std::fs::File::create(&apk).unwrap();
    apk_file.set_len(80 * 1024 * 1024).unwrap();
    let apk_path = apk.to_string_lossy().into_owned();
    std::fs::write(&state, "need-uninstall").unwrap();
    std::fs::write(&df_mode, "fits-after-uninstall").unwrap();
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      "df -k /data")
        case "$(cat '{df_mode}')" in
          fits-after-uninstall)
            printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
            printf '/dev/block/dm-5   6082144 5482144    400000  93%% /data/user/0\n'
            ;;
          too-full)
            printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
            printf '/dev/block/dm-5   6082144 5537104    152576  98%% /data/user/0\n'
            ;;
          df-fail)
            exit 1
            ;;
        esac
        ;;
      *"pm list packages -3 -f"*)
        printf '262144 com.example.academy\n'
        printf '104820 com.example.other\n'
        ;;
      "pm trim-caches 1G")
        if [ "$(cat '{state}')" = "trim-fixes" ]; then
          printf 'ok' > '{state}'
        fi
        ;;
      *"pm path"*)
        if [ "$(cat '{state}')" != "not-installed" ]; then
          echo "package:/data/app/com.example.academy/base.apk"
        else
          exit 1
        fi
        ;;
    esac
    ;;
  uninstall)
    printf 'ok' > '{state}'
    echo "Success"
    ;;
  install)
    if [ "$(cat '{state}')" = "ok" ]; then
      echo "Success"
    else
      echo "adb: failed to install app.apk: Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]" >&2
      exit 1
    fi
    ;;
esac
"#,
        log = log.display(),
        state = state.display(),
        df_mode = df_mode.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Case 1: overwrite fails twice even after trim-caches, and /data + existing package fits new APK -> uninstalls & reinstalls cleanly.
    let reinstalled = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": apk_path })),
            Duration::from_secs(10),
        )
        .await
        .expect("reinstall fallback");
    assert_eq!(reinstalled["bundleId"], json!("com.example.academy"));
    assert_eq!(reinstalled["reinstalled"], json!(true));
    assert!(
        reinstalled["note"]
            .as_str()
            .is_some_and(|n| n.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE")
                && n.contains("clearing its app data")),
        "{reinstalled}"
    );

    // Case 1b: /data is too full even after removing existing package -> refuses to uninstall, leaves existing app intact.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&state, "need-uninstall").unwrap();
    std::fs::write(&df_mode, "too-full").unwrap();
    let refused = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": apk_path })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(
        refused.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE")
            && refused.contains("refused to uninstall existing com.example.academy")
            && refused.contains("149 MB free")
            && refused.contains("537 MB free")
            && refused.contains("left intact")
            && refused.contains("sim uninstall <bundleId>"),
        "{refused}"
    );
    assert!(
        !std::fs::read_to_string(&log).unwrap().contains("uninstall"),
        "must not uninstall existing app when new APK will not fit"
    );

    // Case 1c: df -k /data fails -> refuses to uninstall blindly.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&state, "need-uninstall").unwrap();
    std::fs::write(&df_mode, "df-fail").unwrap();
    let unverified = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": apk_path })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(
        unverified.contains("could not be verified") && unverified.contains("left intact"),
        "{unverified}"
    );
    assert!(
        !std::fs::read_to_string(&log).unwrap().contains("uninstall"),
        "must not uninstall existing app when free space cannot be verified"
    );

    // Case 2: trim-caches alone frees enough space -> overwrite succeeds without uninstalling.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&state, "trim-fixes").unwrap();
    std::fs::write(&df_mode, "fits-after-uninstall").unwrap();
    let preserved = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": apk_path })),
            Duration::from_secs(10),
        )
        .await
        .expect("trim-caches suffices");
    assert!(preserved.get("reinstalled").is_none(), "{preserved}");
    let trim_log = std::fs::read_to_string(&log).unwrap();
    assert!(trim_log.contains("pm trim-caches 1G"), "{trim_log}");
    assert!(!trim_log.contains("uninstall"), "{trim_log}");

    // Case 3: app not previously installed -> does not uninstall, returns actionable storage error.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&state, "not-installed").unwrap();
    let full = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": apk_path })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(
        full.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE") && full.contains("/data"),
        "{full}"
    );
    assert!(!std::fs::read_to_string(&log).unwrap().contains("uninstall"));

    // Case 4: explicit sim uninstall calls `adb uninstall <package>`.
    std::fs::write(&log, "").unwrap();
    let removed = android
        .request(
            "uninstall",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.stale" })),
            Duration::from_secs(10),
        )
        .await
        .expect("explicit uninstall");
    assert_eq!(removed["uninstalled"], json!("com.example.stale"));
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("uninstall com.example.stale"),
        "{}",
        std::fs::read_to_string(&log).unwrap()
    );
}

#[test]
fn reinstall_space_check_guards_low_storage_and_reports_free_vs_required() {
    let avd_6gb_low = DataSpace {
        total_kb: 6_082_144,
        used_kb: 5_537_104,
        available_kb: 152_576, // 149 MB free
        used_percent: 98,
    };
    let apk_80mb_kb = 80 * 1024;
    let existing_256mb_kb = 256 * 1024;

    // 149 MB free + 256 MB existing = 405 MB < 537 MB (240 MB unpacked + 297 MB 5% reserve).
    let low_check = ReinstallSpaceCheck::evaluate(avd_6gb_low, apk_80mb_kb, existing_256mb_kb);
    assert!(!low_check.fits());
    assert_eq!(low_check.available_mb(), 149);
    assert_eq!(low_check.projected_free_mb(), 405);
    assert_eq!(low_check.required_mb(), 537);

    let msg = reinstall_refused_storage_error(
        "Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]",
        "com.nodelike.sikemux.mobile.dev",
        Some(avd_6gb_low),
        Some(low_check),
        &[("com.nodelike.sikemux.mobile.dev".into(), existing_256mb_kb)],
    );
    assert!(
        msg.contains("149 MB free")
            && msg.contains("~405 MB after uninstall")
            && msg.contains("80 MB APK")
            && msg.contains("~537 MB free")
            && msg.contains("existing com.nodelike.sikemux.mobile.dev was left intact"),
        "{msg}"
    );

    // 390 MB free + 256 MB existing = 646 MB >= 537 MB -> safe to uninstall and reinstall.
    let avd_6gb_ok = DataSpace {
        available_kb: 400_000,
        ..avd_6gb_low
    };
    assert!(ReinstallSpaceCheck::evaluate(avd_6gb_ok, apk_80mb_kb, existing_256mb_kb).fits());

    // Reserve clamps to 64 MB minimum on tiny 1 GB partitions and 500 MB max on 64 GB phones.
    let tiny_1gb = DataSpace {
        total_kb: 1_048_576,
        used_kb: 900_000,
        available_kb: 100_000,
        used_percent: 86,
    };
    let tiny_check = ReinstallSpaceCheck::evaluate(tiny_1gb, 10 * 1024, 0);
    assert_eq!(tiny_check.required_kb, 30 * 1024 + MIN_INSTALL_RESERVE_KB);

    let phone_64gb = DataSpace {
        total_kb: 64 * 1024 * 1024,
        used_kb: 63 * 1024 * 1024,
        available_kb: 400 * 1024,
        used_percent: 99,
    };
    let phone_check = ReinstallSpaceCheck::evaluate(phone_64gb, 50 * 1024, 0);
    assert_eq!(phone_check.required_kb, 150 * 1024 + MAX_INSTALL_RESERVE_KB);
    assert!(!phone_check.fits());
}

#[tokio::test]
async fn install_verifies_package_presence_and_reinstalls_when_overwrite_drops_package() {
    let log_dir = tempfile::tempdir().unwrap();
    let log = log_dir.path().join("adb.log");
    let mode = log_dir.path().join("mode");
    let checks = log_dir.path().join("checks");
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"pm path"*)
        m=$(cat '{mode}')
        case "$m" in
          settle)
            c=$(cat '{checks}')
            c=$((c + 1))
            printf '%s' "$c" > '{checks}'
            if [ "$c" -ge 3 ]; then
              echo "package:/data/app/com.example.academy/base.apk"
            else
              exit 1
            fi
            ;;
          present) echo "package:/data/app/com.example.academy/base.apk" ;;
          *) exit 1 ;;
        esac
        ;;
      sync) ;;
    esac
    ;;
  uninstall)
    echo "Success"
    ;;
  install)
    m=$(cat '{mode}')
    if [ "$m" = "failure-exit-zero" ]; then
      echo "Performing Streamed Install"
      echo "Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE]"
      exit 0
    fi
    case "$*" in
      *"--no-streaming"*)
        if [ "$m" = "drop-then-recover" ]; then
          printf 'present' > '{mode}'
        fi
        ;;
    esac
    echo "Performing Streamed Install"
    echo "Success"
    ;;
esac
"#,
        log = log.display(),
        mode = mode.display(),
        checks = checks.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Case A: transient PackageManager lag after overwrite install settles without reinstalling.
    std::fs::write(&mode, "settle").unwrap();
    std::fs::write(&checks, "0").unwrap();
    let settled = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-release.apk" })),
            Duration::from_secs(10),
        )
        .await
        .expect("should settle once pm path appears");
    assert_eq!(settled["bundleId"], json!("com.example.academy"));
    assert!(settled.get("reinstalled").is_none(), "{settled}");
    assert!(!std::fs::read_to_string(&log).unwrap().contains("uninstall"));

    // Case B: overwrite install prints Success yet package is missing -> uninstalls leftover state and reinstalls cleanly.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&mode, "drop-then-recover").unwrap();
    let recovered = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-release.apk" })),
            Duration::from_secs(10),
        )
        .await
        .expect("should recover via clean reinstall");
    assert_eq!(recovered["bundleId"], json!("com.example.academy"));
    assert_eq!(recovered["reinstalled"], json!(true));
    assert!(
        recovered["note"]
            .as_str()
            .is_some_and(|n| n.contains("missing from PackageManager")),
        "{recovered}"
    );
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(ran.contains("uninstall com.example.academy"), "{ran}");
    assert!(ran.contains("install --no-streaming -t -g"), "{ran}");

    // Case C: even after clean reinstall, package stays missing -> errors instead of lying with Success.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&mode, "always-missing").unwrap();
    let failed = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-release.apk" })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(failed.contains("still not installed"), "{failed}");

    // Case D: adb install exiting 0 with Failure output is rejected as an error.
    std::fs::write(&mode, "failure-exit-zero").unwrap();
    let bad = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-release.apk" })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(bad.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE"), "{bad}");
}

#[tokio::test]
async fn launch_waits_for_post_install_activity_resolution_and_distinguishes_missing_package() {
    let log_dir = tempfile::tempdir().unwrap();
    let mode = log_dir.path().join("mode");
    let tries = log_dir.path().join("tries");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"resolve-activity"*"LAUNCHER"*)
        m=$(cat '{mode}')
        if [ "$m" = "delayed" ]; then
          t=$(cat '{tries}')
          t=$((t + 1))
          printf '%s' "$t" > '{tries}'
          if [ "$t" -ge 3 ]; then
            echo "com.example.academy/.MainActivity"
          else
            echo "No activity found"
          fi
        else
          echo "No activity found"
        fi
        ;;
      *"pm path"*)
        m=$(cat '{mode}')
        if [ "$m" = "not-installed" ]; then
          exit 1
        else
          echo "package:/data/app/com.example.academy/base.apk"
        fi
        ;;
      *"pidof"*) echo "3030" ;;
      *"am start"*) echo "Starting: Intent" ;;
    esac
    ;;
esac
"#,
        mode = mode.display(),
        tries = tries.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Case A: installed package whose launcher activity finishes indexing after a brief delay.
    std::fs::write(&mode, "delayed").unwrap();
    std::fs::write(&tries, "0").unwrap();
    let launched = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect("launch should retry when package is installed");
    assert_eq!(launched["pid"], json!(3030));

    // Case B: missing package fails fast with not-installed message.
    std::fs::write(&mode, "not-installed").unwrap();
    let started = Instant::now();
    let missing = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(missing.contains("is not installed"), "{missing}");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "missing package should fail fast: {:?}",
        started.elapsed()
    );

    // Case C: installed package with no launcher activity reports that clearly.
    std::fs::write(&mode, "no-launcher").unwrap();
    let no_launcher = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(
        no_launcher.contains("has no launcher activity"),
        "{no_launcher}"
    );
}

#[test]
fn df_parsing_and_low_storage_warning_threshold() {
    let android17 = "Filesystem      1K-blocks    Used Available Use% Mounted on\n\
/dev/block/dm-5   6082144 5537104    152576  98% /data/user/0\n";
    let space = parse_df_k(android17).expect("parse Android 17 df -k");
    assert_eq!(
        space,
        DataSpace {
            total_kb: 6_082_144,
            used_kb: 5_537_104,
            available_kb: 152_576,
            used_percent: 98,
        }
    );
    assert_eq!(space.available_mb(), 149);
    assert_eq!(space.total_mb(), 5939);

    let wrapped = "Filesystem           1K-blocks      Used Available Use% Mounted on\n\
/dev/block/platform/soc/1d84000.ufshc/by-name/userdata\n\
                       6082144   5537104    402828  94% /data\n";
    let wrapped_space = parse_df_k(wrapped).expect("parse wrapped df -k");
    assert_eq!(wrapped_space.available_mb(), 393);
    assert_eq!(wrapped_space.used_percent, 94);

    let warning = low_storage_warning_for(space, &[], Some("emulator-5556"))
        .expect("149 MB free should warn");
    assert!(
        warning.contains("149 MB free")
            && warning.contains("98% used")
            && warning.contains("sim uninstall")
            && warning.contains("adb -s emulator-5556 shell pm trim-caches 1G")
            && warning.contains("disk.dataPartition.size"),
        "{warning}"
    );

    let with_apps = low_storage_warning_for(
        space,
        &[
            ("com.a".into(), 262_144),
            ("com.b".into(), 104_820),
            ("com.c".into(), 98_144),
            ("com.d".into(), 15_360),
        ],
        Some("emulator-5556"),
    )
    .expect("should list top 3 space hogs");
    assert!(
        with_apps.contains("149 MB free")
            && with_apps
                .contains("largest apps: com.a (256 MB), com.b (102 MB), com.c (96 MB), +1 more")
            && with_apps.contains("most space is system/caches")
            && with_apps.contains("sim uninstall <bundleId>")
            && with_apps.contains("adb -s emulator-5556 shell pm trim-caches 1G"),
        "{with_apps}"
    );

    let at_threshold = DataSpace {
        total_kb: 6_082_144,
        used_kb: 5_570_144,
        available_kb: LOW_DATA_KB,
        used_percent: 92,
    };
    assert_eq!(low_storage_warning_for(at_threshold, &[], None), None);

    let just_below = DataSpace {
        available_kb: LOW_DATA_KB - 1,
        ..at_threshold
    };
    let below_warning =
        low_storage_warning_for(just_below, &[], None).expect("499 MB free should warn");
    assert!(below_warning.contains("499 MB free"), "{below_warning}");
    assert_eq!(parse_df_k("Filesystem 1K-blocks Used Available"), None);
}

#[tokio::test]
async fn reconnects_stale_reader_on_dead_system_and_empty_system_tree() {
    let dir = tempfile::tempdir().unwrap();
    let starts = dir.path().join("starts");
    let script = format!(
        r#"#!/bin/sh
case "$*" in
  *"get-state"*) echo "device" ;;
  *"wm size"*"wm density"*)
    echo "Physical size: 1080x2400"
    echo "---"
    echo "Physical density: 420"
    ;;
  *"resolve-activity"*"HOME"*)
    echo "com.google.android.apps.nexuslauncher/.NexusLauncherActivity"
    ;;
  *"com.sikemux.device.Main"*)
    count=0
    if [ -f "{starts}" ]; then
      count=$(cat "{starts}")
    fi
    count=$((count + 1))
    echo "$count" > "{starts}"
    echo '{{"type":"ready"}}'
    while IFS= read -r line; do
      id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
      case "$line" in
        *'"type":"screenshot"'*)
          if [ "$count" -eq 1 ]; then
            echo "{{\"id\":$id,\"type\":\"error\",\"message\":\"android.os.DeadSystemException\"}}"
          else
            echo "{{\"id\":$id,\"type\":\"result\",\"jpeg\":\"ZmFrZQ==\",\"width\":411,\"height\":914}}"
          fi
          ;;
        *'"type":"tree"'*)
          if [ "$count" -eq 2 ]; then
            echo "{{\"id\":$id,\"type\":\"result\",\"package\":\"\",\"bounds\":[0,0,1080,2400],\"nodes\":[]}}"
          else
            echo "{{\"id\":$id,\"type\":\"result\",\"package\":\"com.example.academy\",\"bounds\":[0,0,1080,2400],\"nodes\":[{{\"class\":\"android.widget.Button\",\"text\":\"Open PDF\",\"enabled\":true,\"clickable\":true,\"editable\":false,\"password\":false,\"checkable\":false,\"checked\":false,\"selected\":false,\"focused\":false,\"scrollable\":false,\"bounds\":[60,240,600,360]}}],\"display\":{{\"width\":1080,\"height\":2400,\"density\":420,\"rotation\":0}}}}"
          fi
          ;;
        *) echo "{{\"id\":$id,\"type\":\"result\"}}" ;;
      esac
    done
    ;;
esac
"#,
        starts = starts.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Start 1: DeadSystemException on screenshot -> drains & reconnects -> Start 2 succeeds.
    let shot = android
        .request(
            "screenshot",
            json!({ "udid": "adb:pixel", "format": "jpeg", "pointSize": true })
                .as_object()
                .unwrap()
                .clone(),
            Duration::from_secs(5),
        )
        .await
        .expect("screenshot recovers after DeadSystemException");
    assert_eq!(shot["jpeg"], json!("ZmFrZQ=="));

    // Start 2: stale UiAutomation returns empty package ("System", no elements) -> drains &
    // reconnects -> Start 3 returns the live app tree.
    let tree = android
        .request(
            "tree",
            json!({ "udid": "adb:pixel" }).as_object().unwrap().clone(),
            Duration::from_secs(5),
        )
        .await
        .expect("tree recovers after stale System reader");
    assert_eq!(tree["elements"][0]["label"], json!("com.example.academy"));
    assert_eq!(tree["elements"][0]["children"].as_array().unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(&starts).unwrap().trim(), "3");
}

#[test]
fn package_sizes_sort_format_and_enrich_storage_error() {
    let raw = "\
98144 com.example.academy
512 com.example.tiny
0 com.example.unknown
262144 com.nodelike.sikemux.mobile.dev
104820 com.example.app
204800 com.nodelike.sikemux.mobile
15360 com.example.extra
";
    let packages = parse_package_sizes(raw);
    assert_eq!(
        format_package_sizes(&packages),
        "com.nodelike.sikemux.mobile.dev (256 MB), com.nodelike.sikemux.mobile (200 MB), com.example.app (102 MB), com.example.academy (96 MB), com.example.extra (15 MB), +2 more"
    );
    assert_eq!(
        format_package_sizes(&[
            ("com.example.tiny".into(), 512),
            ("com.example.unknown".into(), 0),
        ]),
        "com.example.tiny (<1 MB), com.example.unknown"
    );

    let space = DataSpace {
        total_kb: 6_082_144,
        used_kb: 5_537_104,
        available_kb: 152_576,
        used_percent: 98,
    };
    let error = insufficient_storage_error(
        "Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]",
        Some(space),
        &packages,
    );
    assert!(
        error.contains("149 MB free")
            && error.contains("98% used")
            && error.contains("com.nodelike.sikemux.mobile.dev (256 MB)")
            && error.contains("sim uninstall <bundleId>")
            && error.contains("wipe/recreate the AVD"),
        "{error}"
    );
}

#[tokio::test]
async fn low_storage_warning_and_install_error_use_live_device_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let mode = dir.path().join("mode");
    let pkg_probes = dir.path().join("pkg_probes");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      "df -k /data")
        m=$(cat '{mode}')
        if [ "$m" = "df-fail" ]; then
          exit 1
        elif [ "$m" = "healthy" ]; then
          printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
          printf '/dev/block/dm-5   6082144 3000000   3082144  50%% /data/user/0\n'
          exit 0
        fi
        printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
        printf '/dev/block/dm-5   6082144 5537104    152576  98%% /data/user/0\n'
        ;;
      *"pm list packages -3 -f"*)
        echo probe >> '{pkg_probes}'
        printf '262144 com.nodelike.sikemux.mobile.dev\n'
        printf '104820 com.example.app\n'
        ;;
      "pm trim-caches 1G") ;;
      *"pm path"*) exit 1 ;;
    esac
    ;;
  install)
    echo "adb: failed to install app.apk: Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]" >&2
    exit 1
    ;;
esac
"#,
        mode = mode.display(),
        pkg_probes = pkg_probes.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    std::fs::write(&mode, "healthy").unwrap();
    assert_eq!(android.low_storage_warning("adb:pixel").await, None);
    assert!(
        !pkg_probes.exists(),
        "healthy /data must not run package-size probe"
    );

    std::fs::write(&mode, "low").unwrap();
    let warning = android
        .low_storage_warning("adb:pixel")
        .await
        .expect("should warn when /data has <500 MB free");
    assert!(
        warning.contains("149 MB free")
            && warning.contains("98% used")
            && warning.contains("com.nodelike.sikemux.mobile.dev (256 MB)")
            && warning.contains("com.example.app (102 MB)"),
        "{warning}"
    );

    let err = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-debug.apk" })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(
        err.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE")
            && err.contains("149 MB free")
            && err.contains("com.nodelike.sikemux.mobile.dev (256 MB)")
            && err.contains("com.example.app (102 MB)")
            && err.contains("sim uninstall <bundleId>"),
        "{err}"
    );

    std::fs::write(&mode, "df-fail").unwrap();
    assert_eq!(android.low_storage_warning("adb:pixel").await, None);
}

#[tokio::test]
async fn serial_retries_transient_blips_and_fails_fast_when_unplugged_or_unauthorized() {
    let dir = tempfile::tempdir().unwrap();
    let mode = dir.path().join("mode");
    let tries = dir.path().join("tries");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state)
    m=$(cat '{mode}')
    case "$m" in
      offline-then-ok)
        t=$(cat '{tries}')
        t=$((t + 1))
        printf '%s' "$t" > '{tries}'
        if [ "$t" -lt 3 ]; then
          echo "error: device offline" >&2
          exit 1
        fi
        echo "device"
        ;;
      not-found-then-ok)
        t=$(cat '{tries}')
        t=$((t + 1))
        printf '%s' "$t" > '{tries}'
        if [ "$t" -lt 3 ]; then
          echo "error: device 'emulator-5554' not found" >&2
          exit 1
        fi
        echo "device"
        ;;
      unplugged)
        t=$(cat '{tries}')
        printf '%s' "$((t + 1))" > '{tries}'
        echo "error: device 'pixel' not found" >&2
        exit 1
        ;;
      unauthorized)
        t=$(cat '{tries}')
        printf '%s' "$((t + 1))" > '{tries}'
        echo "error: device unauthorized." >&2
        exit 1
        ;;
    esac
    ;;
  shell) ;;
esac
"#,
        mode = mode.display(),
        tries = tries.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    std::fs::write(&mode, "offline-then-ok").unwrap();
    std::fs::write(&tries, "0").unwrap();
    android
        .request(
            "terminate",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect("terminate should ride out brief offline state");

    std::fs::write(&mode, "not-found-then-ok").unwrap();
    std::fs::write(&tries, "0").unwrap();
    let recovered = android
        .wait_for_serial_ready(
            "emulator-5554".into(),
            true,
            || Some("emulator-5554".into()),
            "Medium_Phone",
        )
        .await
        .expect("running AVD should ride out brief transport reconnect");
    assert_eq!(recovered, "emulator-5554");

    std::fs::write(&mode, "unplugged").unwrap();
    std::fs::write(&tries, "0").unwrap();
    let dead = android
        .wait_for_serial_ready("emulator-5554".into(), true, || None, "Medium_Phone")
        .await
        .unwrap_err();
    assert!(dead.contains("is not running"), "{dead}");
    assert_eq!(std::fs::read_to_string(&tries).unwrap(), "1");

    std::fs::write(&tries, "0").unwrap();
    let unplugged = android
        .request(
            "terminate",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(
        unplugged.contains("is not ready") && unplugged.contains("not found"),
        "{unplugged}"
    );
    assert_eq!(std::fs::read_to_string(&tries).unwrap(), "1");

    std::fs::write(&mode, "unauthorized").unwrap();
    std::fs::write(&tries, "0").unwrap();
    let unauth = android
        .request(
            "terminate",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(unauth.contains("USB debugging"), "{unauth}");
    assert_eq!(std::fs::read_to_string(&tries).unwrap(), "1");
}

#[tokio::test]
async fn logs_reuse_live_stream_without_get_state_and_survive_non_utf8_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let get_state_calls = dir.path().join("get_state_calls");
    let logcat_runs = dir.path().join("logcat_runs");
    std::fs::write(&get_state_calls, "0").unwrap();
    std::fs::write(&logcat_runs, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state)
    c=$(cat '{get_state_calls}')
    printf '%s' "$((c + 1))" > '{get_state_calls}'
    echo "device"
    ;;
  shell)
    shift
    case "$*" in
      *"pidof"*) echo "6484" ;;
    esac
    ;;
  logcat)
    r=$(cat '{logcat_runs}')
    r=$((r + 1))
    printf '%s' "$r" > '{logcat_runs}'
    if [ "$r" -eq 1 ]; then
      printf '11-28 01:28:00.001  6484  6484 I Academy: boot \377 ok\n'
      printf '11-28 01:28:00.002  1000  1001 D System: noise\n'
      printf '11-28 01:28:00.003  6484  6484 I Academy: ready\n'
      sleep 5
    else
      printf '11-28 01:29:00.001  6484  6484 I Academy: restarted\n'
      sleep 5
    fi
    ;;
esac
"#,
        get_state_calls = get_state_calls.display(),
        logcat_runs = logcat_runs.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let first = android
        .request(
            "logs",
            fields(json!({ "udid": "adb:pixel", "limit": 1 })),
            Duration::from_secs(5),
        )
        .await
        .expect("initial logs start");
    let _ = first;
    assert_eq!(std::fs::read_to_string(&get_state_calls).unwrap(), "1");

    let mut app_logs = Value::Null;
    for _ in 0..40 {
        app_logs = android
            .request(
                "logs",
                fields(
                    json!({ "udid": "adb:pixel", "process": "com.example.academy", "limit": 50 }),
                ),
                Duration::from_secs(5),
            )
            .await
            .expect("process logs");
        if app_logs["lines"].as_array().is_some_and(|l| l.len() == 2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        app_logs["lines"].as_array().map(Vec::len),
        Some(2),
        "{app_logs}"
    );
    assert_eq!(app_logs["dropped"], json!(0));
    assert!(app_logs["lines"][0].as_str().unwrap().contains("boot"));
    assert!(app_logs["lines"][1].as_str().unwrap().contains("ready"));
    assert_eq!(
        std::fs::read_to_string(&get_state_calls).unwrap(),
        "1",
        "live logcat should not re-run adb get-state on subsequent calls"
    );
}

#[tokio::test]
async fn display_metrics_refresh_from_tree_and_screenshot_after_density_change() {
    let dir = tempfile::tempdir().unwrap();
    let density = dir.path().join("density");
    let wm_calls = dir.path().join("wm_calls");
    let last_gesture = dir.path().join("last_gesture");
    let last_shot_req = dir.path().join("last_shot_req");
    std::fs::write(&density, "600").unwrap();
    std::fs::write(&wm_calls, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  exec-in) cat >/dev/null ;;
  shell)
    shift
    case "$*" in
      *"wm size"*"wm density"*)
        c=$(cat '{wm_calls}')
        printf '%s' "$((c + 1))" > '{wm_calls}'
        echo "Physical size: 1080x2400"
        echo "---"
        echo "Physical density: 420"
        d=$(cat '{density}')
        if [ "$d" != "420" ]; then
          echo "Override density: $d"
        fi
        ;;
      *"resolve-activity"*"HOME"*) echo "com.android.launcher/.Launcher" ;;
      *"com.sikemux.device.Main"*)
        echo '{{"type":"ready"}}'
        while IFS= read -r line; do
          id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
          d=$(cat '{density}')
          case "$line" in
            *'"type":"tree"'*)
              echo "{{\"id\":$id,\"type\":\"result\",\"package\":\"com.example.academy\",\"bounds\":[0,0,1080,2400],\"nodes\":[],\"display\":{{\"width\":1080,\"height\":2400,\"density\":$d,\"rotation\":0}}}}"
              ;;
            *'"type":"screenshot"'*)
              printf '%s\n' "$line" > '{last_shot_req}'
              echo "{{\"id\":$id,\"type\":\"result\",\"jpeg\":\"AAAA\",\"width\":411,\"height\":914,\"display\":{{\"width\":1080,\"height\":2400,\"density\":$d,\"rotation\":0}}}}"
              ;;
            *'"type":"gesture"'*)
              printf '%s\n' "$line" > '{last_gesture}'
              echo "{{\"id\":$id,\"type\":\"result\"}}"
              ;;
            *) echo "{{\"id\":$id,\"type\":\"result\"}}" ;;
          esac
        done
        ;;
    esac
    ;;
esac
"#,
        density = density.display(),
        wm_calls = wm_calls.display(),
        last_gesture = last_gesture.display(),
        last_shot_req = last_shot_req.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let initial = android
        .request(
            "screen",
            fields(json!({ "udid": "adb:pixel" })),
            Duration::from_secs(5),
        )
        .await
        .expect("initial screen");
    assert_eq!(initial["width"], json!(288.0));
    assert_eq!(initial["height"], json!(640.0));
    assert_eq!(std::fs::read_to_string(&wm_calls).unwrap(), "1");

    // Simulate `wm density reset` (600 -> 420) mid-attachment.
    std::fs::write(&density, "420").unwrap();
    let tree = android
        .request(
            "tree",
            fields(json!({ "udid": "adb:pixel" })),
            Duration::from_secs(5),
        )
        .await
        .expect("tree after density reset");
    let app_width = tree["elements"][0]["frame"]["width"].as_f64().unwrap();
    assert!(
        (app_width - (1080.0 / (420.0 / 160.0))).abs() < 0.01,
        "tree must immediately reflect 420 dpi (~411.4dp), got {app_width}"
    );
    assert_eq!(
        std::fs::read_to_string(&wm_calls).unwrap(),
        "1",
        "tree must refresh display inline without extra wm shell calls"
    );

    android
        .request(
            "tap",
            fields(json!({ "udid": "adb:pixel", "x": 100, "y": 200 })),
            Duration::from_secs(5),
        )
        .await
        .expect("tap");
    let gesture: Value =
        serde_json::from_str(&std::fs::read_to_string(&last_gesture).unwrap()).unwrap();
    let px = gesture["frames"][0]["pointers"][0][0].as_f64().unwrap();
    assert!(
        (px - 262.5).abs() < 0.1,
        "tap x=100dp at 420dpi should map to 262.5px, got {px}"
    );

    let shot = android
        .request(
            "screenshot",
            fields(json!({ "udid": "adb:pixel", "format": "jpeg", "pointSize": true })),
            Duration::from_secs(5),
        )
        .await
        .expect("screenshot");
    assert_eq!(shot["width"], json!(411));
    assert!(shot.get("display").is_none());
    let shot_req: Value =
        serde_json::from_str(&std::fs::read_to_string(&last_shot_req).unwrap()).unwrap();
    assert_eq!(shot_req["pointSize"], json!(true));

    android
        .request(
            "screenshot",
            fields(json!({ "udid": "adb:pixel", "format": "png", "pointSize": false })),
            Duration::from_secs(5),
        )
        .await
        .expect("full resolution screenshot");
    let full_req: Value =
        serde_json::from_str(&std::fs::read_to_string(&last_shot_req).unwrap()).unwrap();
    assert_eq!(full_req["pointSize"], json!(false));
    assert_eq!(full_req["scale"], json!(1.0));
    assert_eq!(full_req["format"], json!("png"));
    android.drain();
}

#[tokio::test]
async fn display_override_parsing_and_phone_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("adb.log");
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"settings get system font_scale"*)
        echo "Physical size: 1080x2400"
        echo "Override size: 720x1600"
        echo "---"
        echo "Physical density: 420"
        echo "Override density: 600"
        echo "---"
        echo "2.0"
        echo "---"
        echo "1"
        ;;
    esac
    ;;
esac
"#,
        log = log.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Physical phone (`adb:`): never mutates user settings, surfaces active overrides instead.
    let phone_note = android
        .prepare_attach("adb:pixel", true)
        .await
        .expect("phone prepare_attach")
        .expect("should report active overrides");
    assert!(
        phone_note.contains("Non-default display overrides active")
            && phone_note.contains("size 720x1600")
            && phone_note.contains("density 600")
            && phone_note.contains("font_scale 2"),
        "{phone_note}"
    );
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(
        !ran.contains("wm size reset"),
        "must not mutate phone: {ran}"
    );
    assert!(
        !ran.contains("wm density reset"),
        "must not mutate phone: {ran}"
    );

    // Emulator reset plan builds one batched reset command for all non-default overrides.
    let parsed = parse_attach_probe(
        "Physical size: 1080x2400\nOverride size: 720x1600\n---\n\
             Physical density: 420\nOverride density: 600\n---\n2.0\n---\n1\n",
    );
    assert_eq!(parsed.boot_completed, Some(true));
    let (commands, changes) = parsed.display.reset_plan();
    assert_eq!(
        commands,
        vec![
            "wm size reset",
            "wm density reset",
            "settings put system font_scale 1.0",
        ]
    );
    assert_eq!(
        changes,
        vec![
            "size 720x1600 -> 1080x2400",
            "density 600 -> 420",
            "font_scale 2 -> 1.0",
        ]
    );

    let clean = parse_attach_probe(
        "Physical size: 1080x2400\n---\nPhysical density: 420\n---\nnull\n---\n1\n",
    );
    assert!(!clean.display.has_overrides());
    assert_eq!(clean.boot_completed, Some(true));
}

#[tokio::test]
async fn install_retries_once_on_transient_device_offline_error() {
    let dir = tempfile::tempdir().unwrap();
    let tries = dir.path().join("tries");
    let mode = dir.path().join("mode");
    std::fs::write(&tries, "0").unwrap();
    std::fs::write(&mode, "offline-once").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state)
    if [ "$(cat '{mode}')" = "unplugged" ]; then
      echo "error: device 'pixel' not found" >&2
      exit 1
    fi
    echo "device"
    ;;
  shell)
    shift
    case "$*" in
      "true") ;;
      *"pm path"*) echo "package:/data/app/com.example.academy/base.apk" ;;
    esac
    ;;
  install)
    t=$(cat '{tries}')
    t=$((t + 1))
    printf '%s' "$t" > '{tries}'
    if [ "$t" -eq 1 ]; then
      echo "adb: error: failed to get feature set: device offline" >&2
      exit 1
    fi
    echo "Success"
    ;;
esac
"#,
        tries = tries.display(),
        mode = mode.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let installed = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-debug.apk" })),
            Duration::from_secs(10),
        )
        .await
        .expect("install should recover from transient device offline");
    assert_eq!(installed["bundleId"], json!("com.example.academy"));
    assert_eq!(std::fs::read_to_string(&tries).unwrap(), "2");

    // Unplugged device still fails fast without spinning.
    std::fs::write(&mode, "unplugged").unwrap();
    let err = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-debug.apk" })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(err.contains("is not ready"), "{err}");
}

#[tokio::test]
async fn runtime_restart_distinguishes_system_server_restart_and_recovers_window_service() {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage");
    let checks = dir.path().join("checks");
    let wm_tries = dir.path().join("wm_tries");
    std::fs::write(&stage, "steady").unwrap();
    std::fs::write(&checks, "0").unwrap();
    std::fs::write(&wm_tries, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  exec-in) cat >/dev/null ;;
  shell)
    shift
    case "$*" in
      *"settings get system font_scale"*)
        echo "Physical size: 1080x2400"
        echo "---"
        echo "Physical density: 420"
        echo "---"
        echo "1.0"
        echo "---"
        echo "1"
        echo "---"
        echo "1001"
        ;;
      *"service check window"*)
        st=$(cat '{stage}')
        c=$(cat '{checks}')
        c=$((c + 1))
        printf '%s' "$c" > '{checks}'
        if [ "$st" = "restarting-once" ]; then
          if [ "$c" -le 2 ]; then
            echo ""
            echo "---"
            echo "Service window: not found"
            echo "---"
            echo "Service activity: not found"
            echo "---"
            printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
            printf '/dev/block/dm-5   6082144 5829144    253000  96%% /data\n'
          else
            echo "2002"
            echo "---"
            echo "Service window: found"
            echo "---"
            echo "Service activity: found"
            echo "---"
            printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
            printf '/dev/block/dm-5   6082144 5829144    253000  96%% /data\n'
          fi
        elif [ "$st" = "stuck-down" ]; then
          echo ""
          echo "---"
          echo "Service window: not found"
          echo "---"
          echo "Service activity: not found"
          echo "---"
          printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
          printf '/dev/block/dm-5   6082144 5829144    253000  96%% /data\n'
        else
          echo "1001"
          echo "---"
          echo "Service window: found"
          echo "---"
          echo "Service activity: found"
          echo "---"
          printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
          printf '/dev/block/dm-5   6082144 3000000   3082144  50%% /data\n'
        fi
        ;;
      *"wm size"*"wm density"*)
        st=$(cat '{stage}')
        if [ "$st" = "stuck-down" ]; then
          echo "cmd: Can't find service: window" >&2
          exit 20
        fi
        t=$(cat '{wm_tries}')
        t=$((t + 1))
        printf '%s' "$t" > '{wm_tries}'
        if [ "$st" = "restarting-once" ] && [ "$t" -eq 1 ]; then
          echo "cmd: Can't find service: window" >&2
          exit 20
        fi
        echo "Physical size: 1080x2400"
        echo "---"
        echo "Physical density: 420"
        ;;
      *"com.sikemux.device.Main"*)
        echo '{{"type":"ready"}}'
        while IFS= read -r line; do
          id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
          case "$line" in
            *'"type":"key"'*)
              if [ "$(cat '{stage}')" = "restarting-once" ]; then
                exit 1
              fi
              echo "{{\"id\":$id,\"type\":\"result\"}}"
              ;;
            *'"type":"screenshot"'*)
              echo "{{\"id\":$id,\"type\":\"result\",\"jpeg\":\"ZmFrZQ==\",\"width\":411,\"height\":914}}"
              ;;
            *) echo "{{\"id\":$id,\"type\":\"result\"}}" ;;
          esac
        done
        ;;
    esac
    ;;
esac
"#,
        stage = stage.display(),
        checks = checks.display(),
        wm_tries = wm_tries.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    android
        .prepare_attach("adb:pixel", true)
        .await
        .expect("attach records system_server pid");

    // 1. Helper stops mid-button because system_server soft-restarted (low /data: 247 MB free).
    std::fs::write(&stage, "restarting-once").unwrap();
    let err = android
        .request(
            "button",
            fields(json!({ "udid": "adb:pixel", "button": "back" })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(
        err.contains("Android runtime (system_server) restarted") && err.contains("247 MB free"),
        "{err}"
    );

    // 2. Next screenshot hits "cmd: Can't find service: window" on display probe, waits for
    // window service to recover, and succeeds while recording a one-shot runtime warning.
    std::fs::write(&checks, "0").unwrap();
    std::fs::write(&wm_tries, "0").unwrap();
    let shot = android
        .request(
            "screenshot",
            fields(json!({ "udid": "adb:pixel", "format": "jpeg", "pointSize": true })),
            Duration::from_secs(5),
        )
        .await
        .expect("screenshot recovers once window service returns");
    assert_eq!(shot["jpeg"], json!("ZmFrZQ=="));
    let warning = android
        .take_runtime_warning("adb:pixel")
        .expect("runtime restart warning queued for next state read");
    assert!(
        warning.contains("Android runtime (system_server) restarted")
            && warning.contains("247 MB free"),
        "{warning}"
    );
    assert_eq!(android.take_runtime_warning("adb:pixel"), None);

    // 3. If window service stays gone past the wait budget, return a clear restarting error.
    android.reset_session_caches("pixel");
    std::fs::write(&stage, "stuck-down").unwrap();
    let still_down = android
        .request(
            "screenshot",
            fields(json!({ "udid": "adb:pixel", "format": "jpeg", "pointSize": true })),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(
        still_down.contains("Android runtime (system_server) is restarting")
            && still_down.contains("window service unavailable"),
        "{still_down}"
    );
    android.drain();
}

#[tokio::test]
async fn transparently_respawns_helper_after_post_launch_lmk_drop() {
    let dir = tempfile::tempdir().unwrap();
    let starts = dir.path().join("starts");
    std::fs::write(&starts, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  exec-in) cat >/dev/null ;;
  shell)
    shift
    case "$*" in
      *"wm size"*"wm density"*)
        echo "Physical size: 1080x2400"
        echo "---"
        echo "Physical density: 420"
        ;;
      *"service check window"*)
        echo "1001"
        echo "---"
        echo "Service window: found"
        echo "---"
        echo "Service activity: found"
        echo "---"
        printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
        printf '/dev/block/dm-5   6082144 5829144    253000  96%% /data\n'
        echo "---"
        echo "Service accessibility: found"
        ;;
      *"resolve-activity"*"HOME"*) echo "com.google.android.apps.nexuslauncher/.NexusLauncherActivity" ;;
      *"com.sikemux.device.Main"*)
        c=$(cat '{starts}')
        c=$((c + 1))
        printf '%s' "$c" > '{starts}'
        # Starts 1 & 2 simulate LMK killing the helper and UiAutomation still unregistering on the
        # immediate retry; Start 3 (after short backoff) connects and answers cleanly.
        if [ "$c" -le 2 ]; then
          exit 1
        fi
        echo '{{"type":"ready"}}'
        while IFS= read -r line; do
          id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
          case "$line" in
            *'"type":"tree"'*)
              echo "{{\"id\":$id,\"type\":\"result\",\"package\":\"com.example.academy\",\"bounds\":[0,0,1080,2400],\"nodes\":[{{\"class\":\"android.widget.Button\",\"text\":\"Continue\",\"enabled\":true,\"clickable\":true,\"editable\":false,\"password\":false,\"checkable\":false,\"checked\":false,\"selected\":false,\"focused\":false,\"scrollable\":false,\"bounds\":[60,240,600,360]}}],\"display\":{{\"width\":1080,\"height\":2400,\"density\":420,\"rotation\":0}}}}"
              ;;
            *) echo "{{\"id\":$id,\"type\":\"result\"}}" ;;
          esac
        done
        ;;
    esac
    ;;
esac
"#,
        starts = starts.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let tree = android
        .request(
            "tree",
            fields(json!({ "udid": "adb:pixel" })),
            Duration::from_secs(5),
        )
        .await
        .expect("tree should transparently respawn helper across LMK/UiAutomation contention");
    assert_eq!(tree["elements"][0]["label"], json!("com.example.academy"));
    assert_eq!(std::fs::read_to_string(&starts).unwrap(), "3");
    android.drain();
}

#[tokio::test]
async fn reports_emulator_exit_instead_of_helper_stopped_when_emulator_dies_mid_call() {
    let dir = tempfile::tempdir().unwrap();
    let starts = dir.path().join("starts");
    std::fs::write(&starts, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  exec-in) cat >/dev/null ;;
  shell)
    shift
    case "$*" in
      *"service check window"*)
        echo "error: device 'emulator-5554' not found" >&2
        exit 1
        ;;
      *"com.sikemux.device.Main"*)
        c=$(cat '{starts}')
        c=$((c + 1))
        printf '%s' "$c" > '{starts}'
        exit 1
        ;;
    esac
    ;;
esac
"#,
        starts = starts.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let error = android
        .device(
            "emulator-5554",
            "gesture",
            Map::new(),
            Duration::from_secs(5),
        )
        .await
        .expect_err("dead emulator must report emulator stop");
    assert!(
        error.contains("emulator-5554 stopped while running `gesture`")
            && error.contains("sim attach"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(&starts).unwrap(),
        "1",
        "must fail fast without retry loops once emulator process is gone"
    );
    android.drain();
}

/// A desktop emulator set to a phone's shape with `wm size` was drawn with its black bars and
/// squashed into that shape, as the size came from the setting and the picture from the panel.
#[test]
fn a_resized_emulator_is_shown_without_its_black_bars() {
    // Black bars, and in the middle a picture whose bytes tell its own rows and columns.
    let streamed = |(width, height): (u32, u32), (left, top): (u32, u32)| grpc::Image {
        width,
        height,
        pixels: (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let inside = x >= left && x < width - left && y >= top && y < height - top;
                if inside {
                    [255, (x - left) as u8, (y - top) as u8]
                } else {
                    [0; 3]
                }
            })
            .collect::<Vec<u8>>()
            .into(),
    };
    let shown = |image: grpc::Image, panel, size| {
        let image = image.without_bars(panel, size);
        let (width, height) = (image.width as usize, image.height as usize);
        assert_eq!(image.pixels.len(), width * height * 3);
        let whole = image
            .pixels
            .chunks(3)
            .enumerate()
            .all(|(at, pixel)| pixel == [255, (at % width) as u8, (at / width) as u8]);
        assert!(whole, "{width}x{height} still holds bars or lost its place");
        (width, height)
    };
    let (desktop, tall) = ((1920., 1080.), (1080., 2430.));
    let bars_beside = streamed((192, 108), (72, 0));
    assert_eq!(shown(bars_beside, desktop, tall), (48, 108));
    let turned = streamed((108, 192), (0, 72));
    assert_eq!(shown(turned, desktop, tall), (108, 48));
    let bars_above = streamed((108, 240), (0, 60));
    assert_eq!(
        shown(bars_above, (1080., 2400.), (1080., 1200.)),
        (108, 120)
    );
    let unchanged = streamed((192, 108), (0, 0));
    assert_eq!(shown(unchanged, desktop, desktop), (192, 108));
    let other_panel = streamed((100, 100), (0, 0));
    assert_eq!(shown(other_panel, desktop, tall), (100, 100));

    // One-pass frame encoding matches `without_bars` without an intermediate pixel buffer.
    let frame = streamed((192, 108), (72, 0)).to_frame(Some((desktop, tall)));
    let cropped = streamed((192, 108), (72, 0)).without_bars(desktop, tall);
    assert_eq!(&frame[..4], &cropped.width.to_le_bytes());
    assert_eq!(&frame[4..8], &cropped.height.to_le_bytes());
    assert_eq!(&frame[8..], cropped.pixels.as_ref());
}

#[test]
fn grpc_crop_and_decode_guard_zero_and_malformed_frames() {
    let encode_varint = |out: &mut Vec<u8>, mut v: u64| {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    };
    let make_msg = |width: u64, height: u64, pixels: &[u8]| -> bytes::Bytes {
        let mut fmt = Vec::new();
        encode_varint(&mut fmt, 3 << 3);
        encode_varint(&mut fmt, width);
        encode_varint(&mut fmt, 4 << 3);
        encode_varint(&mut fmt, height);
        let mut msg = Vec::new();
        encode_varint(&mut msg, (1 << 3) | 2);
        encode_varint(&mut msg, fmt.len() as u64);
        msg.extend_from_slice(&fmt);
        encode_varint(&mut msg, (4 << 3) | 2);
        encode_varint(&mut msg, pixels.len() as u64);
        msg.extend_from_slice(pixels);
        msg.into()
    };

    // Zero-height, zero-width, and overflowing dimensions are rejected cleanly on decode.
    assert!(grpc::image(make_msg(100, 0, &[])).is_none());
    assert!(grpc::image(make_msg(0, 100, &[])).is_none());
    assert!(grpc::image(make_msg(u64::from(u32::MAX), 2, &[])).is_none());
    assert!(grpc::image(make_msg(2, 2, &[0; 11])).is_none());
    assert!(grpc::image(make_msg(2, 2, &[0; 12])).is_some());

    // Zero-dimension, truncated, and non-positive-size frames never panic in `without_bars`.
    let desktop = (1920., 1080.);
    let tall = (1080., 2430.);
    for bad in [
        grpc::Image {
            width: 2,
            height: 0,
            pixels: bytes::Bytes::new(),
        },
        grpc::Image {
            width: 0,
            height: 0,
            pixels: bytes::Bytes::new(),
        },
        grpc::Image {
            width: 192,
            height: 108,
            pixels: bytes::Bytes::from_static(&[0; 12]),
        },
    ] {
        let (w, h, len) = (bad.width, bad.height, bad.pixels.len());
        let out = bad.without_bars(desktop, tall);
        assert_eq!((out.width, out.height, out.pixels.len()), (w, h, len));
    }

    let valid = grpc::Image {
        width: 192,
        height: 108,
        pixels: vec![0u8; 192 * 108 * 3].into(),
    };
    let out = valid.without_bars(desktop, (0., 2430.));
    assert_eq!((out.width, out.height), (192, 108));
}

#[test]
fn forget_clears_cached_panel_across_restarts() {
    let android = Android::isolated();
    android
        .panels
        .locked()
        .insert("emulator-5554".into(), (1920., 1080.));
    android.displays.locked().insert(
        "emulator-5554".into(),
        Display {
            width: 1080.,
            height: 2430.,
            scale: 2.,
        },
    );
    android.forget("emulator-5554");
    assert!(!android.panels.locked().contains_key("emulator-5554"));
    assert!(!android.displays.locked().contains_key("emulator-5554"));
}

#[tokio::test]
async fn launch_surfaces_am_start_error_and_handles_delivered_existing_instance() {
    let log_dir = tempfile::tempdir().unwrap();
    let mode = log_dir.path().join("mode");
    std::fs::write(&mode, "error").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"resolve-activity"*"LAUNCHER"*) echo "com.example.academy/.MainActivity" ;;
      *"pidof"*) echo "4040" ;;
      *"am start"*)
        if [ "$(cat '{mode}')" = "error" ]; then
          echo "Starting: Intent {{ cmp=com.example.academy/.MainActivity }}"
          echo "Error type 3"
          echo "Error: Activity class {{com.example.academy/com.example.academy.MainActivity}} does not exist."
        else
          echo "Starting: Intent {{ cmp=com.example.academy/.MainActivity }}"
          echo "Warning: Activity not started, intent has been delivered to currently running top-most instance."
        fi
        ;;
    esac
    ;;
esac
"#,
        mode = mode.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    let err = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect_err("am start Error: output must fail launch");
    assert!(
        err.contains("Activity class") && err.contains("does not exist"),
        "{err}"
    );

    std::fs::write(&mode, "delivered").unwrap();
    let started = Instant::now();
    let delivered = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect("delivered intent should succeed with running pid");
    assert_eq!(delivered["pid"], json!(4040));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "delivered intent must not wait out PID-change loop: {:?}",
        started.elapsed()
    );

    let built_tree = tree(
        &json!({
            "package": "com.example.academy",
            "bounds": [0, 0, 1080, 2400],
            "nodes": [],
        }),
        3.0,
        None,
        None,
    );
    assert_eq!(
        built_tree["elements"][0]["bundleId"],
        json!("com.example.academy")
    );
}

#[tokio::test]
async fn launch_resolves_primary_activity_when_multiple_launcher_icons_exist() {
    let log_dir = tempfile::tempdir().unwrap();
    let log = log_dir.path().join("adb.log");
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"resolve-activity"*"LAUNCHER"*)
        echo "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false"
        echo "android/com.android.internal.app.ResolverActivity"
        ;;
      *"query-activities"*"LAUNCHER"*)
        echo "Activity #0:"
        echo "  priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false"
        echo "  com.nodelike.sikemux/com.nodelike.sikemux.QuickDictateAlias"
        echo "Activity #1:"
        echo "  priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false"
        echo "  com.nodelike.sikemux/.app.MainActivity"
        ;;
      *"pidof"*) echo "5050" ;;
      *"am start"*) echo "Starting: Intent {{ cmp=com.nodelike.sikemux/.app.MainActivity }}" ;;
    esac
    ;;
esac
"#,
        log = log.display(),
    );
    let (_sdk, android) = fake_sdk(&script);
    let launched = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.nodelike.sikemux" })),
            Duration::from_secs(5),
        )
        .await
        .expect("multi-launcher package should launch primary MainActivity");
    assert_eq!(launched["pid"], json!(5050));

    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(
        ran.contains("am start -S -n 'com.nodelike.sikemux/.app.MainActivity'"),
        "must launch MainActivity rather than ResolverActivity or QuickDictateAlias: {ran}"
    );
    assert!(
        !ran.contains("ResolverActivity"),
        "must never launch Android's ResolverActivity: {ran}"
    );
}

#[test]
fn install_error_classification_and_readiness_probes() {
    assert!(is_blank_install_error(""));
    assert!(is_blank_install_error(
        "adb: failed to install /tmp/app-debug.apk:"
    ));
    assert!(is_blank_install_error(
        "Performing Streamed Install\nadb: failed to install /tmp/app-debug.apk:   "
    ));
    assert!(!is_blank_install_error(
        "adb: failed to install /tmp/app-debug.apk: Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]"
    ));
    assert!(!is_blank_install_error(
        "adb: failed to install /tmp/app-debug.apk: Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE]"
    ));

    assert_eq!(
        combine_adb_error(
            "adb: failed to install /tmp/app.apk:",
            "Performing Streamed Install\nFailure [INSTALL_FAILED_VERSION_DOWNGRADE]\n"
        ),
        "adb: failed to install /tmp/app.apk: Failure [INSTALL_FAILED_VERSION_DOWNGRADE]"
    );
    assert_eq!(
        combine_adb_error(
            "adb: failed to install /tmp/app.apk:",
            "Performing Streamed Install\n"
        ),
        "adb: failed to install /tmp/app.apk:"
    );

    assert!(is_retryable_install_error(
        "adb: failed to install /tmp/app-debug.apk:"
    ));
    assert!(is_retryable_install_error(
        "cmd: Can't find service: package"
    ));
    assert!(is_retryable_install_error(
        "Error: Could not access the Package Manager. Is the system running?"
    ));
    assert!(!is_retryable_install_error(
        "adb: failed to install /tmp/app-debug.apk: Failure [INSTALL_FAILED_INSUFFICIENT_STORAGE]"
    ));
    assert!(!is_retryable_install_error(
        "adb: failed to install /tmp/app-debug.apk: Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE]"
    ));

    assert!(parse_boot_ready_probe(
        "1\n---\nService package: found\n---\nService activity: found\n---\npackage:/system/framework/framework-res.apk"
    ));
    assert!(!parse_boot_ready_probe(
        "1\n---\nService package: not found\n---\nService activity: found\n---\n"
    ));
    assert!(!parse_boot_ready_probe(
        "1\n---\nService package: found\n---\nService activity: found\n---\ncmd: Can't find service: package"
    ));
    assert!(parse_package_ready_probe(
        "1\n---\nService package: found\n---\nService activity: found\n---\npackage:/system/framework/framework-res.apk"
    ));
    assert!(!parse_package_ready_probe(
        "0\n---\nService package: found\n---\nService activity: found\n---\npackage:/system/framework/framework-res.apk"
    ));
    assert!(!parse_package_ready_probe(
        "1\n---\nService package: not found\n---\nService activity: found\n---\n"
    ));

    let attach_not_ready = parse_attach_probe(
        "Physical size: 1080x2400\n---\nPhysical density: 420\n---\n1.0\n---\n1\n---\n1234\n---\nService package: not found\n---\n",
    );
    assert_eq!(attach_not_ready.package_ready, Some(false));
    let attach_ready = parse_attach_probe(
        "Physical size: 1080x2400\n---\nPhysical density: 420\n---\n1.0\n---\n1\n---\n1234\n---\nService package: found\n---\npackage:/system/framework/framework-res.apk",
    );
    assert_eq!(attach_ready.package_ready, Some(true));

    assert_eq!(
        classify_am_start_output("Starting: Intent { cmp=com.example/.MainActivity }"),
        AmStartOutcome::Started
    );
    assert_eq!(
        classify_am_start_output(
            "Starting: Intent { cmp=com.example/.MainActivity }\nWarning: Activity not started, intent has been delivered to currently running top-most instance."
        ),
        AmStartOutcome::DeliveredToExisting
    );
    assert_eq!(
        classify_am_start_output(
            "Starting: Intent { cmp=com.example/.MainActivity }\nWarning: Activity not started, its current task has been brought to the front."
        ),
        AmStartOutcome::DeliveredToExisting
    );
    assert!(matches!(
        classify_am_start_output(
            "Starting: Intent { cmp=com.example/.MainActivity }\nWarning: Activity not started because the current activity is being kept for the user."
        ),
        AmStartOutcome::Retryable(msg) if msg.contains("kept for the user")
    ));
    assert!(matches!(
        classify_am_start_output("cmd: Can't find service: activity"),
        AmStartOutcome::Retryable(msg) if msg.contains("Can't find service: activity")
    ));
    assert!(matches!(
        classify_am_start_output(
            "Starting: Intent { cmp=com.example/.MainActivity }\nError type 3\nError: Activity class {com.example/.MainActivity} does not exist."
        ),
        AmStartOutcome::Error(msg) if msg.contains("does not exist")
    ));
}

#[tokio::test]
async fn install_retries_blank_install_error_after_package_manager_becomes_ready() {
    let dir = tempfile::tempdir().unwrap();
    let mode = dir.path().join("mode");
    let install_tries = dir.path().join("install-tries");
    let pm_checks = dir.path().join("pm-checks");
    let log = dir.path().join("adb.log");
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      "true") ;;
      *"service check package"*"pm path android"*)
        m=$(cat '{mode}')
        c=$(cat '{pm_checks}')
        c=$((c + 1))
        printf '%s' "$c" > '{pm_checks}'
        if [ "$m" = "pm-stuck" ]; then
          echo "1"
          echo "---"
          echo "Service package: not found"
          echo "---"
          echo "Service activity: not found"
          echo "---"
          echo ""
        elif [ "$m" = "pm-restarting" ] && [ "$c" -le 2 ]; then
          echo "1"
          echo "---"
          echo "Service package: not found"
          echo "---"
          echo "Service activity: found"
          echo "---"
          echo ""
        else
          echo "1"
          echo "---"
          echo "Service package: found"
          echo "---"
          echo "Service activity: found"
          echo "---"
          echo "package:/system/framework/framework-res.apk"
        fi
        ;;
      *"service check window"*)
        echo ""
        echo "---"
        echo "Service window: not found"
        echo "---"
        echo "Service activity: not found"
        echo "---"
        printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
        printf '/dev/block/dm-5   6082144 3000000   3082144  50%% /data\n'
        echo "---"
        echo "Service accessibility: not found"
        echo "---"
        echo "Service package: not found"
        ;;
      *"pm path"*) echo "package:/data/app/com.example.academy/base.apk" ;;
      sync) ;;
    esac
    ;;
  install)
    m=$(cat '{mode}')
    t=$(cat '{install_tries}')
    t=$((t + 1))
    printf '%s' "$t" > '{install_tries}'
    if [ "$m" = "pm-restarting" ] && [ "$t" -eq 1 ]; then
      echo "Performing Streamed Install"
      echo "adb: failed to install /tmp/app-debug.apk:" >&2
      exit 1
    elif [ "$m" = "stream-blank-needs-no-streaming" ]; then
      case "$*" in
        *"--no-streaming"*) echo "Success" ;;
        *)
          echo "Performing Streamed Install"
          echo "adb: failed to install /tmp/app-debug.apk:" >&2
          exit 1
          ;;
      esac
    elif [ "$m" = "pm-stuck" ]; then
      echo "Performing Streamed Install"
      echo "adb: failed to install /tmp/app-debug.apk:" >&2
      exit 1
    else
      echo "Success"
    fi
    ;;
esac
"#,
        log = log.display(),
        mode = mode.display(),
        install_tries = install_tries.display(),
        pm_checks = pm_checks.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Case 1: first install fails with blank reason while PackageManager is starting/restarting ->
    // waits for PackageManager readiness, retries, and succeeds cleanly.
    std::fs::write(&mode, "pm-restarting").unwrap();
    std::fs::write(&install_tries, "0").unwrap();
    std::fs::write(&pm_checks, "0").unwrap();
    let installed = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-debug.apk" })),
            Duration::from_secs(10),
        )
        .await
        .expect("install should wait for PackageManager and succeed on retry");
    assert_eq!(installed["bundleId"], json!("com.example.academy"));
    assert_eq!(std::fs::read_to_string(&install_tries).unwrap(), "2");
    assert!(
        std::fs::read_to_string(&pm_checks)
            .unwrap()
            .parse::<u32>()
            .unwrap()
            >= 3,
        "must poll PackageManager until ready before retrying"
    );

    // Case 2: streamed install keeps failing with blank reason even when PackageManager is up ->
    // falls back to --no-streaming and succeeds.
    std::fs::write(&log, "").unwrap();
    std::fs::write(&mode, "stream-blank-needs-no-streaming").unwrap();
    std::fs::write(&install_tries, "0").unwrap();
    std::fs::write(&pm_checks, "0").unwrap();
    let fallback = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-debug.apk" })),
            Duration::from_secs(10),
        )
        .await
        .expect("install should fall back to --no-streaming after repeated blank streamed failure");
    assert_eq!(fallback["bundleId"], json!("com.example.academy"));
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("install --no-streaming -r -t -g"),
        "{}",
        std::fs::read_to_string(&log).unwrap()
    );

    // Case 3: PackageManager stays down -> surfaces a clear diagnostic instead of a blank error.
    std::fs::write(&mode, "pm-stuck").unwrap();
    std::fs::write(&install_tries, "0").unwrap();
    std::fs::write(&pm_checks, "0").unwrap();
    let err = android
        .request(
            "install",
            fields(json!({ "udid": "adb:pixel", "path": "/tmp/app-debug.apk" })),
            Duration::from_secs(10),
        )
        .await
        .unwrap_err();
    assert!(
        err.contains("PackageManager") && err.contains("starting or restarting"),
        "{err}"
    );
}

#[tokio::test]
async fn prepare_attach_waits_for_package_manager_readiness_after_boot_completed() {
    let dir = tempfile::tempdir().unwrap();
    let attach_calls = dir.path().join("attach-calls");
    let ready_checks = dir.path().join("ready-checks");
    std::fs::write(&attach_calls, "0").unwrap();
    std::fs::write(&ready_checks, "0").unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"settings get system font_scale"*)
        a=$(cat '{attach_calls}')
        a=$((a + 1))
        printf '%s' "$a" > '{attach_calls}'
        echo "Physical size: 1080x2400"
        echo "---"
        echo "Physical density: 420"
        echo "---"
        echo "1.0"
        echo "---"
        echo "1"
        echo "---"
        echo "1001"
        echo "---"
        if [ "$a" -eq 1 ]; then
          echo "Service package: not found"
          echo "---"
          echo ""
        else
          echo "Service package: found"
          echo "---"
          echo "package:/system/framework/framework-res.apk"
        fi
        ;;
      *"service check package"*"pm path android"*)
        c=$(cat '{ready_checks}')
        c=$((c + 1))
        printf '%s' "$c" > '{ready_checks}'
        if [ "$c" -le 2 ]; then
          echo "1"
          echo "---"
          echo "Service package: not found"
          echo "---"
          echo "Service activity: found"
          echo "---"
          echo ""
        else
          echo "1"
          echo "---"
          echo "Service package: found"
          echo "---"
          echo "Service activity: found"
          echo "---"
          echo "package:/system/framework/framework-res.apk"
        fi
        ;;
    esac
    ;;
esac
"#,
        attach_calls = attach_calls.display(),
        ready_checks = ready_checks.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    android
        .prepare_attach("adb:pixel", true)
        .await
        .expect("prepare_attach should wait for PackageManager");
    assert_eq!(std::fs::read_to_string(&attach_calls).unwrap(), "2");
    assert_eq!(std::fs::read_to_string(&ready_checks).unwrap(), "3");
}

#[tokio::test]
async fn launch_captures_stderr_retries_deferred_launch_and_errors_when_no_process_starts() {
    let dir = tempfile::tempdir().unwrap();
    let mode = dir.path().join("mode");
    let starts = dir.path().join("starts");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "-s" ]; then shift 2; fi
case "$1" in
  get-state) echo "device" ;;
  shell)
    shift
    case "$*" in
      *"resolve-activity"*"LAUNCHER"*) echo "com.example.academy/.MainActivity" ;;
      *"service check window"*)
        echo "1001"
        echo "---"
        echo "Service window: found"
        echo "---"
        echo "Service activity: found"
        echo "---"
        printf 'Filesystem      1K-blocks    Used Available Use%% Mounted on\n'
        printf '/dev/block/dm-5   6082144 3000000   3082144  50%% /data\n'
        echo "---"
        echo "Service accessibility: found"
        echo "---"
        echo "Service package: found"
        ;;
      *"am start"*)
        s=$(cat '{starts}')
        s=$((s + 1))
        printf '%s' "$s" > '{starts}'
        m=$(cat '{mode}')
        case "$m" in
          stderr-error)
            echo "Starting: Intent {{ cmp=com.example.academy/.MainActivity }}"
            echo "Error type 3" >&2
            echo "Error: Activity class {{com.example.academy/.MainActivity}} does not exist." >&2
            ;;
          kept-for-user-once)
            echo "Starting: Intent {{ cmp=com.example.academy/.MainActivity }}"
            if [ "$s" -eq 1 ]; then
              echo "Warning: Activity not started because the current activity is being kept for the user." >&2
            fi
            ;;
          silent-drop-once)
            echo "Starting: Intent {{ cmp=com.example.academy/.MainActivity }}"
            ;;
          never-starts)
            echo "Starting: Intent {{ cmp=com.example.academy/.MainActivity }}"
            ;;
        esac
        ;;
      *"pidof"*)
        s=$(cat '{starts}')
        m=$(cat '{mode}')
        case "$m" in
          kept-for-user-once|silent-drop-once)
            if [ "$s" -ge 2 ]; then
              echo "6060"
            fi
            ;;
        esac
        ;;
    esac
    ;;
esac
"#,
        mode = mode.display(),
        starts = starts.display(),
    );
    let (_sdk, android) = fake_sdk(&script);

    // Case 1: am start writes Error to stderr while exiting 0 -> must surface error instead of succeeding.
    std::fs::write(&mode, "stderr-error").unwrap();
    std::fs::write(&starts, "0").unwrap();
    let stderr_err = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect_err("am start stderr Error with exit 0 must fail launch");
    assert!(
        stderr_err.contains("Activity class") && stderr_err.contains("does not exist"),
        "{stderr_err}"
    );

    // Case 2: am start prints START_SWITCHES_CANCELED warning to stderr on attempt 1 -> retries and starts.
    std::fs::write(&mode, "kept-for-user-once").unwrap();
    std::fs::write(&starts, "0").unwrap();
    let retried_warning = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect("launch should retry after kept-for-user warning");
    assert_eq!(retried_warning["pid"], json!(6060));
    assert_eq!(std::fs::read_to_string(&starts).unwrap(), "2");

    // Case 3: am start silently drops attempt 1 (no process starts) -> retries and starts on attempt 2.
    std::fs::write(&mode, "silent-drop-once").unwrap();
    std::fs::write(&starts, "0").unwrap();
    let retried_drop = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect("launch should retry when no process started on attempt 1");
    assert_eq!(retried_drop["pid"], json!(6060));
    assert_eq!(std::fs::read_to_string(&starts).unwrap(), "2");

    // Case 4: am start never starts a process -> returns clear error instead of silent Ok(pid: null).
    std::fs::write(&mode, "never-starts").unwrap();
    std::fs::write(&starts, "0").unwrap();
    let never = android
        .request(
            "launch",
            fields(json!({ "udid": "adb:pixel", "bundleId": "com.example.academy" })),
            Duration::from_secs(5),
        )
        .await
        .expect_err("launch must error when am start never starts a process");
    assert!(
        never.contains("did not start a running process") && never.contains("sim logs"),
        "{never}"
    );
    assert_eq!(std::fs::read_to_string(&starts).unwrap(), "3");
}
