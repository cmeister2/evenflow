# Evenflow

Evenflow is an opinionated Rust source linter that runs alongside Clippy. It uses
Tree-sitter to check source structure and comments without building your project.
By default, it expects an opening comment in each substantial nested block.
It also warns when a `continue` or a direct `return` in an `if`, `else`, or
`let ... else` branch lacks a comment directly above it.

## Install and run

Install the Python package (CPython 3.10 or newer):

```sh
python -m pip install evenflow
```

Or install the Rust executable (Rust 1.90 or newer):

```sh
cargo install --locked evenflow
```

Both installations provide the same command:

```sh
evenflow check
evenflow check src/ worker/src/
evenflow check . --strict
evenflow check . --format json
evenflow rules
```

Prebuilt binaries are available from
[GitHub Releases](https://github.com/cmeister2/evenflow/releases).

## Library usage

Python calls the Rust scanner directly; no subprocess or Rust toolchain is
needed when installing a wheel:

```python
import evenflow

report = evenflow.check(["src/"], working_directory="/path/to/project", strict=True)
for diagnostic in report["diagnostics"]:
    print(diagnostic["rule"], diagnostic["message"])
```

`check()` returns the [JSON report schema](docs/DIAGNOSTICS.md) as a dictionary,
including lint and operational errors. It does not print or change the working
directory. Omit paths to scan the working directory. `python -m evenflow` runs
the CLI, and `evenflow.main(args)` returns its exit status.

Rust callers can depend on the `evenflow` crate and use
`evenflow::runner::run(working_directory, paths, strict)` to obtain a
`evenflow::model::Report`; `report.exit_code()` applies CLI exit semantics.
The Rust API is not yet stable. Python bindings are optional and are enabled by
Maturin; ordinary Cargo builds do not require Python.

## GitHub Action

Call Evenflow from another repository's workflow after checking out that
repository:

```yaml
name: Evenflow

on: [push, pull_request]

permissions:
  contents: read

jobs:
  lint:
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262 # v4
      - uses: cmeister2/evenflow@main
```

The action downloads a prebuilt binary, verifies it against the release's
`SHA256SUMS`, and runs `evenflow check` with text diagnostics. No Rust toolchain
or project build is required. Supported runners are Linux x64, macOS ARM64, and
Windows x64; other operating system and architecture combinations fail with an
error.

For reproducible CI, pin the action to a release commit. Replace `<SHA>` with
the full commit SHA and `X.Y.Z` with its [release tag](https://github.com/cmeister2/evenflow/releases).

```yaml
- uses: cmeister2/evenflow@<SHA> # X.Y.Z
```

[Renovate](https://docs.renovatebot.com/modules/manager/github-actions/#digest-pinning-and-updating)
uses the comment to update the SHA and tag together. Omit `with.version` so
the binary follows the action. Action releases through `0.3.3` still default
to `latest`, so upgrade the action before removing an existing version input.

With a full SHA, the action looks up the commit's tags on GitHub and requires
exactly one stable `X.Y.Z` tag. With an exact release tag, it uses that version
directly. Both require a published stable release. `@main` and local runs
(`uses: ./`) use the latest stable release. For other refs, set `version`.

| Input | Default | Meaning |
| --- | --- | --- |
| `version` | From the action ref | Override the binary version with `latest` or an exact release such as `0.3.3` without a `v` prefix. |
| `paths` | `.` | Files or directories, one per line, relative to `working-directory`. |
| `working-directory` | `.` | Directory to scan from, relative to `GITHUB_WORKSPACE`. |
| `strict` | `true` | Promote enabled warnings to errors. Set `false` to respect configured rule severities. |
| `token` | `${{ github.token }}` | Token used only to read tags, releases, and assets from GitHub. |

To scan part of a repository and allow configured warnings:

```yaml
- uses: cmeister2/evenflow@main
  with:
    working-directory: crates/service
    paths: |
      src/
      examples/request.rs
    strict: 'false'
```

Configuration discovery starts from `working-directory` using the same
`evenflow.toml` rules as the CLI. The action preserves CLI exit statuses: `0`
passes, `1` fails for error-level lint findings, and `2` fails for tool or analysis
errors. Its default strict mode also fails on warnings.

## Documentation

- [Bundled rules](docs/RULES.md): behavior, examples, and exemptions.
- [Scope and coverage](docs/SCOPE.md): checked code, exclusions, and macro limitations.
- [Diagnostics and exit status](docs/DIAGNOSTICS.md): text output, JSON schema, and exit codes.
- [Development](DEVELOPMENT.md): prerequisites, local commands, and adding rules.

## Configuration and selection

Evenflow discovers the nearest ancestor of the working directory containing
`evenflow.toml`; that directory becomes the scan root. Without a configuration
file, the working directory is the root. Ancestor configurations are not merged,
and the target project's Cargo manifest is not required.

```toml
exclude = ["src/bindings/**", "src/test_support/**"]
include-tests = false
```

Set rule levels to `off`, `warning`, or `error` in `[rules]`, using IDs listed by
`evenflow rules`. Omitted rules use their registered defaults. Warnings do not
fail a run unless `--strict` promotes them to errors. Strict mode does not enable
disabled rules. Unknown settings, rule IDs, options, and invalid types are errors,
even when the affected rule is off. `evenflow rules` also lists defaults,
descriptions, and available options.

`check` accepts Rust files or directories and defaults to the working directory.
It recursively selects `.rs` files, applies exclusions, deduplicates overlapping
inputs, and scans in stable path order. Exclusion globs use `/` relative to the
root; `**/` matches zero or more directories. Directory symlinks are not followed,
and resolved paths must stay within the root. Explicit missing, unreadable, or
non-Rust inputs, and a selection with no files after exclusions, are errors.

## Local suppressions

Use a standalone ordinary comment with one rule ID and a non-empty reason.
In this template, replace `RULE_ID` with an ID listed by `evenflow rules`:

```text
// evenflow: allow(RULE_ID): Explain why this exception is needed.
```

For FC001 and LG001, put the directive before the construct or its first
executable statement. It applies only to that body. Put ER001 directives
directly above the `return` and ER003 directives directly above the `continue`.
Adjacent directives may address different rules. Mentioning `evenflow:` inside
other prose does not activate one.

Malformed, trailing, misplaced, unknown-ID, and unused directives are analysis
errors. Directives for known disabled rules are inactive rather than unused;
unused checks run only for successfully analyzed files with the rule enabled.
Analysis errors and coverage notes cannot be suppressed. Use explicit file
exclusions for unsupported source. File-wide and baseline suppressions are not
supported.

## License

Licensed under either [Apache License 2.0](LICENSE-APACHE) or
[MIT License](LICENSE-MIT), at your option.
