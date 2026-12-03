#!/usr/bin/env bash
# Chromium rounds: order rotated each round over N = 1, 2, 4; waits (max 600 s) for 1-min load < 1.5 before each run.
T=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree-fase-a/docs/records/benchmarks/data/conversion-paralela-t4b-03-12-2026
mkdir -p $T/out2
cases=(1 2 4)
for r in 1 2 3; do
  for k in 0 1 2; do
    n=${cases[$(( (k + r - 1) % 3 ))]}
    for i in $(seq 300); do awk '{exit !($1<1.5)}' /proc/loadavg && break; sleep 2; done
    timeout 1500 python3 $T/step2.py C${r}_N$n $n $T/out2 > $T/out2/C${r}_N$n.log 2>&1
  done
done
echo done > $T/out2/DONE
