"""Aggregates out/R*_{N1,N2,N4,S}.out: median (min-max) per case. Run from this folder."""
import json,glob,statistics as st
g={}
for f in sorted(glob.glob("out/R*.out")):
    c=f.split("_")[-1][:-4]; d=json.load(open(f))
    ld=open(f[:-4]+".load").read().split()
    g.setdefault(c,[]).append(dict(f=f[4:-4],block=(d.get('blockStageMs') or [s['ms'] for s in d['stages'] if s['stage']=='writing'][0])/1e3,total=d['elapsedMs']/1e3,
      rss=d['peakRssBytes']/1e6,coord=(d.get('coordinatorMemoryBytes') or 0)/1e6,wasm=d['wasmMemorySampledBytes']/1e6,wk=(d.get('workerMemoryBytesMax') or 0)/1e6,
      applied=d.get('appliedResults'),load0=ld[3],load1=ld[-3]))
for c,l in g.items():
    print(c)
    for k in ('block','total','rss','coord','wasm','wk','applied'):
        v=[r[k] for r in l if r[k]]
        if not v: continue  # the single-call rows have no pool fields
        print("  %s median %.2f min %.2f max %.2f"%(k,st.median(v),min(v),max(v)))
    print("  per run block:",[(r['f'],round(r['block'],2),r['load0'],r['load1']) for r in l])
