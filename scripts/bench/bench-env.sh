. /home/claude/env.sh
export CARGO_TARGET_DIR=/home/claude/target-bench
export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
export RUSTFLAGS="-C force-frame-pointers=yes -C link-arg=-fuse-ld=mold"
