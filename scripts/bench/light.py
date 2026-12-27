import sys; sys.argv=["bench.py","/home/claude/work/diddy-store-keys","/home/claude/work/p-light","none"]
exec(open("/home/claude/work/bench.py").read().split("p=start(); wait_rooms")[0].replace('"warn,diddy::opening=debug"','"info"'))
p=start(); wait_rooms(len(rooms)-5); time.sleep(26); print([l[-90:] for l in open(LOG).read().splitlines() if "fewer rounds" in l]); stop(p)
