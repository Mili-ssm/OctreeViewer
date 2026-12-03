#!/usr/bin/env bash
T=${T4B_DIR}
for i in 1 2 3; do
  $T/run1.sh U$i src0
  $T/run1.sh P$i src
done
mkdir -p $T/out/prof
$T/run1.sh C1 src0 --cpu-prof --cpu-prof-dir=$T/out/prof
echo done > $T/out/DONE
