cd /home/claude/work; pgrep -x tuwunel >/dev/null || (TUWUNEL_CONFIG=$PWD/hs.toml setsid /home/claude/hs/usr/bin/tuwunel -c $PWD/hs.toml > hs.log 2>&1 &)
pgrep -f "delay.py" >/dev/null || (setsid python3 delay.py > delay.log 2>&1 &)
for i in $(seq 60); do curl -s -m 2 http://127.0.0.1:8108/_matrix/client/versions >/dev/null && break; sleep .3; done
