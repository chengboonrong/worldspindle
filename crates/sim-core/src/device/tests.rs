use super::*;

const UI: &str = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<hierarchy rotation="0">
  <node index="0" text="" resource-id="" class="android.widget.FrameLayout" content-desc="" enabled="true" bounds="[0,0][1080,2400]">
    <node index="0" text="Ada" resource-id="dev.worldspindle.greeter:id/name" content-desc="" enabled="true" bounds="[48,160][1032,286]" />
    <node index="1" text="Greet" resource-id="dev.worldspindle.greeter:id/greet" content-desc="" enabled="false" bounds="[48,286][1032,412]" />
    <node index="2" text="" resource-id="" content-desc="Back" enabled="true" bounds="[0,2300][100,2400]" />
  </node>
</hierarchy>"#;

#[test]
fn swipe_endpoints_follow_the_finger() {
    let frame = Frame {
        x: 11.0,
        y: 23.0,
        width: 103.0,
        height: 207.0,
    };
    assert_eq!(frame.swipe(Direction::Up), ((63, 189), (63, 64)));
    assert_eq!(frame.swipe(Direction::Down), ((63, 64), (63, 189)));
    assert_eq!(frame.swipe(Direction::Left), ((93, 127), (32, 127)));
    assert_eq!(frame.swipe(Direction::Right), ((32, 127), (93, 127)));
}

#[test]
fn visibility_depends_on_the_unrounded_center() {
    let screen = Frame {
        x: 10.0,
        y: 20.0,
        width: 100.0,
        height: 200.0,
    };
    let row = Frame {
        x: 10.0,
        y: 209.9,
        width: 100.0,
        height: 20.0,
    };
    assert!(screen.contains_center(row));
    assert!(!screen.contains_center(Frame { y: 210.0, ..row }));
    assert!(!screen.contains_center(Frame { x: -41.0, ..row }));
    let empty = Frame {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };
    assert!(
        !screen.contains_center(Frame {
            x: 10.0,
            y: 20.0,
            ..empty
        }),
        "an empty frame at the screen's corner is off-screen"
    );
}

#[test]
fn android_screen_uses_the_first_node() {
    let snapshot = android::parse(UI.as_bytes()).unwrap();
    assert_eq!(snapshot.keyboard, None);
    let screen = snapshot.screen.unwrap();
    assert_eq!(
        screen,
        Frame {
            x: 0.0,
            y: 0.0,
            width: 1080.0,
            height: 2400.0
        }
    );
    for bad in [
        "<hierarchy/>".to_owned(),
        UI.replace("[0,0][1080,2400]", "invalid"),
        UI.replace("[0,0][1080,2400]", "[0,0][0,2400]"),
    ] {
        let snapshot = android::parse(bad.as_bytes()).unwrap();
        assert_eq!(snapshot.screen, None);
    }
}

