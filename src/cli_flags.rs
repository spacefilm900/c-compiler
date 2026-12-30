//! Warning and debug-info command-line option classification.
//!
//! Warning options follow the public GCC manual's list of C warning flags:
//! known `-W...` options are accepted (without changing which warnings hcc
//! itself emits), unknown `-Wno-...` forms are accepted as GCC does, and
//! unknown `-W...` options are rejected so configure and CMake probes can
//! tell which warnings hcc knows. `-w`, `-Werror` and `-Wno-error` act on
//! hcc's own warnings.

/// What a warning-related flag means to the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WarningFlag {
    /// `-w`: suppress hcc's own warnings.
    Suppress,
    /// `-Werror`: treat hcc's own warnings as errors.
    ErrorOn,
    /// `-Wno-error`: stop treating hcc's own warnings as errors.
    ErrorOff,
    /// Accepted with no effect on which warnings appear.
    Accept,
}

/// Classify a warning flag (`-w`, `-pedantic`, `-W...`).
/// Returns `None` if `arg` is not a warning flag; `Some(Err(()))` if it is an
/// unknown `-W...` option that should be rejected.
pub(crate) fn classify_warning(arg: &str) -> Option<Result<WarningFlag, ()>> {
    match arg {
        "-w" => return Some(Ok(WarningFlag::Suppress)),
        "-Werror" => return Some(Ok(WarningFlag::ErrorOn)),
        "-Wno-error" => return Some(Ok(WarningFlag::ErrorOff)),
        "-pedantic" | "-pedantic-errors" => return Some(Ok(WarningFlag::Accept)),
        _ => {}
    }
    let rest = arg.strip_prefix("-W")?;
    // `-Wl,`, `-Wa,`, `-Wp,` pass options to other tools, not warnings.
    if rest.starts_with("l,") || rest.starts_with("a,") || rest.starts_with("p,") {
        return None;
    }
    // Bare `-W` is the older alias for `-Wextra`.
    if rest.is_empty() {
        return Some(Ok(WarningFlag::Accept));
    }
    // Unknown `-Wno-...` forms are accepted, as GCC does.
    if let Some(after_no) = rest.strip_prefix("no-") {
        if !after_no.is_empty() {
            return Some(Ok(WarningFlag::Accept));
        }
        return Some(Err(()));
    }
    // `-Werror=NAME` is accepted when NAME is a known warning.
    if let Some(name) = rest.strip_prefix("error=") {
        return Some(if is_known_warning(name) {
            Ok(WarningFlag::Accept)
        } else {
            Err(())
        });
    }
    if rest == "error-implicit-function-declaration" {
        return Some(Ok(WarningFlag::Accept));
    }
    Some(if is_known_warning(rest) {
        Ok(WarningFlag::Accept)
    } else {
        Err(())
    })
}

/// True when `name` (the part after `-W` or `-Werror=`) is a known C warning
/// option from the GCC manual (or common Clang C warning flag).
fn is_known_warning(name: &str) -> bool {
    if let Some((base, val)) = name.split_once('=') {
        if val.is_empty() {
            return false;
        }
        return matches!(
            base,
            "abi"
                | "alloc-size-larger-than"
                | "alloca-larger-than"
                | "array-bounds"
                | "bidi-chars"
                | "format"
                | "format-overflow"
                | "format-truncation"
                | "frame-larger-than"
                | "implicit-fallthrough"
                | "larger-than"
                | "normalized"
                | "shadow"
                | "shift-overflow"
                | "stack-usage"
                | "strict-aliasing"
                | "strict-overflow"
                | "stringop-overflow"
                | "suggest-attribute"
                | "use-after-free"
                | "vla-larger-than"
        );
    }
    KNOWN_WARNINGS.binary_search(&name).is_ok()
}

