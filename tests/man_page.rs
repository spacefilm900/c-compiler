//! Checks that the manual page agrees with the compiler's help and version.

use std::collections::BTreeSet;
use std::process::Command;

const MANUAL: &str = include_str!("../man/hcc.1");

fn run_hcc(arg: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hcc"))
        .arg(arg)
        .output()
        .expect("hcc runs");
    assert!(out.status.success(), "hcc {arg}: {out:?}");
    assert!(out.stderr.is_empty(), "hcc {arg}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Keep each whole option, including a value attached with "=", so that
/// --backend=llvm and --backend=hcc remain distinct.
fn add_options(options: &mut BTreeSet<String>, label: &str) {
    for item in label.split(", ") {
        if let Some(name) = item.split_whitespace().next() {
            options.insert(name.to_string());
        }
    }
}

fn help_options(help: &str) -> BTreeSet<String> {
    let mut options = BTreeSet::new();
    let mut active = false;
    for line in help.lines() {
        if line == "Output:" {
            active = true;
        }
        if line.starts_with("Exit status:") {
            break;
        }
        if !active || line.starts_with("    ") {
            continue;
        }
        let Some(rest) = line.strip_prefix("  ") else {
            continue;
        };
        if !(rest.starts_with('-') || rest.starts_with('@')) {
            continue;
        }
        let end = rest.find("  ").unwrap_or(rest.len());
        let mut label = rest[..end].trim_end();
        if rest.starts_with("-MT, -MQ TARGET") {
            label = "-MT, -MQ TARGET";
        }
        add_options(&mut options, label);
    }
    options
}

fn macro_args(args: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in args.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    result.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        result.push(current);
    }
    result
}

fn plain_tag(line: &str) -> String {
    let mut text = line.to_string();
    if let Some((name, args)) = line.strip_prefix('.').and_then(|r| r.split_once(' ')) {
        match name {
            "B" | "I" => text = macro_args(args).join(" "),
            "BI" | "IB" | "BR" | "RB" | "IR" | "RI" => text = macro_args(args).concat(),
            _ => {}
        }
    }
    ["\\fB", "\\fI", "\\fR", "\\fP", "\\&"]
        .iter()
        .fold(text, |text, escape| text.replace(escape, ""))
        .replace("\\-", "-")
}

fn manual_options(manual: &str) -> BTreeSet<String> {
    let mut options = BTreeSet::new();
    let mut active = false;
    let mut lines = manual.lines();
    while let Some(line) = lines.next() {
        if line.starts_with(".SH ") {
            active = line.trim() == ".SH OPTIONS";
            continue;
        }
        if active && (line == ".TP" || line.starts_with(".TP ")) {
            let tag = lines.next().expect("tagged paragraph has a label");
            add_options(&mut options, &plain_tag(tag));
        }
    }
    options
}

#[test]
fn manual_options_match_help() {
    let help = help_options(&run_hcc("--help"));
    let manual = manual_options(MANUAL);
    for name in ["-o", "-", "@FILE", "-MT", "-MQ", "--help"] {
        assert!(
            help.contains(name),
            "could not read {name} from --help: {help:?}"
        );
    }
    let missing: Vec<_> = help.difference(&manual).collect();
    let extra: Vec<_> = manual.difference(&help).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "options differ between hcc --help and OPTIONS in man/hcc.1\n\
         missing from man/hcc.1: {missing:?}\n\
         only in man/hcc.1: {extra:?}"
    );
}

#[test]
fn manual_version_matches_cargo() {
    let cargo = include_str!("../Cargo.toml");
    let mut package = false;
    let mut version = None;
    for line in cargo.lines().map(str::trim) {
        if line.starts_with('[') {
            package = line == "[package]";
        } else if package {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim() == "version" {
                    version = Some(value.trim().trim_matches('"'));
                    break;
                }
            }
        }
    }
    let version = version.expect("Cargo.toml has a package version");
    let header = MANUAL
        .lines()
        .find_map(|line| line.strip_prefix(".TH "))
        .expect("man/hcc.1 has a .TH header");
    let args = macro_args(header);
    assert_eq!(args.first().map(String::as_str), Some("HCC"));
    assert_eq!(args.get(1).map(String::as_str), Some("1"));
    assert_eq!(
        args.get(3),
        Some(&format!("hcc {version}")),
        "update the version in the .TH line of man/hcc.1 to match Cargo.toml"
    );
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn help_mentions_manual_page() {
    for arg in ["--help", "-h"] {
        let help = run_hcc(arg);
        assert!(
            help.contains("man/hcc.1"),
            "{arg} does not mention man/hcc.1"
        );
        let joined = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            joined.contains("man ./man/hcc.1"),
            "{arg} does not say how to read the manual page"
        );
    }
}
