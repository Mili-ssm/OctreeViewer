"""Aggregates out2/C*.json: stage times and PSS (renderer / total) overall and inside the writing stage (click ~ t=1.0 s on the sampler clock)."""
import json,glob,statistics as st
rows={}
for f in sorted(glob.glob("out2/C*.json")):
    d=json.load(open(f)); s=d['samples']
    w=[x for x in d['stages'] if x['stage']=='writing'][0]
    a,b=1.0+w['startMs']/1e3,1.0+(w['startMs']+w['ms'])/1e3
    inw=[x for x in s if a<=x['t']<=b]
    pre=[x for x in s if a-5<=x['t']<a]
    r=dict(n=d['blockWorkers'],write=w['ms']/1e3,total=d['totalMs']/1e3,
      rpeak=max(x.get('renderer',0) for x in s)/1e6,tpeak=max(x['total'] for x in s)/1e6,
      rw=max(x.get('renderer',0) for x in inw)/1e6,tw=max(x['total'] for x in inw)/1e6,
      rpre=st.mean(x.get('renderer',0) for x in pre)/1e6,
      load0=d['load_start'][0],load1=d['load_end'][0])
    rows.setdefault(r['n'],[]).append((d['label'],r)); print(d['label'],{k:(round(v,1) if isinstance(v,float) else v) for k,v in r.items()})
print()
for n,l in sorted(rows.items()):
    for k in ('write','total','rpeak','tpeak','rw','tw','rpre'):
        v=[r[k] for _,r in l]; print(n,k,"median %.1f min %.1f max %.1f"%(st.median(v),min(v),max(v)))
