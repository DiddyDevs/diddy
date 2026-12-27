"""hugeb.py <name> [shots]: a room with 3,000 members"""
import sys; NAME=sys.argv[1]; SHOTS=len(sys.argv)>2; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-calm","huge"]
src=open("/home/claude/work/bench.py").read(); cut="shutil.copytree(W+\"/p-seed\",PROFILE)"
exec(src.replace(cut,cut+'; _s=json.load(open(PROFILE+"/settings.json")); _s["reduce_motion"]=True; json.dump(_s,open(PROFILE+"/settings.json","w"))'))
H=seed["huge"]
def click(x,y,b=1): xdo("mousemove",x,y); time.sleep(.05); xdo("click",b)
k=[0]
def step(label,act,settle=.8):
    r=measure(p,label,act,settle); k[0]+=1
    if SHOTS: shot(f"h{k[0]:02d}")
cmd("open_room",room_id=H); time.sleep(4)
composer(); step("type @ and 9 letters",lambda:xdo("type","--delay","80","@müller 12"),1.2); clear()
click(979,35); time.sleep(3); click(979,35); time.sleep(1)
step("member panel opens again",lambda:click(979,35),2)
u=users[5]
def joinleave():
    for i in range(6): api(u[1],"POST",f"/_matrix/client/v3/{'join/'+Q(H) if i%2==0 else 'rooms/'+Q(H)+'/leave'}",{}); time.sleep(.5)
step("6 joins and leaves, panel open",joinleave,1.5)
stop(p)
