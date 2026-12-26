//! JUnit XML, which most CI systems read.

pub struct Case {
    pub name: String,
    pub seconds: f64,
    pub result: CaseResult,
}

pub enum CaseResult {
    Pass,
    Fail(String),
    Skip(String),
}

pub fn render(suite: &str, cases: &[Case]) -> String {
    let count =
        |wanted: fn(&CaseResult) -> bool| cases.iter().filter(|c| wanted(&c.result)).count();
    let failures = count(|r| matches!(r, CaseResult::Fail(_)));
    let skipped = count(|r| matches!(r, CaseResult::Skip(_)));
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n  <testsuite name=\"{}\" \
         tests=\"{}\" failures=\"{failures}\" skipped=\"{skipped}\">\n",
        escape(suite),
        cases.len(),
    );
    for case in cases {
        let head = format!(
            "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"",
            escape(suite),
            escape(&case.name),
            case.seconds
        );
        let body = match &case.result {
            CaseResult::Pass => None,
            CaseResult::Fail(why) => Some(format!("<failure message=\"{}\"/>", escape(why))),
            CaseResult::Skip(why) => Some(format!("<skipped message=\"{}\"/>", escape(why))),
        };
        xml += &match body {
            None => format!("{head}/>\n"),
            Some(body) => format!("{head}>{body}</testcase>\n"),
        };
    }
    xml + "  </testsuite>\n</testsuites>\n"
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            // XML 1.0 has no form for the other control characters.
            c if c.is_control() && c != '\t' => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_valid_for_each_text() {
        let case = |result| Case { name: "a<b".into(), seconds: 0.5, result };
        let fail = CaseResult::Fail("\"x\" & \u{1b}[31m\ny".into());
        let xml =
            render("s", &[case(CaseResult::Pass), case(fail), case(CaseResult::Skip("no".into()))]);
        assert!(xml.contains("tests=\"3\" failures=\"1\" skipped=\"1\""), "{xml}");
        assert!(xml.contains("message=\"&quot;x&quot; &amp; \u{fffd}[31m&#10;y\""), "{xml}");
        assert_eq!(xml.matches("name=\"a&lt;b\"").count(), 3);
    }
}
