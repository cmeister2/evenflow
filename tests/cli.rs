//! Exercise discovery, configuration, diagnostics, and exit policy through the executable.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

/// Distinguish parallel fixture directories within one test process.
static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

/// An isolated project directory deleted after its test finishes.
struct Project {
    /// Absolute directory passed to the command as its working directory.
    root: PathBuf,
}

impl Project {
    /// Create an isolated directory outside any project configuration.
    fn new() -> Self {
        let number = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("evenflow-cli-{}-{number}", std::process::id()));
        fs::create_dir_all(&root).expect("create temporary project");
        Self { root }
    }

    /// Write a project file, creating any parent directories first.
    fn write(&self, path: &str, content: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().expect("fixture file has parent"))
            .expect("create fixture parent");
        fs::write(path, content).expect("write fixture");
    }

    /// Run the built executable from this project directory.
    fn run(&self, arguments: &[&str]) -> Output {
        self.run_from(&self.root, arguments)
    }

    /// Run the executable from a particular directory under the fixture.
    fn run_from(&self, working_directory: &Path, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_evenflow"))
            .args(arguments)
            .current_dir(working_directory)
            .output()
            .expect("execute evenflow")
    }
}

impl Drop for Project {
    /// Remove temporary fixtures without masking a prior assertion failure.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A missing explanation in a qualifying branch produces one FC001 finding.
const MISSING_COMMENT: &str = "fn work() { if ready() { let a = 1; let b = 2; consume(a, b); } }\n";

/// A substantial body with a flow comment but no entry logging call.
const MISSING_ENTRY: &str = "fn work() { if ready() {\n// Preserve the ordered transaction.\nprepare(); save(); commit(); } }\n";

/// Decode an output document and retain command errors in assertion context.
fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON ({error}): stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

/// Check that a JSON response contains a diagnostic with the requested ID.
fn has_id(document: &Value, id: &str) -> bool {
    document["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .any(|diagnostic| diagnostic["rule"] == id)
}

/// Warnings are advisory until the caller enables strict enforcement.
#[test]
fn strict_promotes_warnings_and_reports_json() {
    let project = Project::new();
    project.write("src/main.rs", MISSING_COMMENT);
    let advisory = project.run(&["check", "--format", "json"]);
    assert_eq!(advisory.status.code(), Some(0));
    assert!(has_id(&json(&advisory), "FC001"));
    let strict = project.run(&["check", ".", "--strict", "--format", "json"]);
    assert_eq!(strict.status.code(), Some(1));
    assert!(has_id(&json(&strict), "FC001"));
}

/// A comment on a guard leaves the return itself unexplained, even in a one-line branch.
#[test]
fn early_return_warnings_point_to_the_return_and_follow_rule_settings() {
    let project = Project::new();
    project.write(
        "main.rs",
        "fn work() -> usize {\n// Skip empty batches.\nif empty() { return 0; }\ncount()\n}",
    );
    let advisory = project.run(&["check", "--format", "json"]);
    assert_eq!(advisory.status.code(), Some(0));
    let report = json(&advisory);
    let findings = report["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["rule"], "ER001");
    assert_eq!(findings[0]["severity"], "warning");
    assert_eq!(findings[0]["range"]["start"]["line"], 3);
    assert_eq!(findings[0]["range"]["start"]["column"], 14);
    assert_eq!(findings[0]["range"]["end"]["column"], 22);

    let args = ["check", "--strict", "--format", "json"];
    let strict = project.run(&args);
    assert_eq!(strict.status.code(), Some(1));
    assert_eq!(json(&strict)["diagnostics"][0]["severity"], "error");
    project.write("evenflow.toml", "[rules]\nER001 = \"off\"\n");
    let disabled = project.run(&args);
    assert_eq!(disabled.status.code(), Some(0));
    assert!(!has_id(&json(&disabled), "ER001"));
}

/// An opening flow comment and an explanation at the exit serve independent rules.
#[test]
fn early_return_requires_its_own_explanation_after_other_work() {
    let project = Project::new();
    let source = r#"fn work() {
    if failed() {
        // Undo the transaction before releasing its lock.
        rollback();
        unlock();
        return;
    }
    commit();
}"#;
    let args = ["check", "--strict", "--format", "json"];
    project.write("main.rs", source);
    let missing = project.run(&args);
    assert_eq!(missing.status.code(), Some(1));
    let report = json(&missing);
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(report["diagnostics"][0]["rule"], "ER001");
    assert_eq!(report["diagnostics"][0]["range"]["start"]["line"], 6);

    let explained = source.replace(
        "return;",
        "// The transaction no longer exists, so skip the commit.\n        return;",
    );
    project.write("main.rs", &explained);
    let output = project.run(&args);
    assert_eq!(output.status.code(), Some(0));
    assert!(!has_id(&json(&output), "ER001"));
}

/// A nested return produces one finding, independent of a suppressed outer return.
#[test]
fn early_return_suppression_targets_only_the_following_return() {
    let project = Project::new();
    project.write(
        "main.rs",
        r#"fn work() -> usize {
    if cached() {
        if stale() { return 0; }
        // evenflow: allow(ER001): The cache hit path mirrors the protocol.
        return cached_count();
    }
    count()
}"#,
    );
    let output = project.run(&["check", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(report["diagnostics"][0]["rule"], "ER001");
    assert_eq!(report["diagnostics"][0]["range"]["start"]["line"], 3);

    project.write(
        "main.rs",
        "fn work() {\n// evenflow: allow(ER001): Skip empty batches.\nif empty() { return; }\n}",
    );
    let misplaced = project.run(&["check", "--format", "json"]);
    assert_eq!(misplaced.status.code(), Some(2));
    let report = json(&misplaced);
    assert!(has_id(&report, "EF000"));
    assert!(has_id(&report, "ER001"));
}

/// Each exit has its own rule level and only the annotated continue is suppressed.
#[test]
fn let_else_exit_rules_are_independent() {
    let project = Project::new();
    project.write(
        "main.rs",
        r#"fn work() {
    let Some(items) = batch() else { return; };
    for item in items {
        // Each item must have a valid key before processing.
        let Some(key) = item.key() else { continue; };
        if seen(key) {
            // evenflow: allow(ER003): Duplicate records share a key.
            continue;
        }
        process(key);
    }
}"#,
    );
    let args = ["check", "--strict", "--format", "json"];
    let default = project.run(&["check", "--format", "json"]);
    assert_eq!(default.status.code(), Some(0));
    let report = json(&default);
    let findings = report["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["rule"], "ER001");
    assert_eq!(findings[1]["rule"], "ER003");
    assert_eq!(findings[1]["severity"], "warning");
    assert_eq!(findings[1]["range"]["start"]["line"], 5);

    project.write("evenflow.toml", "[rules]\nER001 = \"off\"\n");
    let strict = project.run(&args);
    assert_eq!(strict.status.code(), Some(1));
    let report = json(&strict);
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(report["diagnostics"][0]["rule"], "ER003");
    assert_eq!(report["diagnostics"][0]["severity"], "error");

    project.write("evenflow.toml", "[rules]\nER003 = \"off\"\n");
    let report = json(&project.run(&args));
    assert_eq!(report["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(report["diagnostics"][0]["rule"], "ER001");
}

/// Only an explanation occupying the start of the body satisfies FC001.
#[test]
fn flow_comments_must_precede_every_item_inside_their_body() {
    let cases = [
        (
            "outside",
            "fn work() {\n// Keep the transaction ordered.\nif ready() { prepare(); save(); commit(); } }\n",
            true,
        ),
        (
            "inside",
            "fn work() { if ready() {\n// Keep the transaction ordered.\nprepare(); save(); commit(); } }\n",
            false,
        ),
        (
            "after_statement",
            "fn work() { if ready() { prepare();\n// Keep the remaining transaction ordered.\nsave(); commit(); } }\n",
            true,
        ),
        (
            "after_item",
            "fn work() { if ready() { fn helper() {}\n// Keep the transaction ordered.\nprepare(); save(); commit(); } }\n",
            true,
        ),
    ];
    for (name, source, missing) in cases {
        let project = Project::new();
        project.write("main.rs", source);
        let output = project.run(&["check", "main.rs", "--strict", "--format", "json"]);
        assert_eq!(output.status.code(), Some(i32::from(missing)), "{name}");
        let report = json(&output);
        assert_eq!(report["summary"]["analysis_completed"], true, "{name}");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics array");
        assert_eq!(diagnostics.len(), usize::from(missing), "{name}");
        if missing {
            assert_eq!(diagnostics[0]["rule"], "FC001", "{name}");
        }
    }
}

/// A summary above an if/else remains valid alongside separate flow comments in its arms.
#[test]
fn outside_summaries_coexist_with_each_arms_own_flow_comment() {
    let complete = r#"fn work() {
    // Choose normal persistence or recovery according to readiness.
    if ready() {
        // Persist the ordered transaction before announcing completion.
        prepare(); save(); commit();
    } else {
        // Recover the transaction before scheduling another attempt.
        reset(); schedule(); report();
    }
}
"#;
    let short = r#"fn work() {
    // Choose normal persistence or recovery according to readiness.
    if ready() { save(); commit(); } else { reset(); report(); }
}
"#;
    let missing = complete.replace(
        "        // Recover the transaction before scheduling another attempt.\n",
        "",
    );
    for (name, source, missing_line) in [
        ("complete", complete, None),
        ("short", short, None),
        ("missing_else_flow", missing.as_str(), Some(6)),
    ] {
        let project = Project::new();
        project.write("main.rs", source);
        let output = project.run(&["check", "main.rs", "--strict", "--format", "json"]);
        assert_eq!(
            output.status.code(),
            Some(i32::from(missing_line.is_some())),
            "{name}"
        );
        let report = json(&output);
        assert_eq!(report["summary"]["analysis_completed"], true, "{name}");
        let diagnostics = report["diagnostics"].as_array().expect("diagnostics array");
        assert_eq!(
            diagnostics.len(),
            usize::from(missing_line.is_some()),
            "{name}"
        );
        if let Some(line) = missing_line {
            assert_eq!(diagnostics[0]["rule"], "FC001", "{name}");
            assert_eq!(diagnostics[0]["range"]["start"]["line"], line, "{name}");
        }
    }
}

/// A comment inside an outer body cannot stand in for the nested body's own entry comment.
#[test]
fn nested_body_still_needs_its_own_first_comment() {
    let project = Project::new();
    project.write(
        "main.rs",
        "fn work() {\n\
             if ready() {\n\
                 // Keep preparation and completion around the retry.\n\
                 prepare();\n\
                 // This explanation is outside the nested retry body.\n\
                 if should_retry() {\n\
                     fetch(); validate(); retry();\n\
                 }\n\
                 finish();\n\
             }\n\
         }\n",
    );
    let output = project.run(&["check", "main.rs", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    let diagnostics = report["diagnostics"].as_array().expect("diagnostics array");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["rule"], "FC001");
    assert_eq!(diagnostics[0]["range"]["start"]["line"], 6);
}

/// Flow-comment placement does not change reasoned suppressions above a construct.
#[test]
fn outside_suppression_still_applies_to_the_following_body() {
    let project = Project::new();
    project.write(
        "main.rs",
        "fn work() {\n// evenflow: allow(FC001): Preserve this deliberately implicit transaction.\nif ready() { prepare(); save(); commit(); } }\n",
    );
    let output = project.run(&["check", "main.rs", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let report = json(&output);
    assert_eq!(report["summary"]["analysis_completed"], true);
    assert!(report["diagnostics"].as_array().unwrap().is_empty());
}

/// Strict mode retains the configured disabled state of a rule.
#[test]
fn off_rule_remains_off_in_strict_mode() {
    let project = Project::new();
    project.write("src/main.rs", MISSING_COMMENT);
    project.write("evenflow.toml", "[rules]\nFC001 = \"off\"\n");
    let output = project.run(&["check", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(!has_id(&json(&output), "FC001"));
}

/// Overlapping file and directory inputs select a file exactly once.
#[test]
fn overlapping_inputs_are_deduplicated() {
    let project = Project::new();
    project.write("src/a.rs", MISSING_COMMENT);
    let output = project.run(&["check", ".", "src", "src/a.rs", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    assert_eq!(document["summary"]["selected_files"], 1);
    assert_eq!(document["summary"]["analyzed_files"], 1);
    assert_eq!(document["diagnostics"].as_array().unwrap().len(), 1);
}

/// Configuration discovery uses the nearest ancestor and root-relative globs.
#[test]
fn nearest_configuration_sets_scan_root_without_merging() {
    let project = Project::new();
    project.write("evenflow.toml", "[rules]\nFC001 = \"off\"\n");
    project.write(
        "nested/evenflow.toml",
        "exclude = [\"src/skip/**\"]\n[rules]\nFC001 = \"error\"\n",
    );
    project.write("nested/src/skip/ignored.rs", "this is not Rust");
    project.write("nested/src/main.rs", MISSING_COMMENT);
    let output = project.run_from(
        &project.root.join("nested/src"),
        &["check", "--format", "json"],
    );
    assert_eq!(output.status.code(), Some(1));
    let document = json(&output);
    assert_eq!(document["summary"]["selected_files"], 1);
    assert_eq!(document["diagnostics"][0]["path"], "src/main.rs");
}

/// A malformed nearest configuration cannot fall back to a valid ancestor.
#[test]
fn invalid_nearest_configuration_is_not_ignored() {
    let project = Project::new();
    project.write("evenflow.toml", "[rules]\nFC001 = \"off\"\n");
    project.write("nested/evenflow.toml", "include-tests = \"wrong type\"\n");
    project.write("nested/main.rs", "fn main() {}\n");
    let output = project.run_from(&project.root.join("nested"), &["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    let document = json(&output);
    assert!(has_id(&document, "EF000"));
    assert_eq!(document["summary"]["selected_files"], 0);
}

/// Build output, generated code, and test paths are skipped before parsing.
#[test]
fn default_path_exclusions_prevent_parsing_invalid_fixtures() {
    let project = Project::new();
    project.write("src/lib.rs", "fn production() {}\n");
    for path in [
        "target/broken.rs",
        "generated/broken.rs",
        "tests/broken.rs",
        "src/tests.rs",
        "src/bindings_autogenerated.rs",
    ] {
        project.write(path, "not valid Rust");
    }
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["summary"]["selected_files"], 1);
}

/// Test inclusion does not lift generated-code or build-output exclusions.
#[test]
fn include_tests_only_lifts_test_exclusions() {
    let project = Project::new();
    project.write("evenflow.toml", "include-tests = true\n");
    project.write("tests/check.rs", MISSING_COMMENT);
    project.write("target/broken.rs", "not Rust");
    project.write("generated/broken.rs", "not Rust");
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    assert_eq!(document["summary"]["selected_files"], 1);
    assert!(has_id(&document, "FC001"));
}

/// Production items remain checked in a file containing both test mechanisms.
#[test]
fn inline_tests_do_not_hide_neighboring_production_code() {
    let project = Project::new();
    project.write(
        "src/lib.rs",
        "fn production() { if ready() { prepare(); save(); commit(); } }\n\
         #[cfg(test)] mod tests {\n\
             fn helper() { if ready() { prepare(); save(); commit(); } }\n\
         }\n\
         #[test] fn independent_test() { if ready() { prepare(); save(); commit(); } }\n",
    );
    let excluded = project.run(&["check", "--format", "json"]);
    assert_eq!(excluded.status.code(), Some(0));
    assert_eq!(json(&excluded)["summary"]["counts_by_id"]["FC001"], 1);
    project.write("evenflow.toml", "include-tests = true\n");
    let included = project.run(&["check", "--format", "json"]);
    assert_eq!(included.status.code(), Some(0));
    assert_eq!(json(&included)["summary"]["counts_by_id"]["FC001"], 3);
}

/// Double-star directory globs include the zero-directory case.
#[test]
fn double_star_globs_match_files_at_root_and_in_subdirectories() {
    let project = Project::new();
    project.write("evenflow.toml", "exclude = [\"**/skip.rs\"]\n");
    project.write("skip.rs", "not Rust");
    project.write("nested/skip.rs", "not Rust");
    project.write("keep.rs", "fn keep() {}\n");
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["summary"]["selected_files"], 1);
}

/// Unknown top-level configuration keys never silently change behavior.
#[test]
fn unknown_configuration_settings_fail_before_discovery() {
    let project = Project::new();
    project.write("evenflow.toml", "include_test = true\n");
    project.write("main.rs", "fn main() {}\n");
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    let document = json(&output);
    assert!(has_id(&document, "EF000"));
    assert_eq!(document["summary"]["selected_files"], 0);
    assert_eq!(document["summary"]["analysis_completed"], false);
}

/// Disabled rules still reject unknown options and unknown IDs remain errors.
#[test]
fn invalid_rule_settings_fail_before_discovery() {
    for configuration in [
        "[rules]\nUNKNOWN = \"warning\"\n",
        "[rules]\nFC001 = \"quiet\"\n",
        "[rules]\nFC001 = \"off\"\n[options.FC001]\nthreshold = 99\n",
        "[options.UNKNOWN]\nenabled = true\n",
    ] {
        let project = Project::new();
        project.write("evenflow.toml", configuration);
        project.write("main.rs", "fn main() {}\n");
        let output = project.run(&["check", "--format", "json"]);
        assert_eq!(output.status.code(), Some(2), "{configuration}");
        let document = json(&output);
        assert!(has_id(&document, "EF000"));
        assert_eq!(document["summary"]["selected_files"], 0);
    }
}

/// Explicit invalid inputs and an empty final selection produce tool failures.
#[test]
fn missing_non_rust_and_empty_inputs_are_errors() {
    let project = Project::new();
    project.write("notes.txt", "not Rust");
    for arguments in [
        vec!["check", "missing.rs", "--format", "json"],
        vec!["check", "notes.txt", "--format", "json"],
        vec!["check", "--format", "json"],
    ] {
        let output = project.run(&arguments);
        assert_eq!(output.status.code(), Some(2));
        assert!(has_id(&json(&output), "EF000"));
    }
}

/// Independent files continue after one parsing failure and errors beat lints.
#[test]
fn file_failures_do_not_hide_independent_lints() {
    let project = Project::new();
    project.write("a_bad.rs", "fn broken( {\n");
    project.write("z_good.rs", MISSING_COMMENT);
    let output = project.run(&["check", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    let document = json(&output);
    assert!(has_id(&document, "EF000"));
    assert!(has_id(&document, "FC001"));
    assert_eq!(document["summary"]["selected_files"], 2);
    assert_eq!(document["summary"]["analysis_completed"], false);
}

/// File encoding failures are structured analysis errors.
#[test]
fn invalid_utf8_is_not_a_clean_scan() {
    let project = Project::new();
    fs::write(project.root.join("invalid.rs"), [0xff, 0xfe]).unwrap();
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(has_id(&json(&output), "EF000"));
}

/// Explicit unreadable source is a tool error while independent files still finish.
#[cfg(unix)]
#[test]
fn unreadable_explicit_files_fail_without_hiding_other_findings() {
    use std::os::unix::fs::PermissionsExt;

    let project = Project::new();
    project.write("private.rs", "fn private() {}\n");
    project.write("public.rs", MISSING_COMMENT);
    let private = project.root.join("private.rs");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o0)).unwrap();
    if fs::read(&private).is_ok() {
        // Privileged test runners may bypass permission bits; the observable
        // unreadable-file behavior requires a process subject to those bits.
        return;
    }
    let output = project.run(&["check", "private.rs", "public.rs", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    let document = json(&output);
    assert!(has_id(&document, "EF000"));
    assert!(has_id(&document, "FC001"));
    assert_eq!(document["summary"]["selected_files"], 2);
    assert_eq!(document["summary"]["analyzed_files"], 1);
    assert_eq!(document["summary"]["analysis_completed"], false);

    project.write("evenflow.toml", "exclude = [\"private.rs\"]\n");
    let excluded = project.run(&["check", "private.rs", "public.rs", "--format", "json"]);
    let document = json(&excluded);
    assert_eq!(excluded.status.code(), Some(2));
    assert!(has_id(&document, "EF000"));
    assert!(has_id(&document, "FC001"));
    assert_eq!(document["summary"]["selected_files"], 1);
}

/// Source findings are stable regardless of the order of command inputs.
#[test]
fn diagnostics_are_sorted_by_normalized_path() {
    let project = Project::new();
    project.write("z.rs", MISSING_COMMENT);
    project.write("a.rs", MISSING_COMMENT);
    let output = project.run(&["check", "z.rs", "a.rs", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    assert_eq!(document["diagnostics"][0]["path"], "a.rs");
    assert_eq!(document["diagnostics"][1]["path"], "z.rs");
}

/// The rule catalog exposes enforcement defaults and the logging allowlist schema.
#[test]
fn rules_lists_the_bundled_catalog() {
    let project = Project::new();
    let output = project.run(&["rules"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("ER001 [warning]"));
    assert!(text.contains("ER003 [warning]"));
    assert!(text.contains("FC001 [warning]"));
    assert!(!text.contains("FC002"));
    assert!(text.contains("LG001 [off]"));
    assert!(text.contains("entry-logging"));
    assert!(text.contains("allowed (string-list)"));
    let output = project.run(&["rules", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    let rules = document["rules"].as_array().expect("rules array");
    assert_eq!(rules.len(), 4);
    assert_eq!(rules[0]["id"], "ER001");
    assert_eq!(rules[0]["name"], "early-return-comments");
    assert_eq!(rules[0]["default"], "warning");
    assert_eq!(rules[1]["id"], "ER003");
    assert_eq!(rules[1]["name"], "continue-comments");
    assert_eq!(rules[1]["default"], "warning");
    assert_eq!(rules[2]["id"], "FC001");
    assert_eq!(rules[3]["id"], "LG001");
    assert_eq!(rules[3]["default"], "off");
    assert_eq!(rules[3]["options"][0]["name"], "allowed");
    assert_eq!(rules[3]["options"][0]["kind"], "string-list");
}

/// Strict enforcement does not implicitly opt projects into entry logging.
#[test]
fn entry_logging_is_off_by_default_even_in_strict_mode() {
    let project = Project::new();
    project.write("main.rs", MISSING_ENTRY);
    let output = project.run(&["check", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    assert_eq!(document["summary"]["analysis_completed"], true);
    assert!(document["diagnostics"].as_array().unwrap().is_empty());
}

/// An enabled logging rule follows warning, error, strict, and explicit-off policy.
#[test]
fn entry_logging_enforcement_uses_shared_exit_and_severity_policy() {
    for (level, strict, code, severity) in [
        ("warning", false, 0, Some("warning")),
        ("warning", true, 1, Some("error")),
        ("error", false, 1, Some("error")),
        ("off", true, 0, None),
    ] {
        let project = Project::new();
        project.write("main.rs", MISSING_ENTRY);
        project.write("evenflow.toml", &format!("[rules]\nLG001 = \"{level}\"\n"));
        let mut arguments = vec!["check", "main.rs", "--format", "json"];
        if strict {
            arguments.push("--strict");
        }
        let output = project.run(&arguments);
        assert_eq!(output.status.code(), Some(code), "{level}, strict={strict}");
        let document = json(&output);
        assert_eq!(document["summary"]["analysis_completed"], true);
        let diagnostics = document["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), usize::from(severity.is_some()));
        if let Some(severity) = severity {
            assert_eq!(diagnostics[0]["rule"], "LG001");
            assert_eq!(diagnostics[0]["kind"], "lint");
            assert_eq!(diagnostics[0]["severity"], severity);
            assert_eq!(diagnostics[0]["path"], "main.rs");
            assert!(!diagnostics[0]["range"].is_null());
        }
    }
}

/// Both typed and semantic allowlist errors fail before discovery, even while off.
#[test]
fn disabled_entry_logging_still_validates_its_allowlist() {
    for allowed in [
        "7",
        "\"tracing::info!\"",
        "[\"tracing::info!\", 7]",
        "[]",
        "[\"\"]",
        "[\"info!\"]",
        "[\"tracing::info\"]",
        "[\"crate::logging::enter(\"]",
        "[\"tracing::::info!\"]",
        "[\"crate::logging::enter(); other()\"]",
    ] {
        let project = Project::new();
        project.write("main.rs", "fn main() {}\n");
        project.write(
            "evenflow.toml",
            &format!("[rules]\nLG001 = \"off\"\n[options.LG001]\nallowed = {allowed}\n"),
        );
        let output = project.run(&["check", "--format", "json"]);
        assert_eq!(output.status.code(), Some(2), "{allowed}");
        let document = json(&output);
        assert_eq!(document["summary"]["selected_files"], 0, "{allowed}");
        assert_eq!(document["summary"]["analysis_completed"], false);
        assert!(has_id(&document, "EF000"));
        assert_eq!(document["diagnostics"][0]["category"], "configuration");
    }
}

/// Qualified identities, explicit imports, and aliases match without suffix guessing.
#[test]
fn entry_logging_matches_resolved_macro_and_function_identities() {
    let cases = [
        (
            "qualified_macro",
            "",
            "tracing::info!(\"entry\");",
            None,
            false,
        ),
        (
            "imported_macro",
            "use tracing::info;",
            "info!(\"entry\");",
            None,
            false,
        ),
        (
            "macro_alias",
            "use tracing::{info as entry};",
            "entry!(\"entry\");",
            None,
            false,
        ),
        (
            "wrong_qualified_macro",
            "",
            "other::info!(\"entry\");",
            None,
            true,
        ),
        (
            "wrong_import",
            "use other::info;",
            "info!(\"entry\");",
            None,
            true,
        ),
        ("unimported_macro", "", "info!(\"entry\");", None, true),
        ("wrong_namespace", "", "tracing::info();", None, true),
        (
            "qualified_function",
            "mod logging { pub fn enter() {} }",
            "crate::logging::enter();",
            Some("crate::logging::enter()"),
            false,
        ),
        (
            "function_alias",
            "mod logging { pub fn enter() {} } use crate::logging::enter as start;",
            "start();",
            Some("crate::logging::enter()"),
            false,
        ),
        (
            "wrong_function",
            "mod logging { pub fn enter() {} pub fn other() {} }",
            "crate::logging::other();",
            Some("crate::logging::enter()"),
            true,
        ),
    ];
    for (name, imports, entry, allowed, missing) in cases {
        let project = Project::new();
        project.write(
            "main.rs",
            &format!("{imports}\nfn work() {{ if ready() {{\n// Preserve the ordered transaction.\n{entry}\nwork(); finish(); }} }}\n"),
        );
        let mut configuration = "[rules]\nLG001 = \"error\"\n".to_owned();
        if let Some(allowed) = allowed {
            configuration.push_str(&format!("[options.LG001]\nallowed = [\"{allowed}\"]\n"));
        }
        project.write("evenflow.toml", &configuration);
        let output = project.run(&["check", "--format", "json"]);
        assert_eq!(output.status.code(), Some(i32::from(missing)), "{name}");
        let document = json(&output);
        assert_eq!(document["summary"]["analysis_completed"], true, "{name}");
        assert_eq!(has_id(&document, "LG001"), missing, "{name}");
        assert!(!has_id(&document, "FC001"), "{name}");
        assert!(!has_id(&document, "EF000"), "{name}");
        if name == "unimported_macro" {
            assert!(
                document["diagnostics"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("resolve")
            );
        }
    }
}

/// Comments are ignored for entry order; attributes, declarations and nested calls are not.
#[test]
fn entry_logging_requires_the_first_non_comment_item() {
    for (name, first, missing) in [
        (
            "comments",
            "// An additional explanation is harmless.\ntracing::info!(\"entry\"); work(); finish();",
            false,
        ),
        (
            "attribute",
            "#[cfg(feature = \"verbose\")] tracing::info!(\"entry\"); work(); finish();",
            true,
        ),
        (
            "local_function",
            "fn helper() {} tracing::info!(\"entry\"); work(); finish();",
            true,
        ),
        (
            "local_import",
            "use tracing::info; info!(\"entry\"); work(); finish();",
            true,
        ),
        (
            "later_call",
            "work(); tracing::info!(\"entry\"); finish();",
            true,
        ),
        (
            "nested_argument",
            "wrapper(tracing::info!(\"entry\")); work(); finish();",
            true,
        ),
        (
            "initializer",
            "let entry = tracing::info!(\"entry\"); work(); finish();",
            true,
        ),
    ] {
        let project = Project::new();
        project.write("evenflow.toml", "[rules]\nLG001 = \"error\"\n");
        project.write(
            "main.rs",
            &format!(
                "fn work() {{ if ready() {{\n// Preserve the ordered transaction.\n{first}\n}} }}\n"
            ),
        );
        let output = project.run(&["check", "--strict", "--format", "json"]);
        assert_eq!(output.status.code(), Some(i32::from(missing)), "{name}");
        let document = json(&output);
        assert_eq!(document["summary"]["analysis_completed"], true, "{name}");
        assert_eq!(has_id(&document, "LG001"), missing, "{name}");
        assert!(!has_id(&document, "FC001"), "{name}");
    }
}

/// Sibling branches need independent entry calls even when each has a flow comment.
#[test]
fn entry_logging_checks_both_arms_independently() {
    let source = "fn work() { if ready() {\n// Commit the prepared transaction.\ntracing::info!(\"commit\"); work(); finish();\n} else {\n// Recover before retrying.\nprepare(); retry(); finish();\n} }\n";
    let project = Project::new();
    project.write("evenflow.toml", "[rules]\nLG001 = \"error\"\n");
    project.write("main.rs", source);
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let document = json(&output);
    assert_eq!(document["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(document["diagnostics"][0]["rule"], "LG001");
    assert_eq!(document["diagnostics"][0]["range"]["start"]["line"], 4);
    project.write(
        "main.rs",
        &source.replace(
            "prepare(); retry();",
            "tracing::debug!(\"retry\"); retry();",
        ),
    );
    let output = project.run(&["check", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(json(&output)["diagnostics"].as_array().unwrap().is_empty());
}

/// Logging shares the flow rule's scope, statement threshold, and whole-body exemptions.
#[test]
fn entry_logging_uses_the_shared_substantial_body_policy() {
    for source in [
        "fn work() { prepare(); save(); finish(); }",
        "fn work() { if ready() { prepare(); save(); } }",
        "const fn work() { if ready() { prepare(); save(); finish(); } }",
        "fn work() { if ready() { object.a = a; object.b = b; object.c = c; } }",
        "fn work() { if ready() { tracing::warn!(\"one\"); tracing::error!(\"two\"); tracing::warn!(\"three\"); } }",
    ] {
        let project = Project::new();
        project.write("evenflow.toml", "[rules]\nLG001 = \"error\"\n");
        project.write("main.rs", source);
        let output = project.run(&["check", "--strict", "--format", "json"]);
        assert_eq!(output.status.code(), Some(0), "{source}");
        assert!(
            json(&output)["diagnostics"].as_array().unwrap().is_empty(),
            "{source}"
        );
    }
}

/// Coverage notes remain advisory when strict enforcement is enabled.
#[test]
fn macro_coverage_notes_do_not_fail_strict_runs() {
    let project = Project::new();
    project.write("main.rs", "fn main() { custom!({ do_work(); }); }\n");
    let output = project.run(&["check", "--strict", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    assert!(has_id(&document, "EF100"));
    assert_eq!(document["summary"]["analysis_completed"], true);
}

/// Human-readable output keeps operational failures on a separate stream.
#[test]
fn text_streams_separate_findings_and_operational_errors() {
    let project = Project::new();
    project.write("a.rs", MISSING_COMMENT);
    project.write("b.rs", "fn broken( {\n");
    let output = project.run(&["check"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stdout).contains("FC001"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("EF000"));
}

/// CLI argument errors retain the same valid JSON failure envelope as analysis.
#[test]
fn invalid_arguments_still_return_a_json_document() {
    let project = Project::new();
    let output = project.run(&["check", "--unknown-option", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    let document = json(&output);
    assert!(has_id(&document, "EF000"));
    assert_eq!(document["summary"]["selected_files"], 0);
    assert_eq!(document["summary"]["analyzed_files"], 0);
    assert_eq!(document["summary"]["analysis_completed"], false);
}

/// Invalid exclusion syntax fails before selecting any project source.
#[test]
fn invalid_exclusion_patterns_are_configuration_errors() {
    let project = Project::new();
    project.write("evenflow.toml", "exclude = [\"[invalid\"]\n");
    project.write("main.rs", "fn main() {}\n");
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(2));
    let document = json(&output);
    assert!(has_id(&document, "EF000"));
    assert_eq!(document["summary"]["selected_files"], 0);
}

/// A prebuilt executable scans source without finding a Rust toolchain on PATH.
#[test]
fn scanning_does_not_invoke_rust_or_cargo() {
    let project = Project::new();
    project.write("main.rs", "fn main() {}\n");
    let output = Command::new(env!("CARGO_BIN_EXE_evenflow"))
        .args(["check", "--format", "json"])
        .current_dir(&project.root)
        .env("PATH", "/evenflow-no-programs-here")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["summary"]["analyzed_files"], 1);
}

/// Canonical paths deduplicate an in-root source file and its file symlink.
#[cfg(unix)]
#[test]
fn file_symlink_aliases_do_not_duplicate_analysis() {
    use std::os::unix::fs::symlink;

    let project = Project::new();
    project.write("main.rs", MISSING_COMMENT);
    symlink(project.root.join("main.rs"), project.root.join("alias.rs")).unwrap();
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let document = json(&output);
    assert_eq!(document["summary"]["selected_files"], 1);
    assert_eq!(document["diagnostics"].as_array().unwrap().len(), 1);
}

/// Directory symlinks are not traversed and escaping file symlinks fail visibly.
#[cfg(unix)]
#[test]
fn symlink_discovery_cannot_escape_the_scan_root() {
    use std::os::unix::fs::symlink;

    let project = Project::new();
    let outside = Project::new();
    outside.write("external.rs", MISSING_COMMENT);
    project.write("main.rs", "fn main() {}\n");
    symlink(&outside.root, project.root.join("linked_directory")).unwrap();
    let output = project.run(&["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(json(&output)["summary"]["selected_files"], 1);
    symlink(
        outside.root.join("external.rs"),
        project.root.join("escaped.rs"),
    )
    .unwrap();
    let escaped = project.run(&["check", "escaped.rs", "--format", "json"]);
    assert_eq!(escaped.status.code(), Some(2));
    assert!(has_id(&json(&escaped), "EF000"));
}
