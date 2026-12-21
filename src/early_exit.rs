//! Explanations at conditional returns (ER001) and loop skips (ER003).

use crate::flow::explanatory_group;
use crate::model::{ByteSpan, Level};
use crate::registry::{Finding, Rule, RuleDefinition};
use crate::source::{BodyKind, Comment, SourceContext};

/// Require a reason at each explicit return in a conditional branch.
pub struct EarlyReturnRule;

impl Rule for EarlyReturnRule {
    fn definition(&self) -> RuleDefinition {
        RuleDefinition {
            id: "ER001",
            name: "early-return-comments",
            description: "Explain a return in an if, else, or let-else branch directly above the return",
            default_level: Level::Warning,
            options: Vec::new(),
        }
    }

    fn check(
        &self,
        context: &SourceContext,
        _options: &toml::Table,
    ) -> Result<Vec<Finding>, String> {
        let returns = context
            .bodies
            .iter()
            .filter(|body| {
                body.in_scope && matches!(body.kind, BodyKind::Branch | BodyKind::LetElse)
            })
            .flat_map(|body| &body.statements)
            .filter(|statement| {
                statement.expression_kind == "return_expression"
                    && context.includes_statement(statement)
            })
            .map(|statement| statement.expression);
        Ok(unexplained_exits(
            context,
            returns,
            "add a comment directly above this return to explain the early exit",
        ))
    }
}

/// Require a reason for skipping the rest of a loop iteration.
pub struct ContinueRule;

impl Rule for ContinueRule {
    fn definition(&self) -> RuleDefinition {
        RuleDefinition {
            id: "ER003",
            name: "continue-comments",
            description: "Each continue needs a comment directly above it explaining why the loop moves on",
            default_level: Level::Warning,
            options: Vec::new(),
        }
    }

    fn check(
        &self,
        context: &SourceContext,
        _options: &toml::Table,
    ) -> Result<Vec<Finding>, String> {
        Ok(unexplained_exits(
            context,
            context.continues.iter().copied(),
            "add a comment directly above this continue to explain why the loop moves on",
        ))
    }
}

/// Each exit has its own explanation and exact suppression target.
fn unexplained_exits(
    context: &SourceContext,
    exits: impl Iterator<Item = ByteSpan>,
    message: &str,
) -> Vec<Finding> {
    exits
        .filter_map(|span| {
            let comments = exit_comments(context, span.start);
            (!explanatory_group(&comments)).then(|| Finding {
                message: message.into(),
                span,
                target: span,
                annotations: comments.iter().map(|comment| comment.span).collect(),
            })
        })
        .collect()
}

/// Collect only the unbroken group of standalone comments just above the exit.
fn exit_comments(context: &SourceContext, mut boundary: usize) -> Vec<&Comment> {
    let mut group = Vec::new();
    let end = context
        .comments
        .partition_point(|comment| comment.span.end <= boundary);
    for comment in context.comments[..end].iter().rev() {
        // Never borrow an explanation across a blank line or an intervening attribute.
        let gap = &context.text[comment.span.end..boundary];
        if !comment.standalone
            || comment.is_doc
            || !gap.trim().is_empty()
            || gap.bytes().filter(|byte| *byte == b'\n').count() > 1
        {
            break;
        }
        group.push(comment);
        boundary = comment.span.start;
    }
    group
}

#[cfg(test)]
mod tests {
    //! Exercise exit ownership and comment boundaries in real Rust syntax.

    use super::*;

    /// Run ER001 alone so other body policies cannot affect the result.
    fn lint(source: &str, include_tests: bool) -> Vec<Finding> {
        let context = SourceContext::parse("src/example.rs", source.as_bytes(), include_tests)
            .expect("valid test source");
        EarlyReturnRule
            .check(&context, &toml::Table::new())
            .unwrap()
    }

    /// Semicolons, values, and branch length do not affect eligibility.
    #[test]
    fn each_branch_owns_its_returns() {
        let source = "fn f() { if let Some(x) = value { return x } else if busy() { log(); return; } else { return 0; } }";
        let spans: Vec<_> = lint(source, false)
            .into_iter()
            .map(|finding| &source[finding.span.start..finding.span.end])
            .collect();
        assert_eq!(spans, ["return x", "return", "return 0"]);
    }

