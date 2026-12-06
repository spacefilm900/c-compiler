#!/usr/bin/env python3
"""Generate the one-true-awk profiling input (M17 helper).

60,000 lines: a line index, an integer in 1..1000, a three-decimal float in
0..100, then 3 to 9 tokens, each one of twenty word stems followed by a
number 0..50. This is the shape of the file the M14 profile used
(`awk_input.txt`); the M17 profile reused that file so counts stay
comparable, and this script rebuilds the same kind of input on a machine
that does not have it (the bytes differ, the shape and sizes do not).

Usage: gen_awk_input.py OUT [--lines 60000] [--seed 1]
"""
from __future__ import annotations
import argparse, random
from pathlib import Path

STEMS = ["alpha", "beta", "branch", "compiler", "delta", "epsilon", "eta", "gamma", "iota", "kappa",
         "lambda", "load", "loop", "memory", "mu", "register", "store", "theta", "value", "zeta"]


def lines(count: int, seed: int):
    rng = random.Random(seed)
    for i in range(count):
        toks = [f"{rng.choice(STEMS)}{rng.randint(0, 50)}" for _ in range(rng.randint(3, 9))]
        yield f"{i} {rng.randint(1, 1000)} {rng.uniform(0, 100):.3f} " + " ".join(toks)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--lines", type=int, default=60000)
    ap.add_argument("--seed", type=int, default=1)
    a = ap.parse_args()
    Path(a.out).write_text("\n".join(lines(a.lines, a.seed)) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
