import sys,re,collections
def norm(x):
    p=None
    while p!=x: p=x; x=re.sub(r"<[^<>]*>","",x)
    return re.sub(r"::h[0-9a-f]{16}","",x)
stacks=[]; 
for l in open(sys.argv[1]):
    s,n=l.rsplit(" ",1); fr=s.split(";")
    if "diddy-"in fr[0] and fr[0] not in("diddy-core","diddy-media"): stacks.append(([norm(f) for f in fr],int(n)))
tot=sum(n for _,n in stacks); print("ui samples",tot)
inc=collections.Counter(); own=collections.Counter()
for fr,n in stacks:
    own[fr[-1]]+=n
    for f in set(fr): inc[f]+=n
pat=re.compile(sys.argv[3] if len(sys.argv)>3 else "diddy|gpui|taffy|cosmic|wgpu|naga")
raw=collections.Counter()
for l in open(sys.argv[1]):
    s,n=l.rsplit(" ",1); fr=s.split(";")
    if fr[0] in("diddy-core","diddy-media"): continue
    for f in set(re.sub(r"::h[0-9a-f]{16}","",x) for x in fr): raw[f]+=int(n)
for f,n in raw.most_common(400):
    if pat.search(f): print(f"{100*n/tot:5.1f} {f[:190]}"); 
    if n<tot*float(sys.argv[2])/100: break
print("-- own"); [print(f"{100*n/tot:5.1f} {f[:120]}") for f,n in own.most_common(25)]
