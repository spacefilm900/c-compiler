//! Integer constant folding at IR emission.
//!
//! Expression lowering produces each operand as a string: an SSA name such
//! as `%t4`, or a literal such as `7` or `true`. When every operand
//! of an integer instruction is a literal, the result is computed here and
//! returned as a literal instead of emitting the instruction. Operands have
//! already been emitted by then, so a side effect inside an operand (a call
//! in `(f(), 3) + 4`, say) is never dropped, and the right operand of
//! `&&` / `||` stays in its own block.
//!
//! The semantics are those of the LLVM instructions (LLVM Language
//! Reference Manual, "Binary Operations", "Bitwise Binary Operations",
//! "Conversion Operations" and "'icmp' Instruction"): two's-complement
//! arithmetic modulo 2^N for an `iN` type. A case whose result LLVM defines
//! as poison or as undefined behaviour is not folded and stays an
//! instruction, so the program behaves at run time exactly as it did before:
//! a shift count of N or more, division or remainder by zero, and signed
//! division or remainder of the minimum value by -1. Only widths 1 to 128
//! are folded; wider types (the `i256` overflow checks) keep their
//! instructions. Floating point is not folded.
//!
//! Literals are written in signed decimal, as LLVM accepts for every
//! integer type, and an `i1` result is `true` or `false`.

use super::*;

/// The widest integer type that is folded.
const MAX_FOLD_WIDTH: u32 = 128;

/// The width `N` of an LLVM integer type `iN`, when it can be folded.
pub(super) fn fold_width(ir: &str) -> Option<u32> {
    let width: u32 = ir.strip_prefix('i')?.parse().ok()?;
    (1..=MAX_FOLD_WIDTH).contains(&width).then_some(width)
}

/// All ones in the low `width` bits.
fn mask(width: u32) -> u128 {
    if width >= 128 {
        u128::MAX
    } else {
        (1u128 << width) - 1
    }
}

/// The value of `bits` as a signed `width`-bit integer.
fn signed(bits: u128, width: u32) -> i128 {
    let shift = 128 - width;
    ((bits << shift) as i128) >> shift
}

/// The bits of an integer literal operand of type `iN`, reduced to `width`
/// bits, or `None` when the operand is not a literal (an SSA name, a
/// global, `undef`, a constant expression).
pub(super) fn int_literal(text: &str, width: u32) -> Option<u128> {
    let bits = match text {
        "true" => 1,
        "false" => 0,
        _ => {
            let (negative, digits) = match text.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, text),
            };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let magnitude: u128 = digits.parse().ok()?;
            if negative {
                magnitude.wrapping_neg()
            } else {
                magnitude
            }
        }
    };
    Some(bits & mask(width))
}

/// `bits` as an IR literal of type `iN`.
pub(super) fn format_literal(bits: u128, width: u32) -> String {
    if width == 1 {
        if bits & 1 == 1 { "true" } else { "false" }.to_string()
    } else {
        signed(bits & mask(width), width).to_string()
    }
}

/// The result bits of the binary instruction `inst` on two `width`-bit
/// operands, or `None` when LLVM gives poison or undefined behaviour or the
/// instruction is not one that is folded. `inst` carries no flags.
pub(super) fn fold_binary(inst: &str, width: u32, a: u128, b: u128) -> Option<u128> {
    let m = mask(width);
    let (a, b) = (a & m, b & m);
    let (sa, sb) = (signed(a, width), signed(b, width));
    let min = signed(1u128 << (width - 1), width);
    let bits = match inst {
        "add" => a.wrapping_add(b),
        "sub" => a.wrapping_sub(b),
        "mul" => a.wrapping_mul(b),
        "and" => a & b,
        "or" => a | b,
        "xor" => a ^ b,
        "shl" | "lshr" | "ashr" => {
            if b >= u128::from(width) {
                return None;
            }
            let count = b as u32;
            match inst {
                "shl" => a << count,
                "lshr" => a >> count,
                _ => (sa >> count) as u128,
            }
        }
        "udiv" | "urem" => {
            if b == 0 {
                return None;
            }
            if inst == "udiv" {
                a / b
            } else {
                a % b
            }
        }
        "sdiv" | "srem" => {
            if sb == 0 || (sa == min && sb == -1) {
                return None;
            }
            // Rust's `/` and `%` round toward zero, as `sdiv` and `srem` do.
            if inst == "sdiv" {
                (sa / sb) as u128
            } else {
                (sa % sb) as u128
            }
        }
        _ => return None,
    };
    Some(bits & m)
}

