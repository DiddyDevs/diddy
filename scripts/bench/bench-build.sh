#!/bin/bash
# bench-build.sh <commit> <name>: measuring build of a commit as work/diddy-<name>
exec 9>/tmp/diddy-build.lock; flock 9
cd /home/claude/bench && git checkout -q -f --detach $1 && python3 /home/claude/tools/overlay.py . && . /home/claude/bench-env.sh && nice cargo build --release -p diddy --features test-control > /home/claude/bench-build.log 2>&1 && strip --strip-debug -o /home/claude/work/diddy-$2 /home/claude/target-bench/release/diddy && echo "built $2" >> /home/claude/bench-builds
