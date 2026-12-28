use super::*;
use std::fs;

/// Keeps what `launchd_sim` would find when the simulator boots as `at_boot`,
/// and reports those labels as disabled.
const TOOL: &str = r#"#!/bin/sh
set -eu
cd "${0%/*}"
read -r mode < mode
read -r udid < udid
plist="launchd/com.apple.CoreSimulator.SimDevice.$udid/disabled.plist"
echo "$*" >> calls
fail() { echo "$1" >&2; exit 1; }
case "$*" in
  "-TERM -f idb_companion "*) exit 1;;
  "-f idb_companion "*)
    if [ "$mode" = probe_error ]; then exit 2; fi
    exit 1;;
  "-extract CFBundleIdentifier "*)
    if [ "$mode" = other_bundle ]; then echo other.app; else echo test.app; fi;;
  "-extract CFBundleExecutable "*) echo TestBinary;;
  "-extract CFBundleDisplayName "*)
    if [ "$mode" = empty_display ]; then echo; else exit 1; fi;;
  "-extract CFBundleName "*) echo Test;;
  "simctl launch --terminate-running-process $udid test.app")
    if [ "$mode" = wrong_launch ]; then echo "other.app: 123"; else echo "test.app: 123"; fi;;
  "ui describe-all --json --udid $udid")
    if [ -e dismissing ]; then mv dismissing dismissed; echo '[]'; exit 0; fi
    if [ -e screen ]; then cat screen; exit 0; fi
    if [ ! -e read ]; then touch read; echo '[]'; exit 0; fi
    label=Test
    if [ ! -e launcher ]; then touch launcher; label=SpringBoard; fi
    echo '[{"type":"Application","AXLabel":"'$label'","frame":{"x":0,"y":0,"width":100,"height":200}}]';;
  "simctl create "*) touch device; echo "$udid";;
  "simctl bootstatus $udid -b")
    if [ -e "$plist" ]; then cp "$plist" at_boot; fi
    if [ "$mode" = no_boot ]; then fail "boot failed"; fi
    if [ "$mode" = stuck ]; then touch booting; exec sleep 30; fi;;
  "simctl spawn $udid launchctl print-disabled user/foreground")
    if [ "$mode" = ignored ]; then
      echo "disabled services = (no disabled services)"; exit 0
    fi
    sed -n 's|^<key>\(.*\)</key><true/>$|		"\1" => disabled|p' at_boot;;
  "simctl spawn $udid defaults write "*) ;;
  "simctl install $udid test.app") ;;
  "simctl list -j devices")
    if [ -e failed_delete ]; then echo 'malformed'; exit 0; fi
    if [ -e device ]; then echo '{"devices":{"iOS":[{"udid":"'$udid'"}]}}'
    else echo '{"devices":{}}'; fi;;
  "simctl shutdown $udid") ;;
  "simctl delete $udid")
    if [ "$mode" = bad_list ]; then touch failed_delete; fail "delete failed"; fi
    rm device;;
  *) fail "unexpected command";;
esac
"#;

struct Fixture {
    dir: tempfile::TempDir,
    udid: String,
    cancel: watch::Sender<bool>,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("mode"), format!("{mode}\n")).unwrap();
        // Teardown looks for a companion by UDID, so parallel tests need their own.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let udid = format!("{:08X}-89AB-CDEF-0123-{n:012X}", std::process::id());
        fs::write(dir.path().join("udid"), format!("{udid}\n")).unwrap();
        fs::create_dir(dir.path().join("launchd")).unwrap();
        for tool in ["xcrun", "plutil", "pkill", "pgrep", "idb"] {
            crate::write_executable(&dir.path().join(tool), TOOL);
        }
        Self {
            dir,
            udid,
            cancel: watch::channel(false).0,
        }
    }

    async fn boot(&self, services: IosServices) -> Result<(App, Value)> {
        let spec = sim_spec::IosApp {
            device_type: "phone".into(),
            runtime: None,
            app: "test.app".into(),
            bundle_id: "test.app".into(),
            services,
            boot_timeout_ms: 5000,
        };
        let host = Host {
            bin: self.dir.path().to_owned(),
            idb: self.dir.path().join("idb"),
            launchd: self.dir.path().join("launchd"),
        };
        App::boot_on(
            host,
            &spec,
            Path::new(&spec.app),
            "name",
            self.cancel.subscribe(),
        )
        .await
    }

    fn plist(&self) -> PathBuf {
        let dir = format!("launchd/com.apple.CoreSimulator.SimDevice.{}", self.udid);
        self.dir.path().join(dir).join("disabled.plist")
    }

    fn called(&self, prefix: &str) -> bool {
        fs::read_to_string(self.dir.path().join("calls"))
            .unwrap()
            .lines()
            .any(|l| l.starts_with(prefix))
    }

    /// The error of a boot that must fail and leave no simulator or file.
    async fn boot_error(&self) -> String {
        let error = self.boot(IosServices::Slim).await.err().unwrap();
        assert!(matches!(error, Error::Tool(..)), "{error}");
        assert!(!self.dir.path().join("device").exists());
        assert!(!self.plist().exists());
        error.to_string()
    }
}

