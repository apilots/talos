#!/bin/sh
set -eu
python3 "$(dirname "$0")/generate_routes.py" --check
cd "${SWIFT_TEST_ROOT:-$(dirname "$0")/..}"
clt=/Library/Developer/CommandLineTools
f="$clt/Library/Developer/Frameworks"
if [ "$(uname -s)" = Darwin ] && [ "${DEVELOPER_DIR:-$(xcode-select -p)}" = "$clt" ] && [ -d "$f/Testing.framework" ]; then
    exec swift test -Xlinker -rpath -Xlinker "$f/../usr/lib" -Xswiftc -F -Xswiftc "$f" \
        -Xlinker -rpath -Xlinker "$f" -Xlinker -F"$f" "$@"
fi
exec swift test "$@"
