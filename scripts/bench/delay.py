"""Delays every byte between the app (8108) and the homeserver (8110) by half a round trip each way. /tmp/rtt holds the milliseconds."""
import asyncio,re,time
LOGF=open("/tmp/proxy.log","a",buffering=1)
IDS={}
def note(c,t): LOGF.write(f"{time.time():.3f} {IDS.setdefault(id(c),len(IDS))} {t}\n")
def rtt():
    try: return float(open("/tmp/rtt").read())/2000
    except Exception: return 0
async def pipe(r,w,up=False):
    q=asyncio.Queue(); loop=asyncio.get_running_loop()
    async def out():
        while True:
            at,d=await q.get()
            if (s:=at-loop.time())>0: await asyncio.sleep(s)
            if d is None:
                try: w.write_eof()
                except Exception: pass
                return
            w.write(d); await w.drain()
    t=asyncio.create_task(out())
    try:
        while d:=await r.read(65536):
            q.put_nowait((loop.time()+rtt(),d))
            if up:
                for m in re.finditer(rb"(GET|POST|PUT|DELETE) (/\S+) HTTP/1.1",d): note(r,"> "+m[1].decode()+" "+m[2].decode()[:260])
            else:
                for m in re.finditer(rb"HTTP/1.1 (\d\d\d) ",d[:40]): note(w,"< "+m[1].decode())
    except Exception: pass
    q.put_nowait((loop.time()+rtt(),None))
    try: await t
    except Exception: pass
async def conn(r,w):
    try: r2,w2=await asyncio.open_connection("127.0.0.1",8110)
    except OSError: w.close(); return
    await asyncio.gather(pipe(r,w2,True),pipe(r2,w)); w.close(); w2.close()
async def main():
    async with await asyncio.start_server(conn,"127.0.0.1",8108) as s: await s.serve_forever()
asyncio.run(main())