#[tokio::test]
async fn slim_turns_services_off_before_the_boot_and_cleans_up() {
    let f = Fixture::new("ok");
    let (app, info) = f.boot(IosServices::Slim).await.unwrap();
    let at_boot = fs::read_to_string(f.dir.path().join("at_boot")).unwrap();
    let xml = roxmltree::Document::parse(&at_boot).unwrap();
    let dict = xml.root_element().first_element_child().unwrap();
    let items: Vec<_> = dict.children().filter(|n| n.is_element()).collect();
    let labels: Vec<_> = items
        .chunks(2)
        .map(|pair| {
            assert!(pair[0].has_tag_name("key") && pair[1].has_tag_name("true"));
            pair[0].text().unwrap()
        })
        .collect();
    assert_eq!(labels, slim::OFF);
    assert_eq!(info["services"], "slim");
    assert_eq!(info["services_off"], slim::OFF.len());

    assert!(f.plist().exists());
    app.shutdown().await.unwrap();
    assert!(!f.plist().exists());
}

#[tokio::test]
async fn full_services_write_nothing() {
    let f = Fixture::new("ok");
    let (app, info) = f.boot(IosServices::Full).await.unwrap();
    assert!(!f.dir.path().join("at_boot").exists());
    assert!(!f.called(&format!("simctl spawn {} launchctl", f.udid)));
    assert!(info.get("services").is_none() && info.get("services_off").is_none());
    app.shutdown().await.unwrap();
    let mut launchd = fs::read_dir(f.dir.path().join("launchd")).unwrap();
    assert!(launchd.next().is_none());
}

#[tokio::test]
async fn an_unwritable_list_fails_before_the_boot() {
    let f = Fixture::new("ok");
    fs::remove_dir(f.dir.path().join("launchd")).unwrap();
    fs::write(f.dir.path().join("launchd"), "not a folder").unwrap();
    let error = f.boot_error().await;
    assert!(error.starts_with("write disabled.plist: "), "{error}");
    assert!(!f.called("simctl bootstatus"));
}

#[tokio::test]
async fn a_runtime_that_ignores_the_list_is_not_called_slim() {
    let error = Fixture::new("ignored").boot_error().await;
    assert!(error.contains("did not turn off"), "{error}");
}

#[tokio::test]
async fn a_failed_slim_boot_names_the_mode() {
    let error = Fixture::new("no_boot").boot_error().await;
    assert!(error.ends_with("boot failed (services: slim)"), "{error}");
}

#[tokio::test]
async fn a_cancelled_slim_boot_leaves_no_simulator_or_list() {
    let f = Fixture::new("stuck");
    let cancel = async {
        while !f.dir.path().join("booting").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(f.plist().exists());
        f.cancel.send(true).unwrap();
    };
    let (booted, ()) = tokio::join!(f.boot(IosServices::Slim), cancel);
    let error = booted.err().unwrap();
    assert!(matches!(error, Error::Cancelled), "{error}");
    assert!(!f.dir.path().join("device").exists());
    assert!(!f.plist().exists());
}

#[tokio::test]
async fn teardown_reports_a_list_it_cannot_remove() {
    let f = Fixture::new("ok");
    let (app, _) = f.boot(IosServices::Slim).await.unwrap();
    fs::remove_file(f.plist()).unwrap();
    fs::create_dir(f.plist()).unwrap();
    let error = app.shutdown().await.unwrap_err().to_string();
    assert!(error.starts_with("remove disabled.plist: "), "{error}");
}

#[test]
fn needed_services_stay_on() {
    for (i, label) in slim::OFF.iter().enumerate() {
        // Labels go into the XML unescaped.
        assert!(sim_spec::token(label), "{label}");
        assert!(!slim::OFF[..i].contains(label), "{label} twice");
    }
    for name in [
        "AccessibilityUIServer",
        "CoreSimulator.bridge",
        "InputUI",
        "SpringBoard",
        "TextInput.kbd",
        "accountsd",
        "appprotectiond",
        "assetsd",
        "backboardd",
        "calaccessd",
        "cfprefsd.xpc.daemon",
        "contactsd",
        "donotdisturbd",
        "locationd",
        "lsd",
        "mobile.installd",
        "nanoregistryd",
        "nanoregistrylaunchd",
        "nsurlsessiond",
        "pasteboard.pasted",
        "runningboardd",
        "securityd",
        "sharingd",
        "sleepd",
        "swcd",
        "syslogd",
        "tccd",
        "trustd",
        "usernotificationsd",
    ] {
        let label = format!("com.apple.{name}");
        assert!(!slim::OFF.contains(&label.as_str()), "{label}");
    }
}

#[tokio::test]
async fn installed_app_cannot_stand_in_for_a_different_bundle() {
    let f = Fixture::new("other_bundle");
    let error = f
        .boot(IosServices::Full)
        .await
        .err()
        .expect("wrong bundle booted");
    assert!(
        matches!(error, Error::Invalid("CFBundleIdentifier")),
        "{error}"
    );
    assert!(!f.called("simctl create"));
}

