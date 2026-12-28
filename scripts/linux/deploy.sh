#!/bin/sh
# Builds the receiver and installs or upgrades it over ssh, for that account.
# EXTEND_LINUX_HOST (default steamdeck) names the ssh host. Pairings are kept.
set -eu
cd "$(dirname "$0")/../.."
host=${EXTEND_LINUX_HOST:-steamdeck}
scripts/linux/build.sh
# Not /tmp, which some systems mount without permission to run programs.
remote=$(ssh "$host" 'mkdir -p ~/.cache && mktemp -d ~/.cache/extend-receiver.XXXXXX')
trap 'ssh "$host" "rm -rf \"$remote\""' EXIT
scp -q native/linux/target/x86_64-unknown-linux-musl/release/extend-receiver "$host:$remote/"
ssh "$host" "\"$remote/extend-receiver\" install"
