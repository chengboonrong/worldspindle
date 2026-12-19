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
fn android_nodes_normalize_ids_text_and_bounds() {
    let rows = android::parse(UI.as_bytes()).unwrap();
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
fn ios_elements_prefer_value_then_label() {
    let json = br#"[
      {"type":"Application","AXLabel":"Greeter","AXValue":null,"AXUniqueId":null,"enabled":true,"frame":{"x":0,"y":0,"width":402,"height":874}},
      {"type":"TextField","AXLabel":null,"AXValue":"Ada","AXUniqueId":"name","enabled":true,"frame":{"x":32,"y":393,"width":338,"height":34}},
      {"type":"Button","AXLabel":"Greet","AXValue":null,"AXUniqueId":"greet","enabled":true,"frame":{"x":179.6,"y":451,"width":42.6,"height":20.3}},
      {"type":"Other","AXLabel":"","AXValue":"","AXUniqueId":"","enabled":true,"frame":{"x":0,"y":0,"width":1,"height":1}}
    ]"#;
    let rows = ios::parse(json).unwrap();
    assert_eq!(rows.len(), 3, "elements without id or text are skipped");
    assert_eq!(rows[1].text.as_deref(), Some("Ada"));
    assert_eq!(rows[2].text.as_deref(), Some("Greet"));
    assert_eq!(rows[2].center(), (201, 461));
    let missing_frame = br#"[{"AXUniqueId":"x","frame":{"x":0,"y":0}}]"#;
    assert!(ios::parse(missing_frame).is_err());
    assert!(ios::parse(b"{}").is_err());
}

#[test]
fn ios_runtime_lookup_and_udid_shape() {
    let udid = "4E03B7C0-6791-4AF2-BE66-A2B3059328FF";
    let list = format!(
        r#"{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-27-0":[{{"udid":"{udid}"}}],"x":[]}}}}"#
    );
    assert_eq!(
        ios::runtime_of(list.as_bytes(), udid).as_deref(),
        Some("com.apple.CoreSimulator.SimRuntime.iOS-27-0")
    );
    assert_eq!(ios::runtime_of(list.as_bytes(), "other"), None);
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
fn selectors_match_one_field_exactly() {
    let rows = android::parse(UI.as_bytes()).unwrap();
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
