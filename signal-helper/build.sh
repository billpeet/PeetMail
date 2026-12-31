#!/bin/sh
# sh build.sh linux|windows [test]: the program into out/, in a container (podman or docker).
# Everything slow to make again is kept in $CACHE.
set -e
os=${1:?linux or windows}
cd "$(dirname "$0")"
cache=${CACHE:-$HOME/.cache/peetmail-signal}
mkdir -p "$cache" out
engine=$(command -v podman || command -v docker)
"$engine" build -q -t localhost/peetmail-signal-build - < Containerfile
exec "$engine" run --rm --security-opt label=disable -v "$PWD:/src" -v "$cache:/cache" -w /src \
  -e JOBS="${JOBS:-${YARD_CORES:-4}}" localhost/peetmail-signal-build sh inside.sh "$@"
