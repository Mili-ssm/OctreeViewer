#!/usr/bin/env bash
# usage: run1.sh label kind [N]   kind = pool (run-pool.mjs, N workers) | single (time-bindings.mjs, convert())
# Waits (max 600 s, gate.sh) for the 1-min load < 1.5, logs the load at start and end. Outputs in $OUT.
REPO=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree-fase-a
OUT=$REPO/docs/records/benchmarks/data/conversion-paralela-t4b-03-12-2026/out
BEL=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree_viewer_v3/data/datasets/belv_2009_digital-aerial_pcd_copc.laz
L=$1; K=$2; N=$3
G=$REPO/docs/records/benchmarks/data/conversion-paralela-t4b-03-12-2026/gate.sh
for i in $(seq 300); do awk '{exit !($1<1.5)}' /proc/loadavg && break; sleep 2; done
echo "start $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg)" > $OUT/$L.load
cd $REPO
if [ "$K" = pool ]; then
  timeout 1200 node ${NODE_HOOK:+--import $NODE_HOOK} tools/convert_parity/run-pool.mjs --input $BEL --block-workers $N --spool-budget-bytes 2147483648 > $OUT/$L.out 2> $OUT/$L.err
else
  W=$HOME/.cache/t4b-work-$L; rm -rf $W
  timeout 1200 node tools/convert_parity/time-bindings.mjs --input $BEL --work-dir $W --spool-budget-bytes 2147483648 > $OUT/$L.out 2> $OUT/$L.err
fi
echo "exit $? end $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg)" >> $OUT/$L.load
