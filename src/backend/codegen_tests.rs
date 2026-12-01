//! Unit tests for milestone M1 code generation and its driver options.
//! The programs that are assembled and run are in
//! `tests/backend_programs.rs`.

use super::compile;

const HEAD: &str = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n";

fn asm(body: &str) -> String {
    compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"))
}

fn error(body: &str) -> String {
    compile(&format!("{HEAD}{body}")).expect_err("should be rejected")
}

#[test]
fn a_function_has_its_directives_frame_and_return() {
    let text = asm("define i32 @main() {\nentry:\n  ret i32 42\n}\n");
    for want in [
        "\t.globl\tmain\n",
        "\t.p2align\t4\n",
        "\t.type\tmain, @function\nmain:\n",
        "\tpushq %rbp\n\tmovq %rsp, %rbp\n",
        "\tmovq $42, %rax\n\tleave\n\tret\n",
        "\t.size\tmain, .-main\n",
        ".section\t.note.GNU-stack,\"\",@progbits",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn frames_are_16_byte_multiples_and_allocas_aligned() {
    let text = asm(
        "define i32 @f(i32 %a) {\nentry:\n  %p = alloca [3 x i8], align 1\n  %q = alloca i64, align 8\n  \
         %r = alloca [2 x i64], align 16\n  ret i32 %a\n}\n",
    );
    // Slots: a, p, q, r (8 bytes each) = 32, then 3 bytes, 8 aligned to
    // 8 (at 48), 16 aligned to 16 (at 64).
    assert!(text.contains("subq $64, %rsp"), "{text}");
    assert!(text.contains("leaq -64(%rbp), %rax"), "{text}");
    assert!(text.contains("movl %edi, -8(%rbp)"), "{text}");
}

#[test]
fn internal_and_external_symbols() {
    let text = asm(
        "declare i32 @ext(i32)\n\
         define internal i32 @g(i32 %x) {\nentry:\n  ret i32 %x\n}\n\
         define ptr @h() {\nentry:\n  %a = call i32 @g(i32 1)\n  %b = call i32 @ext(i32 %a)\n  ret ptr @ext\n}\n",
    );
    assert!(!text.contains(".globl\tg\n"), "{text}");
    assert!(text.contains("\tcall g\n"), "{text}");
    assert!(text.contains("\tcall ext@PLT\n"), "{text}");
    assert!(text.contains("movq ext@GOTPCREL(%rip), %rax"), "{text}");
}

#[test]
fn variadic_calls_set_al_and_extensions_are_explicit() {
    let text = asm(
        "declare i32 @printf(ptr, ...)\ndeclare void @take(i8 signext, i16 zeroext)\n\
         define void @f(ptr %p, i8 %c) {\nentry:\n  %r = call i32 (ptr, ...) @printf(ptr %p, i32 1)\n  \
         call void @take(i8 signext %c, i16 zeroext 7)\n  ret void\n}\n",
    );
    assert!(
        text.contains("\txorl %eax, %eax\n\tcall printf@PLT"),
        "{text}"
    );
    assert!(text.contains("movsbl %dil, %edi"), "{text}");
    assert!(text.contains("movzwl %si, %esi"), "{text}");
}

#[test]
fn division_widens_bytes_and_picks_the_remainder() {
    let text = asm(
        "define i8 @f(i8 %a, i8 %b) {\nentry:\n  %r = srem i8 %a, %b\n  ret i8 %r\n}\n\
         define i64 @g(i64 %a, i64 %b) {\nentry:\n  %r = udiv i64 %a, %b\n  ret i64 %r\n}\n",
    );
    assert!(
        text.contains("movsbl %al, %eax\n\tmovsbl %cl, %ecx\n\tcltd\n\tidivl %ecx\n\tmovb %dl,"),
        "{text}"
    );
    assert!(
        text.contains("xorl %edx, %edx\n\tdivq %rcx\n\tmovq %rax,"),
        "{text}"
    );
}

#[test]
fn wide_constants_use_movabs() {
    let text = asm("define i64 @f() {\nentry:\n  ret i64 81985529216486895\n}\n");
    assert!(text.contains("movabsq $81985529216486895, %rax"), "{text}");
    let text = asm("define i32 @f() {\nentry:\n  ret i32 -1\n}\n");
    assert!(text.contains("movq $-1, %rax"), "{text}");
}

#[test]
fn unsupported_constructs_name_their_milestone() {
    for (body, want) in [
        ("@g = thread_local global i32 1, align 4\n", "thread-local variables (@g) are not supported yet (milestone M5)"),
        ("@g = global i32 1, section \"s\", align 4\n", "globals in a named section (@g) are not supported yet (milestone M5)"),
        ("@g = global i32 ptrtoint (ptr @g to i32), align 4\n", "an address stored in 4 bytes is not supported yet (milestone M5)"),
        ("define double @f(double %x) {\nentry:\n  ret double %x\n}\n", "floating point is not supported yet (milestone M4)"),
        ("define i128 @f(i128 %x) {\nentry:\n  ret i128 %x\n}\n", "128-bit integers are not supported yet"),
        ("define i72 @f(i72 %x) {\nentry:\n  ret i72 %x\n}\n", "72-bit integers are not supported yet (milestone M4)"),
        ("define { i64, i64, i64 } @f() {\nentry:\n  ret { i64, i64, i64 } zeroinitializer\n}\n", "a 3-element aggregate in registers"),
        ("define void @f() {\nentry:\n  call void asm sideeffect \"nop\", \"~{memory}\"()\n  ret void\n}\n", "inline asm"),
        ("define void @f(i64 %n) {\nentry:\n  %p = alloca i8, i64 %n, align 1\n  ret void\n}\n", "dynamic alloca"),
        ("define void @f() {\nentry:\n  fence seq_cst\n  ret void\n}\n", "atomic operations"),
    ] {
        let err = error(body);
        assert!(err.contains(want), "{err}");
    }
    let err = error("define void @f() {\nentry:\n  fence seq_cst\n  ret void\n}\n");
    assert!(err.starts_with("@f: "), "{err}");
}

#[test]
fn review_fixes_for_i1_intrinsics_and_symbols() {
    // An i1 parameter is masked before it is stored; a signed i1
    // comparison sees 0 and -1.
    let text =
        asm("define i1 @f(i1 %a, i1 %b) {\nentry:\n  %c = icmp slt i1 %a, %b\n  ret i1 %c\n}\n");
    assert!(text.contains("andb $1, %dil\n\tmovb %dil,"), "{text}");
    assert!(
        text.contains("negb %al\n\tnegb %cl\n\tcmpb %cl, %al\n\tsetl %al"),
        "{text}"
    );
    // An i32 length is zero-extended to size_t.
    let text = asm("declare void @llvm.memcpy.p0.p0.i32(ptr, ptr, i32, i1)\n\
         define void @f(ptr %d, ptr %s, i32 %n) {\nentry:\n  \
         call void @llvm.memcpy.p0.p0.i32(ptr %d, ptr %s, i32 %n, i1 false)\n  ret void\n}\n");
    assert!(
        text.contains("movl %edx, %edx\n\tcall memcpy@PLT"),
        "{text}"
    );
    // An external definition may be preempted: called through the PLT.
    let text = asm("define i32 @g() {\nentry:\n  ret i32 1\n}\n\
         define i32 @h() {\nentry:\n  %r = call i32 @g()\n  ret i32 %r\n}\n");
    assert!(text.contains("call g@PLT"), "{text}");
    for (body, want) in [
        (
            "declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)\n\
             define void @f(ptr %p) {\nentry:\n  call void @llvm.memset.p0.i64(ptr %p, i8 0, i64 4, i1 true)\n  ret void\n}\n",
            "a volatile llvm.memset.p0.i64",
        ),
        (
            "declare void @llvm.memcpy.inline.p0.p0.i64(ptr, ptr, i64, i1)\n\
             define void @f(ptr %p) {\nentry:\n  call void @llvm.memcpy.inline.p0.p0.i64(ptr %p, ptr %p, i64 4, i1 false)\n  ret void\n}\n",
            "the intrinsic llvm.memcpy.inline.p0.p0.i64 is not supported yet",
        ),
        (
            "define void @f() {\nentry:\n  br label %l\nl:\n  %p = alloca i8, align 1\n  br label %l\n}\n",
            "an alloca outside the entry block",
        ),
        (
            "define void @f() {\nentry:\n  %p = alloca [2147483632 x i8], align 1\n  ret void\n}\n",
            "a stack frame of 2 GiB or more",
        ),
        (
            "define void @.LBB0_0() {\nentry:\n  ret void\n}\n",
            "the symbol name '.LBB0_0' is not supported yet",
        ),
    ] {
        let err = error(body);
        assert!(err.contains(want), "{err}");
    }
}

#[test]
fn globals_go_to_their_sections_with_relocations() {
    let text = asm(
        "@.str = private unnamed_addr constant [3 x i8] c\"hi\\00\", align 1\n\
         @rodata = constant [2 x i32] [i32 1, i32 2], align 4\n\
         @relro = constant ptr getelementptr (i8, ptr @.str, i64 1), align 8\n\
         @data = global [2 x ptr] [ptr @ext, ptr getelementptr (i8, ptr @rodata, i64 -4)], align 16\n\
         @zero = internal global [100 x i64] zeroinitializer, align 16\n\
         @mostly = weak global [40 x i8] c\"\\01\\02\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\03\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\\00\", align 1\n\
         @ext = external global i32\n\
         @wk = extern_weak global i32\n\
         define ptr @f() {\nentry:\n  %a = load i64, ptr @zero, align 8\n  ret ptr @.str\n}\n",
    );
    for want in [
        "\t.section\t.rodata\n\t.type\t.str, @object\n\t.size\t.str, 3\n.str:\n\t.byte\t104,105,0\n",
        "\t.section\t.rodata\n\t.globl\trodata\n\t.p2align\t2\n",
        "\t.section\t.data.rel.ro,\"aw\",@progbits\n\t.globl\trelro\n\t.p2align\t3\n\t.type\trelro, @object\n\t.size\trelro, 8\nrelro:\n\t.quad\t.str+1\n",
        "\t.data\n\t.globl\tdata\n\t.p2align\t4\n\t.type\tdata, @object\n\t.size\tdata, 16\ndata:\n\t.quad\text\n\t.quad\trodata-4\n",
        "\t.bss\n\t.p2align\t4\n\t.type\tzero, @object\n\t.size\tzero, 800\nzero:\n\t.zero\t800\n",
        "\t.weak\tmostly\n",
        "mostly:\n\t.byte\t1,2\n\t.zero\t18\n\t.byte\t3\n\t.zero\t19\n",
        "\t.weak\twk\n",
        // Internal and private data is addressed directly; external data
        // through the GOT.
        "leaq zero(%rip), %rcx",
        "leaq .str(%rip), %rax",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains(".globl\tzero"), "{text}");
    assert!(!text.contains(".globl\t.str"), "{text}");
    let text = asm("@ext = external global i32\ndefine ptr @f() {\nentry:\n  ret ptr @ext\n}\n");
    assert!(text.contains("movq ext@GOTPCREL(%rip), %rax"), "{text}");
}

#[test]
fn unusual_symbol_names_are_quoted() {
    let text = asm("@\"compte_\\C3\\A9tranger\" = global i32 1, align 4\n\
         define ptr @f() {\nentry:\n  ret ptr @\"compte_\\C3\\A9tranger\"\n}\n");
    assert!(
        text.contains("\t.globl\t\"compte_\u{e9}tranger\"\n"),
        "{text}"
    );
    assert!(
        text.contains("movq \"compte_\u{e9}tranger\"@GOTPCREL(%rip), %rax"),
        "{text}"
    );
    let err = error("@\"a\\22b\" = global i32 1, align 4\n");
    assert!(err.contains("is not supported yet"), "{err}");
}

#[test]
fn stack_arguments_byval_copies_and_the_sret_result() {
    let text = asm(
        "%struct.big = type { [5 x i64] }\n\
         declare void @take(i32, i32, i32, i32, i32, i32, i8 signext, ptr byval(%struct.big) align 16, i64)\n\
         define void @f(ptr sret(%struct.big) align 8 %r, i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %g, ptr byval(%struct.big) align 8 %big) {\n\
         entry:\n  call void @take(i32 1, i32 2, i32 3, i32 4, i32 5, i32 6, i8 signext -1, ptr byval(%struct.big) align 16 %big, i64 %g)\n  ret void\n}\n",
    );
    for want in [
        // The seventh parameter is the first stack slot; the byval object
        // follows it, 8-aligned.
        "movq 16(%rbp), %rax\n\tmovq %rax, -56(%rbp)",
        "leaq 24(%rbp), %rax\n\tmovq %rax, -64(%rbp)",
        // A 16-aligned byval copy after one 8-byte slot: 64 bytes in all.
        "subq $64, %rsp",
        "movsbl %al, %eax\n\tmovq %rax, 0(%rsp)",
        "leaq 16(%rsp), %rdi\n\tmovq $40, %rcx\n\trep movsb",
        "movq %rax, 56(%rsp)",
        "addq $64, %rsp",
        // The sret pointer comes back in %rax.
        "movq -8(%rbp), %rax\n\tleave\n\tret",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn va_start_fills_the_va_list() {
    let text = asm(
        "declare void @llvm.va_start(ptr)\ndeclare void @llvm.va_copy(ptr, ptr)\ndeclare void @llvm.va_end(ptr)\n\
         define i32 @f(i32 %n, i64 %a, ...) {\nentry:\n  %ap = alloca [24 x i8], align 16\n  %cp = alloca [24 x i8], align 16\n  \
         call void @llvm.va_start(ptr %ap)\n  call void @llvm.va_copy(ptr %cp, ptr %ap)\n  call void @llvm.va_end(ptr %ap)\n  ret i32 %n\n}\n",
    );
    for want in [
        "\tsubq $256, %rsp\n\tmovq %rdi, -256(%rbp)\n",
        "\tmovq %r9, -216(%rbp)\n\ttestb %al, %al\n\tje .LBB3_va\n\tmovaps %xmm0, -208(%rbp)\n",
        // Two named registers used, no stack arguments.
        "movl $16, (%rcx)\n\tmovl $48, 4(%rcx)\n\tleaq 16(%rbp), %rax\n\tmovq %rax, 8(%rcx)\n\tleaq -256(%rbp), %rax\n\tmovq %rax, 16(%rcx)",
        "movq 16(%rdx), %rax\n\tmovq %rax, 16(%rcx)",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn two_register_aggregates_and_odd_widths() {
    let text = asm(
        "define { i64, i24 } @f(i64 %a, i24 %b) {\nentry:\n  %x = insertvalue { i64, i24 } poison, i64 %a, 0\n  \
         %y = insertvalue { i64, i24 } %x, i24 %b, 1\n  ret { i64, i24 } %y\n}\n\
         define i32 @g(ptr %p) {\nentry:\n  %r = call { i64, i24 } @f(i64 1, i24 2)\n  %e = extractvalue { i64, i24 } %r, 1\n  \
         store i24 %e, ptr %p, align 1\n  %l = load i24, ptr %p, align 1\n  %z = lshr i24 %l, 4\n  %w = sext i24 %z to i32\n  ret i32 %w\n}\n",
    );
    for want in [
        // Element 1 is read first, kept in %r11, and returned in %rdx.
        "movq %rax, %r11\n",
        "movq %r11, %rdx\n\tleave\n\tret",
        // The result is stored element by element.
        "\tcall f@PLT\n\tmovq %rdx, %r11\n",
        // An i24 store and load touch three bytes.
        "movw %ax, (%rcx)\n\tshrq $16, %rax\n\tmovb %al, 2(%rcx)",
        "movzbl 2(%rcx), %edx\n\tshlq $8, %rax\n\torq %rdx, %rax\n\tmovzwl (%rcx), %edx\n\tshlq $16, %rax",
        // lshr zero-extends from 24 bits first; sext sign-extends.
        "shll $8, %eax\n\tshrl $8, %eax\n\tshrl %cl, %eax",
        "shll $8, %eax\n\tsarl $8, %eax",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn review_fixes_for_m3_limits() {
    let cases = [
        (
            "define void @f(ptr %p) {\nentry:\n  call void @g(ptr byval([2147483648 x i8]) align 8 %p)\n  ret void\n}\ndeclare void @g(ptr)\n",
            "the stack arguments of this call are too large",
        ),
        (
            "define void @f(ptr byval([2147483632 x i8]) align 8 %p, ...) {\nentry:\n  ret void\n}\n",
            "the stack arguments of this call are too large",
        ),
        (
            "define [18446744073709551615 x i8] @f() {\nentry:\n  %x = insertvalue [18446744073709551615 x i8] zeroinitializer, i8 1, 0\n  ret [18446744073709551615 x i8] %x\n}\n",
            "is not supported (at most 64)",
        ),
        (
            "define [8388608 x i64] @f() {\nentry:\n  %x = insertvalue [8388608 x i64] zeroinitializer, i64 1, 0\n  ret [8388608 x i64] %x\n}\n",
            "an aggregate value of 67108864 bytes is not supported",
        ),
        (
            "define [1 x i64] @f() {\nentry:\n  %x = insertvalue [1 x i64] zeroinitializer, i64 7, 1\n  ret [1 x i64] %x\n}\n",
            "array index 1 out of range",
        ),
        (
            "define void @f() {\nentry:\n  %x = extractvalue [1 x i64] zeroinitializer, 4294967296\n  ret void\n}\n",
            "aggregate index out of range",
        ),
        (
            "define void @f() {\nentry:\n  %x = insertvalue { [18446744073709551615 x i8], i8 } zeroinitializer, i8 1, 1\n  ret void\n}\n",
            "struct too large",
        ),
        (
            "define { i8, i8 } @f() {\nentry:\n  %x = insertvalue { i8, i8 } zeroinitializer, i64 7, 1\n  ret { i8, i8 } %x\n}\n",
            "the value's type does not match the element",
        ),
    ];
    for (body, want) in cases {
        let e = error(body);
        assert!(e.contains(want), "{want:?} not in {e:?}");
    }
    asm("define void @f() {\nentry:\n  %x = insertvalue [1 x i64] zeroinitializer, i64 7, 0\n  ret void\n}\n");
    asm("define void @f() {\nentry:\n  %x = insertvalue { i8, i8 } zeroinitializer, i8 7, 1\n  ret void\n}\n");
    // inttoptr from an odd width drops the container's stray high bits.
    let text = asm("define ptr @f(i24 %a) {\nentry:\n  %s = add i24 %a, 1\n  %p = inttoptr i24 %s to ptr\n  ret ptr %p\n}\n");
    assert!(text.contains("shll $8, %eax\n\tshrl $8, %eax"), "{text}");
}

mod driver {
    use crate::driver::parse_args;

    fn err(args: &[&str]) -> String {
        let mut argv = vec!["hcc".to_string()];
        argv.extend(args.iter().map(|a| a.to_string()));
        match parse_args(&argv) {
            Ok(_) => panic!("{args:?} should be rejected"),
            Err(e) => e,
        }
    }

    fn ok(args: &[&str]) {
        let mut argv = vec!["hcc".to_string()];
        argv.extend(args.iter().map(|a| a.to_string()));
        parse_args(&argv).unwrap_or_else(|e| panic!("{args:?}: {e}"));
    }

    #[test]
    fn own_backend_options() {
        ok(&["--backend=own", "-S", "a.c", "-o", "a.s"]);
        ok(&["--backend=own", "-c", "a.c", "-o", "a.o"]);
        ok(&[
            "--backend=own",
            "--link",
            "a.c",
            "b.s",
            "c.o",
            "-lm",
            "-o",
            "prog",
        ]);
        ok(&["--backend=own", "--dump-ir", "a.c"]);
        assert!(err(&["-S", "a.c", "-o", "a.s"]).contains("need --backend=own"));
        assert!(err(&["--backend=own", "a.c", "-o", "a.s"]).contains("needs -S"));
        assert!(
            err(&["--backend=own", "-S", "-c", "a.c", "-o", "a"]).contains("cannot be combined")
        );
        assert!(err(&["--backend=own", "--link", "-S", "a.c", "-o", "a"])
            .contains("cannot be combined"));
        assert!(err(&["--backend=own", "-c", "a.c", "-o", "-"]).contains("standard output"));
        assert!(
            err(&["--backend=own", "--roundtrip-ir", "-S", "a.c", "-o", "a"])
                .contains("--roundtrip-ir")
        );
        assert!(err(&[
            "--backend=own",
            "-S",
            "--target=aarch64-linux-gnu",
            "a.c",
            "-o",
            "a"
        ])
        .contains("only the x86_64-linux-gnu target"));
        assert!(
            err(&["--backend=own", "-c", "--dump-ir", "a.c", "-o", "a.o"])
                .contains("-E or a --dump")
        );
        assert!(err(&["--backend=own", "-S", "-E", "a.c"]).contains("-E or a --dump"));
        assert!(err(&["--backend=fast", "a.c"]).contains("unknown back end"));
    }
}
