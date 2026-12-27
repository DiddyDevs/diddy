#!/bin/bash
# rep.sh <n> <phase:binary …>: measures them n times in turn; results meas/rep/<phase>-<binary>-<i>.txt
n=$1; shift; mkdir -p /home/claude/meas/rep; s=$(date +%H%M)
for i in $(seq $n); do for x in "$@"; do /home/claude/tools/measure.sh $x; mv /home/claude/meas/${x%%:*}-${x##*:}.txt /home/claude/meas/rep/${x%%:*}-${x##*:}-$s$i.txt; done; done; echo "rep done $*" >> /home/claude/meas/log
