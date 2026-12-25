use super::*;
use std::fs;

const CLONE: &str = "simee clone golden clone --created-by worldspindle";
const BOOT: &str = "simee boot clone --timeout 2";
const LIST: &str = "simee list --platform android --json";
const STOP: &str = "simee shutdown clone";
const DELETE: &str = "simee delete clone";
const DEVICES: &str = "adb devices -l";
const NAME: &str = "adb -s emulator-5554 emu avd name";
const BOOT_COMPLETED: &str = "adb -s emulator-5554 shell getprop sys.boot_completed";
const CLEAR_LOGS: &str = "adb -s emulator-5554 logcat -c";
const INSTALL: &str = "adb -s emulator-5554 install -r -t test.apk";

const TOOL: &str = r#"#!/bin/sh
set -eu
cd "${0%/*}"
read -r mode < mode
tool=${0##*/}
echo "$tool $*" >> calls
fail() { echo "$1" >&2; exit 1; }
case "$tool $*" in
  "simee clone "*)
    if [ "$mode" = absent ]; then fail "clone failed"; fi
    echo Shutdown > state
    case "$mode" in
      partial|partial_leak) fail "clone failed";;
      cancel_clone)
        touch ready
        while [ ! -f release ]; do sleep 0.01; done;;
    esac;;
  "simee boot "*)
    printf '%s' "${SIMEE_EMU_PORTS-}" > boot_ports
    if [ "$mode" = early ]; then fail "boot failed"; fi
    echo Booted > state
    case "$mode" in
      cancel_boot) touch ready; exec /bin/sleep 5;;
      mid_boot|stuck) fail "boot failed";;
    esac;;
  "simee list --platform android --json")
    if [ -f state ] && [ "$mode" != missing_clone ]; then
      read -r state < state
      printf '[{"name":"clone","state":"%s"}]\n' "$state"
    else
      echo '[{"name":"golden","state":"Shutdown"}]'
    fi;;
  "simee shutdown clone")
    if [ "$mode" = stuck ]; then fail "shutdown failed"; fi
    echo Shutdown > state
    if [ "$mode" = both_fail ]; then fail "shutdown failed"; fi;;
  "simee delete clone")
    case "$mode" in
      partial_leak|install_leak) exit 0;;
      both_fail) fail "delete failed";;
    esac
    rm state;;
  "adb devices -l")
    echo "List of devices attached"
    if [ ! -f state ]; then exit 0; fi
    read -r state < state
    if [ "$state" = Shutdown ]; then exit 0; fi
    case "$mode" in
      retry) echo "emulator-5556 offline";;
      ambiguous|peers) echo "emulator-5556 device";;
    esac
    echo "emulator-5554 device";;
  "adb -s emulator-5556 emu avd name")
    if [ "$mode" = retry ]; then exit 1; fi
    if [ "$mode" = peers ]; then echo clone-two; exit 0; fi
    echo clone;;
  "adb -s emulator-5554 emu avd name")
    case "$mode" in
      cancel_lookup) touch ready; exec /bin/sleep 5;;
      missing) echo golden; exit 0;;
      retry)
        if [ ! -f queried ]; then touch queried; echo golden; exit 0; fi;;
    esac
    printf 'clone\nOK\n';;
  "adb -s emulator-5554 emu kill") echo Shutdown > state; touch killed;;
  "adb -s emulator-5554 shell getprop sys.boot_completed") echo 1;;
  "adb -s emulator-5554 logcat -c")
    case "$mode" in
      clear_failed) fail "clear failed";;
      cancel_clear) touch ready; exec /bin/sleep 5;;
    esac;;
  "adb -s emulator-5554 logcat -d -v threadtime -t 6000")
    case "$mode" in
      dump_failed) fail "dump failed";;
      overflow) exec head -c 8388609 /dev/zero;;
    esac
    printf 'first\nsecond\n';;
  "adb -s emulator-5554 shell settings put global "*) ;;
  "adb -s emulator-5554 install "*)
    case "$mode" in install|install_leak) fail "install failed";; esac;;
  "adb -s emulator-5554 shell am start -S -W -n test.app/.Main")
    echo "Status: ok"
    case "$mode" in
      redirected) echo "Activity: other.app/.Main";;
      on_create*) echo "Activity: com.google.android.permissioncontroller/com.android.permissioncontroller.permission.ui.GrantPermissionsActivity";;
      *) echo "Activity: test.app/.Home";;
    esac;;
  "adb -s emulator-5554 shell uiautomator dump "*)
    if [ -e next_screen ]; then cat screen; mv next_screen screen
    else cat screen; fi;;
  "adb -s emulator-5554 shell dumpsys activity activities")
    owner=test.app
    case "$mode" in other_dialog|on_create_other) owner=other.app;; esac
    record="ActivityRecord{123 u0 com.android.permissioncontroller/.GrantPermissionsActivity t4}"
    case "$mode" in
      on_create*|play_dialog)
        record="ActivityRecord{216553785 u0 com.google.android.permissioncontroller/com.android.permissioncontroller.permission.ui.GrantPermissionsActivity t6}";;
    esac
    if [ "$mode" = opening_dialog ] && [ ! -e checked ]; then
      record="ActivityRecord{789 u0 test.app/.Main t4}"
    fi
    if [ "$mode" = changed_dialog ] && [ -e checked ]; then
      record="ActivityRecord{456 u0 com.android.permissioncontroller/.GrantPermissionsActivity t5}"
    fi
    if [ -e samples ]; then
      n=$(grep -c 'shell dumpsys activity activities' calls)
      sample=$(sed -n "${n}p" samples)
      case "$sample" in
        gap|"") echo "Display #0 (activities from top to bottom):"; exit 0;;
        stall) exec /bin/sleep 30;;
        app) record="ActivityRecord{115833829 u0 test.app/.MainActivity t6}";;
        launcher) record="ActivityRecord{777 u0 com.android.launcher3/.Launcher t2}";;
        dialog) record="ActivityRecord{220265299 u0 com.google.android.permissioncontroller/com.android.permissioncontroller.permission.ui.GrantPermissionsActivity t6}";;
      esac
    fi
    touch checked
    echo "  topResumedActivity=$record"
    echo "  * Hist  #1: $record"
    echo "    launchedFromUid=10216 launchedFromPackage=$owner launchedFromFeature=null userId=0";;
  "adb -s emulator-5554 shell pm path test.app") echo package:/data/app/test.app/base.apk;;
  "adb -s emulator-5554 shell sha256sum '/data/app/test.app/base.apk'")
    read -r hash < hash
    if [ "$mode" = other_apk ]; then hash=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa; fi
    echo "$hash  /data/app/test.app/base.apk";;
  "adb -s emulator-5554 shell cmd package resolve-activity "*) echo test.app/.Main;;
  "adb -s emulator-5554 shell getprop ro.build.version.sdk") echo 36;;
  "adb -s emulator-5554 shell input keyevent "*)
    if [ "$mode" = dead ]; then fail "timed out"; fi;;
  "adb -s emulator-5554 shell input text "*)
    # The first text is slow. Except in `slow`, the keyboard timed out then.
    # In `frozen` it times out for every text.
    case "$mode" in
      stall|late|dead|frozen|slow)
        if [ "$mode" = frozen ] || [ ! -f typed ]; then
          /bin/sleep 2.5; /bin/date +%s > typed; /bin/sleep 0.1
        fi;;
    esac;;
  "adb -s emulator-5554 shell date +%s ; logcat -d -v epoch -s InputMethodManager:W")
    if [ "$mode" = late ]; then /bin/sleep 4; fi
    now=$(/bin/date +%s)
    read -r at < typed
    ime="1958 1958 W InputMethodManager: Timeout waiting for IME to handle input event after 2500 ms: a/.B"
    printf '%s\n--------- beginning of main\n  100.000 %s\n' "$now" "$ime"
    if [ "$mode" != slow ]; then printf '  %s.000 %s\n' "$at" "$ime"; fi;;
  "adb -s emulator-5554 shell dumpsys input_method "*) echo "mInputShown=true";;
  *) fail "unexpected command";;
