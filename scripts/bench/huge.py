exec(open("seed.py").read().split("users=[")[0])
import sys
seed=json.load(open("seeded.json")); me=seed["users"][0]; N=int(sys.argv[1]); t0=time.time()
if "huge" not in seed:
    seed["huge"]=req("POST","/_matrix/client/v3/createRoom",{"name":"Huge","preset":"public_chat"},me[1])["room_id"]; json.dump(seed,open("seeded.json","w"))
huge=seed["huge"]; start=seed.get("huge_n",0)
def one(i):
    try:
        u,t=register(f"huge{i}"); req("PUT",f"/_matrix/client/v3/profile/{Q(u)}/displayname",{"displayname":f"{random.choice(WORDS).title()} Müller {i}"},t); req("POST",f"/_matrix/client/v3/join/{Q(huge)}",{},t)
    except Exception as e: print(i,str(e)[:200])
with cf.ThreadPoolExecutor(6) as ex: list(ex.map(one,range(start,start+N)))
seed["huge_n"]=start+N; json.dump(seed,open("seeded.json","w")); print(N,"in",round(time.time()-t0,1),"s")
