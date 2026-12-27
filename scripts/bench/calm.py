"""calm.py <name> [shots]: what a window without moving pictures does."""
import sys; NAME=sys.argv[1]; SHOTS=len(sys.argv)>2; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-calm","calm"]
src=open("/home/claude/work/bench.py").read(); cut="shutil.copytree(W+\"/p-seed\",PROFILE)"; assert cut in src
exec(src.replace(cut,cut+'; _s=json.load(open(PROFILE+"/settings.json")); _s["reduce_motion"]=True; json.dump(_s,open(PROFILE+"/settings.json","w"))'))
def click(x,y,b=1): xdo("mousemove",x,y); time.sleep(.05); xdo("click",b)
k=[0]
def step(label,act,settle=.8):
    r=measure(p,label,act,settle,polls=True); k[0]+=1
    if SHOTS: shot(f"c{k[0]:02d}")
def esc(): xdo("key","Escape"); time.sleep(.5)
def send(u,room,body): return api(u[1],"PUT",f"/_matrix/client/v3/rooms/{Q(room)}/send/m.room.message/t{time.time_ns()}",body)["event_id"]
def presence(n):
    for i in range(n): u=users[1+i%12]; api(u[1],"PUT",f"/_matrix/client/v3/presence/{Q(u[0])}/status",{"presence":"online" if i//12%2 else "unavailable","status_msg":f"s{i}"}); time.sleep(.08)
def receipts():
    ev=send(users[1],B,{"msgtype":"m.text","body":"read this"}); time.sleep(.3)
    for u in users[1:13]: api(u[1],"POST",f"/_matrix/client/v3/rooms/{Q(B)}/receipt/m.read/{Q(ev)}",{}); time.sleep(.08)
cmd("open_room",room_id=B); time.sleep(2)
step("idle 2 s",lambda:time.sleep(2),.2)
step("messages elsewhere, 3 s",others,.4)
step("12 read receipts",receipts)
composer(); step("type 61 keys",typing); clear()
root=send(users[2],B,{"msgtype":"m.text","body":"a thread starts here"})
for j in range(14): send(users[1+j%12],B,{"msgtype":"m.text","body":text_() if False else f"reply {j} with some words in it so that the line has a length","m.relates_to":{"rel_type":"m.thread","event_id":root}})
time.sleep(1); click(945,35); time.sleep(1.2); click(1130,120); time.sleep(1.5)
if SHOTS: shot("c-thread")
click(1100,738); time.sleep(.5); step("type 61 keys in a thread",typing); clear(); 
cmd("open_room",room_id=A); time.sleep(1.5); click(979,35); time.sleep(1.5)
step("48 presences, big member panel",lambda:presence(48))
composer(); step("type @ and 8 letters",lambda:xdo("type","--delay","60","@person 1")); clear()
stop(p)
