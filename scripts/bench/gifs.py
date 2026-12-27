import json,subprocess,urllib.request,urllib.parse
exec(open("seed.py").read().split("users=[")[0]) if False else None
seed=json.load(open("seeded.json")); HS="http://127.0.0.1:8108"; Q=urllib.parse.quote
def req(m,p,b,t,c="application/json"):
    r=urllib.request.Request(HS+p,b if isinstance(b,bytes) else json.dumps(b).encode(),{"Authorization":"Bearer "+t,"Content-Type":c},method=m); return json.load(urllib.request.urlopen(r,timeout=20))
for i,delay in zip(range(4,13),(3,4,8,9,10,11,12,5,7)):
    f=f"/tmp/av{i}.gif"
    subprocess.run(["convert","-size","128x128","-delay",str(delay)]+[x for k in range(16) for x in ("(",f"xc:hsl({(k*22+i*40)%360},70%,50%)","-fill","white","-draw",f"circle {20+k*6},64 {30+k*6},64",")")]+["-loop","0",f],check=True)
    u,t=seed["users"][i][:2]; m=req("POST","/_matrix/media/v3/upload?filename=f",open(f,"rb").read(),t,"image/gif")["content_uri"]
    req("PUT",f"/_matrix/client/v3/profile/{Q(u)}/avatar_url",{"avatar_url":m},t)