esac
"#;

struct Fixture {
    dir: tempfile::TempDir,
    cancel: watch::Sender<bool>,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("mode"), format!("{mode}\n")).unwrap();
        fs::write(
            dir.path().join("hash"),
            format!("{}\n", sim_spec::sha256(b"test.apk")),
        )
        .unwrap();
        for tool in ["simee", "adb"] {
            let exe = dir.path().join(tool);
            crate::write_executable(&exe, TOOL);
        }
        Self {
            dir,
            cancel: watch::channel(false).0,
        }
    }

    async fn boot(&self, boot_timeout_ms: u64) -> Result<App> {
        let spec = AndroidApp {
            runner: AndroidRunner::Simee,
            avd: "golden".into(),
            apk: "test.apk".into(),
            package: "test.app".into(),
            boot_timeout_ms,
        };
        let dir = self.dir.path();
        let cancel = self.cancel.subscribe();
        let android = Android::with_adb(dir.join("adb"), cancel.clone());
        App::boot_with_tools(
            &spec,
            Apk {
                path: Path::new(&spec.apk),
                sha256: &sim_spec::sha256(b"test.apk"),
            },
            "clone",
            &dir.join("log"),
            cancel,
            android,
            Some(dir.join("simee")),
        )
        .await
        .map(|(app, _)| app)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("calls"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn sdk_app(&self, child: Child) -> App {
        let port = reserve_port(&[], |_| true).unwrap();
        App {
            android: Android::with_adb(self.dir.path().join("adb"), self.cancel.subscribe()),
            serial: format!("emulator-{}", port.0),
            component: String::new(),
            instance: RefCell::new(Some(Instance::Sdk { child, port })),
            retries: RefCell::default(),
        }
    }

    async fn cancelled_boot(&self) -> Error {
        tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(self.boot(2000), self.cancel_when_ready()).0
        })
        .await
        .unwrap()
        .err()
        .expect("boot should be cancelled")
    }

    async fn cancel_when_ready(&self) {
        let dir = self.dir.path();
        while !dir.join("ready").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        self.cancel.send(true).unwrap();
        fs::write(dir.join("release"), "").unwrap();
    }
}

