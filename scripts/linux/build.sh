#!/bin/sh
# Builds the static x86_64 Linux receiver. On a Mac this needs cargo-zigbuild and Zig.
set -eu
cd "$(dirname "$0")/../../native/linux"
target=x86_64-unknown-linux-musl
if [ "$(uname -s)" = Linux ]; then build=build; else build=zigbuild; fi
# The option overrides a custom target directory, so the path below is right.
cargo "$build" --target-dir target --release --locked --target "$target" "$@"
echo "native/linux/target/$target/release/extend-receiver"
