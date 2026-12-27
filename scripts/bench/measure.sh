#!/bin/bash
# measure.sh <phase:binary …>: one after the other with nothing building; results in meas/<phase>-<binary>.txt
exec 9>/tmp/diddy-build.lock; flock 9; cd /home/claude/work; . ./lib.sh; mkdir -p /home/claude/meas
for x in "$@"; do ph=${x%%:*}; b=${x##*:}; o=/home/claude/meas/$ph-$b.txt
 case $ph in
  startup|rooms|interact|net) timeout 110 python3 bench.py $PWD/diddy-$b $PWD/p-m $ph;;
  roomsc) CALM=1 timeout 110 python3 bench.py $PWD/diddy-$b $PWD/p-m rooms;;
  calm|hugeb|more) timeout 110 python3 $ph.py $b;;
 esac > $o.new 2>&1; mv $o.new $o; pkill -x "diddy-$b"; echo "$(date +%T) $x" >> /home/claude/meas/log; done