/// Sorted list of known C warning names (without the leading `-W`).
const KNOWN_WARNINGS: &[&str] = &[
    "abi",
    "absolute-value",
    "address",
    "address-of-packed-member",
    "aggregate-return",
    "aggressive-loop-optimizations",
    "all",
    "alloc-zero",
    "alloca",
    "analyzer",
    "arith-conversion",
    "array-bounds",
    "array-compare",
    "array-parameter",
    "assign-enum",
    "attribute-alias",
    "attribute-warning",
    "attributes",
    "bad-function-cast",
    "bidi-chars",
    "bitfield-enum-conversion",
    "bool-compare",
    "bool-operation",
    "builtin-declaration-mismatch",
    "builtin-macro-redefined",
    "c11-c2x-compat",
    "c90-c99-compat",
    "c99-c11-compat",
    "cast-align",
    "cast-function-type",
    "cast-qual",
    "char-subscripts",
    "chkp",
    "clobbered",
    "comma",
    "comment",
    "comments",
    "conditional-uninitialized",
    "conversion",
    "coverage-mismatch",
    "covered-switch-default",
    "cpp",
    "dangling-else",
    "dangling-pointer",
    "date-time",
    "declaration-after-statement",
    "deprecated",
    "deprecated-declarations",
    "designated-init",
    "disabled-optimization",
    "discarded-array-qualifiers",
    "discarded-qualifiers",
    "div-by-zero",
    "documentation",
    "double-promotion",
    "duplicate-decl-specifier",
    "duplicated-branches",
    "duplicated-cond",
    "empty-body",
    "endif-labels",
    "enum-compare",
    "enum-conversion",
    "enum-int-mismatch",
    "everything",
    "expansion-to-defined",
    "extra",
    "fatal-errors",
    "flex-array-member-not-at-end",
    "float-conversion",
    "float-equal",
    "format",
    "format-contains-nul",
    "format-extra-args",
    "format-nonliteral",
    "format-overflow",
    "format-security",
    "format-signedness",
    "format-truncation",
    "format-y2k",
    "format-zero-length",
    "frame-address",
    "free-nonheap-object",
    "gnu",
    "idiomatic-parentheses",
    "if-not-aligned",
    "ignored-attributes",
    "ignored-qualifiers",
    "implicit",
    "implicit-fallthrough",
    "implicit-function-declaration",
    "implicit-int",
    "incompatible-pointer-types",
    "infinite-recursion",
    "init-self",
    "inline",
    "int-conversion",
    "int-in-bool-context",
    "int-to-pointer-cast",
    "invalid-memory-model",
    "invalid-pch",
    "jump-misses-init",
    "logical-not-parentheses",
    "logical-op",
    "long-long",
    "main",
    "maybe-uninitialized",
    "memset-elt-size",
    "memset-transposed-args",
    "misleading-indentation",
    "missing-attributes",
    "missing-braces",
    "missing-declarations",
    "missing-field-initializers",
    "missing-format-attribute",
    "missing-include-dirs",
    "missing-noreturn",
    "missing-parameter-type",
    "missing-prototypes",
    "missing-variable-declarations",
    "multichar",
    "multistatement-macros",
    "narrowing",
    "nested-externs",
    "newline-eof",
    "nonnull",
    "nonnull-compare",
    "normalized",
    "null-dereference",
    "odr",
    "old-style-declaration",
    "old-style-definition",
    "openmp-simd",
    "overflow",
    "overlength-strings",
    "override-init",
    "packed",
    "packed-bitfield-compat",
    "packed-not-aligned",
    "padded",
    "parentheses",
    "pedantic",
    "pointer-arith",
    "pointer-compare",
    "pointer-sign",
    "pointer-to-int-cast",
    "pragmas",
    "psabi",
    "redundant-decls",
    "restrict",
    "return-local-addr",
    "return-type",
    "scalar-storage-order",
    "self-assign",
    "sequence-point",
    "shadow",
    "shift-count-negative",
    "shift-count-overflow",
    "shift-negative-value",
    "shift-overflow",
    "shorten-64-to-32",
    "sign-compare",
    "sign-conversion",
    "sized-deallocation",
    "sizeof-array-argument",
    "sizeof-array-div",
    "sizeof-pointer-div",
    "sizeof-pointer-memaccess",
    "stack-protector",
    "strict-aliasing",
    "strict-flex-arrays",
    "strict-overflow",
    "strict-prototypes",
    "string-compare",
    "stringop-overflow",
    "stringop-overread",
    "stringop-truncation",
    "suggest-attribute",
    "switch",
    "switch-bool",
    "switch-default",
    "switch-enum",
    "switch-unreachable",
    "sync-nand",
    "system-headers",
    "tautological-compare",
    "traditional",
    "traditional-conversion",
    "trampolines",
    "trigraphs",
    "type-limits",
    "undef",
    "uninitialized",
    "unknown-pragmas",
    "unreachable-code",
    "unreachable-code-return",
    "unsuffixed-float-constants",
    "unterminated-string-initialization",
    "unused",
    "unused-but-set-parameter",
    "unused-but-set-variable",
    "unused-const-variable",
    "unused-function",
    "unused-label",
    "unused-local-typedefs",
    "unused-macros",
    "unused-parameter",
    "unused-result",
    "unused-value",
    "unused-variable",
    "use-after-free",
    "varargs",
    "variadic-macros",
    "vector-operation-performance",
    "vla",
    "volatile-register-var",
    "write-strings",
    "zero-length-bounds",
];

/// True when `arg` is a `-g` debug-information option accepted with no effect
/// until Step 22.
pub(crate) fn is_debug_info_flag(arg: &str) -> bool {
    matches!(
        arg,
        "-g" | "-g0"
            | "-g1"
            | "-g2"
            | "-g3"
            | "-ggdb"
            | "-ggdb0"
            | "-ggdb1"
            | "-ggdb2"
            | "-ggdb3"
            | "-gdwarf"
            | "-gdwarf-2"
            | "-gdwarf-3"
            | "-gdwarf-4"
            | "-gdwarf-5"
            | "-gline-tables-only"
            | "-gstrict-dwarf"
            | "-gno-strict-dwarf"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_warnings_list_is_sorted_and_unique() {
        for pair in KNOWN_WARNINGS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "KNOWN_WARNINGS out of order: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn warning_classification() {
        assert_eq!(classify_warning("-w"), Some(Ok(WarningFlag::Suppress)));
        assert_eq!(classify_warning("-Werror"), Some(Ok(WarningFlag::ErrorOn)));
        assert_eq!(
            classify_warning("-Wno-error"),
            Some(Ok(WarningFlag::ErrorOff))
        );
        for ok in [
            "-Wall",
            "-Wextra",
            "-W",
            "-pedantic",
            "-Wpedantic",
            "-Wshadow",
            "-Wformat=2",
            "-Wimplicit-fallthrough=3",
            "-Wno-unused-function",
            "-Wno-definitely-not-a-real-warning",
            "-Werror=implicit-function-declaration",
            "-Werror-implicit-function-declaration",
            "-Wno-error=sign-compare",
        ] {
            assert_eq!(classify_warning(ok), Some(Ok(WarningFlag::Accept)), "{ok}");
        }
        for bad in ["-Wdefinitely-not-a-real-warning", "-Werror=bogus", "-Wno-"] {
            assert_eq!(classify_warning(bad), Some(Err(())), "{bad}");
        }
        assert_eq!(classify_warning("-Wl,--as-needed"), None);
        assert_eq!(classify_warning("-O2"), None);
    }
}