#[test]
fn simee_ports_defaults_only_when_unset() {
    assert_eq!(simee_ports(None), "5618-5680");
    assert_eq!(simee_ports(Some("5554-5590".into())), "5554-5590");
    assert_eq!(simee_ports(Some(OsString::new())), "");
}

#[tokio::test]
async fn boot_receives_the_simee_port_range() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    app.shutdown().await.unwrap();
    let expected = env::var_os("SIMEE_EMU_PORTS").unwrap_or_else(|| "5618-5680".into());
    assert_eq!(
        fs::read(f.dir.path().join("boot_ports")).unwrap(),
        expected.as_encoded_bytes()
    );
}

#[tokio::test]
async fn failed_or_cancelled_log_clear_stops_and_deletes_the_clone() {
    for mode in ["clear_failed", "cancel_clear"] {
        let f = Fixture::new(mode);
        if mode == "cancel_clear" {
            assert!(matches!(f.cancelled_boot().await, Error::Cancelled));
        } else {
            assert!(matches!(
                f.boot(2000).await,
                Err(Error::Tool("adb logcat -c", _))
            ));
        }
        assert_eq!(
            f.calls(),
            [
                CLONE,
                BOOT,
                DEVICES,
                NAME,
                BOOT_COMPLETED,
                CLEAR_LOGS,
                LIST,
                STOP,
                DEVICES,
                DELETE,
                LIST
            ]
        );
    }
}

#[tokio::test]
async fn type_text_sends_newlines_as_enter_and_never_to_the_shell() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    app.type_text("first line\n\nsecond").await.unwrap();
    let typed: Vec<_> = f.calls()[before..]
        .iter()
        .filter(|c| c.contains(" input "))
        .cloned()
        .collect();
    assert_eq!(
        typed,
        [
            "adb -s emulator-5554 shell input text 'first%sline'",
            "adb -s emulator-5554 shell input keyevent 66",
            "adb -s emulator-5554 shell input keyevent 66",
            "adb -s emulator-5554 shell input text 'second'",
        ]
    );
    app.shutdown().await.unwrap();
}

/// Types `text` and returns whether the keyboard stalled, with the input calls.
async fn typed(mode: &str, text: &str) -> (Result<bool>, Vec<String>) {
    let f = Fixture::new(mode);
    let app = f.boot(2000).await.unwrap();
    let stalled = app.type_text(text).await;
    let calls = (f.calls().iter())
        .filter_map(|c| c.strip_prefix("adb -s emulator-5554 shell input "))
        .map(str::to_owned)
        .collect();
    app.shutdown().await.unwrap();
    (stalled, calls)
}

#[tokio::test]
async fn type_text_types_again_after_a_keyboard_stall() {
    // `late`: reading the log takes longer than the typing did.
    for mode in ["stall", "late"] {
        let (stalled, calls) = typed(mode, "Ada").await;
        assert!(stalled.unwrap(), "{mode}");
        // Three letters and the one the keyboard typed late.
        assert_eq!(calls, ["text 'Ada'", "keyevent 67 67 67 67", "text 'Ada'"]);
    }
}

#[tokio::test]
async fn a_keyboard_that_stays_stalled_is_an_error() {
    // `dead`: deleting fails. `frozen`: typing again stalls too.
    for (mode, inputs) in [("dead", 2), ("frozen", 3)] {
        let (stalled, calls) = typed(mode, "Ada").await;
        assert!(matches!(stalled, Err(Error::KeyboardStalled)), "{mode}");
        assert_eq!(calls.len(), inputs, "{calls:?}");
    }
}

#[tokio::test]
async fn type_text_never_presses_enter_twice_after_a_stall() {
    let (stalled, calls) = typed("stall", "a\nb").await;
    assert!(stalled.unwrap(), "the caller must still check the field");
    assert_eq!(calls, ["text 'a'", "keyevent 66", "text 'b'"]);
}