/// The result of `icmp pred` on two `width`-bit operands.
pub(super) fn fold_icmp(pred: &str, width: u32, a: u128, b: u128) -> Option<bool> {
    let m = mask(width);
    let (a, b) = (a & m, b & m);
    let (sa, sb) = (signed(a, width), signed(b, width));
    Some(match pred {
        "eq" => a == b,
        "ne" => a != b,
        "ult" => a < b,
        "ule" => a <= b,
        "ugt" => a > b,
        "uge" => a >= b,
        "slt" => sa < sb,
        "sle" => sa <= sb,
        "sgt" => sa > sb,
        "sge" => sa >= sb,
        _ => return None,
    })
}

/// The result bits of `op` (`sext`, `zext` or `trunc`) from `from` to `to`
/// bits.
pub(super) fn fold_cast(op: &str, from: u32, to: u32, bits: u128) -> Option<u128> {
    let bits = bits & mask(from);
    let wide = match op {
        "sext" if to > from => signed(bits, from) as u128,
        "zext" if to > from => bits,
        "trunc" if to < from => bits,
        _ => return None,
    };
    Some(wide & mask(to))
}

impl Gen {
    /// `inst ir a, b`: a literal when both operands are integer literals
    /// and the result is defined, otherwise a new instruction.
    pub(super) fn int_binary(&mut self, inst: &str, ir: &str, a: &str, b: &str) -> String {
        if let Some(width) = fold_width(ir) {
            if let (Some(x), Some(y)) = (int_literal(a, width), int_literal(b, width)) {
                if let Some(bits) = fold_binary(inst, width, x, y) {
                    return format_literal(bits, width);
                }
            }
        }
        let tmp = self.fresh();
        self.emit(&format!("  {tmp} = {inst} {ir} {a}, {b}"));
        tmp
    }

    /// `icmp pred ir a, b` on integers: `true` or `false` when both
    /// operands are literals, otherwise a new instruction.
    pub(super) fn int_icmp(&mut self, pred: &str, ir: &str, a: &str, b: &str) -> String {
        if let Some(width) = fold_width(ir) {
            if let (Some(x), Some(y)) = (int_literal(a, width), int_literal(b, width)) {
                if let Some(result) = fold_icmp(pred, width, x, y) {
                    return result.to_string();
                }
            }
        }
        let tmp = self.fresh();
        self.emit(&format!("  {tmp} = icmp {pred} {ir} {a}, {b}"));
        tmp
    }

