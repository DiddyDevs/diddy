"""prof.py <binary> <what>: folded stacks of one action"""
import sys; NAME,WHAT=sys.argv[1:3]; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-prof","x"]
src=open("/home/claude/work/bench.py").read(); cut="shutil.copytree(W+\"/p-seed\",PROFILE)"
exec(src.replace(cut,cut+'; _s=json.load(open(PROFILE+"/settings.json")); _s["reduce_motion"]=True; json.dump(_s,open(PROFILE+"/settings.json","w"))'))
def click(x,y,b=1): xdo("mousemove",x,y); time.sleep(.05); xdo("click",b)
cmd("open_room",room_id=B); time.sleep(2)
if WHAT=="emoji-wheel":
    click(1179,742); time.sleep(1); cmd("profile")
    for _ in range(4):
        for b in (5,4): xdo("click","--repeat",60,"--delay",16,b)
elif WHAT=="emoji-open":
    cmd("profile")
    for _ in range(12): click(1179,742); time.sleep(.35); xdo("key","Escape"); time.sleep(.25)
elif WHAT=="scroll":
    cmd("profile"); [wheel() for _ in range(3)]
elif WHAT=="hover":
    cmd("profile"); [hover() for _ in range(5)]
elif WHAT=="rooms":
    rooms_phase(); cmd("profile"); rooms_phase()
f=cmd("frames"); print(f["draw"]); cmd("profile",path="/tmp/prof.folded"); stop(p)
