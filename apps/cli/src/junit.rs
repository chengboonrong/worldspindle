//! JUnit XML for CI systems (Jenkins, GitLab, GitHub, Azure DevOps). One
//! `testcase` per scenario: FAIL is a `failure`; ERROR, TIMEOUT,
//! INCONCLUSIVE and UNSUPPORTED are an `error`; CANCELLED and SKIPPED are
//! `skipped`.
use std::fmt::Write;

pub struct Case {
    pub name: String,
    /// The run's status, such as `FAIL`.
    pub status: String,
    pub seconds: f64,
    /// Failed assertions and errors, one per line.
    pub detail: Vec<String>,
    /// Where the run directory or report is.
    pub out: Option<String>,
}

enum Kind {
    Pass,
    Failure,
    Error,
    Skipped,
}

fn kind(status: &str) -> Kind {
    match status {
        "PASS" => Kind::Pass,
        "FAIL" => Kind::Failure,
        "CANCELLED" | "SKIPPED" => Kind::Skipped,
        _ => Kind::Error,
    }
}

/// XML 1.0 text or attribute value. Characters XML cannot hold are dropped.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c < ' ' || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

pub fn render(suite: &str, cases: &[Case]) -> String {
    let count = |k: fn(&Kind) -> bool| cases.iter().filter(|c| k(&kind(&c.status))).count();
    let failures = count(|k| matches!(k, Kind::Failure));
    let errors = count(|k| matches!(k, Kind::Error));
    let skipped = count(|k| matches!(k, Kind::Skipped));
    let time: f64 = cases.iter().map(|c| c.seconds).sum();
    let totals = format!(
        r#"tests="{}" failures="{failures}" errors="{errors}" skipped="{skipped}" time="{time:.3}""#,
        cases.len()
    );
    let suite = esc(suite);
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"{suite}\" {totals}>\n  <testsuite name=\"{suite}\" {totals}>\n"
    );
    for c in cases {
        let _ = write!(
            xml,
            r#"    <testcase classname="{suite}" name="{}" time="{:.3}">"#,
            esc(&c.name),
            c.seconds
        );
        let status = esc(&c.status);
        let detail = esc(&c.detail.join("\n"));
        match kind(&c.status) {
            Kind::Pass => {}
            Kind::Failure => {
                let _ = write!(
                    xml,
                    "\n      <failure message=\"{status}\" type=\"{status}\">{detail}</failure>"
                );
            }
            Kind::Error => {
                let _ = write!(
                    xml,
                    "\n      <error message=\"{status}\" type=\"{status}\">{detail}</error>"
                );
            }
            Kind::Skipped => {
                let _ = write!(xml, "\n      <skipped message=\"{status}\"/>");
            }
        }
        if let Some(out) = &c.out {
            let _ = write!(xml, "\n      <system-out>{}</system-out>", esc(out));
        }
        xml.push_str("\n    </testcase>\n");
    }
    xml.push_str("  </testsuite>\n</testsuites>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(name: &str, status: &str, detail: &[&str]) -> Case {
        Case {
            name: name.into(),
            status: status.into(),
            seconds: 1.5,
            detail: detail.iter().map(|s| s.to_string()).collect(),
            out: Some(format!("runs/{name}/report.json")),
        }
    }

    #[test]
    fn maps_each_status_and_counts_them() {
        let xml = render(
            "shop",
            &[
                case("sign_in", "PASS", &[]),
                case("order", "FAIL", &["total: expected 2450, observed 2400"]),
                case("refund", "TIMEOUT", &["phone: step timed out"]),
                case("empty", "INCONCLUSIVE", &[]),
                case("later", "CANCELLED", &[]),
            ],
        );
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        let totals = r#"tests="5" failures="1" errors="2" skipped="1" time="7.500""#;
        assert!(
            xml.contains(&format!(r#"<testsuites name="shop" {totals}>"#)),
            "{xml}"
        );
        assert!(xml.contains(&format!(r#"<testsuite name="shop" {totals}>"#)));
        assert!(xml.contains(
            r#"<testcase classname="shop" name="sign_in" time="1.500">
      <system-out>runs/sign_in/report.json</system-out>"#
        ));
        assert!(xml.contains(
            r#"<failure message="FAIL" type="FAIL">total: expected 2450, observed 2400</failure>"#
        ));
        assert!(
            xml.contains(
                r#"<error message="TIMEOUT" type="TIMEOUT">phone: step timed out</error>"#
            )
        );
        assert!(xml.contains(r#"<error message="INCONCLUSIVE" type="INCONCLUSIVE"></error>"#));
        assert!(xml.contains(r#"<skipped message="CANCELLED"/>"#));
        assert_eq!(xml.matches("<testcase ").count(), 5);
        assert_eq!(xml.matches("</testcase>").count(), 5);
    }

    #[test]
    fn escapes_markup_and_drops_characters_xml_cannot_hold() {
        let xml = render(
            "a&b",
            &[case(
                "x<y>",
                "FAIL",
                &["\"q\" & 'a' <b>\u{0}\u{1b}[31m\tok"],
            )],
        );
        assert!(xml.contains(r#"<testsuites name="a&amp;b""#));
        assert!(xml.contains(r#"name="x&lt;y&gt;""#));
        assert!(xml.contains("&quot;q&quot; &amp; &apos;a&apos; &lt;b&gt;[31m\tok</failure>"));
        assert!(!xml.contains('\u{0}') && !xml.contains('\u{1b}'));
    }
}
