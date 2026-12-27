"""look.py <name>: the thread panel in several states, pictures only"""
import sys; NAME=sys.argv[1]; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-calm","calm"]
src=open("/home/claude/work/bench.py").read(); cut="shutil.copytree(W+\"/p-seed\",PROFILE)"
exec(src.replace(cut,cut+'; _s=json.load(open(PROFILE+"/settings.json")); _s["reduce_motion"]=True; json.dump(_s,open(PROFILE+"/settings.json","w"))'))
def click(x,y,b=1): xdo("mousemove",x,y); time.sleep(.05); xdo("click",b)
def send(u,room,body): return api(u[1],"PUT",f"/_matrix/client/v3/rooms/{Q(room)}/send/m.room.message/t{time.time_ns()}",body)["event_id"]
cmd("open_room",room_id=B); time.sleep(2)
root=send(users[2],B,{"msgtype":"m.text","body":"a thread starts here"})
R=lambda k,j: send(users[k],B,{"msgtype":"m.text","body":f"reply {j} with some words in it so that the line has a length","m.relates_to":{"rel_type":"m.thread","event_id":root}})
for j in range(8): R(1+j%4,j)
time.sleep(1); click(945,35); time.sleep(1.2); click(1130,120); time.sleep(1.5); shot(f"l-{NAME}-1open")
click(1100,738); time.sleep(.5); xdo("type","--delay","40","hello @per"); time.sleep(1); shot(f"l-{NAME}-2at")
xdo("key","Escape"); time.sleep(.3); clear(); R(3,99); time.sleep(1.2); shot(f"l-{NAME}-3reply")
xdo("mousemove",1100,600); time.sleep(.8); shot(f"l-{NAME}-4hover"); click(1100,600,3); time.sleep(.8); shot(f"l-{NAME}-5menu"); xdo("key","Escape"); time.sleep(.5)
click(1100,738); time.sleep(.4); xdo("type","--delay","30","sent from the panel"); xdo("key","Return"); time.sleep(1.2); shot(f"l-{NAME}-6sent"); xdo("mousemove",1100,400); xdo("click","--repeat",10,"--delay",20,4); time.sleep(.8); shot(f"l-{NAME}-7scrolled")
stop(p)
