#!/usr/bin/env bash
# usage: run1.sh label srcdir [node flags...]   (one Belvedere run, outputs in out/)
T=${T4B_DIR}
BEL=${REPO_DIR}/data/datasets/belv_2009_digital-aerial_pcd_copc.laz
L=$1; D=$2; shift 2
W=${HOME}/.cache/t4b-work-$L; rm -rf $W
echo "start $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg)" > $T/out/$L.load
(cd $T/$D && timeout 900 node "$@" tools/convert_parity/time-bindings.mjs --input $BEL --work-dir $W > $T/out/$L.out 2> $T/out/$L.err)
echo "exit $? end $(date +%T) load $(cut -d' ' -f1-3 /proc/loadavg)" >> $T/out/$L.load