    /// `op from value to to` for `sext`, `zext` and `trunc`: a literal when
    /// `value` is one, otherwise a new instruction.
    pub(super) fn int_cast(&mut self, op: &str, from: &str, value: &str, to: &str) -> String {
        if let (Some(from_w), Some(to_w)) = (fold_width(from), fold_width(to)) {
            if let Some(bits) = int_literal(value, from_w) {
                if let Some(result) = fold_cast(op, from_w, to_w, bits) {
                    return format_literal(result, to_w);
                }
            }
        }
        let tmp = self.fresh();
        self.emit(&format!("  {tmp} = {op} {from} {value} to {to}"));
        tmp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bin(inst: &str, ir: &str, a: &str, b: &str) -> Option<String> {
        let w = fold_width(ir)?;
        let r = fold_binary(inst, w, int_literal(a, w)?, int_literal(b, w)?)?;
        Some(format_literal(r, w))
    }

    #[test]
    fn literal_parsing_and_printing() {
        assert_eq!(int_literal("%t1", 32), None);
        assert_eq!(int_literal("@g", 32), None);
        assert_eq!(int_literal("undef", 32), None);
        assert_eq!(int_literal("-", 32), None);
        assert_eq!(int_literal("1e3", 32), None);
        assert_eq!(int_literal("true", 1), Some(1));
        assert_eq!(int_literal("-1", 8), Some(0xff));
        assert_eq!(int_literal("4294967295", 32), Some(0xffff_ffff));
        assert_eq!(
            int_literal("340282366920938463463374607431768211455", 128),
            Some(u128::MAX)
        );
        assert_eq!(
            int_literal("-170141183460469231731687303715884105728", 128),
            Some(1u128 << 127)
        );
        assert_eq!(format_literal(0xffff_ffff, 32), "-1");
        assert_eq!(format_literal(1, 1), "true");
        assert_eq!(format_literal(0, 1), "false");
        assert_eq!(fold_width("i256"), None);
        assert_eq!(fold_width("ptr"), None);
        assert_eq!(fold_width("i0"), None);
        assert_eq!(fold_width("i128"), Some(128));
    }

    #[test]
    fn wraps_at_every_width() {
        assert_eq!(bin("add", "i8", "127", "1").as_deref(), Some("-128"));
        assert_eq!(bin("add", "i16", "32767", "1").as_deref(), Some("-32768"));
        assert_eq!(
            bin("add", "i32", "2147483647", "1").as_deref(),
            Some("-2147483648")
        );
        assert_eq!(
            bin("sub", "i64", "-9223372036854775807", "1").as_deref(),
            Some("-9223372036854775808")
        );
        assert_eq!(
            bin("mul", "i64", "4294967296", "4294967296").as_deref(),
            Some("0")
        );
        assert_eq!(
            bin(
                "add",
                "i128",
                "170141183460469231731687303715884105727",
                "1"
            )
            .as_deref(),
            Some("-170141183460469231731687303715884105728")
        );
        assert_eq!(bin("mul", "i128", "-1", "-1").as_deref(), Some("1"));
        assert_eq!(bin("xor", "i1", "true", "true").as_deref(), Some("false"));
        assert_eq!(bin("add", "i1", "true", "true").as_deref(), Some("false"));
        assert_eq!(bin("xor", "i32", "5", "-1").as_deref(), Some("-6"));
        assert_eq!(
            bin("sub", "i32", "0", "-2147483648").as_deref(),
            Some("-2147483648")
        );
        // Unsigned operands written as large positive literals.
        assert_eq!(bin("add", "i32", "4294967295", "1").as_deref(), Some("0"));
        assert_eq!(
            bin("udiv", "i32", "4294967295", "2").as_deref(),
            Some("2147483647")
        );
    }

    #[test]
    fn shifts_in_and_out_of_range() {
        assert_eq!(bin("shl", "i32", "1", "31").as_deref(), Some("-2147483648"));
        assert_eq!(bin("shl", "i32", "1", "32"), None);
        assert_eq!(bin("shl", "i32", "1", "-1"), None);
        assert_eq!(bin("lshr", "i32", "-1", "28").as_deref(), Some("15"));
        assert_eq!(bin("ashr", "i32", "-16", "2").as_deref(), Some("-4"));
        assert_eq!(bin("ashr", "i8", "-128", "7").as_deref(), Some("-1"));
        assert_eq!(bin("ashr", "i64", "1", "64"), None);
        assert_eq!(
            bin("shl", "i128", "1", "127").as_deref(),
            Some("-170141183460469231731687303715884105728")
        );
        assert_eq!(bin("lshr", "i128", "-1", "127").as_deref(), Some("1"));
        assert_eq!(bin("shl", "i128", "1", "128"), None);
    }

    #[test]
    fn division_left_to_run_time_when_undefined() {
        assert_eq!(bin("sdiv", "i32", "7", "0"), None);
        assert_eq!(bin("udiv", "i32", "7", "0"), None);
        assert_eq!(bin("srem", "i32", "7", "0"), None);
        assert_eq!(bin("urem", "i64", "7", "0"), None);
        assert_eq!(bin("sdiv", "i32", "-2147483648", "-1"), None);
        assert_eq!(bin("srem", "i32", "-2147483648", "-1"), None);
        assert_eq!(bin("sdiv", "i64", "-9223372036854775808", "-1"), None);
        assert_eq!(bin("sdiv", "i8", "-128", "-1"), None);
        assert_eq!(
            bin(
                "sdiv",
                "i128",
                "-170141183460469231731687303715884105728",
                "-1"
            ),
            None
        );
        // Unsigned division of the same bits is defined.
        assert_eq!(
            bin("udiv", "i32", "-2147483648", "-1").as_deref(),
            Some("0")
        );
        assert_eq!(bin("sdiv", "i32", "-7", "2").as_deref(), Some("-3"));
        assert_eq!(bin("srem", "i32", "-7", "2").as_deref(), Some("-1"));
        assert_eq!(bin("srem", "i32", "7", "-2").as_deref(), Some("1"));
        assert_eq!(bin("urem", "i32", "-7", "2").as_deref(), Some("1"));
        assert_eq!(
            bin("sdiv", "i32", "-2147483647", "-1").as_deref(),
            Some("2147483647")
        );
        assert_eq!(bin("sdiv exact", "i32", "8", "2"), None);
    }

    #[test]
    fn comparisons() {
        let cmp = |p: &str, w: u32, a: &str, b: &str| {
            fold_icmp(p, w, int_literal(a, w).unwrap(), int_literal(b, w).unwrap())
        };
        assert_eq!(cmp("slt", 32, "-1", "0"), Some(true));
        assert_eq!(cmp("ult", 32, "-1", "0"), Some(false));
        assert_eq!(cmp("ugt", 64, "-1", "1"), Some(true));
        assert_eq!(cmp("sge", 8, "-128", "127"), Some(false));
        assert_eq!(cmp("eq", 32, "4294967295", "-1"), Some(true));
        assert_eq!(cmp("ne", 1, "true", "false"), Some(true));
        assert_eq!(cmp("sle", 128, "-1", "-1"), Some(true));
        assert_eq!(cmp("ule", 128, "-1", "0"), Some(false));
        assert_eq!(cmp("oeq", 32, "1", "1"), None);
    }

    #[test]
    fn casts() {
        let cast = |op: &str, from: u32, to: u32, v: &str| {
            fold_cast(op, from, to, int_literal(v, from).unwrap()).map(|r| format_literal(r, to))
        };
        assert_eq!(cast("sext", 32, 64, "-1").as_deref(), Some("-1"));
        assert_eq!(cast("zext", 32, 64, "-1").as_deref(), Some("4294967295"));
        assert_eq!(cast("trunc", 32, 8, "300").as_deref(), Some("44"));
        assert_eq!(cast("trunc", 32, 8, "255").as_deref(), Some("-1"));
        assert_eq!(cast("zext", 1, 32, "true").as_deref(), Some("1"));
        assert_eq!(cast("sext", 1, 32, "true").as_deref(), Some("-1"));
        assert_eq!(cast("zext", 1, 8, "false").as_deref(), Some("0"));
        assert_eq!(cast("trunc", 32, 1, "2").as_deref(), Some("false"));
        assert_eq!(
            cast("sext", 64, 128, "-9223372036854775808").as_deref(),
            Some("-9223372036854775808")
        );
        assert_eq!(
            cast("zext", 64, 128, "-1").as_deref(),
            Some("18446744073709551615")
        );
        assert_eq!(
            cast("trunc", 128, 64, "18446744073709551616").as_deref(),
            Some("0")
        );
        // Not a widening or narrowing: not valid LLVM, so not folded.
        assert_eq!(cast("sext", 32, 32, "1"), None);
        assert_eq!(cast("trunc", 8, 32, "1"), None);
        assert_eq!(cast("bitcast", 32, 64, "1"), None);
    }
}

/// The IR the front end writes for whole functions: folded results,
/// operations left to run time, side effects kept and members at offset 0.
#[cfg(test)]
mod ir_tests {
    use crate::dialect::Dialect;
    use crate::pp::PpOptions;

