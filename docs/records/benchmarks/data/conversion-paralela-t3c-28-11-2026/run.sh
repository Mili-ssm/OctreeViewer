#!/usr/bin/env bash
# usage: run.sh label pkgdir   (one Belvedere run with that pkg)
R=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree-fase-a
BEL=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree_viewer_v3/data/datasets/belv_2009_digital-aerial_pcd_copc.laz
cd $R; rm -rf target/convert_parity/pkg target/t3work; cp -r $2 target/convert_parity/pkg
echo "load $(cut -d' ' -f1 /proc/loadavg)" > target/t3c/$1.load
timeout 900 node tools/convert_parity/time-bindings.mjs --input $BEL --work-dir target/t3work > target/t3c/$1.json 2> target/t3c/$1.err
echo "exit $?" >> target/t3c/$1.load
