#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
python3 scripts/check_architecture.py
python3 scripts/check_localization.py
export SWIFT_TEST_ROOT="$PWD"
exec ../../sdk/swift/scripts/test.sh "$@"
