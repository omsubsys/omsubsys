#!/bin/sh
# The X11 window against a real X server: Xvfb and openbox in a container.
# Needs Docker, Blood 0.0.23 (see scripts/blood-env) and clang.
#
#   sh src/linwindow/tests/run.sh               all tests
#   sh src/linwindow/tests/run.sh Clipboard     the tests matching a name
set -eu
tests=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$tests/../../.." && pwd)
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
cd "$repo"
. scripts/blood-env
export BLOOD_CC="$repo/scripts/linux-cc"
(cd src && "$BLOOD" build linwindow.probe.main --release -o "$out/probe")
docker build -q -t oms-66-linwindow - < "$tests/Dockerfile" >/dev/null
filter=""
[ $# -eq 0 ] || filter="-k $1"
docker run --rm --network none --name "oms-66-test-$$" --shm-size 256m \
    -v "$out/probe:/t/probe:ro" -v "$tests/test_linwindow.py:/t/test_linwindow.py:ro" \
    oms-66-linwindow python3 -u /t/test_linwindow.py -v $filter