#[test]
fn android_nodes_normalize_ids_text_and_bounds() {
    let rows = android::parse(UI.as_bytes()).unwrap().elements;
    assert_eq!(rows.len(), 3, "the unnamed root is skipped");
    assert_eq!(rows[0].id.as_deref(), Some("name"));
    assert_eq!(rows[0].text.as_deref(), Some("Ada"));
    assert_eq!(rows[0].center(), (540, 223));
    assert!(!rows[1].enabled);
    assert_eq!(rows[2].id, None);
    assert_eq!(
        rows[2].text.as_deref(),
        Some("Back"),
        "content-desc stands in for text"
    );
    for bad in [
        UI.replace("[48,160][1032,286]", "[48,160][1032]"),
        UI.replace("[48,160][1032,286]", "[1032,160][48,286]"),
        UI.replace("</hierarchy>", ""),
    ] {
        assert!(android::parse(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn android_launcher_must_be_a_plain_component_of_the_package() {
    let pkg = "dev.worldspindle.greeter";
    let ok = "priority=0 preferredOrder=0\ndev.worldspindle.greeter/.MainActivity\n";
    assert_eq!(
        android::launcher(ok, pkg).unwrap(),
        "dev.worldspindle.greeter/.MainActivity"
    );
    for bad in [
        "No activity found",
        "dev.worldspindle.greeter/",
        "other.app/.MainActivity",
        "dev.worldspindle.greeter/.Main$Inner",
        "dev.worldspindle.greeter/.Main;reboot",
        "dev.worldspindle.greeterx/.MainActivity",
    ] {
        assert!(android::launcher(bad, pkg).is_err(), "{bad}");
    }
}

#[test]
fn ios_screen_comes_from_the_application_frame() {
    let json = br#"[{"type":"Other"},{"type":"Application","frame":{"x":0,"y":0,"width":402,"height":874}}]"#;
    let snapshot = ios::parse(json).unwrap();
    assert!(snapshot.elements.is_empty());
    assert_eq!(snapshot.keyboard, None);
    assert_eq!(
        snapshot.screen.unwrap(),
        Frame {
            x: 0.0,
            y: 0.0,
            width: 402.0,
            height: 874.0
        }
    );
    for bad in [
        r#"[{"type":"Other","frame":{"x":0,"y":0,"width":402,"height":874}}]"#,
        r#"[{"type":"Application"}]"#,
        r#"[{"type":"Application","frame":{"x":0,"y":0,"width":402,"height":0}}]"#,
    ] {
        // Elements still parse, so taps and waits keep polling.
        let snapshot = ios::parse(bad.as_bytes()).unwrap();
        assert_eq!(snapshot.screen, None);
    }
}

#[test]
fn ios_keyboard_includes_suggestions_and_keeps_keys_tappable() {
    let json = br#"[
      {"type":"Application","frame":{"x":0,"y":0,"width":402,"height":874}},
      {"type":"Button","AXLabel":"Greet","traits":["PlaysSound","Scrollable"],"frame":{"x":32,"y":140,"width":45,"height":20}},
      {"type":"Button","AXLabel":"q","traits":["PlaysSound","KeyboardKey","Scrollable"],"frame":{"x":4.67,"y":597,"width":39.33,"height":54}},
      {"type":"Button","AXLabel":"Ada","traits":["AutoCorrectCandidate"],"frame":{"x":0,"y":546,"width":134,"height":44}},
      {"type":"Button","AXLabel":"Return","traits":["KeyboardKey"],"frame":{"x":310,"y":760,"width":90,"height":54}}
    ]"#;
    let snapshot = ios::parse(json).unwrap();
    assert_eq!(
        snapshot.keyboard,
        Some(Frame {
            x: 0.0,
            y: 546.0,
            width: 402.0,
            height: 328.0
        })
    );
    let key = snapshot
        .elements
        .iter()
        .find(|e| e.matches(&by_text("Return")))
        .unwrap();
    assert_eq!(snapshot.covering_keyboard(key), None);
    let behind = Element {
        frame: key.frame,
        ..snapshot.elements[0].clone()
    };
    assert_eq!(snapshot.covering_keyboard(&behind), snapshot.keyboard);
}

#[test]
fn ios_only_keyboard_traits_mark_the_keyboard() {
    let json = r#"[
      {"type":"Application","frame":{"x":0,"y":0,"width":402,"height":874}},
      {"type":"Button","AXLabel":"Return","traits":["PlaysSound","Scrollable"],"frame":{"x":4,"y":597,"width":39,"height":54}}
    ]"#;
    assert_eq!(ios::parse(json.as_bytes()).unwrap().keyboard, None);
    let keys = json.replace("Scrollable", "KeyboardKey");
    assert_eq!(
        ios::parse(keys.as_bytes()).unwrap().keyboard.unwrap().y,
        597.0
    );
}

#[test]
fn ios_multiline_text_is_one_idb_argument() {
    let value = "first line\nsecond line";
    assert_eq!(ios::text_args(value), ["text", "first line\nsecond line"]);
    let json = br#"[
      {"type":"TextArea","AXUniqueId":"notes","AXValue":"first line\nsecond line","frame":{"x":32,"y":240,"width":338,"height":88}}
    ]"#;
    let editor = &ios::parse(json).unwrap().elements[0];
    assert!(editor.editable);
    assert_eq!(editor.text.as_deref(), Some(value));
}

#[test]
fn android_avd_name_uses_only_the_first_line() {
    assert_eq!(android::avd_name(b"clone\nOK\n"), Some("clone"));
    assert_eq!(android::avd_name(b" clone  \r\nOK\r\n"), Some("clone"));
    for out in ["OK\n", "", "\nOK\n", " OK \r\nclone\r\n"] {
        assert_eq!(android::avd_name(out.as_bytes()), None);
    }
}

#[test]
fn simee_deletion_requires_a_valid_list_without_the_clone() {
    let list = br#"[{"name":"golden","platform":"android"},{"name":"clone","state":"Shutdown"}]"#;
    assert!(matches!(
        android::verify_deleted(list, "clone"),
        Err(DeviceError::Tool("simee delete", _))
    ));
    android::verify_deleted(list, "gone").unwrap();
    android::verify_deleted(b"[]", "clone").unwrap();
    for bad in [
        "",
        "not json",
        "{}",
        "[{}]",
        r#"[{"name":null}]"#,
        r#"[["golden","Booted"]]"#,
        r#"[{"name":"clone"}]"#,
        r#"[{"name":"clone","state":"Shutdown"},{"name":"clone","state":"Booted"}]"#,
    ] {
        assert!(matches!(
            android::verify_deleted(bad.as_bytes(), "clone"),
            Err(DeviceError::Invalid("simee list"))
        ));
    }
}

#[test]
fn missing_simee_is_a_typed_error() {
    let empty = tempfile::tempdir().unwrap();
    assert!(matches!(
        on_path("simee", empty.path().as_os_str()),
        Err(DeviceError::Missing("simee"))
    ));
}

#[test]
fn ios_elements_prefer_value_then_label() {
    let json = br#"[
      {"type":"Application","AXLabel":"Greeter","AXValue":null,"AXUniqueId":null,"enabled":true,"frame":{"x":0,"y":0,"width":402,"height":874}},
      {"type":"TextField","AXLabel":null,"AXValue":"Ada","AXUniqueId":"name","enabled":true,"frame":{"x":32,"y":393,"width":338,"height":34}},
      {"type":"Button","AXLabel":"Greet","AXValue":null,"AXUniqueId":"greet","enabled":true,"frame":{"x":179.6,"y":451,"width":42.6,"height":20.3}},
      {"type":"Other","AXLabel":"","AXValue":"","AXUniqueId":"","enabled":true,"frame":{"x":0,"y":0,"width":1,"height":1}}
    ]"#;
    let rows = ios::parse(json).unwrap().elements;
    assert_eq!(rows.len(), 3, "elements without id or text are skipped");
    assert_eq!(rows[1].text.as_deref(), Some("Ada"));
    assert_eq!(rows[2].text.as_deref(), Some("Greet"));
    assert_eq!(rows[2].center(), (201, 461));
    let missing_frame = br#"[
      {"type":"Application","frame":{"x":0,"y":0,"width":402,"height":874}},
      {"AXUniqueId":"x","frame":{"x":0,"y":0}}
    ]"#;
    assert!(matches!(
        ios::parse(missing_frame),
        Err(DeviceError::Invalid("idb frame"))
    ));
    assert!(ios::parse(b"{}").is_err());
}