#[tokio::test]
async fn slow_typing_without_a_keyboard_timeout_is_not_a_stall() {
    let (stalled, calls) = typed("slow", "Ada").await;
    assert!(!stalled.unwrap(), "the only logged timeout is from before");
    assert_eq!(calls, ["text 'Ada'"]);
}

#[test]
fn ime_stalls_needs_the_device_time() {
    let took = Duration::from_secs(3);
    assert!(ime_stalls("", took).is_err());
    assert!(ime_stalls("date: not found\n", took).is_err());
}

#[tokio::test]
async fn logs_return_the_recent_dump_unchanged() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    assert_eq!(app.logs().await.unwrap(), b"first\nsecond\n");
    assert_eq!(
        &f.calls()[before..],
        ["adb -s emulator-5554 logcat -d -v threadtime -t 6000"]
    );
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn logs_reject_failed_or_oversized_dumps() {
    for (mode, expected) in [
        ("dump_failed", AndroidError::Exit(Some(1))),
        ("overflow", AndroidError::Overflow),
    ] {
        let f = Fixture::new(mode);
        let app = f.boot(2000).await.unwrap();
        assert!(
            matches!(app.logs().await, Err(Error::Tool("adb logcat", msg))
            if msg == expected.to_string())
        );
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn teardown_checks_disconnect_before_delete_even_when_cancelled() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    f.cancel.send(true).unwrap();
    assert!(matches!(app.logs().await, Err(Error::Cancelled)));
    app.shutdown().await.unwrap();
    assert_eq!(&f.calls()[before..], [LIST, STOP, DEVICES, DELETE, LIST]);
}

#[tokio::test]
async fn absent_clone_needs_no_cleanup() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    fs::remove_file(f.dir.path().join("state")).unwrap();
    let before = f.calls().len();
    app.shutdown().await.unwrap();
    assert_eq!(&f.calls()[before..], [LIST, DEVICES]);
}

#[tokio::test]
async fn cancellation_after_clone_only_deletes() {
    let f = Fixture::new("cancel_clone");
    assert!(matches!(f.cancelled_boot().await, Error::Cancelled));
    assert_eq!(f.calls(), [CLONE, DELETE, LIST]);
}

#[tokio::test]
async fn cancelled_boot_stops_the_emulator_left_by_the_cli() {
    let f = Fixture::new("cancel_boot");
    assert!(matches!(f.cancelled_boot().await, Error::Cancelled));
    assert_eq!(f.calls(), [CLONE, BOOT, LIST, STOP, LIST, DELETE, LIST]);
}

#[tokio::test]
async fn failed_boot_only_stops_a_running_clone_and_rechecks_state() {
    for (mode, expected) in [
        ("early", vec![CLONE, BOOT, LIST, LIST, DELETE, LIST]),
        (
            "mid_boot",
            vec![CLONE, BOOT, LIST, STOP, LIST, DELETE, LIST],
        ),
    ] {
        let f = Fixture::new(mode);
        assert!(
            matches!(f.boot(2000).await, Err(Error::Tool("simee boot", msg)) if msg.contains("boot failed"))
        );
        assert_eq!(f.calls(), expected);
    }
}

#[tokio::test]
async fn unconfirmed_stop_preserves_both_failures_and_never_deletes() {
    let f = Fixture::new("stuck");
    assert!(
        matches!(f.boot(2000).await, Err(Error::Leaked { boot, cleanup })
        if matches!(*boot, Error::Tool("simee boot", _))
            && cleanup.contains("shutdown failed") && cleanup.contains("could not confirm Shutdown"))
    );
    assert_eq!(f.calls(), [CLONE, BOOT, LIST, STOP, LIST]);
}

#[tokio::test]
async fn shutdown_and_delete_errors_are_both_reported() {
    let f = Fixture::new("both_fail");
    let app = f.boot(2000).await.unwrap();
    assert!(matches!(app.shutdown().await, Err(Error::Tool(_, msg))
        if msg.contains("shutdown failed") && msg.contains("delete failed")));
}

#[tokio::test]
async fn failed_install_stops_verifies_and_deletes_or_quarantines() {
    for mode in ["install", "install_leak"] {
        let f = Fixture::new(mode);
        let err = f.boot(2000).await.err().unwrap();
        if mode == "install" {
            assert!(matches!(err, Error::Tool("adb install", _)));
        } else {
            assert!(matches!(err, Error::Leaked { boot, cleanup }
                if matches!(*boot, Error::Tool("adb install", _)) && cleanup.contains("still listed")));
        }
        let calls = f.calls();
        assert_eq!(
            &calls[calls.len() - 6..],
            [INSTALL, LIST, STOP, DEVICES, DELETE, LIST]
        );
    }
}

