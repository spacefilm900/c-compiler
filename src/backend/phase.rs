//! Optional wall-clock timing of the own back end's phases, for
//! `--time-phases` together with `--backend=hcc` (M17).
//!
//! Every timed region is named `group/step`, for example `opt/gvn` or
//! `regalloc/liveness`. A region can contain others, and the names are
//! not a complete guide: `regalloc` includes `regalloc/liveness`, but
//! `codegen/function` also includes `codegen/regalloc`, `codegen/frame-plan`
//! and `codegen/peephole` even though those names are not prefixes of
//! each other, and `emit` includes `codegen/function`. Only regions that
//! do not overlap may be added up. When timing is off (the default) [`time`] is
//! one relaxed atomic load and a call, and the generated code does not
//! depend on it in any way.
//!
//! Time is also summed per function (`opt` and `codegen` columns) so the
//! report can name the functions that cost the most to compile.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Per-thread totals: region name -> (time, number of runs); function name
/// -> (optimisation time, code generation time).
#[derive(Default)]
struct Totals {
    regions: HashMap<&'static str, (Duration, u64)>,
    funcs: HashMap<String, (Duration, Duration)>,
}

thread_local! {
    static TOTALS: RefCell<Totals> = RefCell::new(Totals::default());
}

/// Turn timing on.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// Whether timing is on.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Run `f`, adding its wall time to the region `name`.
pub fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let start = Instant::now();
    let value = f();
    add(name, start.elapsed());
    value
}

/// Which per-function column [`time_func`] adds to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Column {
    Opt,
    Codegen,
}

/// Like [`time`], and also add the time to `func`'s `column`.
pub fn time_func<T>(name: &'static str, func: &str, column: Column, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let start = Instant::now();
    let value = f();
    let spent = start.elapsed();
    add(name, spent);
    TOTALS.with(|t| {
        let mut t = t.borrow_mut();
        let slot = t.funcs.entry(func.to_string()).or_default();
        match column {
            Column::Opt => slot.0 += spent,
            Column::Codegen => slot.1 += spent,
        }
    });
    value
}

fn add(name: &'static str, spent: Duration) {
    TOTALS.with(|t| {
        let mut t = t.borrow_mut();
        let slot = t.regions.entry(name).or_default();
        slot.0 += spent;
        slot.1 += 1;
    });
}

/// Forget everything recorded so far (tests).
pub fn reset() {
    TOTALS.with(|t| *t.borrow_mut() = Totals::default());
}

/// The totals as one line of JSON: regions sorted by name, then the
/// `top` most expensive functions (opt plus codegen), seconds.
pub fn to_json(top: usize) -> String {
    TOTALS.with(|t| {
        let t = t.borrow();
        let mut names: Vec<_> = t.regions.keys().copied().collect();
        names.sort_unstable();
        let regions: Vec<String> = names
            .iter()
            .map(|n| {
                let (d, runs) = t.regions[n];
                format!("\"{n}\": {{\"s\": {:.6}, \"n\": {runs}}}", d.as_secs_f64())
            })
            .collect();
        let mut funcs: Vec<(&String, &(Duration, Duration))> = t.funcs.iter().collect();
        funcs.sort_by(|a, b| (b.1 .0 + b.1 .1).cmp(&(a.1 .0 + a.1 .1)).then(a.0.cmp(b.0)));
        let funcs: Vec<String> = funcs
            .iter()
            .take(top)
            .map(|(name, (opt, cg))| {
                format!(
                    "{{\"name\": \"{}\", \"opt\": {:.6}, \"codegen\": {:.6}}}",
                    name.replace('\\', "\\\\").replace('"', "\\\""),
                    opt.as_secs_f64(),
                    cg.as_secs_f64()
                )
            })
            .collect();
        format!(
            "{{\"regions\": {{{}}}, \"functions\": {}, \"top_functions\": [{}]}}",
            regions.join(", "),
            t.funcs.len(),
            funcs.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_regions_and_functions_only_when_enabled() {
        reset();
        enable();
        time("a/x", || std::thread::sleep(Duration::from_millis(2)));
        time("a/x", || ());
        time_func("a", "f\"q", Column::Opt, || ());
        time_func("a", "g", Column::Codegen, || {
            std::thread::sleep(Duration::from_millis(2))
        });
        let json = to_json(1);
        // Check the format without assuming how long the sleep took.
        let seconds = json
            .split("\"a/x\": {\"s\": ")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .unwrap_or_else(|| panic!("{json}"));
        let (whole, fraction) = seconds.split_once('.').unwrap_or_else(|| panic!("{json}"));
        assert!(
            !whole.is_empty()
                && whole.bytes().all(|b| b.is_ascii_digit())
                && fraction.len() == 6
                && fraction.bytes().all(|b| b.is_ascii_digit()),
            "{json}"
        );
        assert!(json.contains("\"n\": 2}"), "{json}");
        assert!(json.contains("\"a\": {\"s\""), "{json}");
        assert!(json.contains("\"functions\": 2"), "{json}");
        // The most expensive function (g, which slept) comes first and
        // only one is listed.
        assert!(
            json.contains("\"top_functions\": [{\"name\": \"g\""),
            "{json}"
        );
        assert!(!json.contains("f\\\"q"), "{json}");
        let top2 = to_json(5);
        assert!(top2.contains("f\\\"q"), "{top2}");
    }
}