    fn ir(source: &str) -> String {
        crate::compile_dialect(source, "t.c", &PpOptions::default(), Dialect::Gnu11)
            .unwrap_or_else(|err| panic!("{err}\n{source}"))
            .ir
    }

    /// The body of function `name` in `ir`.
    fn body<'a>(ir: &'a str, name: &str) -> &'a str {
        let head = format!("@{name}(");
        let start = ir
            .lines()
            .position(|l| l.starts_with("define") && l.contains(&head))
            .unwrap_or_else(|| panic!("no function {name}\n{ir}"));
        let from: usize = ir.lines().take(start).map(|l| l.len() + 1).sum();
        let rest = &ir[from..];
        &rest[..rest.find("\n}").map_or(rest.len(), |end| end + 2)]
    }

    fn count(text: &str, needle: &str) -> usize {
        text.matches(needle).count()
    }

    #[test]
    fn chains_fold_to_one_literal() {
        let ir = ir(
            "int f(void) { return (7 + 8) * 2 - (1 << 4) + (~0 & 0xff) + -3; }\n\
                     unsigned g(void) { return 4294967295u + 2u; }\n\
                     long h(void) { return (long)(-9223372036854775807L - 1) / 2; }\n\
                     unsigned char c(void) { return (unsigned char)(200 + 100); }\n",
        );
        let f = body(&ir, "f");
        assert!(f.contains("ret i32 266"), "{f}");
        for inst in [" add ", " sub ", " mul ", " shl ", " and ", " xor "] {
            assert_eq!(count(f, inst), 0, "{inst} in {f}");
        }
        assert!(body(&ir, "g").contains("ret i32 1"), "{ir}");
        assert!(
            body(&ir, "h").contains("ret i64 -4611686018427387904"),
            "{ir}"
        );
        assert!(body(&ir, "c").contains("ret i8 44"), "{ir}");
    }

    #[test]
    fn wide_and_bool_values_fold() {
        let ir = ir(
            "unsigned __int128 w(void) { return (unsigned __int128)1 << 100; }\n\
                     __int128 m(void) { return -(__int128)1; }\n\
                     _Bool b(void) { return (_Bool)256; }\n\
                     int n(void) { return !(3 > 2) + !!7; }\n",
        );
        assert!(
            body(&ir, "w").contains("ret i128 1267650600228229401496703205376"),
            "{ir}"
        );
        assert!(body(&ir, "m").contains("ret i128 -1"), "{ir}");
        assert!(body(&ir, "b").contains("ret i8 1"), "{ir}");
        let n = body(&ir, "n");
        assert!(n.contains("ret i32 1"), "{n}");
        assert_eq!(count(n, "icmp"), 0, "{n}");
    }

    #[test]
    fn undefined_cases_stay_instructions() {
        let ir = ir("int a(void) { return 7 / 0; }\n\
                     int b(void) { return 7 % 0; }\n\
                     unsigned c(void) { return 7u / 0u; }\n\
                     int d(void) { return (-2147483647 - 1) / -1; }\n\
                     int e(void) { return (-2147483647 - 1) % -1; }\n\
                     int f(void) { return 1 << 32; }\n\
                     int g(void) { return 1 << -1; }\n\
                     long h(void) { return 1L >> 64; }\n\
                     __int128 i(void) { return (__int128)1 << 128; }\n");
        for (name, inst) in [
            ("a", "sdiv i32 7, 0"),
            ("b", "srem i32 7, 0"),
            ("c", "udiv i32 7, 0"),
            ("d", "sdiv i32 -2147483648, -1"),
            ("e", "srem i32 -2147483648, -1"),
            ("f", "shl i32 1, 32"),
            ("g", "shl i32 1, -1"),
            ("h", "ashr i64 1, 64"),
            ("i", "shl i128 1, 128"),
        ] {
            assert!(body(&ir, name).contains(inst), "{name}: {inst}\n{ir}");
        }
    }

    #[test]
    fn side_effects_are_kept() {
        let ir = ir("int s(int);\n\
                     int comma(void) { return (s(1), 3) + 4; }\n\
                     unsigned long size(void) { return sizeof(s(2)) * 2; }\n\
                     int andand(void) { return 1 && s(3); }\n\
                     int oror(void) { return 0 || s(4); }\n\
                     int never(void) { return 0 && s(5); }\n");
        let comma = body(&ir, "comma");
        assert_eq!(count(comma, "call i32 @s(i32 1)"), 1, "{comma}");
        assert!(comma.contains("ret i32 7"), "{comma}");
        let size = body(&ir, "size");
        assert_eq!(count(size, "call"), 0, "{size}");
        assert!(size.contains("ret i64 8"), "{size}");
        assert_eq!(count(body(&ir, "andand"), "call i32 @s(i32 3)"), 1, "{ir}");
        assert_eq!(count(body(&ir, "oror"), "call i32 @s(i32 4)"), 1, "{ir}");
        // The right operand keeps its own block; it is only never reached.
        let never = body(&ir, "never");
        assert_eq!(count(never, "call i32 @s(i32 5)"), 1, "{never}");
        assert!(never.contains("br i1 false"), "{never}");
    }

    #[test]
    fn constant_conditions_branch_on_literals() {
        let ir = ir("int s(int);\n\
                     void f(void) { if (2 > 3) s(1); while (0) s(2); if (1u < -1) s(3); }\n");
        let f = body(&ir, "f");
        assert_eq!(count(f, "icmp"), 0, "{f}");
        assert!(f.contains("br i1 false"), "{f}");
        assert!(f.contains("br i1 true"), "{f}");
    }

    #[test]
    fn bitfield_constant_store_folds() {
        let ir = ir("struct b { unsigned u : 5; signed s : 3; } g;\n\
                     int f(void) { return g.s = 3; }\n");
        let f = body(&ir, "f");
        assert!(f.contains("ret i32 3"), "{f}");
        assert_eq!(count(f, "shl"), 0, "{f}");
    }

    #[test]
    fn members_at_offset_zero_use_the_record_address() {
        let ir = ir("union u { int i; char c; };\n\
                     struct s { long a; int b; };\n\
                     struct o { struct s in; char t; };\n\
                     struct __attribute__((packed)) p { int i; char c; };\n\
                     struct at { _Atomic int a; int b; };\n\
                     struct v { volatile int x; int y; };\n\
                     struct s gs = {1, 2};\n\
                     long *gp = &gs.a;\n\
                     int *gq = &gs.b;\n\
                     int un(union u *x) { return x->i + x->c; }\n\
                     long first(struct o *x) { return x->in.a; }\n\
                     int second(struct s *x) { return x->b; }\n\
                     int packed(struct p *x) { return x->i; }\n\
                     int atomic(struct at *x) { return x->a += 1; }\n\
                     int vol(struct v *x) { return x->x; }\n");
        let un = body(&ir, "un");
        assert_eq!(count(un, "getelementptr"), 0, "{un}");
        let first = body(&ir, "first");
        assert_eq!(count(first, "getelementptr"), 0, "{first}");
        assert!(first.contains("load i64, ptr %t1, align 8"), "{first}");
        assert_eq!(count(body(&ir, "second"), "getelementptr"), 1, "{ir}");
        // A packed member keeps its own pointer, accessed with align 1.
        let packed = body(&ir, "packed");
        assert_eq!(count(packed, "getelementptr"), 1, "{packed}");
        assert!(packed.contains("load i32, ptr %t2, align 1"), "{packed}");
        let atomic = body(&ir, "atomic");
        assert_eq!(count(atomic, "getelementptr"), 0, "{atomic}");
        assert!(
            atomic.contains("atomicrmw add ptr %t1, i32 1 seq_cst"),
            "{atomic}"
        );
        let vol = body(&ir, "vol");
        assert_eq!(count(vol, "getelementptr"), 0, "{vol}");
        assert!(vol.contains("load volatile i32, ptr %t1"), "{vol}");
        // Static initialisers are written by the constant evaluator, as
        // before.
        assert!(ir.contains("@gp = global ptr @gs, align 8"), "{ir}");
        assert!(
            ir.contains("@gq = global ptr getelementptr (i8, ptr @gs, i64 8)"),
            "{ir}"
        );
    }
}