#[tokio::test]
async fn failed_clone_deletes_only_a_listed_clone() {
    for mode in ["absent", "partial", "partial_leak"] {
        let f = Fixture::new(mode);
        let err = f.boot(2000).await.err().unwrap();
        if mode == "partial_leak" {
            assert!(matches!(err, Error::Leaked { boot, cleanup }
                if matches!(*boot, Error::Tool("simee clone", _)) && cleanup.contains("still listed")));
        } else {
            assert!(matches!(err, Error::Tool("simee clone", msg) if msg.contains("clone failed")));
        }
        if mode == "absent" {
            assert_eq!(f.calls(), [CLONE, LIST]);
        } else {
            assert_eq!(f.calls(), [CLONE, LIST, DELETE, LIST]);
        }
    }
}

#[tokio::test]
async fn serial_lookup_retries_no_match_and_skips_offline_emulators() {
    let f = Fixture::new("retry");
    let app = f.boot(2000).await.unwrap();
    let other = "adb -s emulator-5556 emu avd name";
    assert_eq!(
        &f.calls()[..11],
        [
            CLONE,
            BOOT,
            DEVICES,
            other,
            NAME,
            DEVICES,
            other,
            NAME,
            BOOT_COMPLETED,
            CLEAR_LOGS,
            "adb -s emulator-5554 shell settings put global window_animation_scale 0"
        ]
    );
    assert_eq!(app.serial, "emulator-5554");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn concurrent_lookups_match_each_clones_exact_name() {
    let f = Fixture::new("peers");
    let dir = f.dir.path();
    fs::write(dir.join("state"), "Booted\n").unwrap();
    let android = Android::with_adb(dir.join("adb"), f.cancel.subscribe());
    let clone = |name: &str| Simee {
        exe: dir.join("simee"),
        name: name.into(),
    };
    let first = clone("clone");
    let second = clone("clone-two");
    let (a, b) = tokio::join!(first.find_serial(&android), second.find_serial(&android));
    assert_eq!(a.unwrap().as_deref(), Some("emulator-5554"));
    assert_eq!(b.unwrap().as_deref(), Some("emulator-5556"));
}

#[tokio::test]
async fn ambiguous_serial_fails_without_retry() {
    let f = Fixture::new("ambiguous");
    assert!(matches!(
        f.boot(2000).await,
        Err(Error::Tool("adb emu avd name", _))
    ));
    assert_eq!(
        f.calls(),
        [
            CLONE,
            BOOT,
            DEVICES,
            "adb -s emulator-5556 emu avd name",
            NAME,
            LIST,
            STOP,
            LIST,
            DELETE,
            LIST
        ]
    );
}

#[tokio::test]
async fn no_matching_serial_at_deadline_is_a_lookup_error() {
    let f = Fixture::new("missing");
    assert!(matches!(
        f.boot(350).await,
        Err(Error::Tool("adb emu avd name", _))
    ));
    assert_eq!(
        f.calls(),
        [
            CLONE,
            "simee boot clone --timeout 1",
            DEVICES,
            NAME,
            LIST,
            STOP,
            LIST,
            DELETE,
            LIST
        ]
    );
}

#[tokio::test]
async fn cancellation_during_name_lookup_stops_the_clone() {
    let f = Fixture::new("cancel_lookup");
    assert!(matches!(f.cancelled_boot().await, Error::Cancelled));
    assert_eq!(
        f.calls(),
        [CLONE, BOOT, DEVICES, NAME, LIST, STOP, LIST, DELETE, LIST]
    );
}

#[tokio::test]
/// An emulator that already exited may have lost its serial to another
/// instance, so teardown runs no ADB command against it. Its port is freed:
/// `free_port` still skips any serial ADB lists, offline ones included.
async fn exited_sdk_frees_its_port_without_touching_the_serial() {
    let _lock = port_tests::PORT_TESTS.lock().await;
    let f = Fixture::new("ok");
    fs::write(f.dir.path().join("state"), "Shutdown\n").unwrap();
    let mut child = tokio::process::Command::new("true").spawn().unwrap();
    child.wait().await.unwrap();
    let app = f.sdk_app(child);
    assert_eq!(reserve_port(&[], |_| true).unwrap().0, 5556);
    let info = app.shutdown().await.unwrap();
    assert_eq!(info["exited_early"], 0);
    assert_eq!(
        f.calls(),
        [DEVICES],
        "inventory only, no call against the serial"
    );
    assert_eq!(reserve_port(&[], |_| true).unwrap().0, 5554);
}

/// Teardown is never cancelled: an SDK emulator that exits cleanly after the
/// run was cancelled must not be reported as still listed (and quarantined).
#[tokio::test]
async fn cancelled_sdk_teardown_still_confirms_disconnect() {
    let _lock = port_tests::PORT_TESTS.lock().await;
    let f = Fixture::new("ok");
    let dir = f.dir.path();
    fs::write(dir.join("state"), "Booted\n").unwrap();
    let emulator = dir.join("emulator");
    crate::write_executable(
        &emulator,
        "#!/bin/sh\nwhile [ ! -f \"${0%/*}/killed\" ]; do sleep 0.01; done\n",
    );
    let child = tokio::process::Command::new(&emulator)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let app = f.sdk_app(child);
    f.cancel.send(true).unwrap();
    let info = tokio::time::timeout(Duration::from_secs(5), app.shutdown())
        .await
        .expect("teardown should not wait out the retry loop")
        .unwrap();
    assert_eq!(info["graceful"], true);
    assert_eq!(f.calls(), ["adb -s emulator-5554 emu kill", DEVICES]);
    let next = reserve_port(&[], |_| true).unwrap();
    assert_eq!(next.0, 5554);
    drop(app);
    assert_eq!(reserve_port(&[], |_| true).unwrap().0, 5556);
}

#[tokio::test]
async fn clear_text_deletes_both_sides_of_the_cursor_in_batches() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    app.clear_text(0).await.unwrap();
    assert_eq!(f.calls().len(), before, "nothing to delete, no key events");
    app.clear_text(150).await.unwrap();
    let keys = |code: &str, n: usize| {
        format!(
            "adb -s emulator-5554 shell input keyevent{}",
            format!(" {code}").repeat(n)
        )
    };
    assert_eq!(
        &f.calls()[before..],
        [
            keys("67", 100),
            keys("67", 50),
            keys("112", 100),
            keys("112", 50)
        ]
    );
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn press_back_sends_the_back_key() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    app.press_back().await.unwrap();
    assert_eq!(
        &f.calls()[before..],
        ["adb -s emulator-5554 shell input keyevent 4"]
    );
    app.shutdown().await.unwrap();
}

