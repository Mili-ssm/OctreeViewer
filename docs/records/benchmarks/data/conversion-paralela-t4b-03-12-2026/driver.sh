#!/usr/bin/env bash
# 5 rounds, order rotated each round over {N=1, N=2, N=4, single-call}.
T=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree-fase-a/docs/records/benchmarks/data/conversion-paralela-t4b-03-12-2026
cases=(p1 p2 p4 s)
for r in 1 2 3 4 5; do
  for k in 0 1 2 3; do
    c=${cases[$(( (k + r - 1) % 4 ))]}
    case $c in
      p1) $T/run1.sh R${r}_N1 pool 1;; p2) $T/run1.sh R${r}_N2 pool 2;;
      p4) $T/run1.sh R${r}_N4 pool 4;; s) $T/run1.sh R${r}_S single;;
    esac
  done
done
# worker-memory-per-job probe (separate runs, hook only records memoryBytes per result)
export NODE_HOOK=$T/hook.mjs
for n in 2 4; do HOOK_OUT=$T/out/H_N$n.jsonl $T/run1.sh H_N$n pool $n; done
echo done > $T/out/DONE