#[test]
fn ios_runtime_lookup_and_udid_shape() {
    let udid = "4E03B7C0-6791-4AF2-BE66-A2B3059328FF";
    let list = format!(
        r#"{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-27-0":[{{"udid":"{udid}"}}],"x":[]}}}}"#
    );
    assert_eq!(
        ios::runtime_of(list.as_bytes(), udid).unwrap().as_deref(),
        Some("com.apple.CoreSimulator.SimRuntime.iOS-27-0")
    );
    assert_eq!(ios::runtime_of(list.as_bytes(), "other").unwrap(), None);
    for malformed in [
        r#"{}"#,
        r#"{"devices":{"iOS":{}}}"#,
        r#"{"devices":{"iOS":[{}]}}"#,
    ] {
        assert!(ios::runtime_of(malformed.as_bytes(), udid).is_err());
    }
    assert!(ios::udid_ok(udid));
    for bad in [
        "",
        "4E03B7C0-6791-4AF2-BE66-A2B3059328F",
        "4E03B7C0-6791-4AF2-BE66-A2B3059328FG",
        "4E03B7C0x6791-4AF2-BE66-A2B3059328FF",
        "4E03B7C0-6791-4AF2-BE66-A2B3059328FF\n",
    ] {
        assert!(!ios::udid_ok(bad), "{bad:?}");
    }
}

#[test]
fn ios_logs_filter_one_process_since_boot() {
    let udid = "4E03B7C0-6791-4AF2-BE66-A2B3059328FF";
    let elapsed = std::time::Duration::from_millis(12_900);
    assert_eq!(
        ios::log_args(udid, "Greeter Beta-2.0_rc", elapsed).unwrap(),
        [
            "spawn",
            udid,
            "log",
            "show",
            "--style",
            "compact",
            "--info",
            "--debug",
            "--last",
            "17s",
            "--predicate",
            r#"process == "Greeter Beta-2.0_rc""#,
        ]
    );
}