    /// The return owns the explanation even when a pattern selects the branch.
    #[test]
    fn let_else_returns_need_a_local_reason() {
        let source = "fn f() {\n// Find the parent.\nlet Some(x) = parent else { return None; }; }";
        let findings = lint(source, false);
        assert_eq!(findings.len(), 1);
        let span = findings[0].span;
        assert_eq!(&source[span.start..span.end], "return None");
        let explained =
            source.replace("return None;", "\n// The root has no parent.\nreturn None;");
        assert!(lint(&explained, false).is_empty());
        assert!(lint("fn f() { match x { None => { return; } _ => {} } }", false).is_empty());
    }

    /// A continue can be a direct match value without a containing arm block.
    #[test]
    fn continue_labels_and_unbraced_arms_keep_exact_spans() {
        let source = r#"fn run() {
            'outer: for item in items {
                // A loop comment cannot explain the exits below.
                match item {
                    // A comment on the arm is too far away.
                    None => continue,
                    Some(x) => {
                        if x == 0 { continue 'outer; }
                        if x < 0 {
                            // Negative values belong to another batch.
                            continue;
                        }
                    }
                }
            }
        }"#;
        let context = SourceContext::parse("src/example.rs", source.as_bytes(), false).unwrap();
        let findings = ContinueRule.check(&context, &toml::Table::new()).unwrap();
        let spans: Vec<_> = findings.iter().map(|f| context.slice(f.span)).collect();
        assert_eq!(spans, ["continue", "continue 'outer"]);
    }

    /// Scope exclusions apply even to an attribute on an individual continue.
    #[test]
    fn continue_respects_scope_and_ignores_other_exits() {
        let source = r#"
            const fn c() { loop { continue; } }
            #[test] fn t() { loop { continue; } }
            fn f() { loop { #[cfg(test)] continue; opaque!(continue); break; } }
        "#;
        for (include_tests, expected) in [(false, 0), (true, 2)] {
            let context =
                SourceContext::parse("src/example.rs", source.as_bytes(), include_tests).unwrap();
            let findings = ContinueRule.check(&context, &toml::Table::new()).unwrap();
            assert_eq!(findings.len(), expected);
        }
    }

    /// An explanation must be adjacent to the return and belong to it.
    #[test]
    fn only_adjacent_explanations_count() {
        for (prefix, pass) in [
            ("// The queue has no more work.\n", true),
            ("/* The cached value is still valid. */\n", true),
            (
                "// The worker owns the lease\r\n// until the next tick.\r\n",
                true,
            ),
            ("// The result is cached.\n\n", false),
            ("// The result is cached.\nsave();\n", false),
            ("save(); // Save the result.\n", false),
            ("// TODO\n", false),
            ("/// Function docs.\n", false),
            ("// SPDX-License-Identifier: MIT\n", false),
            ("// evenflow: allow(FC001): The order is clear.\n", false),
        ] {
            let source = format!("fn f() {{ if done {{\n{prefix}return; }} }}");
            assert_eq!(lint(&source, false).is_empty(), pass, "{prefix:?}");
        }
    }

    /// Nested functions, closures, macros, and ordinary values are not branch exits.
    #[test]
    fn unrelated_expressions_are_out_of_scope() {
        for source in [
            "fn f() { return 1; }",
            "fn f() { if ready { 1 } else { 2 } }",
            "fn f() { if ready { let f = || { return; }; fn inner() { return; } } }",
            "fn f() { if ready { maybe!(return 1); work()?; } }",
            "const fn f() { if ready { return; } }",
        ] {
            assert!(lint(source, false).is_empty(), "{source}");
        }
    }

    /// A test-only attribute may decorate the return or an enclosing item.
    #[test]
    fn test_scope_applies_to_individual_returns() {
        let source = "#[test] fn t() { if x { return; } } fn f() { if x { #[cfg(test)] return; } }";
        assert!(lint(source, false).is_empty());
        assert_eq!(lint(source, true).len(), 2);
    }
}
