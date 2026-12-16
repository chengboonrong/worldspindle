use super::*;

#[test]
fn only_emulator_serials_are_eligible() {
    for s in [
        "",
        "emulator-",
        "emulator-0001",
        "emulator-0",
        "usb-serial",
        "127.0.0.1:5555",
        "emulator-5554;id",
        "emulator-5554\n",
        "emulator-99999",
    ] {
        assert!(!serial_ok(s), "{s}");
    }
    let rows=devices(b"List of devices attached\r\nemulator-5554\tdevice product:sdk model:Pixel\r\nphone device\r\nemulator-5556 offline\r\n").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].serial, "emulator-5554");
    assert_eq!(rows[1].state, "offline");
    assert!(devices(b"error: daemon unavailable").is_err());
}
#[test]
fn invalid_evidence_fails_closed() {
    for bad in [
        "",
        "<oops/>",
        "<hierarchy/>",
        "<hierarchy><node>",
        "<!DOCTYPE hierarchy SYSTEM 'file:///bad'><hierarchy><node/></hierarchy>",
    ] {
        assert!(validate_ui(bad.as_bytes()).is_err(), "{bad}");
    }
    validate_ui(b"<?xml version='1.0'?><hierarchy rotation='0'><node text='Payment'/></hierarchy>")
        .unwrap();
    assert!(validate_png(b"\x89PNG\r\n\x1a\n").is_err());
}
#[cfg(unix)]
#[tokio::test]
async fn process_deadline_cancellation_and_output_cap() {
    let (tx, cancel) = watch::channel(false);
    let tools = Tools {
        adb: "/bin/sleep".into(),
        scrcpy: None,
        cancel,
    };
    let deadline = tools
        .run(&tools.adb, &["10"], 5, Duration::from_millis(20), true)
        .await;
    assert!(matches!(deadline, Err(Error::Timeout)));
    assert!(matches!(
        tools
            .run(
                Path::new("/bin/echo"),
                &["oversized"],
                3,
                Duration::from_secs(1),
                true
            )
            .await,
        Err(Error::Overflow)
    ));
    let trigger = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        tx.send(true).unwrap()
    };
    let (res, ()) = tokio::join!(tools.adb(&["10"], SMALL), trigger);
    assert!(matches!(res, Err(Error::Cancelled)));
    assert!(matches!(
        tools.adb(&["1"], SMALL).await,
        Err(Error::Cancelled)
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_live_dump_releases_its_directory() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let adb = temp.path().join("adb");
    fs::write(
        &adb,
        r#"#!/bin/sh
set -eu
echo "$*" >> "$0.calls"
case "$4" in
 mkdir|rm|rmdir) exit 0;;
 uiautomator) exec /bin/sleep 10;;
 *) exit 11;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&adb, fs::Permissions::from_mode(0o700)).unwrap();
    let (tx, cancel) = watch::channel(false);
    let android = Android {
        tools: Tools {
            adb,
            scrcpy: None,
            cancel,
        },
    };
    let record = || fs::read_to_string(temp.path().join("adb.calls")).unwrap_or_default();
    let interrupt = async {
        while !record().contains("uiautomator dump") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tx.send(true).unwrap();
    };
    let (result, trigger) = tokio::join!(
        android.ui("emulator-5554"),
        tokio::time::timeout(Duration::from_secs(3), interrupt)
    );
    trigger.unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    let output = record();
    let calls: Vec<&str> = output.lines().collect();
    assert_eq!(calls.len(), 4);
    let dir = calls[0].split_ascii_whitespace().last().unwrap();
    assert!(calls[2].ends_with(&format!("rm -f {dir}/ui.xml")));
    assert!(calls[3].ends_with(&format!("rmdir {dir}")));
}