#[test]
fn ios_executable_is_safe_for_a_quoted_predicate() {
    let udid = "4E03B7C0-6791-4AF2-BE66-A2B3059328FF";
    for name in ["A", "Greeter Beta-2.0_rc", &"a".repeat(64)] {
        assert_eq!(ios::parse_executable(name.as_bytes()).unwrap(), name);
        ios::log_args(udid, name, std::time::Duration::ZERO).unwrap();
    }
    for bad in [
        "",
        &"a".repeat(65),
        "a\"b",
        "a\\b",
        "a'b",
        "a/b",
        "a\tb",
        "a\nb",
        "é",
    ] {
        assert!(
            matches!(
                ios::parse_executable(bad.as_bytes()),
                Err(DeviceError::Invalid("CFBundleExecutable"))
            ),
            "{bad:?}"
        );
        assert!(
            matches!(
                ios::log_args(udid, bad, std::time::Duration::ZERO),
                Err(DeviceError::Invalid("CFBundleExecutable"))
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn ios_plutil_output_loses_only_the_final_newline() {
    assert_eq!(ios::parse_executable(b"Greeter\n").unwrap(), "Greeter");
    assert_eq!(ios::parse_executable(b" My App \n").unwrap(), " My App ");
    for bad in [b"".as_slice(), b"\n", b"Greeter\n\n", b"\xff\n"] {
        assert!(ios::parse_executable(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn selectors_match_one_field_exactly() {
    let rows = android::parse(UI.as_bytes()).unwrap().elements;
    let id = |s: &str| Selector {
        id: Some(s.into()),
        text: None,
    };
    let text = |s: &str| Selector {
        id: None,
        text: Some(s.into()),
    };
    assert!(rows[1].matches(&id("greet")));
    assert!(!rows[1].matches(&id("Greet")));
    assert!(rows[1].matches(&text("Greet")));
    assert!(!rows[1].matches(&text("Gree")));
    assert!(
        !rows[2].matches(&id("Back")),
        "text never matches an id selector"
    );
}

/// From `dumpsys package` on API 36, trimmed. Install permissions use the
/// same line shape and must not count as runtime grants.
const DUMPSYS: &str = "    requested permissions:
      android.permission.ACCESS_FINE_LOCATION
      android.permission.ACCESS_COARSE_LOCATION
      Com.vendor.permission.LEGACY
      android.permission.RECORD_AUDIO
      android.permission.INTERNET
    install permissions:
      android.permission.INTERNET: granted=true
    User 0: ceDataInode=134709 installed=true
      runtime permissions:
        android.permission.ACCESS_FINE_LOCATION: granted=true, flags=[ USER_SENSITIVE_WHEN_GRANTED|524288]
        android.permission.ACCESS_COARSE_LOCATION: granted=false, flags=[ USER_SENSITIVE_WHEN_GRANTED]
      disabledComponents:
        android.permission.CAMERA: granted=true
";

#[test]
fn android_grants_are_read_from_runtime_permissions_only() {
    let [fine, coarse] = android::permission_names(Permission::Location) else {
        panic!("location maps to two permissions")
    };
    assert_eq!(android::granted(DUMPSYS, fine), Some(true));
    assert_eq!(android::granted(DUMPSYS, coarse), Some(false));
    // Requested but in its default state, so not in the runtime list. A name
    // that starts with a capital letter does not end the requested list.
    assert_eq!(
        android::granted(DUMPSYS, "android.permission.RECORD_AUDIO"),
        Some(false)
    );
    // Install permissions are not runtime grants.
    assert_eq!(
        android::granted(DUMPSYS, "android.permission.INTERNET"),
        Some(false)
    );
    for absent in [
        "android.permission.CAMERA",
        "android.permission.ACCESS_FINE",
    ] {
        assert_eq!(android::granted(DUMPSYS, absent), None, "{absent}");
    }
    assert_eq!(android::granted("no sections", fine), None);
}

#[test]
fn android_sets_only_the_names_the_app_requests() {
    let coarse_only = "    requested permissions:
      android.permission.ACCESS_COARSE_LOCATION
      android.permission.READ_CONTACTS
    User 0: installed=true
";
    assert_eq!(
        android::requested(coarse_only, Permission::Location),
        ["android.permission.ACCESS_COARSE_LOCATION"]
    );
    assert_eq!(
        android::requested(coarse_only, Permission::Contacts),
        ["android.permission.READ_CONTACTS"]
    );
    assert!(android::requested(coarse_only, Permission::Camera).is_empty());
    assert_eq!(android::requested(DUMPSYS, Permission::Location).len(), 2);
}

#[test]
fn ios_cannot_set_camera_or_notifications() {
    for p in [
        Permission::Location,
        Permission::Microphone,
        Permission::Contacts,
        Permission::Calendar,
        Permission::Camera,
        Permission::Notifications,
    ] {
        assert_eq!(ios::privacy_service(p).is_some(), p.on_ios(), "{p:?}");
        assert!(!android::permission_names(p).is_empty(), "{p:?}");
    }
}

fn by_text(s: &str) -> Selector {
    Selector {
        id: None,
        text: Some(s.into()),
    }
}

#[test]
fn text_selectors_match_one_whole_line_of_text_or_label() {
    let tab = Element {
        id: None,
        text: Some("Orders\nTab 4 of 5".into()),
        label: None,
        editable: false,
        enabled: true,
        frame: Frame {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
    };
    assert!(tab.matches(&by_text("Orders")));
    assert!(tab.matches(&by_text("Tab 4 of 5")));
    for miss in ["Tab 4", "Orders Tab 4 of 5", "orders", ""] {
        assert!(!tab.matches(&by_text(miss)), "{miss}");
    }
    let field = Element {
        text: Some("0123456789".into()),
        label: Some("Phone".into()),
        editable: true,
        ..tab
    };
    assert!(
        field.matches(&by_text("Phone")),
        "a filled field keeps its label"
    );
    assert!(field.matches(&by_text("0123456789")));
    assert!(
        !field.matches(&Selector {
            id: Some("Phone".into()),
            text: None
        }),
        "a label never matches an id selector"
    );
}

#[test]
fn ios_fields_keep_their_label_behind_a_value() {
    let json = br#"[
      {"type":"StaticText","AXLabel":"Phone","AXValue":null,"enabled":true,"frame":{"x":0,"y":0,"width":10,"height":10}},
      {"type":"TextField","AXLabel":"Phone","AXValue":"0123","enabled":true,"frame":{"x":0,"y":20,"width":10,"height":10}},
      {"type":"SecureTextField","AXLabel":"Password","AXValue":null,"enabled":true,"frame":{"x":0,"y":40,"width":10,"height":10}},
      {"type":"Button","AXLabel":"Home\nTab 1 of 5","AXValue":null,"enabled":true,"frame":{"x":0,"y":60,"width":10,"height":10}}
    ]"#;
    let rows = ios::parse(json).unwrap().elements;
    let summary: Vec<_> = rows
        .iter()
        .map(|e| (e.text.as_deref(), e.label.as_deref(), e.editable))
        .collect();
    assert_eq!(
        summary,
        [
            (Some("Phone"), None, false),
            (Some("0123"), Some("Phone"), true),
            (Some("Password"), None, true),
            (Some("Home\nTab 1 of 5"), None, false),
        ]
    );
}

#[test]
fn android_flutter_fields_are_named_by_their_hint() {
    let xml = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
<hierarchy rotation="0">
  <node text="" resource-id="" class="android.widget.FrameLayout" content-desc="" enabled="true" bounds="[0,0][720,1280]">
    <node text="" resource-id="" class="android.view.View" content-desc="WhatsApp number" hint="" enabled="true" bounds="[48,208][672,256]" />
    <node text="" resource-id="" class="android.widget.EditText" content-desc="" hint="WhatsApp number" enabled="true" bounds="[312,288][672,398]" />
    <node text="0123" resource-id="" class="android.widget.EditText" content-desc="" hint="Phone" enabled="true" bounds="[48,400][672,500]" />
    <node text="" resource-id="" class="android.widget.ImageView" content-desc="Home&#10;Tab 1 of 5" enabled="true" bounds="[32,1104][163,1232]" />
    <node text="" resource-id="" class="android.widget.EditText" content-desc="" hint="" enabled="true" bounds="[0,600][10,610]" />
    <node text="" resource-id="" class="android.widget.EditText" content-desc="Email" hint="you@example.com" enabled="true" bounds="[0,700][10,710]" />
  </node>
</hierarchy>"#;
    let rows = android::parse(xml.as_bytes()).unwrap().elements;
    let summary: Vec<_> = rows
        .iter()
        .map(|e| (e.text.as_deref(), e.label.as_deref(), e.editable))
        .collect();
    assert_eq!(
        summary,
        [
            (Some("WhatsApp number"), None, false),
            (Some("WhatsApp number"), None, true),
            (Some("0123"), Some("Phone"), true),
            (Some("Home\nTab 1 of 5"), None, false),
            (Some("Email"), Some("you@example.com"), true),
        ],
        "an unnamed field without an id is skipped"
    );
    assert!(rows[3].matches(&by_text("Home")));
}

#[test]
fn android_keyboard_state_needs_the_exact_flag() {
    assert!(android::input_shown("      mInputShown=true\n"));
    for no in [
        "",
        "      mInputShown=false\n",
        "mInputShown=truely",
        "xmInputShown=true",
    ] {
        assert!(!android::input_shown(no), "{no}");
    }
}
