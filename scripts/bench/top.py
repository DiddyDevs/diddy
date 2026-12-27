import sys,re,collections
inc=collections.Counter(); self_=collections.Counter(); tot=0; thr=collections.Counter()
for l in open(sys.argv[1]):
    s,n=l.rsplit(" ",1); n=int(n); fr=[re.sub(r"<[^<>]*>|::h[0-9a-f]{16}|\{\{closure\}\}","",re.sub(r"<[^<>]*>","",re.sub(r"<[^<>]*>","",x))) for x in s.split(";")]
    thr[fr[0]]+=n; tot+=n; self_[fr[-1]]+=n
    if len(sys.argv)>3 and sys.argv[3] not in fr[0]: continue
    for f in set(fr): inc[f]+=n
print(tot,thr.most_common(8)); k=int(sys.argv[2])
print("-- inclusive"); [print(f"{100*n/tot:5.1f} {f[:130]}") for f,n in inc.most_common(k)]
print("-- self"); [print(f"{100*n/tot:5.1f} {f[:130]}") for f,n in self_.most_common(k//2)]
