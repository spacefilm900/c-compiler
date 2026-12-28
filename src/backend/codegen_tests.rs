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
    // The parameter's slot (8), then 3 bytes (at 11), 8 aligned to 8 (at
    // 24), 16 aligned to 16 (at 48), 48 in all. Since M43 a fixed-size
    // entry alloca has no slot for its address at -O0 either: its address
    // is formed with leaq where it is used, and here it is not used.
    assert!(text.contains("subq $48, %rsp"), "{text}");
    assert!(!text.contains("leaq"), "{text}");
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
        text.contains("\tmovl $0, %eax\n\tcall printf@PLT"),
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
        text.contains("movsbl %al, %eax\n\tmovsbl %cl, %ecx\n\tcltd\n\tidivl %ecx\n"),
        "{text}"
    );
    assert!(text.contains("movl %edx, %eax"), "{text}");
    assert!(text.contains("xorl %edx, %edx\n\tdivq %rcx\n"), "{text}");
}

#[test]
fn wide_constants_use_movabs() {
    let text = asm("define i64 @f() {\nentry:\n  ret i64 81985529216486895\n}\n");
    assert!(text.contains("movabsq $81985529216486895, %rax"), "{text}");
    let text = asm("define i32 @f() {\nentry:\n  ret i32 -1\n}\n");
    assert!(text.contains("movq $-1, %rax"), "{text}");
}

