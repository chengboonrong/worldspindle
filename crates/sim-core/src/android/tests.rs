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
    assert!(matches!(deadline, Err(Error::Timeout(_))));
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

/// An `adb` that records its arguments, then runs `body`.
#[cfg(unix)]
fn fake_adb(dir: &Path, body: &str) -> (Android, watch::Sender<bool>) {
    let adb = dir.join("adb");
    crate::write_executable(
        &adb,
        &format!("#!/bin/sh\necho \"$*\" >> \"$0.calls\"\n{body}\n"),
    );
    let (tx, cancel) = watch::channel(false);
    (Android::with_adb(adb, cancel), tx)
}

#[cfg(unix)]
const DUMP: &str = "-s emulator-5554 shell uiautomator dump /proc/self/fd/1 | cat\n";

#[cfg(unix)]
#[tokio::test]
async fn cancelled_and_dropped_reads_leave_nothing_to_remove() {
    let temp = tempfile::tempdir().unwrap();
    let (android, tx) = fake_adb(temp.path(), "exec /bin/sleep 10");
    let record = || fs::read_to_string(temp.path().join("adb.calls")).unwrap_or_default();
    let started = |n: usize| async move {
        while record().lines().count() < n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    // A step deadline drops the read.
    tokio::select! {
        _ = android.ui("emulator-5554") => panic!("the read must still be running"),
        () = started(1) => {}
    }
    let (result, ()) = tokio::join!(android.ui("emulator-5554"), async {
        started(2).await;
        tx.send(true).unwrap();
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    // The device was only ever asked to print the tree, never to store it.
    assert_eq!(record(), DUMP.repeat(2));
}

#[cfg(unix)]
#[tokio::test]
async fn only_a_complete_printed_tree_is_accepted() {
    let tree = r#"<hierarchy><node text="&lt;/hierarchy&gt; 你好"/></hierarchy>"#;
    for (printed, expected) in [
        (
            format!("{tree}UI hierchary dumped to: /proc/self/fd/1"),
            Some(tree),
        ),
        (tree[..tree.len() - 1].into(), None),
        (
            "ERROR: null root node returned by UiTestAutomationBridge.".into(),
            None,
        ),
        (String::new(), None),
    ] {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("out"), &printed).unwrap();
        let (android, _tx) = fake_adb(temp.path(), r#"cat "${0%/*}/out""#);
        match (android.ui("emulator-5554").await, expected) {
            (Ok(xml), Some(tree)) => assert_eq!(xml, tree.as_bytes()),
            (Err(Error::Invalid("XML")), None) => {}
            (got, _) => panic!("{printed}: {got:?}"),
        }
    }
}
