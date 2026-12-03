import json,statistics as st,sys
def load(l):
    probe=None;res=None
    for line in open(f'out/{l}.out'):
        if line.startswith('PROBE '): probe=json.loads(line[6:])
        elif line.startswith('{'): res=json.loads(line)
    return probe,res
def stage(res,n): return [s['ms'] for s in res['stages'] if s['stage']==n][0]
for l in ['U1','U2','U3','P1','P2','P3','C1']:
    p,r=load(l); print(l,'total',r['elapsedMs'],'writing',stage(r,'writing'),'blocks',r['blocks'],r['octSha256'][:8])
cols=['read','tier','decode','prepare','write','io','stored','logical','prepared','points']
for l in ['P1','P2','P3']:
    p,r=load(l); n=len(p)
    S=[sum(b[i] for b in p) for i in range(10)]
    w=stage(r,'writing')
    print(l,'n',n,'sum ms read %.0f tier %.0f decode %.0f prepare %.0f write %.0f io %.0f  | sum blocks %.0f vs stage %.0f'%(S[0],S[1],S[2],S[3],S[4],S[5],S[0]+S[3]+S[4],w))
    rest=S[0]-S[1]-S[2]; wrt=S[4]-S[5]
    print('   split (a)tier %.0f (b)decode %.0f (c)prepare %.0f (d)write %.0f [of which io %.0f, writer cpu %.0f] (e)read-rest %.0f, stage-outside-timers %.0f'%(S[1],S[2],S[3],S[4],S[5],wrt,rest,w-(S[0]+S[3]+S[4])))
    print('   bytes stored %.1f MB logical %.1f MB prepared %.1f MB points %d'%(S[6]/1e6,S[7]/1e6,S[8]/1e6,S[9]))
p,_=load('P1')
def q(v):
    v=sorted(v);return 'median %d p90 %d max %d min %d'%(v[len(v)//2],v[int(len(v)*.9)],v[-1],v[0])
print('stored',q([b[6] for b in p])); print('prepared',q([b[8] for b in p])); print('logical',q([b[7] for b in p])); print('points',q([b[9] for b in p]))
print('zero stored blocks',sum(1 for b in p if b[6]==0))
json.dump([[b[6],b[8]] for b in p],open('sizes.json','w'))
# are sizes identical across runs
for l in ['P2','P3']:
    q2,_=load(l); print(l,'sizes equal',[[b[6],b[8]] for b in q2]==[[b[6],b[8]] for b in p])