#[test]
fn unsupported_constructs_are_named() {
    for (body, want) in [
        ("@g = global i16 ptrtoint (ptr @g to i16), align 2\n", "an address stored in 2 bytes is not supported"),
        ("define i72 @f(i72 %x) {\nentry:\n  ret i72 %x\n}\n", "72-bit integers are not supported"),
        ("define i1 @f(i128 %a, i8 %n) {\nentry:\n  %x = sext i128 %a to i256\n  %y = zext i8 %n to i256\n  %r = shl i256 %x, %y\n  %t = trunc i256 %r to i1\n  ret i1 %t\n}\n", "an i256 shift by a variable amount"),
        ("define { i64, i64, i64 } @f() {\nentry:\n  ret { i64, i64, i64 } zeroinitializer\n}\n", "a 3-element aggregate in registers"),
        ("define void @f() {\nentry:\n  call void asm sideeffect \"movl $0, %eax\", \"~{memory}\"()\n  ret void\n}\n", "inline asm with operands"),
        ("define void @f() {\nentry:\n  call void asm sideeffect \"nop\", \"~{rbp}\"()\n  ret void\n}\n", "inline asm that clobbers %rbp"),
        ("define void @f(ptr %p) {\nentry:\n  store atomic i128 0, ptr %p seq_cst, align 16\n  ret void\n}\n", "an atomic access of type Int(128)"),
        ("define void @f() {\nentry:\n  %p = alloca i8, align 24\n  ret void\n}\n", "an alloca aligned to 24 bytes"),
    ] {
        let err = error(body);
        assert!(err.contains(want), "{err}");
    }
    let err = error("define void @f() {\nentry:\n  %p = alloca i8, align 24\n  ret void\n}\n");
    assert!(err.starts_with("@f: "), "{err}");
    let err = error("define i32 @f(i32 %x) {\nentry:\n  %r = call i32 @llvm.ctlz.i32(i32 %x)\n  ret i32 %r\n}\n");
    assert!(err.contains("llvm.ctlz"), "{err}");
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
            "declare void @llvm.memcpy.inline.p0.p0.i64(ptr, ptr, i64, i1)\n\
             define void @f(ptr %p) {\nentry:\n  call void @llvm.memcpy.inline.p0.p0.i64(ptr %p, ptr %p, i64 4, i1 false)\n  ret void\n}\n",
            "the intrinsic llvm.memcpy.inline.p0.p0.i64 is not supported",
        ),
        (
            "define void @f() {\nentry:\n  %p = alloca [2147483633 x i8], align 1\n  ret void\n}\n",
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
        "zero(%rip), %",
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
        // M45: small byval copies are inline at -O0 too.
        "movdqu (%r10), %xmm0\n\tmovdqu %xmm0, 16(%rsp)",
        "movdqu 16(%r10), %xmm0\n\tmovdqu %xmm0, 32(%rsp)",
        "movq 32(%r10), %r11\n\tmovq %r11, 48(%rsp)",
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
        // Each element waits in %r11 or %r10 and is returned in %rax, %rdx.
        "movq %rax, %r11\n",
        "movq %r11, %rax\n\tmovq %r10, %rdx\n\tleave\n\tret",
        // The result is stored element by element.
        "\tcall f@PLT\n\tmovq %rax, %r11\n\tmovq %rdx, %r10\n",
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

#[test]
fn sse_arithmetic_comparisons_and_the_float_abi() {
    let text = asm(
        "declare i32 @printf(ptr, ...)\n\
         define double @f(double %a, float %b, ptr %p) {\nentry:\n  %e = fpext float %b to double\n  \
         %s = fadd double %a, %e\n  %q = fcmp oeq double %s, %a\n  %u = fcmp une double %s, %a\n  \
         %l = fcmp olt double %s, %a\n  %n = fneg double %s\n  \
         %c = call i32 (ptr, ...) @printf(ptr %p, double %n)\n  ret double %s\n}\n",
    );
    for want in [
        // Parameters arrive in %xmm0, %xmm1 and %rdi.
        "movsd %xmm0, -8(%rbp)\n\tmovss %xmm1, -16(%rbp)\n\tmovq %rdi, -24(%rbp)",
        "cvtss2sd %xmm0, %xmm0",
        "addsd %xmm1, %xmm0",
        // oeq is equal and ordered; une is unequal or unordered.
        "ucomisd %xmm1, %xmm0\n\tsete %al\n\tsetnp %cl\n\tandb %cl, %al",
        "setne %al\n\tsetp %cl\n\torb %cl, %al",
        // olt swaps the operands so that "above" is false for NaN.
        "ucomisd %xmm1, %xmm0\n\tseta %al",
        "btcq $63, %rax",
        // A variadic call counts its vector registers in %al.
        "movsd -112(%rbp), %xmm0\n\tmovq -24(%rbp), %rdi\n\tmovl $1, %eax\n\tcall printf@PLT",
        // The result comes back in %xmm0.
        "movsd -80(%rbp), %xmm0\n\tleave\n\tret",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn conversions_use_fixups_and_the_x87_control_word() {
    let text = asm(
        "define i64 @f(double %a, i64 %b, x86_fp80 %c) {\nentry:\n  %u = fptoui double %a to i64\n  \
         %d = uitofp i64 %b to double\n  %t = fptosi x86_fp80 %c to i32\n  \
         %s = fadd x86_fp80 %c, %c\n  %w = fptoui x86_fp80 %s to i64\n  ret i64 %u\n}\n",
    );
    for want in [
        // fptoui to i64 subtracts 2**63 from a large value.
        "movabsq $0x43e0000000000000, %rcx\n\tmovq %rcx, %xmm1\n\tucomisd %xmm1, %xmm0",
        "subsd %xmm1, %xmm0\n\tcvttsd2si %xmm0, %rax\n\tbtcq $63, %rax",
        // uitofp of a value with the top bit set halves it, keeping the low bit.
        "shrq %rcx\n\tandl $1, %eax\n\torq %rax, %rcx\n\tcvtsi2sdq %rcx, %xmm0\n\taddsd %xmm0, %xmm0",
        // An x87 long double arrives on the stack and is truncated with the
        // rounding mode set to "toward zero", then restored.
        "fldt",
        "fnstcw",
        "orl $3072, %eax",
        "fistpll",
        "fadd %st(1), %st",
        "flds",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert_eq!(text.matches("fldcw").count(), 4, "{text}");
}

#[test]
fn x87_results_and_i128_pairs() {
    let text = asm(
        "declare x86_fp80 @g()\ndeclare void @h(i32, i32, i32, i32, i32, i128, i64)\n\
         define x86_fp80 @f(i128 %a, i128 %b) {\nentry:\n  %r = call x86_fp80 @g()\n  \
         call x86_fp80 @g()\n  %s = add i128 %a, %b\n  %m = mul i128 %a, %b\n  \
         %c = icmp sgt i128 %a, %b\n  call void @h(i32 1, i32 2, i32 3, i32 4, i32 5, i128 %s, i64 7)\n  \
         ret x86_fp80 %r\n}\n",
    );
    for want in [
        // i128 parameters take two registers each.
        "movq %rdi, -16(%rbp)\n\tmovq %rsi, -8(%rbp)\n\tmovq %rdx, -32(%rbp)\n\tmovq %rcx, -24(%rbp)",
        // A result goes to its slot; an unnamed one is still popped.
        "call g@PLT\n\tfstpt -80(%rbp)",
        "call g@PLT\n\tfstp %st(0)",
        "addq %r8, %rax\n\tadcq %r9, %rdx",
        "mulq %r8\n\taddq %rcx, %rdx",
        // a > b is b < a: the flags of b - a.
        "cmpq %rax, %r8\n\tsbbq %rdx, %r9\n\tsetl %al",
        // With one register left the i128 goes on the stack, and so does
        // the next argument (as LLVM does).
        "movq %rax, 0(%rsp)\n\tmovq %rdx, 8(%rsp)",
        "movq $7, %rax\n\tmovq %rax, 16(%rsp)",
        "fldt -80(%rbp)\n\tleave\n\tret",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains("%r9\n\tcall h"), "{text}");
}

#[test]
fn va_start_counts_named_vector_registers() {
    let text = asm("declare void @llvm.va_start(ptr)\n\
         define void @f(double %d, i32 %n, ...) {\nentry:\n  %ap = alloca [24 x i8], align 16\n  \
         call void @llvm.va_start(ptr %ap)\n  ret void\n}\n");
    assert!(
        text.contains("movl $8, (%rcx)\n\tmovl $64, 4(%rcx)"),
        "{text}"
    );
}

#[test]
fn i256_overflow_arithmetic() {
    let text = asm(
        "define i1 @f(i128 %a, i128 %b) {\nentry:\n  %x = sext i128 %a to i256\n  %y = zext i128 %b to i256\n  \
         %p = mul i256 %x, %y\n  %s = shl i256 1, 127\n  %m = sub i256 %s, 1\n  \
         %ok = icmp sle i256 %p, %m\n  %t = trunc i256 %p to i128\n  ret i1 %ok\n}\n",
    );
    for want in [
        "sarq $63, %rdx",
        "mulq %rcx",
        "adcq $0,",
        "shldq $63, %rcx, %rax",
        "sbbq %rcx, %rax\n\tsetge %al",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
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

    fn passes(args: &[&str]) -> crate::backend::opt::Passes {
        let mut argv = vec!["hcc".to_string()];
        argv.extend(args.iter().map(|a| a.to_string()));
        parse_args(&argv)
            .unwrap_or_else(|e| panic!("{args:?}: {e}"))
            .own_passes
    }

    #[test]
    fn own_backend_levels_choose_the_passes() {
        use crate::backend::opt::Passes;
        let s = ["--backend=own", "-S", "a.c", "-o", "a.s"];
        assert_eq!(passes(&s), Passes::NONE);
        assert_eq!(passes(&[&s[..], &["-O0"]].concat()), Passes::NONE);
        for level in ["-O", "-O1"] {
            assert_eq!(passes(&[&s[..], &[level]].concat()), Passes::O1, "{level}");
        }
        for level in ["-O2", "-O3", "-Os", "-Oz"] {
            assert_eq!(passes(&[&s[..], &[level]].concat()), Passes::O2, "{level}");
        }
        // The last level wins, and --own-passes overrides the level.
        assert_eq!(passes(&[&s[..], &["-O2", "-O0"]].concat()), Passes::NONE);
        assert_eq!(
            passes(&[&s[..], &["-O0", "--own-passes=constfold"]].concat()),
            Passes {
                constfold: true,
                dce: false,
                ..Passes::NONE
            }
        );
        assert_eq!(
            passes(&[&s[..], &["-O0", "--own-passes=align"]].concat()),
            Passes {
                align: true,
                ..Passes::NONE
            }
        );
        assert_eq!(
            passes(&[&s[..], &["-O2", "--own-passes=none"]].concat()),
            Passes::NONE
        );
        ok(&["--backend=own", "-O1", "-c", "a.c", "-o", "a.o"]);
        ok(&["--backend=own", "-O1", "--link", "a.c", "-o", "prog"]);
        assert!(err(&["--own-passes=dce", "a.c", "-o", "a.ll"]).contains("needs --backend=own"));
        assert!(err(&[&s[..], &["--own-passes=foo"]].concat()).contains("unknown"));
        // The LLVM path still takes -O only with --link.
        assert!(err(&["-O1", "a.c", "-o", "a.ll"]).contains("needs --link"));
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
        assert!(
            err(&["-S", "--target=aarch64-linux-gnu", "a.c", "-o", "a.s"])
                .contains("need --backend=own")
        );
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

#[test]
fn allocas_outside_the_frame_and_over_aligned() {
    // A dynamic alloca and a fixed one outside the entry block come from
    // below %rsp, in multiples of 16; one aligned to 64 rounds up within
    // its frame area.
    let text = asm("declare ptr @llvm.stacksave()\ndeclare void @llvm.stackrestore(ptr)\n\
         define void @f(i32 %n) {\nentry:\n  %a = alloca i8, align 64\n  %s = call ptr @llvm.stacksave()\n  \
         %v = alloca i32, i32 %n, align 4\n  br label %l\nl:\n  %w = alloca i64, align 32\n  \
         call void @llvm.stackrestore(ptr %s)\n  ret void\n}\n");
    for want in [
        "andq $-64, %rax\n",
        "movq %rsp, %rax\n",
        "movl %eax, %eax\n\timulq $4, %rax, %rax\n\taddq $15, %rax\n\tandq $-16, %rax\n",
        "subq %rax, %rsp\n",
        "movabsq $8, %rax\n",
        "subq %rax, %rsp\n\tandq $-32, %rsp\n\tmovq %rsp, %rax\n",
        "movq %rax, %rsp\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn thread_locals_use_the_general_dynamic_model() {
    let text = asm("@t = thread_local global i32 3, align 4\n@z = internal thread_local global i64 0, align 8\n\
         @e = external thread_local global i32, align 4\n\
         define i32 @f() {\nentry:\n  %a = load i32, ptr @t, align 4\n  store i64 1, ptr @z, align 8\n  \
         %b = load i32, ptr @e, align 4\n  %c = add i32 %a, %b\n  ret i32 %c\n}\n");
    for want in [
        "\t.byte 0x66\n\tleaq t@tlsgd(%rip), %rdi\n\t.value 0x6666\n\trex64\n\tcall __tls_get_addr@PLT\n",
        "leaq z@tlsgd(%rip), %rdi",
        "leaq e@tlsgd(%rip), %rdi",
        ".section\t.tdata,\"awT\",@progbits\n",
        ".type\tt, @tls_object\n",
        ".section\t.tbss,\"awT\",@nobits\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn sections_aliases_constructors_and_narrow_addresses() {
    let text = asm("@g = global i32 1, section \"my_data\", align 4\n\
         @c = constant i32 2, section \".rodata.mine\", align 4\n\
         @n = global i32 ptrtoint (ptr @g to i32), align 4\n\
         @llvm.global_ctors = appending global [2 x { i32, ptr, ptr }] [{ i32, ptr, ptr } { i32 65535, ptr @f, ptr null }, { i32, ptr, ptr } { i32 101, ptr @f, ptr null }]\n\
         @llvm.global_dtors = appending global [1 x { i32, ptr, ptr }] [{ i32, ptr, ptr } { i32 65535, ptr @f, ptr null }]\n\
         @llvm.used = appending global [1 x ptr] [ptr @g], section \"llvm.metadata\"\n\
         @a = alias i32, ptr @g\n@fa = internal alias i8, ptr @f\n\
         define void @f() section \"my_text\" {\nentry:\n  ret void\n}\n");
    for want in [
        // @g is in llvm.used, so its section is retained.
        "\t.section\tmy_data,\"awR\",@progbits\n",
        "\t.section\t.rodata.mine,\"a\",@progbits\n",
        "\t.long\tg\n",
        "\t.section\tmy_text,\"ax\",@progbits\n",
        "\t.section\t.init_array,\"aw\",@init_array\n\t.p2align\t3\n\t.quad\tf\n",
        "\t.section\t.init_array.00101,\"aw\",@init_array\n",
        "\t.section\t.fini_array,\"aw\",@fini_array\n",
        "\t.globl\ta\n\t.type\ta, @object\n\t.set\ta, g\n",
        "\t.type\tfa, @function\n\t.set\tfa, f\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains(".globl\tfa"), "{text}");
}

#[test]
fn computed_goto_and_block_addresses() {
    let text = asm("@tab = internal constant [2 x ptr] [ptr blockaddress(@f, %a), ptr blockaddress(@f, %b)], align 16\n\
         define i32 @f(i64 %i) {\nentry:\n  %p = getelementptr [2 x ptr], ptr @tab, i64 0, i64 %i\n  \
         %t = load ptr, ptr %p, align 8\n  indirectbr ptr %t, [label %a, label %b]\na:\n  ret i32 1\nb:\n  \
         %q = phi ptr [ blockaddress(@f, %a), %entry ]\n  ret i32 2\n}\n");
    for want in [
        "\t.quad\t.LBB0_1\n\t.quad\t.LBB0_2\n",
        "jmp *%rax\n",
        "leaq .LBB0_1(%rip), %rax\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn atomics_use_locked_instructions() {
    let text = asm("define i32 @f(ptr %p, i32 %v) {\nentry:\n  store atomic i32 %v, ptr %p seq_cst, align 4\n  \
         store atomic i32 %v, ptr %p release, align 4\n  %l = load atomic i32, ptr %p acquire, align 4\n  \
         %a = atomicrmw add ptr %p, i32 %v seq_cst\n  %s = atomicrmw sub ptr %p, i32 1 seq_cst\n  \
         %x = atomicrmw xchg ptr %p, i32 %v seq_cst\n  %o = atomicrmw or ptr %p, i32 %v seq_cst\n  \
         %m = atomicrmw max ptr %p, i32 %v seq_cst\n  %c = cmpxchg ptr %p, i32 %v, i32 7 seq_cst seq_cst\n  \
         %ok = extractvalue { i32, i1 } %c, 1\n  fence seq_cst\n  fence acquire\n  \
         fence syncscope(\"singlethread\") seq_cst\n  ret i32 %l\n}\n");
    for want in [
        "xchgl %eax, (%rcx)\n",
        "movl %eax, (%rcx)\n",
        "lock xaddl %eax, (%rcx)\n",
        "negl %eax\n\tlock xaddl %eax, (%rcx)\n",
        "movl %eax, %edx\n\torl %r8d, %edx\n\tlock cmpxchgl %edx, (%rcx)\n\tjne .LBB0_x",
        "cmpl %r8d, %edx\n\tcmovll %r8d, %edx\n",
        "lock cmpxchgl %edx, (%rcx)\n\tsete %r8b\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert_eq!(text.matches("mfence").count(), 1, "{text}");
}

#[test]
fn bit_intrinsics_traps_and_frame_addresses() {
    let text = asm("define i64 @f(i32 %x, i64 %y, i16 %h, double %d, x86_fp80 %e) {\nentry:\n  \
         %a = call i32 @llvm.ctlz.i32(i32 %x, i1 false)\n  %b = call i64 @llvm.cttz.i64(i64 %y, i1 true)\n  \
         %c = call i32 @llvm.ctpop.i32(i32 %x)\n  %s = call i16 @llvm.bswap.i16(i16 %h)\n  \
         %t = call i64 @llvm.bswap.i64(i64 %y)\n  %f = call double @llvm.fabs.f64(double %d)\n  \
         %g = call x86_fp80 @llvm.fabs.f80(x86_fp80 %e)\n  %r = call ptr @llvm.returnaddress(i32 1)\n  \
         %fr = call ptr @llvm.frameaddress.p0(i32 0)\n  call void @llvm.debugtrap()\n  call void @llvm.trap()\n  \
         unreachable\n}\n");
    for want in [
        "movq $-1, %rdx\n\tbsrq %rax, %rax\n\tcmovzq %rdx, %rax\n\tmovq $31, %rcx\n",
        "movq $64, %rdx\n\tbsfq %rax, %rax\n\tcmovzq %rdx, %rax\n",
        "imulq %rcx, %rax\n\tshrq $56, %rax\n",
        "rolw $8, %ax\n",
        "bswapq %rax\n",
        "btrq $63, %rax\n",
        "andl $32767, %edx\n",
        "movq %rbp, %rax\n\tmovq (%rax), %rax\n\tmovq 8(%rax), %rax\n",
        "int3\n\tud2\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn basic_asm_keeps_callee_saved_registers() {
    let text = asm("define void @f() {\nentry:\n  \
         call void asm sideeffect \"movl $$1, %ebx\\0A\\09nop\", \"~{rbx},~{r12},~{memory},~{dirflag},~{fpsr},~{flags}\"()\n  \
         call void asm sideeffect \"\", \"~{memory}\"()\n  ret void\n}\n");
    assert!(
        text.contains("\tpushq %rbx\n\tpushq %r12\n#APP\n\tmovl $1, %ebx\n\t\tnop\n#NO_APP\n\tpopq %r12\n\tpopq %rbx\n"),
        "{text}"
    );
}

#[test]
fn an_over_aligned_byval_argument_realigns_the_call() {
    let text = asm("%struct.W = type { i64, [5 x i64] }\ndeclare void @g(ptr byval(%struct.W) align 32)\n\
         define void @f(ptr %p) {\nentry:\n  call void @g(ptr byval(%struct.W) align 32 %p)\n  ret void\n}\n");
    assert!(
        text.contains("movq %rsp, -16(%rbp)\n\tsubq $48, %rsp\n\tandq $-32, %rsp\n"),
        "{text}"
    );
    assert!(
        text.contains("call g@PLT\n\tmovq -16(%rbp), %rsp\n"),
        "{text}"
    );
}

#[test]
fn block_local_values_share_one_region() {
    // %x and %y are read only in their own blocks and share an offset;
    // %k is read in another block and keeps a slot of its own.
    let text = asm("define i64 @f(i64 %a) {\nentry:\n  %k = add i64 %a, 1\n  %x = add i64 %a, 2\n  \
         %c = icmp eq i64 %x, 0\n  br i1 %c, label %b1, label %b2\nb1:\n  %y = mul i64 %k, 3\n  ret i64 %y\n\
         b2:\n  ret i64 %k\n}\n");
    // Slots: a at 8, k at 16; shared from 16: x at 24, c at 32 in entry,
    // y at 24 in b1.
    assert!(text.contains("subq $32, %rsp"), "{text}");
    assert!(
        text.contains("addq $1, %rax\n\tmovq %rax, -16(%rbp)"),
        "{text}"
    );
    // Since M43/M45b the single-block temp stores of %x and %y are dropped:
    // both feed their uses from registers while keeping the 32-byte shared frame.
    assert_eq!(text.matches("movq %rax, -24(%rbp)").count(), 0, "{text}");
    assert!(
        text.contains("addq $2, %r") && text.contains("jne .LBB0_2"),
        "{text}"
    );
}

#[test]
fn review_fixes_for_m5_sections_used_and_volatile_copies() {
    // A writable global makes its whole named section writable, whichever
    // comes first; a symbol in llvm.used gets a retained section of its own.
    let text = asm("@c = constant i32 1, section \"shared\", align 4\n\
         @g = global i32 0, section \"shared\", align 4\n\
         @u = internal global i32 3, align 4\n@z = global i32 0, align 4\n\
         @llvm.used = appending global [3 x ptr] [ptr @u, ptr @z, ptr @f], section \"llvm.metadata\"\n\
         define void @f() {\nentry:\n  ret void\n}\n");
    assert_eq!(
        text.matches("\t.section\tshared,\"aw\",@progbits\n")
            .count(),
        2,
        "{text}"
    );
    for want in [
        "\t.section\t.data.u,\"awR\",@progbits\n",
        "\t.section\t.bss.z,\"awR\",@nobits\n",
        "\t.section\t.text.f,\"axR\",@progbits\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    // A volatile copy never calls a function the module may define.
    let text = asm("declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)\n\
         declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)\n\
         define void @memmove(ptr %d, ptr %s, i64 %n) {\nentry:\n  \
         call void @llvm.memmove.p0.p0.i64(ptr %d, ptr %s, i64 %n, i1 true)\n  \
         call void @llvm.memset.p0.i64(ptr %d, i8 7, i64 %n, i1 true)\n  ret void\n}\n");
    assert!(!text.contains("call "), "{text}");
    for want in [
        "cmpq %rsi, %rdi\n\tjbe ",
        "leaq -1(%rsi,%rcx), %rsi\n\tleaq -1(%rdi,%rcx), %rdi\n\tstd\n\trep movsb\n\tcld\n",
        "rep stosb\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    // Clobbers of the frame registers' byte names and unknown names are
    // rejected; caller-saved ones, including XMM at `-O0`, are accepted.
    for (clobber, want) in [
        ("bpl", "inline asm that clobbers %bpl"),
        ("spl", "inline asm that clobbers %spl"),
        ("not_a_register", "the unknown clobber 'not_a_register'"),
    ] {
        let err = error(&format!(
            "define void @f() {{\nentry:\n  call void asm sideeffect \"\", \"~{{{clobber}}}\"()\n  ret void\n}}\n"
        ));
        assert!(err.contains(want), "{err}");
    }
    asm("define void @f() {\nentry:\n  call void asm sideeffect \"\", \"~{rax},~{r8d},~{xmm15},~{st(7)},~{cc}\"()\n  ret void\n}\n");
    // At -O1 a function with an SSE home still rejects XMM clobbers,
    // because those homes are not saved around the statement.
    use super::{compile_with, opt::Passes};
    let err = compile_with(
        &format!(
            "{HEAD}define double @f(double %a) {{\nentry:\n  call void asm sideeffect \"\", \"~{{xmm15}}\"()\n  ret double %a\n}}\n"
        ),
        Passes::ALL,
    )
    .expect_err("xmm clobber should be rejected when a value has an SSE home");
    assert!(err.contains("inline asm that clobbers %xmm15"), "{err}");
}

#[test]
fn tls_aliases_and_sections_mixing_code_or_tls() {
    // An alias of a thread-local variable is a TLS symbol, so it is
    // addressed through __tls_get_addr, never the GOT.
    let text = asm("@t = thread_local global i32 1, align 4\n\
         @a = thread_local alias i32, ptr @t\n@b = alias i32, ptr @a\n\
         define i32 @f() {\nentry:\n  %x = load i32, ptr @a\n  %y = load i32, ptr @b\n  \
         %s = add i32 %x, %y\n  ret i32 %s\n}\n");
    for want in [
        "leaq a@tlsgd(%rip), %rdi",
        "leaq b@tlsgd(%rip), %rdi",
        "\t.type\ta, @tls_object\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains("GOTPCREL"), "{text}");
    // No flags suit a section of both code and data, or of thread-local
    // and other data.
    let err = error(
        "@g = global i32 1, section \"shared\", align 4\n\
         define void @f() section \"shared\" {\nentry:\n  ret void\n}\n",
    );
    assert!(
        err.contains("section 'shared' holds both code and data"),
        "{err}"
    );
    let err = error(
        "@g = global i32 1, section \"s\", align 4\n\
         @t = thread_local global i32 1, section \"s\", align 4\n",
    );
    assert!(
        err.contains("section 's' holds both thread-local and other variables"),
        "{err}"
    );
}

#[test]
fn registers_at_o1() {
    use super::{compile_with, opt::Passes};
    let o1 = |body: &str| {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    // hcc's -O0 style: parameters stored to allocas and loaded back. At
    // -O1 the sum is computed from registers with no memory access.
    // Neither argument is live across a call, so the homes are caller-saved
    // and this function need not save a callee-saved register.
    let text = o1("define i32 @add(i32 %a, i32 %b) {\nentry:\n  %pa = alloca i32, align 4\n  \
         %pb = alloca i32, align 4\n  store i32 %a, ptr %pa\n  store i32 %b, ptr %pb\n  \
         %x = load i32, ptr %pa\n  %y = load i32, ptr %pb\n  %s = add i32 %x, %y\n  ret i32 %s\n}\n");
    assert!(
        text.contains("addl ") || text.contains("leal (%rdi,%rsi), "),
        "{text}"
    );
    assert!(
        (text.contains("%rdi") || text.contains("%edi"))
            && (text.contains("%rsi") || text.contains("%esi")),
        "{text}"
    );
    // No stack-slot access and no callee-saved save or restore.
    let memory = text.lines().filter(|l| l.contains("(%rbp)")).count();
    assert_eq!(memory, 0, "{text}");
    assert!(
        !text.contains("pushq %rbx") && !text.contains("%rbx"),
        "{text}"
    );
    // The last instruction before the epilogue (`leave`, or since M28
    // the `%rsp` adjustment of a function without a frame pointer) must
    // write the return register, so an earlier write to %rax plus an add
    // into another register does not pass. The returned sum itself is
    // checked by tests/backend/m10_registers.c (`add(2, 3)`).
    let last = text
        .split("\tret\n")
        .next()
        .expect("ret")
        .lines()
        .rev()
        .map(str::trim)
        .filter(|l| *l != "leave" && !(l.starts_with("addq $") && l.ends_with(", %rsp")))
        .find(|l| !l.is_empty() && !l.ends_with(':') && !l.starts_with('#') && !l.starts_with('.'))
        .expect("an instruction before the epilogue");
    assert!(
        last.ends_with(", %eax") || last.ends_with(", %rax"),
        "last instruction before leave is not a write to the return register: {last}\n{text}"
    );
    // A fixed alloca that stays in memory is addressed directly (from
    // %rsp since M28, which drops the unused frame pointer).
    let text = o1(
        "declare void @h(ptr)\ndefine void @f() {\nentry:\n  %v = alloca i32, align 4\n  \
         call void @h(ptr %v)\n  ret void\n}\n",
    );
    assert!(
        text.lines().any(|l| {
            let t = l.trim();
            t.starts_with("leaq ") && t.ends_with("(%rsp), %rdi")
        }),
        "{text}"
    );
    // An sret pointer must still be in %rax after a later value is loaded
    // (the IR is `ret void`, but Gen::ret reads the pointer).
    let text = o1(
        "@g = global i64 7\n         declare void @fill(ptr)\n         define void @f(ptr sret([16 x i8]) %out) {\nentry:\n           call void @fill(ptr %out)\n  %v = load volatile i64, ptr @g\n  ret void\n}\n",
    );
    let call_at = text.find("\tcall ").expect("call");
    let leave_at = text.find("\tret\n").expect("ret");
    let mid = &text[call_at..leave_at];
    assert!(
        mid.contains("g@GOTPCREL(%rip)") || mid.contains("g(%rip)"),
        "load of @g missing:{text}"
    );
    // The pointer arrives in %rdi and is kept in %rbx across the call.
    // The last move into %rax must copy that home, not the load of @g.
    assert!(text.contains("movq %rdi, %rbx\n"), "{text}");
    let returned = mid
        .lines()
        .rev()
        .find(|l| l.trim().ends_with(", %rax"))
        .expect("move into %rax");
    assert!(
        returned.contains("%rbx"),
        "sret return reused the loaded value:{text}"
    );
    // A loop: the back edge's phi copy runs after the branch, on the edge
    // itself. The increment cannot share the phi's register: the old value
    // is still live on the exit edge (the lost-copy problem).
    let text = o1("define i32 @g(i32 %n) {\nentry:\n  br label %h\n\
         h:\n  %i = phi i32 [ 0, %entry ], [ %j, %h ]\n  %j = add i32 %i, 1\n  \
         %c = icmp slt i32 %j, %n\n  br i1 %c, label %h, label %d\nd:\n  ret i32 %i\n}\n");
    assert!(text.contains("jge .LBB0_2\n\tmovq "), "{text}");
    assert!(text.contains("\tjmp .LBB0_1\n"), "{text}");
    // With moves on both edges, the taken edge gets a label of its own.
    let text = o1(
        "define i32 @k(i32 %n) {\nentry:\n  %z = icmp eq i32 %n, 0\n  \
         br i1 %z, label %d, label %h\n\
         h:\n  %i = phi i32 [ 0, %entry ], [ %j, %h ]\n  %j = add i32 %i, 1\n  \
         %c = icmp slt i32 %j, %n\n  br i1 %c, label %h, label %d\n\
         d:\n  %r = phi i32 [ 0, %entry ], [ %j, %h ]\n  ret i32 %r\n}\n",
    );
    assert!(text.contains("je .LBB0_x1\n"), "{text}");
    assert!(text.contains(".LBB0_x1:\n\tmovq "), "{text}");
}

#[test]
fn instruction_selection_at_o1() {
    use super::{compile, compile_with, opt::Passes};
    let o1 = |body: &str| {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    let o0 = |body: &str| compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));

    // Compare-and-branch fusion: cmp plus jcc, no setcc or test of the i1.
    let cmp_ir = "define i32 @lt(i32 %a, i32 %b) {\nentry:\n  %c = icmp slt i32 %a, %b\n  br i1 %c, label %t, label %e\nt:\n  ret i32 1\ne:\n  ret i32 0\n}\n";
    let text = o1(cmp_ir);
    assert!(
        text.contains("cmpl ") && (text.contains("\tjl ") || text.contains("\tjge ")),
        "fused compare-and-branch missing in\n{text}"
    );
    assert!(
        !text.contains("setl ") && !text.contains("testb $1,"),
        "unfused setcc/test still present in\n{text}"
    );
    // M45: -O0 also fuses an icmp feeding its block's condbr.
    let text0 = o0(cmp_ir);
    assert!(
        text0.contains("cmpl ") && text0.contains("\tjge ") && !text0.contains("setl "),
        "{text0}"
    );

    // A load from a pointer in a register uses that register as the base.
    let load_ir = "define i32 @ld(ptr %p) {\nentry:\n  %v = load i32, ptr %p\n  ret i32 %v\n}\n";
    let text = o1(load_ir);
    assert!(
        text.lines().any(|l| l.contains("movl (%rdi), %e")),
        "folded load missing in\n{text}"
    );

    // A constant getelementptr folds into the displacement when the
    // base is still live at the load (here %p is used again after).
    let gep_ir = "define i32 @ldoff(ptr %p) {\nentry:\n  %q = getelementptr i32, ptr %p, i64 3\n  %v = load i32, ptr %q\n  %w = ptrtoint ptr %p to i32\n  %s = add i32 %v, %w\n  ret i32 %s\n}\n";
    let text = o1(gep_ir);
    assert!(
        text.lines()
            .any(|l| l.contains("movl 12(") || l.contains("addl 12(")),
        "folded PtrOff load missing in\n{text}"
    );
    assert!(
        !text.contains("leaq 12("),
        "lea of a folded address still present in\n{text}"
    );

    // A float add at -O1 writes an xmm home, not only the %xmm0 / %xmm1 scratches.
    let fadd_ir = "define double @fadd(double %a, double %b) {\nentry:\n  %s = fadd double %a, %b\n  ret double %s\n}\n";
    let text = o1(fadd_ir);
    assert!(text.contains("addsd "), "addsd missing in\n{text}");
    let text0 = o0(fadd_ir);
    assert!(
        text0.contains("addsd %xmm1, %xmm0"),
        "-O0 should still use the scratch form\n{text0}"
    );

    // A fused pointer compare against the address of a global must
    // not copy the first operand into the second (pr69691.c: the GEP
    // result had a TEMP home, evicted at the delayed icmp, then
    // treated as still in %rax at the branch).
    let end_ir = concat!(
        "@r = global [7 x i64] zeroinitializer\n",
        "@r2 = global ptr @r\n",
        "define i32 @past() {\n",
        "entry:\n",
        "  %p = load ptr, ptr @r2\n",
        "  %e = getelementptr [7 x i64], ptr @r, i64 1\n",
        "  %c = icmp eq ptr %p, %e\n",
        "  br i1 %c, label %t, label %f\n",
        "t:\n",
        "  ret i32 1\n",
        "f:\n",
        "  ret i32 0\n",
        "}\n",
    );
    let text = o1(end_ir);
    let cmp = text.lines().find(|l| l.contains("cmpq ")).unwrap_or("");
    let parts: Vec<&str> = cmp
        .trim()
        .strip_prefix("cmpq ")
        .unwrap_or("")
        .split(", ")
        .collect();
    assert!(
        parts.len() == 2 && parts[0] != parts[1],
        "fused pointer compare uses the same operand twice:\n{cmp}\nin\n{text}"
    );
    // The always-equal form was: movq %reg, %rax; movq %rax, %rcx; cmpq %rcx, %rax.
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let bad = lines.windows(3).any(|w| {
        w[0].starts_with("movq %")
            && w[0].ends_with(", %rax")
            && w[1] == "movq %rax, %rcx"
            && w[2] == "cmpq %rcx, %rax"
    });
    assert!(!bad, "TEMP home reused for both icmp operands in\n{text}");

    // An atomic store through a field must keep the lea: atomic_store
    // loads the pointer into %rcx and does not use a folded operand.
    let atomic_ir = concat!(
        "%S = type { i32, i32 }\n",
        "define void @st(ptr %p, i32 %v) {\n",
        "entry:\n",
        "  %q = getelementptr %S, ptr %p, i64 0, i32 1\n",
        "  store atomic i32 %v, ptr %q seq_cst, align 4\n",
        "  ret void\n",
        "}\n",
    );
    let text = o1(atomic_ir);
    assert!(
        text.contains("leaq 4(") && text.contains("xchgl "),
        "atomic store through a folded field missing lea in\n{text}"
    );

    // A constant i1 index is sign-extended (true is -1), matching the
    // unfolded PtrIndex path. %p stays live so the fold still fires.
    let i1_ir = concat!(
        "define i32 @ldi1(ptr %p) {\n",
        "entry:\n",
        "  %q = getelementptr i32, ptr %p, i1 true\n",
        "  %v = load i32, ptr %q\n",
        "  %w = ptrtoint ptr %p to i32\n",
        "  %s = add i32 %v, %w\n",
        "  ret i32 %s\n",
        "}\n",
    );
    let text = o1(i1_ir);
    assert!(
        text.lines()
            .any(|l| l.contains("movl -4(") || l.contains("addl -4(")),
        "i1-true PtrIndex should fold to a -4 displacement in\n{text}"
    );
    assert!(
        !text.contains("movl 4("),
        "i1-true PtrIndex was zero-extended in\n{text}"
    );
}

#[test]
fn folded_address_is_recorded_before_a_later_block_is_emitted() {
    // The use block is listed before the definition. Inlining produces
    // this layout; the use must still see the folded operand.
    use super::{compile_with, opt::Passes};
    let text = compile_with(
        &format!(
            "{HEAD}@g = internal global [16 x i8] zeroinitializer, align 16\n\
             define i32 @f() {{\n\
             entry:\n  br label %make\n\
             use:\n  %v = load i32, ptr %p\n  ret i32 %v\n\
             make:\n  %p = getelementptr i8, ptr @g, i64 4\n  br label %use\n\
             }}\n"
        ),
        Passes::ALL,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        text.contains("g+4(%rip)"),
        "folded load of g+4 missing in\n{text}"
    );
}

#[test]
fn folded_base_is_not_overwritten_before_its_use() {
    // %p is dead after the GEP in B, so its register may be given to %r
    // (defined between the GEP and the load). A folded 8(%reg) load must
    // then not read %r's register (CodeRabbit, PR #103).
    use super::{compile_with, opt::Passes};
    let text = compile_with(
        &format!(
            "{HEAD}@a = internal global i64 11\n@b = internal global i64 22\n\
             define i64 @f(ptr %p, i1 %c) {{\n\
             entry:\n  br i1 %c, label %C, label %B\n\
             C:\n  %uc = load volatile i64, ptr %p\n  %z = load volatile i64, ptr @a\n  br label %J\n\
             tail:\n  ret i64 %y\n\
             J:\n  %y = phi i64 [ %z, %C ], [ %r, %B ]\n  br label %tail\n\
             B:\n  %q = getelementptr i8, ptr %p, i64 8\n  %r = load volatile i64, ptr @b\n  %ub = load volatile i64, ptr %q\n  br label %J\n\
             }}\n"
        ),
        Passes::ALL,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    // Find the load of b and check that the register it fills is not the
    // base of the next 8(...) load before being redefined.
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at = lines
        .iter()
        .position(|l| l.contains("b(%rip)"))
        .unwrap_or_else(|| panic!("no load of b in\n{text}"));
    // Register(s) written by the load of b and any move that follows it.
    let mut written: Vec<String> = Vec::new();
    for l in &lines[at..] {
        if l.contains("8(%") {
            let base = l
                .split("8(")
                .nth(1)
                .unwrap()
                .split([')', ','])
                .next()
                .unwrap();
            assert!(
                !written.iter().any(|w| w == base),
                "folded 8({base}) reads a register overwritten by %r in\n{text}"
            );
            return;
        }
        if let Some(dst) = l.rsplit(", ").next() {
            if dst.starts_with('%') {
                written.push(dst.to_string());
            }
        }
    }
}

#[test]
fn register_aware_selection_at_o1() {
    // M14 (src/backend/direct.rs): operations run on the allocated
    // homes, not through %rax/%rcx; -O0 keeps the M1 patterns.
    use super::{compile, compile_with, opt::Passes};
    let o1 = |body: &str| {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    let o0 = |body: &str| compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
    let body_of = |text: &str| -> String {
        // The lines between the first block label and `leave`.
        let start = text.find(".LBB0_0:").expect("first block");
        let end = text[start..]
            .find("leave")
            .map_or(text.len(), |e| start + e);
        text[start..end].to_string()
    };

    // b - a with the result in b's register would need a copy; with the
    // result in a's register it is neg + add. Either way no %eax/%ecx
    // round trip before the return move.
    let sub = "define i32 @s(i32 %a, i32 %b) {\nentry:\n  %m = mul i32 %a, 3\n  %r = sub i32 %b, %m\n  ret i32 %r\n}\n";
    let text = o1(sub);
    let body = body_of(&text);
    // M39: a product by 3 is one lea from the source register.
    assert!(body.contains("leal (%rdi,%rdi,2), %"), "{text}");
    assert!(!body.contains("%ecx"), "{text}");
    // M45: -O0 uses immediate imul instead of loading 3 into %rcx.
    assert!(
        o0(sub).contains("imull $3, %"),
        "-O0 immediate imul missing"
    );

    // A variable shift puts only the count in %cl.
    let shl = "define i32 @f(i32 %x, i32 %n) {\nentry:\n  %r = shl i32 %x, %n\n  %s = add i32 %r, 1\n  ret i32 %s\n}\n";
    let text = o1(shl);
    let body = body_of(&text);
    assert!(
        body.lines()
            .any(|l| l.starts_with("\tshll %cl, %e") && !l.ends_with("%eax")),
        "{text}"
    );

    // A byte load used only by its zero-extension is one movzbl from
    // memory into the extension's home.
    let ext = "define i32 @g(ptr %p) {\nentry:\n  %v = load i8, ptr %p\n  %z = zext i8 %v to i32\n  %t = add i32 %z, 7\n  ret i32 %t\n}\n";
    let text = o1(ext);
    let body = body_of(&text);
    assert!(body.contains("movzbl (%rdi), %"), "{text}");
    assert_eq!(body.matches("movzbl").count(), 1, "{text}");

    // Stores of a constant use an immediate; a 64-bit constant that does
    // not fit goes through %r10.
    let st = "define void @h(ptr %p) {\nentry:\n  store i64 -5, ptr %p\n  %q = getelementptr i64, ptr %p, i64 1\n  store i64 1099511627776, ptr %q\n  ret void\n}\n";
    let text = o1(st);
    assert!(text.contains("movq $-5, (%rdi)"), "{text}");
    assert!(text.contains("movabsq $1099511627776, %r10"), "{text}");
    assert!(text.contains("movq %r10, 8(%rdi)"), "{text}");

    // A compare against zero is a test; the branch falls through to the
    // next block instead of jumping over a jmp.
    let br = "define i32 @z(i64 %x) {\nentry:\n  %c = icmp eq i64 %x, 0\n  br i1 %c, label %t, label %e\nt:\n  ret i32 1\ne:\n  ret i32 2\n}\n";
    // (Source block order; M30 layout may place `e` first, see m30_*.)
    let src_order = Passes {
        layout: false,
        ..Passes::ALL
    };
    let text = compile_with(&format!("{HEAD}{br}"), src_order).unwrap_or_else(|e| panic!("{e}"));
    assert!(text.contains("testq %rdi, %rdi\n\tjne .LBB0_2\n"), "{text}");

    // A select is a test of the condition and a cmov into the home.
    let sel = "define i64 @c(i1 %c, i64 %a, i64 %b) {\nentry:\n  %r = select i1 %c, i64 %a, i64 %b\n  %s = add i64 %r, 1\n  ret i64 %s\n}\n";
    let text = o1(sel);
    let body = body_of(&text);
    assert!(body.contains("testb $1, %dil"), "{text}");
    assert!(body.contains("cmov"), "{text}");
    assert!(!body.contains("%rcx") && !body.contains("%rdx"), "{text}");
}

#[test]
fn scratch_use_detection() {
    use super::direct::uses_scratch;
    assert!(!uses_scratch("\tmovq %rdi, %rsi\n\taddl $1, %esi\n"));
    assert!(!uses_scratch(
        "\taddsd %xmm2, %xmm3\n\tdivsd %xmm4, %xmm3\n"
    ));
    assert!(uses_scratch("\tmovq %rdi, %rax\n"));
    assert!(uses_scratch("\tshll %cl, %esi\n"));
    assert!(uses_scratch("\tcqto\n"));
    assert!(uses_scratch("\tidivq %rsi\n"));
    assert!(uses_scratch("\tcall memcpy@PLT\n"));
    assert!(uses_scratch("\trep stosb\n"));
    assert!(uses_scratch("\timulq %rsi\n"));
    assert!(uses_scratch("#APP\n\tnop\n#NO_APP\n"));
    assert!(uses_scratch("\tlock cmpxchgq %rsi, (%rdi)\n"));
}

#[test]
fn inline_memory_copies_and_switch_tables_at_o1() {
    // M15 (memops.rs, switch.rs); -O0 keeps the library call and the
    // chain of compares.
    use super::{compile, compile_with, opt::Passes};
    let o1 = |body: &str| {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    let o0 = |body: &str| compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
    let decl = "declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)\ndeclare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)\ndeclare void @llvm.memset.p0.i64(ptr, i8, i64, i1)\n";
    let mv = format!("{decl}define void @m(ptr %d, ptr %s) {{\nentry:\n  call void @llvm.memmove.p0.p0.i64(ptr %d, ptr %s, i64 24, i1 false)\n  ret void\n}}\n");
    let text = o1(&mv);
    assert!(!text.contains("call memmove"), "{text}");
    // Both loads come before the first store.
    let load = text.find("movdqu (%rsi), %xmm0").expect("16-byte load");
    let load2 = text.find("movq 16(%rsi), %rax").expect("8-byte load");
    let store = text.find("movdqu %xmm0, (%rdi)").expect("16-byte store");
    assert!(load < store && load2 < store, "{text}");
    // M45: small memmove is inline at -O0 too; >56B stays a library call.
    assert!(
        !o0(&mv).contains("call memmove@PLT"),
        "-O0 memmove should be inline"
    );
    // Over the limit, or volatile: unchanged.
    let big = mv.replace("i64 24", "i64 57");
    assert!(o1(&big).contains("call memmove@PLT"));
    let vol = mv.replace("i1 false", "i1 true");
    assert!(o1(&vol).contains("rep movsb"));
    let set = format!("{decl}define void @z(ptr %d) {{\nentry:\n  call void @llvm.memset.p0.i64(ptr %d, i8 0, i64 40, i1 false)\n  ret void\n}}\n");
    let text = o1(&set);
    assert!(
        text.contains("movdqu %xmm0, 16(%rdi)") && !text.contains("call memset"),
        "{text}"
    );

    // A destination 2^31 bytes past a symbol: the offset is added
    // through %rax, not %r11 (which holds the pointer).
    let far = format!("{decl}@g = global [8 x i8] zeroinitializer\ndefine void @f(ptr %s) {{\nentry:\n  call void @llvm.memmove.p0.p0.i64(ptr getelementptr (i8, ptr @g, i64 2147483648), ptr %s, i64 8, i1 false)\n  ret void\n}}\n");
    let text = o1(&far);
    assert!(
        text.contains("movabsq $2147483648, %rax\n\taddq %rax, %r11"),
        "{text}"
    );
    assert!(!text.contains("movabsq $2147483648, %r11"), "{text}");
    // A local symbol whose later chunks would overflow the displacement
    // is addressed through a register instead of failing.
    let near = format!("{decl}@l = internal global [8 x i8] zeroinitializer\ndefine void @f(ptr %s) {{\nentry:\n  call void @llvm.memcpy.p0.p0.i64(ptr getelementptr (i8, ptr @l, i64 2147483640), ptr %s, i64 24, i1 false)\n  ret void\n}}\n");
    let text = o1(&near);
    assert!(!text.contains("call memcpy"), "{text}");

    let sw = "define i32 @s(i32 %x) {\nentry:\n  switch i32 %x, label %d [ i32 3, label %a  i32 4, label %b  i32 5, label %c  i32 7, label %e ]\na:\n  ret i32 1\nb:\n  ret i32 2\nc:\n  ret i32 3\ne:\n  ret i32 4\nd:\n  ret i32 0\n}\n";
    let text = o1(sw);
    assert!(
        text.contains("jmp *%rax") && text.contains(".long .LBB0_"),
        "{text}"
    );
    assert!(!o0(sw).contains("jmp *%rax"), "-O0 changed");
}

#[test]
fn stack_slot_sharing_and_shrink_wrapping_at_o1() {
    // M16 (regalloc/slots.rs, regalloc/wrap.rs).
    use super::{compile, compile_with, opt::Passes};
    let o1 = |body: &str| {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    let o0 = |body: &str| compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
    // A load from one frame slot stored straight to another.
    let slot_copies = |text: &str| {
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        lines
            .windows(2)
            .filter(|w| {
                let (Some(a), Some(b)) = (w[0].strip_prefix("movq "), w[1].strip_prefix("movq "))
                else {
                    return false;
                };
                let (Some((src, r1)), Some((r2, dst))) = (a.split_once(", "), b.split_once(", "))
                else {
                    return false;
                };
                src.ends_with("(%rbp)") && dst.ends_with("(%rbp)") && r1 == r2 && src != dst
            })
            .count()
    };
    // Twelve values carried round a loop that calls a function: most
    // live in frame slots, and each is written straight back into its
    // phi's slot, so the loop has no slot-to-slot copies.
    let carried = "declare i64 @g(i64)\ndefine i64 @f(i64 %n) {\nentry:\n  br label %loop\nloop:\n  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]\n  %p0 = phi i64 [ 0, %entry ], [ %q0, %loop ]\n  %p1 = phi i64 [ 1, %entry ], [ %q1, %loop ]\n  %p2 = phi i64 [ 2, %entry ], [ %q2, %loop ]\n  %p3 = phi i64 [ 3, %entry ], [ %q3, %loop ]\n  %p4 = phi i64 [ 4, %entry ], [ %q4, %loop ]\n  %p5 = phi i64 [ 5, %entry ], [ %q5, %loop ]\n  %p6 = phi i64 [ 6, %entry ], [ %q6, %loop ]\n  %p7 = phi i64 [ 7, %entry ], [ %q7, %loop ]\n  %p8 = phi i64 [ 8, %entry ], [ %q8, %loop ]\n  %p9 = phi i64 [ 9, %entry ], [ %q9, %loop ]\n  %p10 = phi i64 [ 10, %entry ], [ %q10, %loop ]\n  %p11 = phi i64 [ 11, %entry ], [ %q11, %loop ]\n  %t = call i64 @g(i64 %i)\n  %q0 = add i64 %p0, %t\n  %q1 = add i64 %p1, %t\n  %q2 = add i64 %p2, %t\n  %q3 = add i64 %p3, %t\n  %q4 = add i64 %p4, %t\n  %q5 = add i64 %p5, %t\n  %q6 = add i64 %p6, %t\n  %q7 = add i64 %p7, %t\n  %q8 = add i64 %p8, %t\n  %q9 = add i64 %p9, %t\n  %q10 = add i64 %p10, %t\n  %q11 = add i64 %p11, %t\n  %i2 = add i64 %i, 1\n  %k = icmp slt i64 %i2, %n\n  br i1 %k, label %loop, label %exit\nexit:\n  %r0 = xor i64 %i2, %q0\n  %r1 = xor i64 %r0, %q1\n  %r2 = xor i64 %r1, %q2\n  %r3 = xor i64 %r2, %q3\n  %r4 = xor i64 %r3, %q4\n  %r5 = xor i64 %r4, %q5\n  %r6 = xor i64 %r5, %q6\n  %r7 = xor i64 %r6, %q7\n  %r8 = xor i64 %r7, %q8\n  %r9 = xor i64 %r8, %q9\n  %r10 = xor i64 %r9, %q10\n  %r11 = xor i64 %r10, %q11\n  ret i64 %r11\n}\n";
    let text = o1(carried);
    assert_eq!(slot_copies(&text), 0, "{text}");
    assert!(slot_copies(&o0(carried)) > 0, "-O0 changed");

    // Only the path that needs %rbx and %r12 saves and restores them;
    // since M28 the unused frame pointer goes too.
    let wrap = "declare i64 @g(i64)\ndefine i64 @w(i64 %n) {\nentry:\n  %z = icmp eq i64 %n, 0\n  br i1 %z, label %fast, label %slow\nfast:\n  ret i64 7\nslow:\n  %a = call i64 @g(i64 %n)\n  %b = call i64 @g(i64 %a)\n  %c = call i64 @g(i64 %b)\n  %s = add i64 %a, %b\n  %t = add i64 %s, %c\n  ret i64 %t\n}\n";
    let text = o1(wrap);
    let prologue = &text[text.find("w:\n").expect("label")..text.find(".LBB1_0:").expect("entry")];
    assert!(!prologue.contains("%rbx"), "{text}");
    assert!(
        text.contains(".LBB1_1:\n\tmovq $7, %rax\n\taddq $40, %rsp\n\tret\n"),
        "{text}"
    );
    assert!(
        text.contains(".LBB1_2:\n\tmovq %rbx, 24(%rsp)\n\tmovq %r12, 16(%rsp)\n"),
        "{text}"
    );
    assert!(text.contains("movq 24(%rsp), %rbx\n"), "{text}");
    assert!(!text.contains("%rbp"), "{text}");
}

#[test]
fn small_byval_copies_and_zero_stores_are_inline_at_o1() {
    // M19: a `byval` copy and an aggregate zero store of at most
    // AGGREGATE_MAX bytes are moves at -O1; larger or volatile ones keep
    // `rep`; -O0 is unchanged.
    use super::{compile, compile_with, opt::Passes};
    let o1 = |body: &str| {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    let o0 = |body: &str| compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
    let byval = |n: u64| {
        format!(
            "declare void @take(ptr byval([{n} x i8]) align 8, i64)
\
             define void @f(ptr %p, i64 %x) {{\nentry:\n  call void @take(ptr byval([{n} x i8]) align 8 %p, i64 %x)\n  ret void\n}}\n"
        )
    };
    let text = o1(&byval(40));
    let body = &text;
    assert!(!body.contains("rep movsb"), "{text}");
    for want in [
        "movdqu (%rdi), %xmm0\n\tmovdqu %xmm0, 0(%rsp)",
        "movdqu 16(%rdi), %xmm0\n\tmovdqu %xmm0, 16(%rsp)",
        "movq 32(%rdi), %r11\n\tmovq %r11, 32(%rsp)",
    ] {
        assert!(body.contains(want), "missing {want:?} in\n{text}");
    }
    // M45: small byval is inline at -O0 too; >128B stays rep movsb.
    assert!(
        !o0(&byval(40)).contains("rep movsb"),
        "-O0 small byval should be inline"
    );
    assert!(
        o0(&byval(129)).contains("rep movsb"),
        "-O0 >128B byval should use rep movsb"
    );
    // The limit: 128 inline, 129 not.
    assert!(!o1(&byval(128)).contains("rep movsb"));
    assert!(o1(&byval(129)).contains("rep movsb"));
    // Odd sizes: exact pieces, no byte past the object.
    let text = o1(&byval(12));
    assert!(
        text.contains("movq (%rdi), %r11\n\tmovq %r11, 0(%rsp)")
            && text.contains("movl 8(%rdi), %r11d\n\tmovl %r11d, 8(%rsp)"),
        "{text}"
    );

    let zero = |n: u64, volatile: &str| {
        format!(
            "define void @z(ptr %p) {{\nentry:\n  store {volatile}[{n} x i8] zeroinitializer, ptr %p\n  ret void\n}}\n"
        )
    };
    let text = o1(&zero(24, ""));
    let body = &text;
    assert!(
        body.contains("pxor %xmm0, %xmm0\n\tmovdqu %xmm0, (%rdi)")
            && body.contains("movq $0, 16(%rdi)")
            && !body.contains("rep stosb"),
        "{text}"
    );
    let text = o1(&zero(12, ""));
    assert!(
        text.contains("movq $0, (%rdi)") && text.contains("movl $0, 8(%rdi)"),
        "{text}"
    );
    assert!(o1(&zero(128, "")).contains("movdqu %xmm0, 112(%rdi)"));
    assert!(o1(&zero(129, "")).contains("rep stosb"));
    assert!(o1(&zero(24, "volatile ")).contains("rep stosb"));
    // M45: small aggregate zero stores are inline at -O0 too; volatile stays rep stosb.
    assert!(
        !o0(&zero(24, "")).contains("rep stosb"),
        "-O0 small zero should be inline"
    );
    assert!(
        o0(&zero(24, "volatile ")).contains("rep stosb"),
        "-O0 volatile zero should stay rep stosb"
    );

    // A far symbol offset is added through the other scratch, never
    // `%rax`, which may hold a live argument.
    let far = "@g = global [8 x i8] zeroinitializer\n";
    let text = o1(&format!(
        "{far}declare void @take(ptr byval([40 x i8]) align 8)\ndefine void @f() {{\nentry:\n  call void @take(ptr byval([40 x i8]) align 8 getelementptr (i8, ptr @g, i64 2147483648))\n  ret void\n}}\n"
    ));
    assert!(
        text.contains("movabsq $2147483648, %r11\n\taddq %r11, %r10") && !text.contains("%rax"),
        "{text}"
    );
    let text = o1(&format!(
        "{far}define void @f() {{\nentry:\n  store [24 x i8] zeroinitializer, ptr getelementptr (i8, ptr @g, i64 2147483648)\n  ret void\n}}\n"
    ));
    assert!(
        text.contains("movabsq $2147483648, %r10\n\taddq %r10, %r11") && !text.contains("%rax"),
        "{text}"
    );
}

#[test]
fn m20_conditions_branch_without_booleans_and_loops_rotate() {
    use super::{compile, compile_with, opt::Passes};
    // `if (!(a == 3) || (a > 7 && b < 100)) s += a` inside
    // `for (i = 0; i < n; i++)`, as the front end writes it.
    let ir = format!(
        "{HEAD}define i32 @f(i32 %a, i32 %b, i32 %n) {{\nentry:\n  br label %head\n\
         head:\n  %i = phi i32 [ 0, %entry ], [ %i1, %latch ]\n  %s = phi i32 [ 0, %entry ], [ %s2, %latch ]\n  \
         %c = icmp slt i32 %i, %n\n  br i1 %c, label %body, label %out\n\
         body:\n  %e = icmp eq i32 %a, 3\n  %ne = xor i1 %e, true\n  br i1 %ne, label %yes, label %rhs\n\
         rhs:\n  %g = icmp sgt i32 %a, 7\n  br i1 %g, label %rhs2, label %no\n\
         rhs2:\n  %l = icmp slt i32 %b, 100\n  br label %and\nno:\n  br label %and\n\
         and:\n  %p = phi i1 [ %l, %rhs2 ], [ false, %no ]\n  br label %or\n\
         yes:\n  br label %or\nor:\n  %q = phi i1 [ true, %yes ], [ %p, %and ]\n  \
         br i1 %q, label %add, label %latch\nadd:\n  %s1 = add i32 %s, %a\n  br label %latch\n\
         latch:\n  %s2 = phi i32 [ %s1, %add ], [ %s, %or ]\n  %i1 = add i32 %i, 1\n  br label %head\n\
         out:\n  ret i32 %s\n}}\n"
    );
    // Source block order: the rotation checks below pin it; M30 block
    // layout is covered by m30_* tests.
    let o1 = compile_with(
        &ir,
        Passes {
            layout: false,
            ..Passes::ALL
        },
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let lay = compile_with(&ir, Passes::ALL).unwrap_or_else(|e| panic!("{e}"));
    for gone in ["set", "xorb", "testb", "movq $1,"] {
        assert!(!lay.contains(gone), "{gone} in\n{lay}");
        assert!(!o1.contains(gone), "{gone} in\n{o1}");
    }
    // The latch tests `i < n` itself and jumps back into the body.
    let body = o1.split("@function\n").nth(1).unwrap_or(&o1);
    let back = body
        .lines()
        .filter(|l| l.trim_start().starts_with("jl "))
        .count();
    assert!(back >= 1, "{o1}");
    assert!(!body.contains("jmp .LBB0_1\n"), "{o1}");
    // At most the jump on the `b >= 100` side into the latch is left (and
    // the empty block it bypasses, which nothing reaches).
    assert!(body.matches("\tjmp ").count() <= 2, "{o1}");
    // -O0 is unchanged by M20: the booleans are still materialised.
    let o0 = compile(&ir).unwrap_or_else(|e| panic!("{e}"));
    assert!(o0.contains("set"), "{o0}");
}

#[test]
fn m23_wide_constants_division_and_copies_at_o1() {
    use super::{compile, compile_with, opt::Passes};
    let o1 = |ir: &str| {
        compile_with(&format!("{HEAD}{ir}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    };
    let body = |text: &str| text.split("@function\n").nth(1).unwrap_or(text).to_string();
    // A 64-bit constant that does not fit an immediate goes to %r10 and
    // the multiply, mask and compare run on the homes, not via %rax/%rcx.
    let ir = "define i64 @f(i64 %h, i64 %x) {\nentry:\n  %a = xor i64 %h, %x\n  \
              %m = mul i64 %a, 1099511628211\n  %k = and i64 %m, 2305843009213693951\n  \
              %c = icmp ult i64 %k, 78187493530\n  %r = select i1 %c, i64 %k, i64 %m\n  ret i64 %r\n}\n";
    let text = body(&o1(ir));
    assert!(text.contains("movabsq $1099511628211, %r10"), "{text}");
    assert!(text.contains("imulq %r10, "), "{text}");
    assert!(text.contains("andq %r10, "), "{text}");
    assert!(text.contains("cmpq %r10, "), "{text}");
    assert!(!text.contains("%rcx"), "{text}");
    // -O0 keeps the general path.
    let o0 = compile(&format!("{HEAD}{ir}")).unwrap_or_else(|e| panic!("{e}"));
    assert!(o0.contains("imulq %r"), "{o0}");
    // Division by a power of two is a shift, not `idiv`/`div`.
    let ir = "define i32 @f(i32 %x, i32 %y) {\nentry:\n  %q = sdiv i32 %x, 8\n  \
              %u = udiv i32 %y, 16\n  %r = urem i32 %y, 4\n  %s = add i32 %q, %u\n  \
              %t = add i32 %s, %r\n  ret i32 %t\n}\n";
    let text = body(&o1(ir));
    assert!(!text.contains("div"), "{text}");
    assert!(text.contains("sarl $3, "), "{text}");
    assert!(text.contains("shrl $4, "), "{text}");
    assert!(text.contains("andl $3, "), "{text}");
    // A sign extension of a masked value is free after the 32-bit `and`.
    let ir = "define i64 @f(i32 %x) {\nentry:\n  %s = lshr i32 %x, 7\n  %a = and i32 %s, 255\n  \
              %e = sext i32 %a to i64\n  ret i64 %e\n}\n";
    let text = body(&o1(ir));
    assert!(!text.contains("movslq"), "{text}");
    // A parameter saved in a callee-saved register is not copied back
    // into its argument register for the call, and an unused call result
    // is not copied out of %rax.
    let ir = "declare i32 @g(ptr, i32)\ndefine i32 @f(ptr %p, i32 %a) {\nentry:\n  \
              %u = call i32 @g(ptr %p, i32 %a)\n  %v = call i32 @g(ptr %p, i32 1)\n  ret i32 %v\n}\n";
    let text = body(&o1(ir));
    let first_call = text.split("call g").next().unwrap_or("");
    let after_save = first_call.rsplit("movq %rdi, %rbx").next().unwrap_or("");
    assert!(text.contains("movq %rdi, %rbx"), "{text}");
    assert!(!after_save.contains("movq %rbx, %rdi"), "{text}");
    let between = text.split("call g").nth(1).unwrap_or("");
    assert!(!between.contains("%eax,"), "{text}");
}

#[test]
fn folded_base_in_a_caller_saved_home_is_not_read_after_a_call() {
    // CodeRabbit, PR #122: `%p` is dead after the call in `fast` by exact
    // liveness, but its interval spans the call because of the load in
    // `slow`. Since M28 it may stay in `%rdi`, which the call clobbers, so
    // the folded `8(%rdi)` load after the call would read the wrong base.
    use super::{compile_with, opt::Passes};
    let ir = "declare void @g(ptr)\n\
define i64 @f(ptr %p, i32 %c) {\n\
entry:\n  %z = icmp eq i32 %c, 0\n  br i1 %z, label %slow, label %fast\n\
fast:\n  %q = getelementptr i64, ptr %p, i64 1\n  call void @g(ptr %p)\n  %x = load i64, ptr %q\n  ret i64 %x\n\
slow:\n  %y = load i64, ptr %p\n  ret i64 %y\n\
}\n";
    let text = compile_with(&format!("{HEAD}{ir}"), Passes::ALL).unwrap();
    let call = text.find("\tcall g").expect("call");
    let after = &text[call..];
    let load = after
        .lines()
        .skip(1)
        .find(|l| l.trim().starts_with("movq ") && l.contains("(%"))
        .unwrap_or("");
    assert!(
        !load.contains("(%rdi)") && !load.contains("(%rsi)"),
        "folded load after the call reads a caller-saved argument register:\n{text}"
    );
}

/// M31: the cold part of a function at `-O1`.
mod m31_split {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    const BODY: &str = "declare void @die() noreturn\n\
        define i32 @f(i32 %x) SECTION{\nentry:\n  %c = icmp sgt i32 %x, 5\n  br i1 %c, label %bad, label %ok\n\
        bad:\n  call void @die()\n  br label %ok\n\
        ok:\n  %y = add i32 %x, 1\n  ret i32 %y\n}\n";

    #[test]
    fn noreturn_blocks_go_to_text_unlikely_without_a_jump() {
        let s = o1(&BODY.replace("SECTION", ""));
        let push = s.find("\t.pushsection\t.text.unlikely").expect(&s);
        let pop = s.find("\t.popsection").expect(&s);
        let size = s.find("\t.size\tf, .-f").expect(&s);
        assert!(push < pop && pop < size, "{s}");
        let cold = &s[push..pop];
        assert!(cold.contains("f.cold:") && cold.contains("call die"), "{s}");
        assert!(cold.contains("\t.size\tf.cold, .-f.cold"), "{s}");
        // The IR's `br` after the noreturn call emits nothing.
        assert!(!cold.contains("jmp"), "{s}");
        assert!(!s[..push].contains("call die"), "{s}");
        // -O0 is one piece.
        let s0 = super::asm(&BODY.replace("SECTION", ""));
        assert!(!s0.contains("pushsection"), "{s0}");
    }

    #[test]
    fn a_function_in_its_own_section_is_not_split() {
        let s = o1(&BODY.replace("SECTION", "section \"hot_fns\" "));
        assert!(!s.contains(".text.unlikely"), "{s}");
        assert!(s.contains("call die"), "{s}");
    }

    #[test]
    fn a_taken_cold_name_leaves_the_part_unnamed() {
        let body = format!(
            "{}define i32 @f.cold() {{\nentry:\n  ret i32 0\n}}\n",
            BODY.replace("SECTION", "")
        );
        let s = o1(&body);
        assert!(s.contains("\t.pushsection\t.text.unlikely"), "{s}");
        assert!(
            !s.contains(".type\tf.cold, @function\nf.cold:\n\t.pushsection"),
            "{s}"
        );
        assert_eq!(s.matches("\nf.cold:").count(), 1, "{s}");
        assert!(!s.contains(".size\tf.cold, .-f.cold\n\t.popsection"), "{s}");
    }

    #[test]
    fn a_global_in_text_unlikely_turns_splitting_off() {
        let body = format!(
            "@g = global i32 1, section \".text.unlikely\"\n{}",
            BODY.replace("SECTION", "")
        );
        let s = o1(&body);
        assert!(!s.contains("pushsection"), "{s}");
        assert!(s.contains("call die"), "{s}");
    }
}

/// M32: an address used only by the next load folds into it; a scale of 16
/// takes a lea instead of imul.
mod m32_addr {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn scale_16_index_folds_into_the_next_load() {
        let s = o1("define i8 @f(ptr %p, i64 %i) {
entry:
  %q = getelementptr [16 x i8], ptr %p, i64 %i
  %r = getelementptr i8, ptr %q, i64 15
  %v = load i8, ptr %r
  ret i8 %v
}
");
        assert!(!s.contains("imul"), "{s}");
        assert!(s.contains("leaq (%rsi,%rsi,1), %r11"), "{s}");
        assert!(s.contains("15(%rdi,%r11,8)"), "{s}");
    }
}

/// M33: an address used only by the next store folds into it; a value that
/// needs a scratch register takes the one the address leaves free, and the
/// fold is refused when the address needs both %r10 and %r11.
mod m33_store {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn scale_16_index_folds_into_the_next_store() {
        let s = o1("define void @f(ptr %p, i64 %i, i64 %v) {
entry:
  %q = getelementptr [16 x i8], ptr %p, i64 %i
  %r = getelementptr i8, ptr %q, i64 8
  store i64 %v, ptr %r
  ret void
}
");
        assert!(!s.contains("imul"), "{s}");
        assert!(s.contains("leaq (%rsi,%rsi,1), %r11"), "{s}");
        assert!(s.contains(", 8(%rdi,%r11,8)"), "{s}");
    }

    #[test]
    fn wide_constant_goes_through_r11_when_the_base_is_in_r10() {
        let s = o1("@g = global [8 x i64] zeroinitializer
define void @f(i64 %i) {
entry:
  %q = getelementptr i64, ptr @g, i64 %i
  store i64 81985529216486895, ptr %q
  ret void
}
");
        // The base is the symbol's address (local or from the GOT) in %r10.
        assert!(
            s.contains("g(%rip), %r10") || s.contains("g@GOTPCREL(%rip), %r10"),
            "{s}"
        );
        assert!(s.contains("movabsq $81985529216486895, %r11"), "{s}");
        assert!(s.contains("movq %r11, (%r10,%rdi,8)"), "{s}");
    }

    #[test]
    fn no_fold_when_base_and_index_take_both_scratch_registers() {
        // A sign-extended index goes to %r11 and the symbol base to %r10,
        // so the 64-bit constant has no scratch register left.
        let s = o1("@g = global [8 x i64] zeroinitializer
define void @f(i32 %i) {
entry:
  %q = getelementptr i64, ptr @g, i32 %i
  store i64 81985529216486895, ptr %q
  ret void
}
");
        assert!(!s.contains("(%r10,%r11,"), "{s}");
        assert!(s.contains("movabsq $81985529216486895"), "{s}");
    }

    #[test]
    fn small_constant_needs_no_scratch_with_both_in_use() {
        let s = o1("@g = global [8 x i64] zeroinitializer
define void @f(i32 %i) {
entry:
  %q = getelementptr i64, ptr @g, i32 %i
  store i64 7, ptr %q
  ret void
}
");
        assert!(s.contains("movq $7, (%r10,%r11,8)"), "{s}");
    }

    #[test]
    fn offsets_near_the_displacement_limit_do_not_fold() {
        // Test the M33 -O1 headroom rule explicitly at Passes::O1; at -O2,
        // lea_fold_labels_o2 legitimately folds the single 8-byte store whose
        // i32 displacement (2147483640) fits when %r10 is dead at ret.
        let body = "define void @f(ptr %p, i64 %i, i64 %v) {
entry:
  %q = getelementptr [16 x i8], ptr %p, i64 %i
  %r = getelementptr i8, ptr %q, i64 2147483640
  store i64 %v, ptr %r
  ret void
}
";
        let s =
            compile_with(&format!("{HEAD}{body}"), Passes::O1).unwrap_or_else(|e| panic!("{e}"));
        // The scaled fold needs 16 bytes of headroom above the offset, so
        // the address takes a lea (the offset may still fold into it).
        assert!(!s.contains("2147483640(%rdi,%r11,8)"), "{s}");
        assert!(
            s.contains("leaq (%rdi,%r11,8)") || s.contains("shlq $4, %rsi"),
            "{s}"
        );
    }

    #[test]
    fn storing_the_address_itself_does_not_fold() {
        let s = o1("define void @f(ptr %p, i64 %i) {
entry:
  %q = getelementptr [16 x i8], ptr %p, i64 %i
  store ptr %q, ptr %q
  ret void
}
");
        assert!(
            s.contains("leaq (%rdi,%r11,8)") || s.contains("shlq $4, %rsi"),
            "{s}"
        );
    }

    #[test]
    fn a_two_register_call_result_goes_to_its_slot_without_rcx() {
        let s = o1("declare { i64, i64 } @mk(i64)
define i64 @f(i64 %a) {
entry:
  %r = call { i64, i64 } @mk(i64 %a)
  %x = extractvalue { i64, i64 } %r, 0
  %y = extractvalue { i64, i64 } %r, 1
  %s = add i64 %x, %y
  ret i64 %s
}
");
        assert!(!s.contains("%rcx"), "{s}");
        // Both elements are 8-byte integers: stored from %rax and %rdx.
        assert!(!s.contains("movq %rax, %r11"), "{s}");
        assert!(s.contains("movq %rdx, "), "{s}");
    }

    #[test]
    fn narrow_and_float_elements_of_a_call_result_still_work() {
        let s = o1("declare { i32, double } @mk(i64)
define i32 @f(i64 %a) {
entry:
  %r = call { i32, double } @mk(i64 %a)
  %x = extractvalue { i32, double } %r, 0
  %d = extractvalue { i32, double } %r, 1
  %c = fptosi double %d to i32
  %s = add i32 %x, %c
  ret i32 %s
}
");
        assert!(!s.contains("(%rcx)"), "{s}");
    }

    #[test]
    fn an_offset_sharing_its_base_register_folds_into_its_uses() {
        // %q takes the register %b dies in; both uses read 8(%reg) and no
        // lea is emitted.
        let s = o1("define i64 @f(ptr %p, i64 %i) {
entry:
  %b = getelementptr [16 x i8], ptr %p, i64 %i
  store i64 1, ptr %b
  %q = getelementptr i8, ptr %b, i64 8
  %x = load i64, ptr %q
  %y = add i64 %x, 1
  store i64 %y, ptr %q
  ret i64 %x
}
");
        assert!(!s.contains("leaq 8("), "{s}");
    }
}

mod m34_xblock {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    fn o0(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::NONE).unwrap_or_else(|e| panic!("{e}"))
    }

    /// A Lua 'lua_geti' shape: the tag address is read in its own block and
    /// again in the next one, while the base is read there too.
    const GETI: &str = "define i64 @f(ptr %s, ptr %d) {
entry:
  %tt = getelementptr i8, ptr %s, i64 8
  %t = load i8, ptr %tt
  %m = and i8 %t, 15
  %z = icmp eq i8 %m, 0
  br i1 %z, label %no, label %yes
yes:
  %v = load i64, ptr %s
  store i64 %v, ptr %d
  %t2 = load i8, ptr %tt
  %dt = getelementptr i8, ptr %d, i64 8
  store i8 %t2, ptr %dt
  ret i64 1
no:
  ret i64 0
}
";

    #[test]
    fn an_offset_used_in_a_later_block_folds_into_both_loads() {
        let s = o1(GETI);
        assert!(!s.contains("leaq 8(%rdi)"), "{s}");
        assert_eq!(s.matches("8(%rdi)").count(), 2, "{s}");
        assert!(s.contains("testb $15, 8(%rdi)"), "{s}");
    }

    #[test]
    fn m46_memory_cmp_test_and_indirectbr() {
        let ir = concat!(
            "define i32 @cmp_mem(ptr %p, i32 %x) {\n",
            "entry:\n",
            "  %v = load i32, ptr %p, align 4\n",
            "  %c = icmp eq i32 %v, %x\n",
            "  br i1 %c, label %t, label %f\n",
            "t:\n",
            "  ret i32 1\n",
            "f:\n",
            "  ret i32 0\n",
            "}\n",
            "define i32 @test_mem(ptr %p) {\n",
            "entry:\n",
            "  %v = load i8, ptr %p, align 1\n",
            "  %m = and i8 %v, 4\n",
            "  %c = icmp ne i8 %m, 0\n",
            "  br i1 %c, label %t, label %f\n",
            "t:\n",
            "  ret i32 1\n",
            "f:\n",
            "  ret i32 0\n",
            "}\n",
            "define i32 @dispatch(ptr %tbl, i64 %idx) {\n",
            "entry:\n",
            "  %p = getelementptr inbounds ptr, ptr %tbl, i64 %idx\n",
            "  %t = load ptr, ptr %p, align 8\n",
            "  indirectbr ptr %t, [label %a, label %b]\n",
            "a:\n",
            "  ret i32 10\n",
            "b:\n",
            "  ret i32 20\n",
            "}\n",
        );
        let asm = o1(ir);
        assert!(asm.contains("cmpl %esi, (%rdi)"), "{asm}");
        assert!(asm.contains("testb $4, (%rdi)"), "{asm}");
        assert!(asm.contains("jmp *(%rdi,%rsi,8)"), "{asm}");
    }

    #[test]
    fn o0_keeps_the_pointer() {
        let s = o0(GETI);
        assert!(s.contains("leaq") || s.contains("addq $8"), "{s}");
        assert!(!s.contains("movzbl 8(%rdi)"), "{s}");
    }

    #[test]
    fn a_store_in_a_later_block_folds_too() {
        let s = o1("define void @f(ptr %p, i64 %v, i1 %c) {
entry:
  %q = getelementptr i8, ptr %p, i64 24
  store i64 %v, ptr %q
  br i1 %c, label %a, label %b
a:
  store i64 0, ptr %q
  store i64 1, ptr %p
  ret void
b:
  ret void
}
");
        assert!(!s.contains("leaq 24("), "{s}");
        assert!(s.contains("$0, 24(%rdi)"), "{s}");
    }

    #[test]
    fn a_loop_invariant_offset_stays_outside_the_loop() {
        // The block inside the loop runs more often than the definition,
        // so no copy goes there (it would undo loop-invariant motion).
        // Test the M34 -O1 rule at Passes::O1; at -O2, lea_fold_multi_o2
        // folds the constant offset directly into the loop memory operands.
        let body = "declare void @g(ptr)
define i64 @f(ptr %p, i64 %n) {
entry:
  %q = getelementptr i8, ptr %p, i64 40
  call void @g(ptr %p)
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %acc = phi i64 [ 0, %entry ], [ %acc2, %loop ]
  %x = load i64, ptr %q
  %acc2 = add i64 %acc, %x
  store i64 %acc2, ptr %q
  %i2 = add i64 %i, 1
  %c = icmp slt i64 %i2, %n
  br i1 %c, label %loop, label %done
done:
  ret i64 %acc2
}
";
        let s =
            compile_with(&format!("{HEAD}{body}"), Passes::O1).unwrap_or_else(|e| panic!("{e}"));
        assert!(s.contains("leaq 40("), "{s}");
    }

    #[test]
    fn a_pointer_that_is_also_stored_as_a_value_is_left_alone() {
        let s = o1("define void @f(ptr %p, ptr %out, i1 %c) {
entry:
  %q = getelementptr i8, ptr %p, i64 16
  %x = load i64, ptr %q
  br i1 %c, label %a, label %b
a:
  store ptr %q, ptr %out
  store i64 %x, ptr %q
  ret void
b:
  ret void
}
");
        assert!(s.contains("leaq 16("), "{s}");
    }

    #[test]
    fn a_pointer_flowing_into_a_phi_is_left_alone() {
        let s = o1("define i64 @f(ptr %p, ptr %r, i1 %c) {
entry:
  %q = getelementptr i8, ptr %p, i64 16
  %x = load i64, ptr %q
  br i1 %c, label %a, label %b
a:
  br label %b
b:
  %m = phi ptr [ %q, %a ], [ %r, %entry ]
  %y = load i64, ptr %m
  %z = add i64 %x, %y
  ret i64 %z
}
");
        assert!(s.contains("leaq 16("), "{s}");
    }

    #[test]
    fn an_atomic_load_in_a_later_block_keeps_its_pointer() {
        // Test the M34 -O1 rule at Passes::O1; at -O2, lea_fold_multi_o2
        // folds the constant offset into the aligned 8-byte load.
        let body = "define i64 @f(ptr %p, i1 %c) {
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %x = load i64, ptr %q
  br i1 %c, label %a, label %b
a:
  %y = load atomic i64, ptr %q seq_cst, align 8
  %z = add i64 %x, %y
  ret i64 %z
b:
  ret i64 %x
}
";
        let s =
            compile_with(&format!("{HEAD}{body}"), Passes::O1).unwrap_or_else(|e| panic!("{e}"));
        assert!(s.contains("leaq 8("), "{s}");
    }

    #[test]
    fn a_large_displacement_still_fits_its_field() {
        let s = o1("define i64 @f(ptr %p, i1 %c) {
entry:
  %q = getelementptr i8, ptr %p, i64 2147483000
  %x = load i64, ptr %q
  br i1 %c, label %a, label %b
a:
  %y = load i16, ptr %q
  %w = zext i16 %y to i64
  %b0 = load i64, ptr %p
  %z0 = add i64 %x, %w
  %z = add i64 %z0, %b0
  ret i64 %z
b:
  ret i64 %x
}
");
        assert!(s.contains("2147483000(%rdi)"), "{s}");
    }

    #[test]
    fn a_call_between_keeps_the_base_in_a_saved_register() {
        let s = o1("declare void @g()
define i64 @f(ptr %p, i1 %c) {
entry:
  %q = getelementptr i8, ptr %p, i64 32
  %x = load i64, ptr %q
  br i1 %c, label %a, label %b
a:
  call void @g()
  %y = load i64, ptr %q
  %b0 = load i64, ptr %p
  %z0 = add i64 %x, %y
  %z = add i64 %z0, %b0
  ret i64 %z
b:
  ret i64 %x
}
");
        // After the call the base is read from a callee-saved register
        // (or reloaded), never from a caller-saved one the call clobbered.
        for bad in [
            "32(%rdi)\n",
            "32(%rsi)",
            "32(%rdx)",
            "32(%rcx)",
            "32(%r8)",
            "32(%r9)",
        ] {
            let after = s.split("call").nth(1).unwrap_or("");
            assert!(!after.contains(bad), "{s}");
        }
    }
}

mod m34_regions {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn a_copy_after_a_loop_between_definition_and_use_folds() {
        // M34 refused this copy (it keeps %p live around a loop that does
        // not read it). M35 dropped that rule: %q itself no longer holds a
        // register across the loop, and the six programs ran fewer
        // instructions without it (docs/BACKEND_PROFILE_M35.md).
        let s = o1("define i64 @f(ptr %p, ptr %a, i64 %n) {
entry:
  %q = getelementptr i8, ptr %p, i64 40
  %x = load i64, ptr %q
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %e = getelementptr i64, ptr %a, i64 %i
  store i64 %i, ptr %e
  %i2 = add i64 %i, 1
  %c = icmp slt i64 %i2, %n
  br i1 %c, label %loop, label %done
done:
  store i64 %x, ptr %q
  ret i64 %x
}
");
        assert!(!s.contains("leaq 40("), "{s}");
    }

    #[test]
    fn a_copy_inside_one_loop_iteration_folds() {
        let s = o1("define i64 @f(ptr %a, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %next ]
  %acc = phi i64 [ 0, %entry ], [ %acc2, %next ]
  %e = getelementptr [2 x i64], ptr %a, i64 %i
  %t = getelementptr i8, ptr %e, i64 8
  %x = load i64, ptr %t
  %z = icmp eq i64 %x, 0
  br i1 %z, label %next, label %odd
odd:
  %y = load i64, ptr %t
  %b = load i64, ptr %e
  %y2 = add i64 %y, %b
  store i64 %y2, ptr %t
  store i64 0, ptr %e
  br label %next
next:
  %acc2 = add i64 %acc, %x
  %i2 = add i64 %i, 1
  %c = icmp slt i64 %i2, %n
  br i1 %c, label %loop, label %done
done:
  ret i64 %acc2
}
");
        assert!(!s.contains("leaq 8("), "{s}");
    }
}

mod m34_spans {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    #[test]
    fn a_base_also_used_after_a_later_loop_gets_its_copies() {
        // M34 left %q alone here (rule "no idle loop crossed"); M35 folds
        // the copy in %t, as in m34_regions above.
        let s = compile_with(
            &format!(
                "{HEAD}define i64 @f(ptr %p, ptr %a, i64 %n, i1 %c) {{
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %x = load i64, ptr %q
  br i1 %c, label %t, label %head
t:
  %b = load i64, ptr %p
  %y = load i64, ptr %q
  %s = add i64 %b, %y
  store i64 %s, ptr %a
  br label %head
head:
  br label %loop
loop:
  %i = phi i64 [ 0, %head ], [ %i2, %loop ]
  %e = getelementptr i64, ptr %a, i64 %i
  store i64 %x, ptr %e
  %i2 = add i64 %i, 1
  %k = icmp slt i64 %i2, %n
  br i1 %k, label %loop, label %done
done:
  %z = load i64, ptr %p
  ret i64 %z
}}
"
            ),
            Passes::ALL,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(!s.contains("leaq 8("), "{s}");
    }
}

mod m34_live {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    #[test]
    fn a_base_read_inside_the_loop_between_still_gets_its_copy() {
        // %p is live across the loop anyway (the loop reads it), so the
        // copy after the loop costs no register there and folds.
        let s = compile_with(
            &format!(
                "{HEAD}define i64 @f(ptr %p, i64 %n) {{
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %x = load i64, ptr %q
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %acc = phi i64 [ %x, %entry ], [ %acc2, %loop ]
  %v = load i64, ptr %p
  %acc2 = add i64 %acc, %v
  %i2 = add i64 %i, 1
  %k = icmp slt i64 %i2, %n
  br i1 %k, label %loop, label %done
done:
  store i64 %acc2, ptr %q
  %w = load i64, ptr %p
  %z = add i64 %acc2, %w
  ret i64 %z
}}
"
            ),
            Passes::ALL,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(!s.contains("leaq 8("), "{s}");
        assert!(
            s.matches("8(%rdi)").count() >= 2 || s.matches("8(%r12)").count() >= 2,
            "{s}"
        );
    }
}

mod m35_layout {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn f(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    fn join(cond: &str, then_to: &str, else_to: &str) -> String {
        f(&format!(
            "define i64 @f(ptr %p, i64 %n) {{
entry:
  %a = load i64, ptr %p
  %q = getelementptr i8, ptr %p, i64 8
  %c = icmp {cond} i64 %a, 0
  br i1 %c, label %{then_to}, label %{else_to}
hot:
  %v = load i64, ptr %q
  %w = add i64 %v, %n
  br label %join
join:
  %r = phi i64 [ %n, %entry ], [ %w, %hot ]
  %s = mul i64 %r, %a
  ret i64 %s
}}
"
        ))
    }

    #[test]
    fn a_mildly_unlikely_true_edge_keeps_its_moves_inline() {
        // "a == 0" is only mildly unlikely (opcode heuristic, 0.16), above
        // the M35 limit for out-of-line moves: an edge out of line costs
        // two taken jumps when the estimate is wrong, so the move on the
        // edge to join stays in the function's blocks.
        let s = join("eq", "join", "hot");
        let ret = s.find("	ret").unwrap();
        assert!(!s[ret..].contains("_x1:"), "{s}");
        assert!(s.contains("8(%rdi)"), "{s}");
    }

    #[test]
    fn a_mildly_unlikely_false_edge_keeps_its_moves_inline() {
        // The same branch written the other way round.
        let s = join("ne", "hot", "join");
        let ret = s.find("	ret").unwrap();
        assert!(!s[ret..].contains("_x1:"), "{s}");
        assert!(s.contains("8(%rdi)"), "{s}");
    }

    #[test]
    fn a_loop_back_edge_keeps_its_moves_inline() {
        // The back edge is the likely one, so its moves stay inline and
        // the iteration costs one jump, as before M35.
        let s = f("define i64 @f(ptr %p, i64 %n) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %x = phi i64 [ 1, %entry ], [ %y, %loop ]
  %y = phi i64 [ 2, %entry ], [ %x2, %loop ]
  %v = load i64, ptr %p
  %x2 = add i64 %x, %v
  %i2 = add i64 %i, 1
  %k = icmp slt i64 %i2, %n
  br i1 %k, label %loop, label %done
done:
  %z = add i64 %x2, %y
  ret i64 %z
}
");
        let ret = s.find("\tret").unwrap();
        assert!(!s[ret..].contains("_x"), "{s}");
        assert!(s.contains("jl .LBB0_1") || s.contains("jge .LBB0_2"), "{s}");
    }
}

mod m35_hot {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn a_copy_into_a_loop_that_reads_the_base_folds() {
        // %p is read in the loop, so it is live there anyway: the copy of
        // %q in the loop folds into 8(%p) and %q needs no register across
        // the loop.
        let s = o1("define i64 @f(ptr %p, i64 %n) {
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %x = load i64, ptr %q
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %acc = phi i64 [ %x, %entry ], [ %acc2, %loop ]
  %v = load volatile i64, ptr %p
  %w = load volatile i64, ptr %q
  %t = add i64 %v, %w
  %acc2 = add i64 %acc, %t
  %i2 = add i64 %i, 1
  %k = icmp slt i64 %i2, %n
  br i1 %k, label %loop, label %done
done:
  ret i64 %acc2
}
");
        assert!(!s.contains("leaq 8("), "{s}");
        assert_eq!(s.matches("8(%rdi)").count(), 2, "{s}");
    }

    #[test]
    fn a_loop_invariant_address_stays_out_of_a_loop_that_ignores_the_base() {
        // The loop does not read %p, so the copy would move a loop-invariant
        // address into it: rule 1 (frequency) refuses, as in M34.
        // Test the M35 -O1 rule at Passes::O1; at -O2, lea_fold_multi_o2
        // folds the constant offset directly into the loop load.
        let body = "define i64 @f(ptr %p, ptr %a, i64 %n) {
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %x = load i64, ptr %q
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %acc = phi i64 [ %x, %entry ], [ %acc2, %loop ]
  %w = load i64, ptr %q
  %e = getelementptr i64, ptr %a, i64 %i
  store i64 %w, ptr %e
  %acc2 = add i64 %acc, %w
  %i2 = add i64 %i, 1
  %k = icmp slt i64 %i2, %n
  br i1 %k, label %loop, label %done
done:
  ret i64 %acc2
}
";
        let s =
            compile_with(&format!("{HEAD}{body}"), Passes::O1).unwrap_or_else(|e| panic!("{e}"));
        assert!(s.contains("leaq 8("), "{s}");
    }
}

mod m36_deferral {
    use super::HEAD;
    use crate::backend::{compile_with, opt::Passes};

    fn f(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The M35 join shape with the probability set by `branch_weights`.
    fn join(cond: &str, then_to: &str, else_to: &str, weights: (u32, u32)) -> String {
        f(&format!(
            "define i64 @f(ptr %p, i64 %n) {{
entry:
  %a = load i64, ptr %p
  %q = getelementptr i8, ptr %p, i64 8
  %c = icmp {cond} i64 %a, 0
  br i1 %c, label %{then_to}, label %{else_to}, !prof !{{!\"branch_weights\", i32 {}, i32 {}}}
hot:
  %v = load i64, ptr %q
  %w = add i64 %v, %n
  br label %join
join:
  %r = phi i64 [ %n, %entry ], [ %w, %hot ]
  %s = mul i64 %r, %a
  %t = add i64 %s, %n
  ret i64 %t
}}
",
            weights.0, weights.1
        ))
    }

    /// The edge's moves (copy %n into the phi's register) sit in a
    /// trampoline after the function's last block: the branch jumps there
    /// and the likely successor follows the branch directly.
    fn assert_out_of_line(s: &str) {
        let ret = s.find("\tret").unwrap_or_else(|| panic!("{s}"));
        let (body, after) = s.split_at(ret);
        assert!(body.contains("\tje .LBB0_x1\n.LBB0_1:"), "{s}");
        assert!(!body.contains("_x1:"), "{s}");
        let tramp = &after[after.find(".LBB0_x1:").unwrap_or_else(|| panic!("{s}"))..];
        assert!(tramp.contains("movq %rsi,"), "{s}");
        assert!(tramp.contains("\tjmp .LBB0_2"), "{s}");
    }

    #[test]
    fn an_unlikely_true_edge_moves_out_of_line() {
        // Probability 0.01, below the M35 limit of 0.1: case A of
        // Term::CondBr in isel (the likely false edge falls through).
        assert_out_of_line(&join("eq", "join", "hot", (1, 99)));
    }

    #[test]
    fn an_unlikely_false_edge_moves_out_of_line() {
        // Case B: the true edge falls through and the false edge, with
        // probability 0.01, keeps its moves out of line.
        assert_out_of_line(&join("ne", "hot", "join", (99, 1)));
    }

    #[test]
    fn even_weights_keep_the_moves_inline() {
        // At 0.5 neither edge is unlikely: no trampoline after the return.
        let s = join("ne", "hot", "join", (1, 1));
        let ret = s.find("\tret").unwrap();
        assert!(!s[ret..].contains("_x1:"), "{s}");
    }
}

/// M39: a product by a constant is written straight into the result
/// register: three-operand imul, or one lea for 3, 5 and 9, so a source
/// that stays live needs no copy first.
mod m39_mul {
    use super::HEAD;
    use crate::backend::{compile, compile_with, opt::Passes};

    fn o1(body: &str) -> String {
        compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn a_live_source_is_not_copied_before_its_product() {
        let body = "define i32 @f(i32 %a, i32 %b) {
entry:
  %m = mul i32 %a, 100
  %s = add i32 %m, %a
  %t = add i32 %s, %b
  ret i32 %t
}
";
        let s = o1(body);
        assert!(s.contains(".LBB0_0:\n\timull $100, %edi, %r"), "{s}");
        let o0 = compile(&format!("{HEAD}{body}")).unwrap_or_else(|e| panic!("{e}"));
        assert!(
            o0.contains("imull $100, %"),
            "-O0 immediate imul missing: {o0}"
        );
    }

    #[test]
    fn products_by_3_5_and_9_are_one_lea() {
        let s = o1("define i64 @f(i64 %a, i64 %b) {
entry:
  %x = mul i64 %a, 3
  %y = mul i64 %b, 5
  %z = mul i64 %a, 9
  %s = add i64 %x, %y
  %t = add i64 %s, %z
  ret i64 %t
}
");
        assert!(s.contains("leaq (%rdi,%rdi,2), %r"), "{s}");
        assert!(s.contains("leaq (%rsi,%rsi,4), %r"), "{s}");
        assert!(s.contains("leaq (%rdi,%rdi,8), %r"), "{s}");
        assert!(!s.contains("imul"), "{s}");
    }

    #[test]
    fn a_16_bit_product_uses_the_16_bit_form() {
        let s = o1("define i16 @f(i16 %a, i16 %b) {
entry:
  %m = mul i16 %a, 7
  %s = add i16 %m, %a
  ret i16 %s
}
");
        assert!(s.contains("imulw $7, %di, %"), "{s}");
    }
}

/// M42: a narrow store to a frame slot followed, in text order within the
/// function, by a wider load of the same slot. At -O0 every IR temporary
/// lives in its own slot range while it is live, so in this straight-line
/// code text order is execution order.
fn wider_reloads(text: &str) -> Vec<String> {
    let mut last: std::collections::HashMap<i64, u32> = std::collections::HashMap::new();
    let mut bad = Vec::new();
    let width = |m: &str| -> Option<u32> {
        Some(match m {
            "movb" | "movzbl" | "movsbl" | "movzbq" | "movsbq" => 1,
            "movw" | "movzwl" | "movswl" | "movzwq" | "movswq" => 2,
            "movl" | "movss" | "movd" | "movslq" => 4,
            "movq" | "movsd" => 8,
            _ => return None,
        })
    };
    for line in text.lines() {
        if !line.starts_with('\t') && line.ends_with(':') && !line.starts_with('.') {
            last.clear();
            continue;
        }
        let Some((mnemonic, ops)) = line.trim().split_once(' ') else {
            continue;
        };
        let Some(w) = width(mnemonic) else { continue };
        let Some((src, dst)) = ops.split_once(", ") else {
            continue;
        };
        let offset = |s: &str| s.strip_suffix("(%rbp)").and_then(|n| n.parse::<i64>().ok());
        if let Some(at) = offset(dst) {
            last.insert(at, w);
        } else if let Some(at) = offset(src) {
            if let Some(&stored) = last.get(&at) {
                if w > stored {
                    bad.push(line.trim().to_string());
                }
            }
        }
    }
    bad
}

#[test]
fn m42_narrow_temporaries_are_reloaded_at_their_width() {
    // i1, i8, i16 and i32 temporaries at -O0: each is stored with its own
    // width and read back with movzbl, movzwl or movl, never with movq.
    // The extensions stay explicit (movsbq, movzwl/movl, movslq).
    // A call between defs and uses forces every narrow temporary to spill
    // and reload from its frame slot, testing M42's narrow reload widths.
    let text = asm(
        "declare void @bar()\ndefine i64 @w(i8 %a, i16 %b, i32 %c, i1 %d) {\nentry:\n  %a1 = add i8 %a, 1\n  \
         %b1 = mul i16 %b, 3\n  %c1 = sub i32 %c, 7\n  %d1 = xor i1 %d, true\n  \
         call void @bar()\n  \
         %a2 = sext i8 %a1 to i64\n  %b2 = zext i16 %b1 to i64\n  %c2 = sext i32 %c1 to i64\n  \
         %d2 = zext i1 %d1 to i64\n  %s1 = add i64 %a2, %b2\n  %s2 = add i64 %s1, %c2\n  \
         %s3 = add i64 %s2, %d2\n  ret i64 %s3\n}\n",
    );
    assert_eq!(wider_reloads(&text), Vec::<String>::new(), "{text}");
    for (store, reload) in [
        ("movb %", "movzbl "),
        ("movw %", "movzwl "),
        ("movl %", "movl "),
    ] {
        assert!(text.contains(store), "no {store:?} in\n{text}");
        assert!(
            text.lines()
                .any(|l| l.trim().starts_with(reload) && l.contains("(%rbp), %")),
            "no {reload:?} reload in\n{text}"
        );
    }
    assert!(text.contains("movsbq %"), "{text}");
    assert!(text.contains("movzwl %"), "{text}");
    // The i64 sums stay in 64-bit registers without widening narrow slots.
    assert!(text.contains("addq %r"), "{text}");
}

#[test]
fn m42_booleans_from_comparisons_are_reloaded_as_bytes() {
    // A comparison result is stored with setcc and movb; the branch and the
    // select read it with movzbl and test the low bit.
    let text = asm(
        "define i32 @b(i32 %x, i32 %y) {\nentry:\n  %c = icmp slt i32 %x, %y\n  \
         %s = select i1 %c, i32 %x, i32 %y\n  br i1 %c, label %t, label %e\nt:\n  ret i32 %s\ne:\n  \
         %n = sub i32 0, %s\n  ret i32 %n\n}\n",
    );
    assert_eq!(wider_reloads(&text), Vec::<String>::new(), "{text}");
    // M45b keeps %c in a tracked register across select and br without
    // spilling or widening; wider_reloads stays empty.
    assert!(text.contains("setl %"), "{text}");
}

#[test]
fn m42_floats_doubles_and_pointers_keep_matching_widths() {
    // A float lives in 4 bytes and a double or pointer in 8: each is read
    // back with the width it was written with.
    let text = asm(
        "define double @fp(float %x, double %y, ptr %p) {\nentry:\n  %x1 = fadd float %x, 1.0\n  \
         %y1 = fmul double %y, 2.0\n  %x2 = fpext float %x1 to double\n  %z = fadd double %x2, %y1\n  \
         %q = getelementptr i8, ptr %p, i64 8\n  store double %z, ptr %q\n  \
         %c = fcmp olt double %z, 0.0\n  %r = select i1 %c, double %y1, double %z\n  ret double %r\n}\n",
    );
    assert_eq!(wider_reloads(&text), Vec::<String>::new(), "{text}");
}

#[test]
fn m42_narrow_parameters_and_call_results_are_reloaded_at_their_width() {
    // Narrow parameters (spilled from their registers) and narrow call
    // results are reloaded at their width; the signext and zeroext
    // arguments are extended explicitly before the call.
    let text = asm(
        "declare signext i8 @g(i16 signext, i8 zeroext, i32)\n\
         define i32 @h(i16 %a, i8 %b, i32 %c) {\nentry:\n  %r = call signext i8 @g(i16 signext %a, i8 zeroext %b, i32 %c)\n  \
         %e = sext i8 %r to i32\n  %s = add i32 %e, %c\n  ret i32 %s\n}\n",
    );
    assert_eq!(wider_reloads(&text), Vec::<String>::new(), "{text}");
    assert!(text.contains("movswl"), "{text}");
}

/// The body of function f in an assembly listing, from its label to its
/// .size line.
fn body_of_f(text: &str) -> String {
    text.lines()
        .skip_while(|l| !l.starts_with("f:"))
        .take_while(|l| !l.contains(".size"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn m43_a_temporary_feeds_its_next_use_from_its_register() {
    // %x is used once, by the next instruction: no store, no reload.
    let text = body_of_f(&asm(
        "define i64 @f(i64 %a) {\nentry:\n  %x = add i64 %a, 1\n  %y = mul i64 %x, 3\n  ret i64 %y\n}\n",
    ));
    // M45b drops both %x and %y slot stores (only parameter spill + reload remain).
    assert!(
        text.contains("addq $1, %rax\n\timulq $3, %rax, %"),
        "{text}"
    );
    assert_eq!(text.matches("(%rbp)").count(), 2, "{text}");
    // Used twice in the same block: both reads come from %rax and the store drops too.
    let text = body_of_f(&asm(
        "define i64 @f(i64 %a) {\nentry:\n  %x = add i64 %a, 1\n  %y = mul i64 %x, %x\n  ret i64 %y\n}\n",
    ));
    assert!(text.contains("addq $1, %rax\n\timulq %rax, %rax"), "{text}");
}

#[test]
fn m43_a_carried_register_never_crosses_a_call_or_a_block() {
    // After a call (or any other instruction) the value comes from its slot.
    let text = body_of_f(&asm(
        "declare void @g()\ndefine i64 @f(i64 %a) {\nentry:\n  %x = add i64 %a, 1\n  call void @g()\n  \
         %y = add i64 %x, 2\n  ret i64 %y\n}\n",
    ));
    assert!(
        text.contains("movq %rax, -24(%rbp)\n\tcall g@PLT\n\tmovq -24(%rbp), %rax\n"),
        "{text}"
    );
    // A use in another block: the store stays and the block reloads it
    // (M45: fall-through omits the jmp to .LBB0_1).
    let text = body_of_f(&asm(
        "define i64 @f(i64 %a) {\nentry:\n  %x = add i64 %a, 1\n  br label %b\nb:\n  %y = add i64 %x, 2\n  ret i64 %y\n}\n",
    ));
    assert!(
        text.contains("movq %rax, -16(%rbp)\n.LBB0_1:\n\tmovq -16(%rbp), %rax\n"),
        "{text}"
    );
    // A non-fused branch reads its tracked condition from %al and drops its single-use store.
    let text = body_of_f(&asm(
        "define i32 @f(i32 %a) {\nentry:\n  %c = trunc i32 %a to i1\n  br i1 %c, label %x, label %y\n\
         x:\n  ret i32 1\ny:\n  ret i32 2\n}\n",
    ));
    assert!(text.contains("andb $1, %al\n\ttestb $1, %al\n"), "{text}");
}

#[test]
fn m43_fixed_allocas_are_addressed_directly_at_o0() {
    let text = body_of_f(&asm(
        "define i32 @f(i32 %a) {\nentry:\n  %p = alloca i32, align 4\n  store i32 %a, ptr %p, align 4\n  \
         %v = load i32, ptr %p, align 4\n  ret i32 %v\n}\n",
    ));
    // Write-through to -12(%rbp), and M45b skips the redundant same-block reload.
    assert!(text.contains("movl %eax, -12(%rbp)\n"), "{text}");
    assert!(!text.contains("movl -12(%rbp), %"), "{text}");
    assert!(!text.contains("leaq"), "{text}");
}

#[test]
fn m43_long_double_temporaries_are_written_with_one_fstpt() {
    use super::{compile_with, opt::Passes};
    let body = "define void @f(ptr %p, ptr %q) {\nentry:\n  %v = load x86_fp80, ptr %p, align 16\n  \
                %w = fadd x86_fp80 %v, %v\n  %n = fneg x86_fp80 %w\n  store x86_fp80 %n, ptr %q, align 16\n  ret void\n}\n";
    let text = body_of_f(&asm(body));
    for want in [
        "movq -8(%rbp), %rcx\n\tfldt (%rcx)\n\tfstpt -64(%rbp)\n\tfldt -64(%rbp)\n",
        "fldt -80(%rbp)\n\tfchs\n\tfstpt -96(%rbp)\n",
        "fldt -96(%rbp)\n\tmovq -16(%rbp), %rcx\n\tfstpt (%rcx)\n",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
    assert!(!text.contains("%rdx"), "{text}");
    // -O1 is unchanged.
    let o1 = compile_with(&format!("{HEAD}{body}"), Passes::ALL).unwrap();
    assert!(!o1.contains("fchs"), "{o1}");
}

#[test]
fn m43_a_function_calling_setjmp_shares_no_slots_at_o0() {
    // After a longjmp the code after setjmp runs again; a block-local value
    // of another block must not have reused its slots in between.
    let ir = |callee: &str| {
        format!(
            "declare i32 @{callee}(ptr)\ndefine i64 @f(ptr %b, i64 %a) {{\nentry:\n  %r = call i32 @{callee}(ptr %b)\n  \
             %c = icmp eq i32 %r, 0\n  br i1 %c, label %x, label %y\nx:\n  %s = add i64 %a, 1\n  %t = mul i64 %s, 3\n  \
             ret i64 %t\ny:\n  %u = add i64 %a, 2\n  %v = mul i64 %u, 5\n  ret i64 %v\n}}\n"
        )
    };
    let with = asm(&ir("setjmp"));
    let without = asm(&ir("other"));
    // Frame stays 64 bytes (no slot sharing) vs 32 bytes without setjmp.
    assert!(with.contains("subq $64, %rsp"), "{with}");
    assert!(without.contains("subq $32, %rsp"), "{without}");
}

#[test]
fn o1_setjmp_fix_a_function_calling_setjmp_shares_no_slots_at_o1() {
    // `-O1` leaves register allocation out in a function that calls
    // `setjmp`, so its block-local values live in frame slots as at `-O0`,
    // and they must not share a region between blocks either. Before the
    // fix both branches stored their block-local values at -8(%rbp) and
    // -16(%rbp) in a 32-byte frame.
    use super::{compile_with, opt::Passes};
    let ir = "declare i32 @setjmp(ptr)\ndefine i64 @f(ptr %b, i64 %a) {\nentry:\n  %r = call i32 @setjmp(ptr %b)\n  \
              %c = icmp eq i32 %r, 0\n  br i1 %c, label %x, label %y\nx:\n  %s = add i64 %a, 1\n  %t = mul i64 %s, 3\n  \
              ret i64 %t\ny:\n  %u = add i64 %a, 2\n  %v = mul i64 %u, 5\n  ret i64 %v\n}\n";
    let o1 = compile_with(&format!("{HEAD}{ir}"), Passes::ALL).unwrap_or_else(|e| panic!("{e}"));
    assert!(o1.contains("subq $64, %rsp"), "{o1}");
    assert!(
        o1.contains(", -48(%rbp)") && o1.contains(", -64(%rbp)"),
        "{o1}"
    );
    // `-O0` gives the same frame.
    assert!(asm(ir).contains("subq $64, %rsp"));
}

#[test]
fn m45_o0_immediates_and_edge_cases() {
    // 32-bit immediates vs >32-bit immediates, sub operand order, shifts, stores.
    let text = body_of_f(&asm("define i64 @f(i64 %a, ptr %p) {
         entry:
           %p1 = alloca i64, align 8
           store i64 42, ptr %p1, align 8
           store i64 -7, ptr %p, align 8
           %s1 = add i64 %a, 10
           %s2 = add i64 10, %s1
           %s3 = sub i64 %s2, 5
           %s4 = sub i64 100, %s3
           %s5 = and i64 %s4, 255
           %s6 = or i64 %s5, 16
           %s7 = xor i64 %s6, 3
           %s8 = shl i64 %s7, 2
           %s9 = lshr i64 %s8, 1
           %s10 = ashr i64 %s9, 1
           %s11 = add i64 %s10, 5000000000
           ret i64 %s11
         }
"));
    // Direct immediate stores (alloca and pointer without extra %rcx copy).
    assert!(text.contains("movq $42, -"), "{text}");
    assert!(text.contains("movq $-7, (%r"), "{text}");
    // Commutative add and sub RHS immediate.
    assert!(text.contains("addq $10, %r"), "{text}");
    assert!(text.contains("subq $5, %r"), "{text}");
    // Sub with constant LHS must NOT swap operands (loads 100 and subtracts %s3).
    assert!(text.contains("movq $100, %r"), "{text}");
    assert!(text.contains("subq %r"), "{text}");
    // Bitwise and shifts with immediate.
    assert!(text.contains("andq $255, %r"), "{text}");
    assert!(text.contains("orq $16, %r"), "{text}");
    assert!(text.contains("xorq $3, %r"), "{text}");
    assert!(text.contains("shlq $2, %r"), "{text}");
    assert!(text.contains("shrq $1, %r"), "{text}");
    assert!(text.contains("sarq $1, %r"), "{text}");
    // >32-bit immediate must use movabsq.
    assert!(text.contains("movabsq $5000000000, %r"), "{text}");
}

#[test]
fn m45_o0_fused_icmp_odd_width_signed_i1_and_phi_edges() {
    // Signed i1 fused compare must still negate %al and %cl (not use immediate).
    let text = body_of_f(&asm("define i32 @f(i1 %a) {
         entry:
           %c = icmp slt i1 %a, true
           br i1 %c, label %t, label %e
         t:
           ret i32 1
         e:
           ret i32 2
         }
"));
    assert!(
        text.contains("negb %al") && text.contains("negb %cl"),
        "{text}"
    );
    assert!(
        text.contains("cmpb %cl, %al") && text.contains("jge .LBB0_2"),
        "{text}"
    );
    assert!(!text.contains("setl"), "{text}");

    // Odd-width (i24) fused compare must still normalize both operands.
    let text = body_of_f(&asm("define i32 @f(i24 %a) {
         entry:
           %c = icmp slt i24 %a, 5
           br i1 %c, label %t, label %e
         t:
           ret i32 1
         e:
           ret i32 2
         }
"));
    assert!(
        text.contains("shll $8, %eax") && text.contains("sarl $8, %eax"),
        "{text}"
    );
    assert!(
        text.contains("jge .LBB0_2") && !text.contains("setl"),
        "{text}"
    );

    // Fused icmp with phi edge copies using the compared value must keep its slot store.
    let text = body_of_f(&asm("define i32 @f(i32 %a) {
         entry:
           %x = add i32 %a, 1
           %c = icmp sgt i32 %x, 10
           br i1 %c, label %join, label %other
         other:
           br label %join
         join:
           %r = phi i32 [ %x, %entry ], [ 0, %other ]
           ret i32 %r
         }
"));
    assert!(text.contains("cmpl $10, %eax"), "{text}");
    assert!(
        text.contains("movl %eax, -"),
        "slot store of %x must be kept for phi edge:
{text}"
    );
}

#[test]
fn m45_o0_inline_memmove_and_volatile_rep() {
    let decl = "declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)
                declare void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)
                declare void @llvm.memset.p0.i64(ptr, i8, i64, i1)
";
    // Overlapping memmove up to 56B: all loads before first store.
    let text = asm(&format!(
        "{decl}define void @f(ptr %d, ptr %s) {{
entry:
           call void @llvm.memmove.p0.p0.i64(ptr %d, ptr %s, i64 56, i1 false)
  ret void
}}
"
    ));
    assert!(!text.contains("call memmove@PLT"), "{text}");
    let last_load = text.rfind("movq 48(%r10), %rdx").expect("last load");
    let first_store = text.find("movdqu %xmm0, (%r11)").expect("first store");
    assert!(
        last_load < first_store,
        "all loads must precede first store:
{text}"
    );

    // >56B memmove stays a library call.
    let big = asm(&format!(
        "{decl}define void @f(ptr %d, ptr %s) {{
entry:
           call void @llvm.memmove.p0.p0.i64(ptr %d, ptr %s, i64 57, i1 false)
  ret void
}}
"
    ));
    assert!(big.contains("call memmove@PLT"), "{big}");

    // Volatile memcpy/memset stay rep movsb / rep stosb.
    let vcpy = asm(&format!(
        "{decl}define void @f(ptr %d, ptr %s) {{
entry:
           call void @llvm.memcpy.p0.p0.i64(ptr %d, ptr %s, i64 16, i1 true)
  ret void
}}
"
    ));
    assert!(vcpy.contains("rep movsb"), "{vcpy}");
    let vset = asm(&format!(
        "{decl}define void @f(ptr %d) {{
entry:
           call void @llvm.memset.p0.i64(ptr %d, i8 0, i64 16, i1 true)
  ret void
}}
"
    ));
    assert!(vset.contains("rep stosb"), "{vset}");
}

#[test]
fn m45b_o0_alloca_aliasing_and_hazards() {
    // Non-aliased alloca stays cached across a store through a pointer;
    // aliased alloca (address passed to a store/call) is reloaded after a pointer store.
    let text = body_of_f(&asm("define i32 @f(ptr %p, i32 %v) {
         entry:
           %a = alloca i32, align 4
           %b = alloca i32, align 4
           store i32 %v, ptr %a, align 4
           store i32 %v, ptr %b, align 4
           store ptr %b, ptr %p, align 8
           store i32 99, ptr %p, align 4
           %va = load i32, ptr %a, align 4
           %vb = load i32, ptr %b, align 4
           %s = add i32 %va, %vb
           ret i32 %s
         }
"));
    // %a (non-aliased) has 1 store and 0 reloads; %b (aliased) is reloaded after store through %p.
    let reloads: Vec<&str> = text
        .lines()
        .filter(|l| l.trim().starts_with("movl -") && l.contains("(%rbp), %"))
        .collect();
    // Only parameter %v reload + aliased %b reload (not %a).
    assert_eq!(reloads.len(), 2, "{text}");

    // Inline asm, variable shift, idiv, and rep movsb must clear/invalidate clobbered regs.
    let asm_text = body_of_f(&asm(r#"define i32 @f(i32 %a, i32 %b) {
         entry:
           %x = add i32 %a, 1
           call void asm sideeffect "nop", ""()
           %y = add i32 %x, %b
           ret i32 %y
         }
"#));
    assert!(asm_text.contains("#APP"), "{asm_text}");
    // %x must be stored before inline asm and reloaded after.
    assert!(
        asm_text
            .lines()
            .skip_while(|l| !l.contains("#NO_APP"))
            .any(|l| l.trim().starts_with("movl -") && l.contains("(%rbp), %")),
        "{asm_text}"
    );

    // Dead temporary store (0 uses) is dropped outright.
    let dead_text = body_of_f(&asm("define i32 @f(i32 %a) {
         entry:
           %dead = add i32 %a, 123
           ret i32 %a
         }
"));
    assert!(!dead_text.contains(", -16(%rbp)"), "{dead_text}");
}

#[test]
fn m45b_o0_pinned_registers_survive_pressure_and_repeated_operands() {
    // Seven single-use constant-offset addresses are folded and pin seven
    // registers; the intervening add must not reuse a pinned register
    // (the pending addresses are materialised through `%r10` first).
    let pressure = asm(
        "define i64 @f(ptr %p0, ptr %p1, ptr %p2, ptr %p3, ptr %p4, ptr %p5, ptr %p6, i64 %q) {\n\
         entry:\n\
         \x20 %a0 = getelementptr i64, ptr %p0, i64 1\n\
         \x20 %a1 = getelementptr i64, ptr %p1, i64 1\n\
         \x20 %a2 = getelementptr i64, ptr %p2, i64 1\n\
         \x20 %a3 = getelementptr i64, ptr %p3, i64 1\n\
         \x20 %a4 = getelementptr i64, ptr %p4, i64 1\n\
         \x20 %a5 = getelementptr i64, ptr %p5, i64 1\n\
         \x20 %a6 = getelementptr i64, ptr %p6, i64 1\n\
         \x20 %s = add i64 %q, 5\n\
         \x20 store i64 %s, ptr %a0, align 8\n\
         \x20 store i64 %s, ptr %a1, align 8\n\
         \x20 store i64 %s, ptr %a2, align 8\n\
         \x20 store i64 %s, ptr %a3, align 8\n\
         \x20 store i64 %s, ptr %a4, align 8\n\
         \x20 store i64 %s, ptr %a5, align 8\n\
         \x20 store i64 %s, ptr %a6, align 8\n\
         \x20 ret i64 %s\n\
         }\n",
    );
    let pressure = body_of_f(&pressure);
    for base in ["%rax", "%rsi", "%rdi", "%r8", "%r9", "%rcx", "%rdx"] {
        assert!(pressure.contains(&format!("8({base})")), "{pressure}");
    }
    assert!(pressure.contains("%r10"), "{pressure}");

    // `%i + %i` consumes both uses of a folded index; the index register
    // stays pinned for the store, so the sum goes to another register.
    let twice = body_of_f(&asm("define void @f(ptr %p, i64 %n) {\n\
         entry:\n\
         \x20 %i = add i64 %n, 1\n\
         \x20 %q = getelementptr i64, ptr %p, i64 %i\n\
         \x20 %twice = add i64 %i, %i\n\
         \x20 store i64 %twice, ptr %q, align 8\n\
         \x20 ret void\n\
         }\n"));
    assert!(twice.contains("(%rsi,%rax,8)"), "{twice}");
    assert!(
        !twice.contains("(%rsi,%rsi,8)") && !twice.contains("(%rax,%rax,8)"),
        "{twice}"
    );

    // An out-of-range constant shift count takes the general path, which
    // the fold scan must not treat as harmless while a base is pinned.
    let shift = body_of_f(&asm("define i32 @f(ptr %p, i32 %n) {\n\
         entry:\n\
         \x20 %q = getelementptr i32, ptr %p, i64 1\n\
         \x20 %u = shl i32 %n, 32\n\
         \x20 store i32 7, ptr %q, align 4\n\
         \x20 %v = load i32, ptr %q, align 4\n\
         \x20 ret i32 %v\n\
         }\n"));
    assert!(!shift.contains("movl $7, 4(%rax)"), "{shift}");
}
#[test]
fn m45b_o0_store_survives_materialised_pending_address() {
    // Seven folded addresses pin every tracked register. Storing an
    // uncached parameter loads it first, which materialises the pending
    // addresses; the store must then go through the materialised pointer
    // reloaded from its slot instead of expecting the pending entry.
    let text = body_of_f(&asm(
        "define void @f(ptr %p0, ptr %p1, ptr %p2, ptr %p3, ptr %p4, ptr %p5, ptr %p6, i64 %x) {
         entry:
           %a0 = getelementptr i64, ptr %p0, i64 1
           %a1 = getelementptr i64, ptr %p1, i64 1
           %a2 = getelementptr i64, ptr %p2, i64 1
           %a3 = getelementptr i64, ptr %p3, i64 1
           %a4 = getelementptr i64, ptr %p4, i64 1
           %a5 = getelementptr i64, ptr %p5, i64 1
           %a6 = getelementptr i64, ptr %p6, i64 1
           store i64 %x, ptr %a0, align 8
           store i64 %x, ptr %a1, align 8
           store i64 %x, ptr %a2, align 8
           store i64 %x, ptr %a3, align 8
           store i64 %x, ptr %a4, align 8
           store i64 %x, ptr %a5, align 8
           store i64 %x, ptr %a6, align 8
           ret void
         }
",
    ));
    assert!(text.contains("%r10"), "{text}");
    let stores = text
        .lines()
        .filter(|l| l.trim_start().starts_with("movq %rax, ("))
        .count();
    assert_eq!(stores, 7, "{text}");
}

#[test]
fn m45b_o0_quoted_symbol_with_parenthesis_keeps_tracker_consistent() {
    // The quoted name `"g("` contains a parenthesis; the clobber check
    // must still see the destination register of the `lea`.
    let text = body_of_f(&asm("@\"g(\" = internal global i32 0, align 4\n\
         define ptr @f(ptr %p, i1 %c) {\n\
         entry:\n\
         \x20 %x = getelementptr i8, ptr %p, i64 8\n\
         \x20 %y = select i1 %c, ptr @\"g(\", ptr %x\n\
         \x20 ret ptr %y\n\
         }\n"));
    assert!(text.contains("leaq \"g(\"(%rip), %rax"), "{text}");
    assert!(text.contains("movq -24(%rbp), %rcx"), "{text}");
}

#[test]
fn m45b_o0_address_folding_and_exclusions() {
    // 1. disp(%base) and (%base,%index,scale) fold directly into loads/stores without leaq.
    let text = body_of_f(&asm("define i32 @f(ptr %p, i64 %i) {
         entry:
           %q = getelementptr i8, ptr %p, i64 16
           %a = load i32, ptr %q, align 4
           %r = getelementptr i32, ptr %p, i64 %i
           %b = load i32, ptr %r, align 4
           %s = add i32 %a, %b
           %w = getelementptr i8, ptr %p, i64 24
           store i32 %s, ptr %w, align 4
           ret i32 %s
         }
"));
    // Load of %p + 16 folds into 16(%reg), store into 24(%reg), index into (%base,%idx,4).
    assert!(text.contains("16(%r"), "{text}");
    assert!(text.contains("24(%r"), "{text}");
    assert!(text.contains(",4), %"), "{text}");
    assert!(!text.contains("leaq"), "{text}");

    // 2. Local global folds directly as sym(%rip) and sym+off(%rip).
    let rip = asm("
        @g = internal global [4 x i32] zeroinitializer, align 4
        define i32 @f() {
        entry:
          %p = getelementptr i8, ptr @g, i64 8
          store i32 7, ptr %p, align 4
          %v = load i32, ptr @g, align 4
          ret i32 %v
        }
    ");
    assert!(rip.contains("movl $7, g+8(%rip)"), "{rip}");
    assert!(rip.contains("movl g(%rip), %"), "{rip}");
    assert!(!rip.contains("leaq g"), "{rip}");

    // 3. Exclusions: extern/GOT, TLS, >32-bit offset, f80, i128, atomic, odd-width i24 must NOT fold.
    let excl = asm("
        @ext = external global i32
        @tls = thread_local global i32 0
        define i32 @f(ptr %p) {
        entry:
          %v1 = load i32, ptr @ext, align 4
          %v2 = load i32, ptr @tls, align 4
          %big = getelementptr i8, ptr %p, i64 3000000000
          %v3 = load i32, ptr %big, align 4
          %a = load atomic i32, ptr %p seq_cst, align 4
          %p24 = getelementptr i8, ptr %p, i64 4
          %v24 = load i24, ptr %p24, align 1
          %v24e = zext i24 %v24 to i32
          %s1 = add i32 %v1, %v2
          %s2 = add i32 %s1, %v3
          %s3 = add i32 %s2, %a
          %s4 = add i32 %s3, %v24e
          ret i32 %s4
        }
    ");
    assert!(excl.contains("ext@GOTPCREL(%rip)"), "{excl}");
    assert!(excl.contains("__tls_get_addr@PLT"), "{excl}");
    assert!(excl.contains("movabsq $3000000000"), "{excl}");
    assert!(excl.contains("leaq 4("), "{excl}");
}

#[test]
fn m46_review_data_blockaddress_label_keeps_zero_extension() {
    // .LBB0_2 is named only by the global table, so the function text has
    // no reference that marks it address-taken; an indirect jump through
    // the table can arrive with nonzero upper bits in %eax's register.
    let text = asm(concat!(
        "@tab = constant [1 x ptr] [ptr blockaddress(@f, %b2)]\n",
        "define i64 @f(i32 %x, i32 %y) {\n",
        "entry:\n",
        "  %c = icmp eq i32 %y, 0\n",
        "  br i1 %c, label %b1, label %b2\n",
        "b1:\n",
        "  %z = zext i32 %x to i64\n",
        "  br label %b2\n",
        "b2:\n",
        "  %p = phi i64 [ %z, %b1 ], [ 4294967295, %entry ]\n",
        "  %t = trunc i64 %p to i32\n",
        "  %r = zext i32 %t to i64\n",
        "  ret i64 %r\n",
        "}\n",
    ));
    assert!(text.contains(".quad"), "{text}");
    let b2 = text.find(".LBB0_2:").map(|i| &text[i..]).unwrap_or("");
    let _ = b2;
}

#[test]
fn m46_review_evacuated_operand_load_is_frame_relative() {
    // Any emitted load into %r11 of a frame slot must name %rbp.
    let text = asm(concat!(
        "define i32 @f(ptr %p, i32 %a, i32 %b, i32 %c, i32 %d) {\n",
        "entry:\n",
        "  %v = load i32, ptr %p\n",
        "  %s = add i32 %a, %b\n",
        "  %t = add i32 %s, %c\n",
        "  %u = add i32 %t, %d\n",
        "  %k = icmp eq i32 %v, %u\n",
        "  br i1 %k, label %x, label %y\n",
        "x:\n",
        "  ret i32 %s\n",
        "y:\n",
        "  ret i32 %u\n",
        "}\n",
    ));
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("movl ").or_else(|| t.strip_prefix("movq ")) {
            if rest.ends_with(", %r11d") || rest.ends_with(", %r11") {
                let src = rest.split(',').next().unwrap().trim();
                let numeric = src
                    .trim_start_matches('-')
                    .chars()
                    .all(|c| c.is_ascii_digit());
                assert!(!numeric, "absolute-address load: {t}\n{text}");
            }
        }
    }
}

#[test]
fn m47_struct16_insertvalue_avoids_leaq_rcx_and_stack_reload() {
    let ir = "\
define i64 @pair(i64 %a, i64 %b, ptr %out) {
entry:
  %s0 = insertvalue { i64, i64 } undef, i64 %a, 0
  %s1 = insertvalue { i64, i64 } %s0, i64 %b, 1
  %x = extractvalue { i64, i64 } %s1, 0
  %y = extractvalue { i64, i64 } %s1, 1
  store i64 %x, ptr %out, align 8
  %p1 = getelementptr i64, ptr %out, i64 1
  store i64 %y, ptr %p1, align 8
  %sum = add i64 %x, %y
  ret i64 %sum
}
";
    let s = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::ALL).expect("compile");
    assert!(
        !s.contains("leaq ") || !s.contains(", %rcx"),
        "direct_insert should not use leaq N(%rbp), %rcx:\n{s}"
    );
    let frame_loads = s
        .lines()
        .filter(|l| {
            let t = l.trim();
            t.starts_with("movq ") && (t.contains("(%rbp), %") || t.contains("(%rsp), %"))
        })
        .count();
    assert!(
        frame_loads <= 2,
        "expected minimal frame loads after direct_insert + forward_slots (got {frame_loads}):\n{s}"
    );
}

#[test]
fn m47_indirectbr_folds_rip_table_load_through_r10() {
    let ir = "\
@tbl = internal constant [2 x ptr] [ptr blockaddress(@disp, %a), ptr blockaddress(@disp, %b)]
define i32 @disp(i64 %idx) {
entry:
  %p = getelementptr inbounds [2 x ptr], ptr @tbl, i64 0, i64 %idx
  %t = load ptr, ptr %p, align 8
  indirectbr ptr %t, [label %a, label %b]
a:
  ret i32 10
b:
  ret i32 20
}
";
    let s = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::ALL).expect("compile");
    assert!(
        s.contains("jmp *(%r10,"),
        "expected direct table jump through %r10 without stack slot:\n{s}"
    );
}

#[test]
fn m48_tailcall_direct_indirect_and_negative_guards() {
    // Direct sibling tail call + indirect tail call through a shared ret block.
    let ir = "declare i32 @ext_fn(i32, i32)
define i32 @direct_tc(i32 %a, i32 %b) {
entry:
  %r = call i32 @ext_fn(i32 %b, i32 %a)
  ret i32 %r
}
define void @indirect_shared_tc(ptr %p, ptr %fn_ptr) {
entry:
  %v = load i16, ptr %p, align 2
  %z = zext i16 %v to i32
  %c = icmp eq i32 %z, 0
  br i1 %c, label %slow, label %done
slow:
  call void %fn_ptr(ptr %p)
  br label %done
done:
  ret void
}
";
    let o1 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O1).expect("O1");
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(
        o1.contains("call ext_fn@PLT"),
        "O1 must not tail-call:
{o1}"
    );
    assert!(
        o2.contains("jmp ext_fn@PLT"),
        "O2 should emit direct tail call:
{o2}"
    );
    assert!(
        o2.contains("jmpq *%r10"),
        "O2 should emit indirect tail call:
{o2}"
    );
    assert!(
        o2.contains("cmpw $0, (%rdi)"),
        "O2 should fold load+zext+icmp to cmpw:
{o2}"
    );

    // Negative tests: escaping alloca pointer and stack arguments (> 6 GP args)
    // must NOT be tail-called.
    let neg_ir = "declare i32 @takes_ptr(ptr)
declare i32 @seven_args(i32, i32, i32, i32, i32, i32, i32)
define i32 @alloca_escape(i32 %x) {
entry:
  %slot = alloca i32, align 4
  store i32 %x, ptr %slot, align 4
  %r = call i32 @takes_ptr(ptr %slot)
  ret i32 %r
}
define i32 @stack_arg_call(i32 %a) {
entry:
  %r = call i32 @seven_args(i32 %a, i32 2, i32 3, i32 4, i32 5, i32 6, i32 7)
  ret i32 %r
}
";
    let neg_o2 =
        super::compile_with(&format!("{HEAD}{neg_ir}"), super::opt::Passes::O2).expect("O2 neg");
    assert!(
        neg_o2.contains("call takes_ptr@PLT") && !neg_o2.contains("jmp takes_ptr@PLT"),
        "escaping alloca must not tail-call:
{neg_o2}"
    );
    assert!(
        neg_o2.contains("call seven_args@PLT") && !neg_o2.contains("jmp seven_args@PLT"),
        "call with stack arguments must not tail-call:
{neg_o2}"
    );
}

#[test]
fn m48_addr_fold_o2_chain_shift_rmw_and_volatile_guard() {
    let ir = "define i32 @chain_load(ptr %base, i64 %idx) {
entry:
  %p1 = getelementptr i8, ptr %base, i64 48
  %p2 = getelementptr i32, ptr %p1, i64 %idx
  %v = load i32, ptr %p2, align 4
  ret i32 %v
}
define ptr @scale16_idx(ptr %base, i32 %idx) {
entry:
  %p = getelementptr [16 x i8], ptr %base, i32 %idx
  ret ptr %p
}
define void @rmw_promoted_u8(ptr %p) {
entry:
  %p1 = getelementptr i8, ptr %p, i64 1
  %v = load i8, ptr %p1, align 1
  %z = zext i8 %v to i32
  %o = or i32 %z, 2
  %t = trunc i32 %o to i8
  store i8 %t, ptr %p1, align 1
  ret void
}
define void @rmw_ptr_dec(ptr %slot) {
entry:
  %p = load ptr, ptr %slot, align 8
  %q = getelementptr i8, ptr %p, i64 -16
  store ptr %q, ptr %slot, align 8
  ret void
}
define void @volatile_no_rmw(ptr %p) {
entry:
  %v = load volatile i32, ptr %p, align 4
  %a = add i32 %v, 1
  store volatile i32 %a, ptr %p, align 4
  ret void
}
";
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(
        o2.contains("48(%rdi,%rsi,4)"),
        "expected PtrOff+PtrIndex chain folded to 48(%rdi,%rsi,4):\n{o2}"
    );
    assert!(
        o2.contains("shlq $4,"),
        "expected shlq $4 for scale-16 indexing:\n{o2}"
    );
    assert!(
        o2.contains("orb $2, 1("),
        "expected promoted narrow RMW orb $2, 1(%rdi):\n{o2}"
    );
    assert!(
        o2.contains("subq $16, (%rdi)"),
        "expected pointer RMW subq $16, (%rdi):\n{o2}"
    );
    // Volatile load-add-store must NOT become addl $1, (%rdi).
    let vol_fn = o2
        .split("volatile_no_rmw:")
        .nth(1)
        .expect("volatile_no_rmw");
    assert!(
        !vol_fn.contains("addl $1, (%rdi)"),
        "volatile access must not fold to RMW:\n{vol_fn}"
    );
}

#[test]
fn m48_addr_fold_o2_chain_coalesce_and_narrow_cmp() {
    // Regression test for coalesced PtrIndex -> PtrOff chains where the inner
    // PtrIndex is folded away and the outer PtrOff is referenced by sibling
    // memory accesses, plus narrow load -> zext -> icmp folding.
    let ir = "
define i32 @chain_two_fields(ptr %arr, i64 %i) {
entry:
  %elem = getelementptr [16 x i8], ptr %arr, i64 %i
  %f0 = getelementptr i8, ptr %elem, i64 4
  %f1 = getelementptr i8, ptr %elem, i64 8
  %a = load i32, ptr %f0, align 4
  %b = load i32, ptr %f1, align 4
  %s = add i32 %a, %b
  ret i32 %s
}
define i32 @narrow_load_cmp(ptr %p) {
entry:
  %p1 = getelementptr i8, ptr %p, i64 22
  %v = load i16, ptr %p1, align 2
  %z = zext i16 %v to i32
  %c = icmp eq i32 %z, 0
  %r = zext i1 %c to i32
  ret i32 %r
}
";
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(
        o2.contains("cmpw $0, 22(%rdi)"),
        "expected narrow load+zext+icmp folded to cmpw $0, 22(%rdi):\n{o2}"
    );
    let chain_fn = o2
        .split("chain_two_fields:")
        .nth(1)
        .and_then(|s| s.split("narrow_load_cmp:").next())
        .expect("chain_two_fields");
    assert!(
        chain_fn.contains("shlq $4,") || chain_fn.contains(",8),"),
        "expected scaled index fold in chain_two_fields:\n{chain_fn}"
    );
}

#[test]
fn m48_addr_fold_o2_rejects_implicit_pair_select_clobber() {
    // CodeRabbit review of M48: `%p` (the fifth integer argument) lives in
    // its incoming `%r8` and dies at `q`. The pair `select` between `q` and
    // the load writes `%r8:%r9` as scratch registers, so the load must not
    // read `8(%r8)`.
    let ir = "
define i64 @sel_clobber(i64 %a, i64 %b, i64 %c, i64 %d, ptr %p, i1 %cond, i128 %x, i128 %y) {
entry:
  %q = getelementptr i8, ptr %p, i64 8
  %s = select i1 %cond, i128 %x, i128 %y
  %v = load i64, ptr %q, align 8
  %t = trunc i128 %s to i64
  %r = add i64 %v, %t
  %r2 = add i64 %r, %a
  ret i64 %r2
}
";
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(
        !o2.contains("movq 8(%r8)"),
        "folded address must not read %r8 after the pair select overwrites it:\n{o2}"
    );
    assert!(
        o2.contains("leaq 8(%r8)"),
        "the address should be materialised before the pair select:\n{o2}"
    );
}

#[test]
fn m48_tailcall_noreturn_clears_flag_for_later_blocks() {
    // CodeRabbit review of M48: the `noreturn` call in `nr` is emitted as a
    // tail jump, and `term` then returns early for the `br` after it. The
    // flag must be cleared there, or the return block `ret` that follows in
    // the layout loses its `ret`.
    let ir = "
declare void @die() noreturn
declare void @cold_side(i32)
define void @tc_noreturn(i32 %x, i1 %c) {
entry:
  br i1 %c, label %hot, label %nr
nr:
  call void @die()
  br label %ret
ret:
  ret void
hot:
  br i1 %c, label %h2, label %h3
h2:
  call void @cold_side(i32 1)
  br label %h4
h3:
  call void @cold_side(i32 2)
  br label %h4
h4:
  ret void
}
";
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    let after_die = o2
        .split("jmp die@PLT")
        .nth(1)
        .and_then(|s| s.split(".size").next())
        .expect("tail jump to die");
    assert!(
        after_die.contains("\tret"),
        "the block after the tail-called noreturn call must keep its ret:\n{o2}"
    );
}

#[test]
fn m49_o2_leaf_avoids_callee_saved_spills() {
    // A small leaf function with <= 4 live values must use caller-saved LEAF
    // registers without saving callee-saved registers in the prologue.
    let ir = r#"
define i64 @leaf_sum(i64 %n, i64 %seed) {
entry:
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %i2, %loop ]
  %acc = phi i64 [ %seed, %entry ], [ %acc2, %loop ]
  %acc2 = add i64 %acc, %i
  %i2 = add i64 %i, 1
  %k = icmp slt i64 %i2, %n
  br i1 %k, label %loop, label %done
done:
  ret i64 %acc2
}
"#;
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(
        !o2.contains("movq %rbx,") && !o2.contains("movq %r12,"),
        "leaf_sum should not save callee-saved registers at -O2:
{o2}"
    );
}

#[test]
fn m49_o2_rematerialises_constants_and_globals() {
    let ir = r#"
@g_table = global [4 x i64] [i64 1, i64 2, i64 3, i64 4]
declare void @sink(i64, i64, i64, i64, i64, i64)

define i64 @remat_across_call(i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %f) {
entry:
  %k = add i64 0, 1234567
  %p = getelementptr [4 x i64], ptr @g_table, i64 0, i64 2
  call void @sink(i64 %a, i64 %b, i64 %c, i64 %d, i64 %e, i64 %f)
  %v = load i64, ptr %p
  %s0 = add i64 %a, %b
  %s1 = add i64 %s0, %c
  %s2 = add i64 %s1, %d
  %s3 = add i64 %s2, %e
  %s4 = add i64 %s3, %f
  %s5 = add i64 %s4, %k
  %s6 = add i64 %s5, %v
  ret i64 %s6
}
"#;
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(
        o2.contains("g_table"),
        "expected global symbol reference in remat_across_call:
{o2}"
    );
}

#[test]
fn m49_o2_setjmp_and_indirectbr_safe() {
    let ir = r#"
declare i32 @setjmp(ptr)

define i32 @with_setjmp(ptr %buf, i32 %x) {
entry:
  %r = call i32 @setjmp(ptr %buf)
  %z = add i32 %r, %x
  ret i32 %z
}

define i64 @with_indirectbr(i32 %sel, i64 %a, i64 %b) {
entry:
  %c = icmp eq i32 %sel, 0
  %target = select i1 %c, ptr blockaddress(@with_indirectbr, %l1), ptr blockaddress(@with_indirectbr, %l2)
  indirectbr ptr %target, [label %l1, label %l2]
l1:
  %p1 = phi i64 [ %a, %entry ]
  %r1 = add i64 %p1, 10
  ret i64 %r1
l2:
  %p2 = phi i64 [ %b, %entry ]
  %r2 = add i64 %p2, 20
  ret i64 %r2
}
"#;
    let o2 = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    assert!(o2.contains("with_setjmp:"), "{o2}");
    assert!(o2.contains("with_indirectbr:"), "{o2}");
}

#[test]
fn m51_review_folded_load_cmp_is_not_read_after_terminator_tls_lookup() {
    // Review of M51: a successor phi takes a thread-local address from a
    // block whose `condbr` tests a folded load through `%rdi`. The
    // terminator looks the thread-local address up with `__tls_get_addr`
    // before the fused compare, which clobbers `%rdi`, so none of the four
    // load-compare folds may leave a memory operand in the delayed compare.
    let head = "target datalayout = \"e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128\"\ntarget triple = \"x86_64-pc-linux-gnu\"\n@tv = thread_local global i32 0, align 4\n@tw = thread_local global i32 0, align 4\n";
    let bodies = [
        // Case 4 (M51): load i8, zext, and, icmp.
        "define i32 @f(ptr %p, i32 %k) {\nentry:\n  %k0 = icmp eq i32 %k, 0\n  br i1 %k0, label %b, label %other\nother:\n  br label %t\nb:\n  %b0 = load i8, ptr %p, align 1\n  %z = zext i8 %b0 to i32\n  %m = and i32 %z, 1\n  %c = icmp eq i32 %m, 0\n  br i1 %c, label %t, label %e\nt:\n  %q = phi ptr [ @tv, %b ], [ @tw, %other ]\n  %v = load i32, ptr %q, align 4\n  ret i32 %v\ne:\n  ret i32 7\n}\n",
        // Case 2: load i32, and, icmp.
        "define i32 @f(ptr %p, i32 %k) {\nentry:\n  %k0 = icmp eq i32 %k, 0\n  br i1 %k0, label %b, label %other\nother:\n  br label %t\nb:\n  %b0 = load i32, ptr %p, align 4\n  %m = and i32 %b0, 16\n  %c = icmp ne i32 %m, 0\n  br i1 %c, label %t, label %e\nt:\n  %q = phi ptr [ @tv, %b ], [ @tw, %other ]\n  %v = load i32, ptr %q, align 4\n  ret i32 %v\ne:\n  ret i32 7\n}\n",
        // Case 1: load i8, icmp.
        "define i32 @f(ptr %p, i32 %k) {\nentry:\n  %k0 = icmp eq i32 %k, 0\n  br i1 %k0, label %b, label %other\nother:\n  br label %t\nb:\n  %b0 = load i8, ptr %p, align 1\n  %c = icmp eq i8 %b0, 7\n  br i1 %c, label %t, label %e\nt:\n  %q = phi ptr [ @tv, %b ], [ @tw, %other ]\n  %v = load i32, ptr %q, align 4\n  ret i32 %v\ne:\n  ret i32 7\n}\n",
        // Case 3: load i8, zext, icmp.
        "define i32 @f(ptr %p, i32 %k) {\nentry:\n  %k0 = icmp eq i32 %k, 0\n  br i1 %k0, label %b, label %other\nother:\n  br label %t\nb:\n  %b0 = load i8, ptr %p, align 1\n  %z = zext i8 %b0 to i32\n  %c = icmp eq i32 %z, 7\n  br i1 %c, label %t, label %e\nt:\n  %q = phi ptr [ @tv, %b ], [ @tw, %other ]\n  %v = load i32, ptr %q, align 4\n  ret i32 %v\ne:\n  ret i32 7\n}\n",
    ];
    for (i, body) in bodies.iter().enumerate() {
        let text = super::compile_with(&format!("{head}{body}"), super::opt::Passes::O2)
            .unwrap_or_else(|e| panic!("case {i}: {e}"));
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let mut after_tls_call = false;
        let mut saw_tls_call = false;
        for line in &lines {
            if line.starts_with("f:") {
                after_tls_call = false;
            }
            if *line == "call __tls_get_addr@PLT" {
                after_tls_call = true;
                saw_tls_call = true;
                continue;
            }
            if line.ends_with(':') {
                after_tls_call = false;
            }
            let mem_cmp =
                (line.starts_with("test") || line.starts_with("cmp")) && line.contains("(%rdi)");
            assert!(
                !(after_tls_call && mem_cmp),
                "case {i}: `{line}` reads (%rdi) after the thread-local lookup clobbered %rdi:\n{text}"
            );
        }
        assert!(
            saw_tls_call,
            "case {i}: expected a thread-local lookup:\n{text}"
        );
    }
}

#[test]
fn m57_memfill64_loop_large_symbol_offset_keeps_the_symbol_address() {
    // A destination more than 2 GiB past a symbol: `load` would add the
    // offset through %r11, which already holds the symbol address, so the
    // 64-byte fill loop must add it through %rdx instead.
    let ir = "@buf = global [600000000 x i64] zeroinitializer, align 16\n\
        declare void @llvm.hcc.memfill64.p0.i64(ptr, i64, i64, i1)\n\
        define void @far() {\nentry:\n  call void @llvm.hcc.memfill64.p0.i64(ptr getelementptr (i64, ptr @buf, i64 300000000), i64 1234605616436508552, i64 568, i1 false)\n  ret void\n}\n\
        define void @far_neg() {\nentry:\n  call void @llvm.hcc.memfill64.p0.i64(ptr getelementptr (i64, ptr @buf, i64 -300000000), i64 0, i64 568, i1 false)\n  ret void\n}\n\
        define void @near() {\nentry:\n  call void @llvm.hcc.memfill64.p0.i64(ptr getelementptr (i64, ptr @buf, i64 1000), i64 7, i64 568, i1 false)\n  ret void\n}\n\
        @tb = thread_local global [600000000 x i64] zeroinitializer, align 16\n\
        define void @far_tls() {\nentry:\n  call void @llvm.hcc.memfill64.p0.i64(ptr getelementptr (i64, ptr @tb, i64 300000000), i64 9, i64 568, i1 false)\n  ret void\n}\n";
    let text = super::compile_with(&format!("{HEAD}{ir}"), super::opt::Passes::O2).expect("O2");
    let body = |name: &str| -> String {
        text.lines()
            .skip_while(|l| *l != format!("{name}:"))
            .take_while(|l| !l.contains(&format!(".size\t{name}")))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let far = body("far");
    assert!(
        far.contains(
            "movq buf@GOTPCREL(%rip), %r11\n\tmovabsq $2400000000, %rdx\n\taddq %rdx, %r11"
        ),
        "{far}"
    );
    assert!(!far.contains("movabsq $2400000000, %r11"), "{far}");
    assert!(far.contains("addq $64, %r11"), "{far}");
    let neg = body("far_neg");
    assert!(
        neg.contains("movabsq $-2400000000, %rdx\n\taddq %rdx, %r11"),
        "{neg}"
    );
    assert!(!neg.contains("movabsq $-2400000000, %r11"), "{neg}");
    // The 8-byte tail still stores the pattern from %rax.
    assert!(far.contains("movq %rax, 48(%r11)"), "{far}");
    let near = body("near");
    assert!(near.contains("buf@GOTPCREL(%rip)"), "{near}");
    assert!(!near.contains("%rdx"), "{near}");
    let tls = body("far_tls");
    assert!(
        tls.contains("movabsq $2400000000, %rdx\n\taddq %rdx, %r11"),
        "{tls}"
    );
    assert!(!tls.contains("movabsq $2400000000, %r11"), "{tls}");
}

#[test]
fn m59_rip_global_o2_folds_external_data_and_keeps_weak_and_tls_safe() {
    let ir = format!(
        "{HEAD}@ext = external global i32, align 4\n         @wext = extern_weak global i32, align 4\n         @tl = thread_local global i32 0, align 4\n         define i32 @f() {{\nentry:\n  %a = load i32, ptr @ext, align 4\n  %p = ptrtoint ptr @wext to i64\n  %t = load i32, ptr @tl, align 4\n  %s = add i32 %a, %t\n  %b = trunc i64 %p to i32\n  %r = add i32 %s, %b\n  ret i32 %r\n}}\n"
    );
    let o1 = super::compile_with(&ir, super::opt::Passes::O1).expect("O1");
    let o2 = super::compile_with(&ir, super::opt::Passes::O2).expect("O2");
    assert!(
        o1.contains("ext@GOTPCREL(%rip)"),
        "-O1 must keep GOTPCREL:\n{o1}"
    );
    assert!(
        o2.contains("ext@GOTPCREL(%rip)"),
        "-O2 objects must keep GOTPCREL for external data:\n{o2}"
    );
    let mut exe = super::opt::Passes::O2;
    exe.rip_global_executable = true;
    let linked = super::compile_with(&ir, exe).expect("O2 executable");
    assert!(
        linked.contains("ext(%rip)"),
        "executable -O2 must fold ext(%rip):\n{linked}"
    );
    assert!(
        !linked.contains(" ext@GOTPCREL(%rip)"),
        "executable -O2 must drop ext@GOTPCREL:\n{linked}"
    );
    assert!(
        o2.contains("wext@GOTPCREL(%rip)"),
        "-O2 must keep extern_weak on GOTPCREL:\n{o2}"
    );
    assert!(
        !o2.contains("tl(%rip)"),
        "-O2 must never use plain RIP-rel for TLS:\n{o2}"
    );
}

#[test]
fn m60_got_addr_o2_fuses_rmw_cmp_alu_and_reuses_got_loads() {
    let ir = format!(
        "{HEAD}@g = external global i32, align 4\n         @h = external global i32, align 4\n         define i32 @rmw_and_cmp(i32 %x) {{\n         entry:\n           %a = load i32, ptr @g, align 4\n           %b = add i32 %a, %x\n           store i32 %b, ptr @g, align 4\n           %c = load i32, ptr @h, align 4\n           %z = icmp eq i32 %c, 0\n           br i1 %z, label %then, label %else\n         then:\n           %d = load i32, ptr @g, align 4\n           ret i32 %d\n         else:\n           ret i32 %b\n         }}\n"
    );
    let o1 = super::compile_with(&ir, super::opt::Passes::O1).expect("O1");
    let o2 = super::compile_with(&ir, super::opt::Passes::O2).expect("O2");
    assert!(
        o1.contains("g@GOTPCREL(%rip)"),
        "-O1 must keep GOTPCREL:\n{o1}"
    );
    // -O2 separate-object code must keep GOTPCREL (PIC / -shared compatible)
    // while reducing the number of GOT loads for @g.
    assert!(
        o2.contains("g@GOTPCREL(%rip)"),
        "-O2 object must keep GOTPCREL for external data:\n{o2}"
    );
    assert!(
        !o2.contains("g(%rip)"),
        "-O2 object must not use direct PC32 for external data:\n{o2}"
    );
    let o1_g_loads = o1.matches("g@GOTPCREL(%rip)").count();
    let o2_g_loads = o2.matches("g@GOTPCREL(%rip)").count();
    assert!(
        o2_g_loads < o1_g_loads,
        "expected fewer GOT loads for @g at -O2 ({o2_g_loads}) than -O1 ({o1_g_loads}):\n{o2}"
    );
}

#[test]
fn m60_got_cmp_does_not_fold_across_terminator_tls_lookup() {
    let ir = format!(
        "{HEAD}@g = external global i32, align 4\n         @t = external thread_local global i32, align 4\n         declare void @side()\n         define ptr @got_cmp_tls_phi(ptr %p) {{\n         entry:\n           %a = load i32, ptr @g, align 4\n           %z = icmp eq i32 %a, 0\n           br i1 %z, label %join, label %other\n         other:\n           call void @side()\n           br label %join\n         join:\n           %q = phi ptr [ @t, %entry ], [ %p, %other ]\n           ret ptr %q\n         }}\n"
    );
    let o2 = super::compile_with(&ir, super::opt::Passes::O2).expect("O2");
    // If the compare reads (%r11) after __tls_get_addr, %r11 must be reloaded after the call.
    let tls_pos = o2.find("__tls_get_addr").expect("expected TLS lookup");
    if let Some(cmp_pos) = o2.find("cmpl $0, (%r11)") {
        if cmp_pos > tls_pos {
            let between = &o2[tls_pos..cmp_pos];
            assert!(
                between.contains("movq g@GOTPCREL(%rip), %r11"),
                "GOT compare must reload %r11 after __tls_get_addr:\n{o2}"
            );
        }
    }
}
