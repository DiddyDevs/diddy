import sys; NAME=sys.argv[1]; SHOTS=len(sys.argv)>2; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-more","more"]
exec(open("/home/claude/work/bench.py").read())
def click(x,y,b=1): xdo("mousemove",x,y); time.sleep(.05); xdo("click",b)
k=[0]
def step(label,act,settle=.8):
    r=measure(p,label,act,settle); k[0]+=1
    if SHOTS: shot(f"m{k[0]:02d}")
def esc(): xdo("key","Escape"); time.sleep(.5)
cmd("open_room",room_id=A); time.sleep(2)
step("elsewhere, no gifs, 3 s",others,.4)
step("quick switcher opens",lambda:xdo("key","ctrl+k")); step("quick switcher, 6 keys",lambda:xdo("type","--delay","60","room 1")); esc()
step("emoji picker opens",lambda:click(1179,742)); step("emoji picker, wheel",lambda:(xdo("mousemove",1100,560),xdo("click","--repeat",40,"--delay",16,5))); step("emoji search",lambda:xdo("type","--delay","60","smile")); esc()
step("member panel opens",lambda:click(979,35),1.2); step("member panel, wheel",lambda:(xdo("mousemove",1180,400),xdo("click","--repeat",60,"--delay",16,5))); step("someone changes the name",lambda:[api(users[j][1],"PUT",f"/_matrix/client/v3/profile/{Q(users[j][0])}/displayname",{"displayname":f"Person {j}"+" x"*(int(time.time())%2)}) for j in (3,4,5)],1.5); step("idle, member panel",lambda:time.sleep(3)); click(979,35); time.sleep(.6)
step("settings open",lambda:click(310,748),1.2); esc(); esc()
step("room list, wheel",lambda:(xdo("mousemove",200,400),xdo("click","--repeat",60,"--delay",16,5)))
cmd("open_room",room_id=B); time.sleep(1.5)
step("idle, room with 9 gif avatars",lambda:time.sleep(3))
def send():
    composer(); xdo("type","--delay","10","hello there"); xdo("key","Return")
step("send a message",send)
step("profile card opens",lambda:click(385,350)); esc()
step("inbox opens",lambda:click(945,35)); esc()
step("history, 200 wheel steps up",lambda:(xdo("mousemove",760,400),xdo("click","--repeat",200,"--delay",10,4)),1)
step("window resize",lambda:[xdo("windowsize",w,1280-12*j,800-6*j) or time.sleep(.03) for w in subprocess.run(["xdotool","search","--onlyvisible","--class","diddy"],env=env,capture_output=True,text=True).stdout.split() for j in list(range(20))+list(range(20,-1,-1))])
out("rss mb",mb=rss(p)); stop(p)
