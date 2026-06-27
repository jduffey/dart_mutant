//! JUnit XML report generation.

use crate::mutation::MutantStatus;
use crate::report::MutationResult;
use crate::runner::MutantTestResult;
use anyhow::{Context, Result};
use std::fmt::Write as _;
use std::path::Path;

pub(crate) fn generate(
    result: &MutationResult,
    test_results: &[MutantTestResult],
    output_path: &Path,
) -> Result<()> {
    let xml = junit_xml(result, test_results);
    std::fs::create_dir_all(output_path.parent().unwrap_or(Path::new(".")))?;
    std::fs::write(output_path, xml).context("Failed to write JUnit report")?;
    Ok(())
}

fn junit_xml(result: &MutationResult, test_results: &[MutantTestResult]) -> String {
    let mut xml = String::new();
    push_header(&mut xml, result);
    for test_result in test_results {
        push_testcase(&mut xml, test_result);
    }
    xml.push_str("</testsuite>\n");
    xml
}

fn push_header(xml: &mut String, result: &MutationResult) {
    let failures = result.survived + result.timeout;
    let _ = writeln!(xml, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        xml,
        r#"<testsuite name="dart_mutant" tests="{}" failures="{failures}" errors="{}" skipped="{}">"#,
        result.total, result.errors, result.no_coverage
    );
    push_properties(xml, result);
}

fn push_properties(xml: &mut String, result: &MutationResult) {
    xml.push_str("  <properties>\n");
    push_property(
        xml,
        "mutationScore",
        &format!("{:.2}", result.mutation_score),
    );
    push_property(xml, "killed", &result.killed.to_string());
    push_property(xml, "survived", &result.survived.to_string());
    push_property(xml, "timeout", &result.timeout.to_string());
    push_property(xml, "noCoverage", &result.no_coverage.to_string());
    push_property(xml, "errors", &result.errors.to_string());
    xml.push_str("  </properties>\n");
}

fn push_property(xml: &mut String, name: &str, value: &str) {
    let _ = writeln!(
        xml,
        r#"    <property name="{}" value="{}"/>"#,
        xml_escape(name),
        xml_escape(value)
    );
}

fn push_testcase(xml: &mut String, result: &MutantTestResult) {
    let mutation = &result.mutation;
    let classname = mutation.location.file.display().to_string();
    let name = format!("{}:{}", mutation.id, mutation.operator.name());
    let time = result.duration.as_secs_f64();
    let _ = writeln!(
        xml,
        r#"  <testcase classname="{}" name="{}" time="{time:.3}">"#,
        xml_escape(&classname),
        xml_escape(&name)
    );
    push_status_element(xml, result);
    xml.push_str("  </testcase>\n");
}

fn push_status_element(xml: &mut String, result: &MutantTestResult) {
    match result.status {
        MutantStatus::Killed => {}
        MutantStatus::Survived => push_failure(xml, "Survived", "Mutant survived", result),
        MutantStatus::Timeout => push_failure(xml, "Timeout", "Mutant timed out", result),
        MutantStatus::NoCoverage => push_skipped(xml, "NoCoverage"),
        MutantStatus::Error | MutantStatus::Pending => push_error(xml, result),
    }
}

fn push_failure(xml: &mut String, kind: &str, message: &str, result: &MutantTestResult) {
    let _ = writeln!(
        xml,
        r#"    <failure type="{}" message="{}">{}</failure>"#,
        xml_escape(kind),
        xml_escape(message),
        xml_escape(&status_details(result))
    );
}

fn push_skipped(xml: &mut String, message: &str) {
    let _ = writeln!(xml, r#"    <skipped message="{}"/>"#, xml_escape(message));
}

fn push_error(xml: &mut String, result: &MutantTestResult) {
    let _ = writeln!(
        xml,
        r#"    <error type="Error" message="Mutation runner error">{}</error>"#,
        xml_escape(&status_details(result))
    );
}

fn status_details(result: &MutantTestResult) -> String {
    result
        .error
        .as_ref()
        .or(result.output.as_ref())
        .cloned()
        .unwrap_or_else(|| result.mutation.description.clone())
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutation::{Mutation, MutationOperator, SourceLocation};
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn junit_properties_preserve_status_counts() {
        let results = vec![
            result(MutantStatus::Killed, "k"),
            result(MutantStatus::Survived, "s"),
            result(MutantStatus::Timeout, "t"),
            result(MutantStatus::NoCoverage, "n"),
            result(MutantStatus::Error, "e"),
        ];
        let summary = MutationResult::from_results(&results);
        let xml = junit_xml(&summary, &results);
        assert!(xml.contains(r#"failures="2" errors="1" skipped="1""#));
        assert!(xml.contains(r#"name="timeout" value="1""#));
        assert!(xml.contains(r#"<skipped message="NoCoverage"/>"#));
    }

    fn result(status: MutantStatus, id: &str) -> MutantTestResult {
        MutantTestResult {
            mutation: mutation(id),
            status,
            duration: Duration::ZERO,
            output: None,
            error: Some("details".to_owned()),
        }
    }

    fn mutation(id: &str) -> Mutation {
        Mutation {
            id: id.to_owned(),
            location: SourceLocation {
                file: PathBuf::from("lib/calc.dart"),
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 2,
                byte_start: 0,
                byte_end: 1,
            },
            operator: MutationOperator::Arithmetic,
            original: "+".to_owned(),
            mutated: "-".to_owned(),
            description: "test".to_owned(),
            replacements: vec!["-".to_owned()],
            ai_suggested: false,
            ai_confidence: None,
        }
    }
}