#[test]
fn quoted_text_reaches_the_device_shell_as_one_literal_word() {
    for text in [
        "Pa$$w0rd!",
        "it's",
        "'; reboot; '",
        r#"a"b\c`id`$(id)|&;<>*?~"#,
        "''",
    ] {
        // `adb shell` joins its arguments and a POSIX shell parses them.
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("printf %s {}", sh_quote(text))])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), text, "{text}");
    }
}

/// An app whose first `stalls` screen reads hang.
fn stalling_app(dir: &Path, stalls: u32, cancel: watch::Receiver<bool>) -> App {
    let adb = dir.join("adb");
    crate::write_executable(
        &adb,
        &format!(
            r#"#!/bin/sh
echo "$3 $4" >> "$0.calls"
if [ "$4" = dumpsys ]; then
    echo "topResumedActivity=ActivityRecord{{115833829 u0 test.app/.Main t4}}"
    exit 0
fi
[ "$(grep -c uiautomator "$0.calls")" -gt {stalls} ] || exec /bin/sleep 30
echo '<hierarchy><node package="test.app" bounds="[0,0][10,10]" text="Hi"/></hierarchy>'
"#
        ),
    );
    App {
        android: Android::with_adb(adb, cancel),
        serial: "emulator-5554".into(),
        component: "test.app/.Main".into(),
        instance: RefCell::new(None),
        retries: RefCell::default(),
    }
}

#[tokio::test]
async fn a_stalled_screen_read_is_repeated_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let (_tx, cancel) = watch::channel(false);
    let app = stalling_app(dir.path(), 1, cancel);
    let read = app.snapshot().await.unwrap();
    assert_eq!(read.elements[0].text.as_deref(), Some("Hi"));
    assert_eq!(app.read_retries(), ["UIAutomator timed out"]);
}

#[tokio::test]
async fn a_screen_read_that_keeps_stalling_names_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let (_tx, cancel) = watch::channel(false);
    let app = stalling_app(dir.path(), 99, cancel);
    let error = app.snapshot().await.err().unwrap().to_string();
    assert_eq!(error, "read screen: UIAutomator timed out");
    let calls = std::fs::read_to_string(dir.path().join("adb.calls")).unwrap();
    assert_eq!(calls.matches("uiautomator").count(), 3, "{calls}");
}

