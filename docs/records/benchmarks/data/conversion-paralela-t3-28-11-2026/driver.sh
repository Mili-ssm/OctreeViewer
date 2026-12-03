#!/usr/bin/env bash
B=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree-fase-a
A=/home/mili/.cache/t3a
D=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree_viewer_v3/data/datasets/sensoforest
BEL=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree_viewer_v3/data/datasets/belv_2009_digital-aerial_pcd_copc.laz
IN_B=/home/mili/Documentos/Mili-ssm.github.io/Private/Rust/octree_viewer_v3/data/datasets
run() { # label root input
  rm -rf $2/target/t3work; echo "load $(cut -d' ' -f1 /proc/loadavg)" > /tmp/claude-1000/-home-mili-Documentos-Mili-ssm-github-io-Private-Rust-octree-viewer-v3/1d775c4c-f7f0-421e-b18f-6d1c5ab4c58f/scratchpad/raw/$1.load
  (cd $2 && timeout 3000 node tools/convert_parity/time-bindings.mjs --input $3 --work-dir $2/target/t3work > /tmp/claude-1000/-home-mili-Documentos-Mili-ssm-github-io-Private-Rust-octree-viewer-v3/1d775c4c-f7f0-421e-b18f-6d1c5ab4c58f/scratchpad/raw/$1.json 2> /tmp/claude-1000/-home-mili-Documentos-Mili-ssm-github-io-Private-Rust-octree-viewer-v3/1d775c4c-f7f0-421e-b18f-6d1c5ab4c58f/scratchpad/raw/$1.err); echo "exit $?" >> /tmp/claude-1000/-home-mili-Documentos-Mili-ssm-github-io-Private-Rust-octree-viewer-v3/1d775c4c-f7f0-421e-b18f-6d1c5ab4c58f/scratchpad/raw/$1.load
}
for r in 1 2 3 4; do run A$r $A $BEL; run B$r $B $BEL; done
echo done > /tmp/claude-1000/-home-mili-Documentos-Mili-ssm-github-io-Private-Rust-octree-viewer-v3/1d775c4c-f7f0-421e-b18f-6d1c5ab4c58f/scratchpad/raw/belv.done