#[tokio::test]
async fn launch_cannot_finish_on_empty_tree_or_launcher() {
    let f = Fixture::new("ok");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    app.launch().await.unwrap();
    app.shutdown().await.unwrap();
    let calls = fs::read_to_string(f.dir.path().join("calls")).unwrap();
    assert_eq!(calls.matches("ui describe-all").count(), 3);
}

#[tokio::test]
async fn malformed_inventory_cannot_confirm_deletion() {
    let f = Fixture::new("bad_list");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    let err = app.shutdown().await.unwrap_err();
    assert!(matches!(err, Error::Invalid("simctl list")), "{err}");
    assert!(f.dir.path().join("device").exists());
}

#[tokio::test]
async fn failed_probe_cannot_confirm_companion_absence() {
    let f = Fixture::new("probe_error");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    let error = app.shutdown().await.unwrap_err();
    assert!(matches!(error, Error::Tool("pgrep", _)), "{error}");
}

#[tokio::test]
async fn launch_cannot_accept_a_different_bundle_in_the_reply() {
    let f = Fixture::new("wrong_launch");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    let launch = app.launch().await;
    app.shutdown().await.unwrap();
    assert!(launch.is_err());
}

#[tokio::test]
async fn empty_display_name_falls_back_to_bundle_name() {
    let f = Fixture::new("empty_display");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    assert_eq!(app.display_name, "Test");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn foreground_ios_rejects_a_launcher_after_a_successful_launch() {
    let f = Fixture::new("ok");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    app.launch().await.unwrap();
    assert!(app.snapshot().await.is_ok());
    let screen = f.dir.path().join("screen");
    for label in ["SpringBoard", "Other"] {
        fs::write(
            &screen,
            json!([{"type":"Application","AXLabel":label,
            "frame":{"x":0,"y":0,"width":100,"height":200}}])
            .to_string(),
        )
        .unwrap();
        assert!(app.snapshot().await.is_err(), "accepted {label}");
    }
    fs::write(&screen, "[]").unwrap();
    assert!(app.snapshot().await.is_err());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn foreground_ios_allows_only_our_system_prompt() {
    let f = Fixture::new("ok");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    app.launch().await.unwrap();
    let frame = json!({"x":0,"y":0,"width":100,"height":200});
    for (owner, name, allowed) in [
        ("SpringBoard", "Test", true),
        ("SpringBoard", "Other", false),
        ("Other", "Test", false),
    ] {
        let prompt = json!([
            {"type":"Application","AXLabel":owner,"frame":frame},
            {"type":"Alert","AXLabel":format!("Allow “{name}” to use your location?"),"frame":frame},
            {"type":"Button","AXLabel":"Allow Once","frame":frame}
        ]);
        fs::write(f.dir.path().join("screen"), prompt.to_string()).unwrap();
        assert_eq!(
            app.snapshot().await.is_ok(),
            allowed,
            "{owner} showing {name}"
        );
    }
    app.shutdown().await.unwrap();
}

// Reduced from the iOS 27 location prompt. The system's Application label
// is one space and the title is a StaticText, without an Alert node.
#[test]
fn device_prompt_ios_blank_label_needs_the_named_permission_dialog() {
    let frame = json!({"x":0,"y":0,"width":402,"height":874});
    let mut rows = json!([
        {"type":"Application","AXLabel":" ","frame":frame},
        {"type":"StaticText","AXLabel":"Allow “Greeter” to use your location?","frame":frame},
        {"type":"StaticText","AXLabel":"Greeter shows whether location is allowed.","frame":frame},
        {"type":"Button","AXLabel":"Allow Once","frame":frame},
        {"type":"Button","AXLabel":"Allow While Using App","frame":frame},
        {"type":"Button","AXLabel":"Don’t Allow","frame":frame}
    ]);
    let read = |v: &Value, app| parse_for(v.to_string().as_bytes(), Some(app));
    assert!(read(&rows, "Other").is_err());
    assert!(read(&rows, "Greeter").is_ok());
    let mut other = rows.clone();
    other[1]["AXLabel"] = json!("Allow “Other” to use your location?");
    other[2]["AXLabel"] = json!("Share your location with “Greeter”.");
    assert!(read(&other, "Greeter").is_err());
    rows.as_array_mut().unwrap().truncate(3);
    assert!(read(&rows, "Greeter").is_err());
    rows.as_array_mut().unwrap().truncate(1);
    assert!(read(&rows, "Greeter").is_err());
    assert!(read(&rows, " ").is_err());
}

#[tokio::test]
async fn device_prompt_ios_dismissal_can_briefly_hide_the_app() {
    let f = Fixture::new("ok");
    let (app, _) = f.boot(IosServices::Full).await.unwrap();
    app.launch().await.unwrap();
    fs::write(f.dir.path().join("dismissing"), "").unwrap();
    let read = app.snapshot().await;
    app.shutdown().await.unwrap();
    assert_eq!(read.unwrap().elements[0].text.as_deref(), Some("Test"));
}