#[tokio::test]
async fn a_cancelled_screen_read_is_not_repeated() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, cancel) = watch::channel(false);
    let app = stalling_app(dir.path(), 99, cancel);
    let calls = || std::fs::read_to_string(dir.path().join("adb.calls")).unwrap_or_default();
    let stop = async {
        while !calls().contains("uiautomator") {
            sleep(Duration::from_millis(5)).await;
        }
        tx.send(true).unwrap();
    };
    let (read, ()) = tokio::join!(app.snapshot(), stop);
    assert!(matches!(read, Err(Error::Cancelled)));
    assert_eq!(calls().matches("uiautomator").count(), 1);
    assert!(app.read_retries().is_empty());
}

#[tokio::test]
async fn installed_package_cannot_stand_in_for_a_different_apk() {
    let f = Fixture::new("other_apk");
    let error = f.boot(2000).await.err().expect("wrong APK booted");
    assert!(matches!(error, Error::Invalid("installed APK")), "{error}");
    assert!(!f.dir.path().join("state").exists());
}

#[tokio::test]
async fn absent_clone_cannot_hide_a_listed_serial() {
    let f = Fixture::new("missing_clone");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    assert!(app.shutdown().await.is_err());
    assert_eq!(&f.calls()[before..], [LIST, DEVICES]);
}

#[tokio::test]
async fn exited_launcher_cannot_hide_a_listed_serial() {
    let f = Fixture::new("ok");
    let app = f.boot(2000).await.unwrap();
    let before = f.calls().len();
    let mut child = Command::new("true").spawn().unwrap();
    child.wait().await.unwrap();
    assert!(app.stop_sdk(child).await.is_err());
    assert_eq!(&f.calls()[before..], [DEVICES]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn successful_start_cannot_confirm_a_different_foreground_package() {
    for mode in ["ok", "redirected"] {
        let f = Fixture::new(mode);
        let app = f.boot(2000).await.unwrap();
        let result = app.launch().await;
        app.shutdown().await.unwrap();
        assert_eq!(result.is_ok(), mode == "ok");
    }
}

#[tokio::test]
async fn foreground_android_rejects_a_launcher_after_a_successful_launch() {
    let f = transition("ok", "app app app app", APP_TREE);
    let app = f.boot(2000).await.unwrap();
    app.launch().await.unwrap();
    for package in ["test.app", "com.android.launcher3", "other.app", ""] {
        let xml = format!(
            r#"<hierarchy><node package="{package}" bounds="[0,0][20,20]" text="Home"/></hierarchy>"#
        );
        fs::write(f.dir.path().join("screen"), xml).unwrap();
        assert_eq!(
            app.snapshot().await.is_ok(),
            package == "test.app",
            "{package}"
        );
    }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn foreground_android_allows_only_a_stable_dialog_for_our_app() {
    for mode in ["ok", "other_dialog", "changed_dialog", "opening_dialog"] {
        let f = Fixture::new(mode);
        let app = f.boot(2000).await.unwrap();
        app.launch().await.unwrap();
        fs::write(f.dir.path().join("screen"), r#"<hierarchy><node package="com.android.permissioncontroller" bounds="[0,0][20,20]" text="Allow"/></hierarchy>"#).unwrap();
        let result = app.snapshot().await;
        app.shutdown().await.unwrap();
        assert_eq!(
            result.is_ok(),
            matches!(mode, "ok" | "opening_dialog"),
            "{mode}"
        );
    }
}

// Android 36.1 Play image. The controller package and activity namespace differ.
const PLAY_DIALOG: &str = r#"<hierarchy><node package="com.google.android.permissioncontroller" bounds="[0,0][20,20]" text="Allow"/></hierarchy>"#;

#[tokio::test]
async fn device_prompt_android_on_create_needs_the_callers_own_dialog() {
    for mode in [
        "on_create",
        "on_create_other",
        "on_create_launcher",
        "on_create_app",
    ] {
        let f = Fixture::new(mode);
        let app = f.boot(2000).await.unwrap();
        let screen = match mode {
            "on_create_launcher" => PLAY_DIALOG.replace(
                "com.google.android.permissioncontroller",
                "com.android.launcher3",
            ),
            "on_create_app" => {
                PLAY_DIALOG.replace("com.google.android.permissioncontroller", "test.app")
            }
            _ => PLAY_DIALOG.to_owned(),
        };
        fs::write(f.dir.path().join("screen"), screen).unwrap();
        let result = app.launch().await;
        app.shutdown().await.unwrap();
        assert_eq!(result.is_ok(), mode == "on_create", "{mode}: {result:?}");
    }
}

#[tokio::test]
async fn device_prompt_android_brackets_one_slow_ui_dump() {
    let f = Fixture::new("play_dialog");
    let app = f.boot(2000).await.unwrap();
    app.launch().await.unwrap();
    fs::write(f.dir.path().join("screen"), PLAY_DIALOG).unwrap();
    let before = f.calls().len();
    let screen = app.snapshot().await.unwrap();
    let calls = f.calls();
    app.shutdown().await.unwrap();
    assert_eq!(screen.elements[0].text.as_deref(), Some("Allow"));
    let activity = "adb -s emulator-5554 shell dumpsys activity activities";
    assert_eq!(
        &calls[before..],
        [
            activity,
            "adb -s emulator-5554 shell uiautomator dump /proc/self/fd/1 | cat",
            activity
        ]
    );
}

// Android 36.1 showed the app at 24.12 s, no topResumedActivity at
// 24.45 s, then the Google permission controller at 24.66 s.
fn transition(mode: &str, samples: &str, screen: &str) -> Fixture {
    let f = Fixture::new(mode);
    fs::write(
        f.dir.path().join("samples"),
        samples.replace(' ', "\n") + "\n",
    )
    .unwrap();
    fs::write(f.dir.path().join("screen"), screen).unwrap();
    f
}

const APP_TREE: &str =
    r#"<hierarchy><node package="test.app" bounds="[0,0][20,20]" text="Home"/></hierarchy>"#;

#[tokio::test]
async fn resumed_gap_before_dialog_rechecks_the_caller() {
    for mode in ["ok", "other_dialog"] {
        let f = transition(mode, "gap dialog dialog", PLAY_DIALOG);
        let app = f.boot(2000).await.unwrap();
        let read = app.snapshot().await;
        app.shutdown().await.unwrap();
        assert_eq!(read.is_ok(), mode == "ok");
        assert_eq!(
            f.calls()
                .iter()
                .filter(|c| c.contains("dumpsys activity"))
                .count(),
            if mode == "ok" { 3 } else { 2 }
        );
    }
}

#[tokio::test]
async fn resumed_gap_after_dialog_discards_the_first_tree() {
    let f = transition("ok", "dialog gap dialog dialog", PLAY_DIALOG);
    fs::write(
        f.dir.path().join("next_screen"),
        PLAY_DIALOG.replace("Allow", "Deny"),
    )
    .unwrap();
    let app = f.boot(2000).await.unwrap();
    let read = app.snapshot().await;
    app.shutdown().await.unwrap();
    assert_eq!(read.unwrap().elements[0].text.as_deref(), Some("Deny"));
}

#[tokio::test]
async fn resumed_gap_during_permission_launch_retries_both_samples() {
    for samples in ["gap dialog dialog", "dialog gap dialog dialog"] {
        let f = transition("on_create", samples, PLAY_DIALOG);
        let app = f.boot(2000).await.unwrap();
        let launch = app.launch().await;
        app.shutdown().await.unwrap();
        launch.unwrap();
    }
}

#[tokio::test]
async fn resumed_gap_then_app_requires_a_new_sample() {
    let f = transition("ok", "gap app", APP_TREE);
    let app = f.boot(2000).await.unwrap();
    let read = app.snapshot().await;
    app.shutdown().await.unwrap();
    assert_eq!(read.unwrap().elements[0].text.as_deref(), Some("Home"));
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c.contains("dumpsys activity"))
            .count(),
        2
    );
}

#[tokio::test]
async fn resumed_gap_then_launcher_rejects_stale_app_xml() {
    for (samples, screen) in [
        ("gap launcher", APP_TREE),
        ("dialog gap launcher", PLAY_DIALOG),
        ("gap dialog launcher", PLAY_DIALOG),
    ] {
        let f = transition("ok", samples, screen);
        let app = f.boot(2000).await.unwrap();
        let read = app.snapshot().await;
        app.shutdown().await.unwrap();
        assert!(read.is_err(), "{samples}");
    }
}

#[tokio::test]
async fn resumed_gap_until_deadline_never_returns_a_tree() {
    let f = transition("ok", "gap", APP_TREE);
    let app = f.boot(2000).await.unwrap();
    let read = tokio::time::timeout(Duration::from_millis(300), app.snapshot()).await;
    app.shutdown().await.unwrap();
    assert!(!matches!(read, Ok(Ok(_))));
}

#[tokio::test]
async fn resumed_gap_cannot_satisfy_an_expected_selector_timeout() {
    for (samples, expected) in [
        ("gap stall", crate::Status::Error),
        ("gap app app app app app", crate::Status::Pass),
    ] {
        let f = transition("ok", samples, APP_TREE);
        let app = f.boot(2000).await.unwrap();
        let status = crate::runner::ui_step_on(
            crate::device::Device::Android(app),
            r#"
  - id: wait
    action:
      actor: phone
      operation: wait_for_element
      selector: {text: Absent}
      timeout_ms: 1000
      expect_outcome: timeout"#,
        )
        .await;
        assert_eq!(status, expected, "{samples}");
    }
}
