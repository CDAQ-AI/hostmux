#!/usr/bin/env bash
# Runs `cargo test …`, given as arguments, and fails if a program of it detaches a thread, or one
# that it starts. `make check` runs the tests through it. In glibc a detached thread can lose its
# stack to another one (src/threads.rs), about once in many thousands of runs, so that it is done
# at all is what is looked for. That needs glibc: elsewhere the tests run as they are.
set -euo pipefail

if [ "$(uname -s)" != Linux ] || ! getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
    exec "$@"
fi

here=$(cd "$(dirname "$0")" && pwd)
place=$(mktemp -d)
trap 'rm -rf "$place"' EXIT
compiler=${CC:-cc}
"$compiler" -shared -fPIC -O1 -Wall -Werror -o "$place/detach.so" "$here/detach.c"
"$compiler" -DPROGRAM -pthread -Wall -Werror -o "$place/detaches" "$here/detach.c"

export HOSTMUX_DETACHED=$place/told
# One that detaches is seen, or all that follows would show nothing.
"$place/detaches" || { echo "no-detach: the program that is to be caught does not run" >&2; exit 1; }
caught=0
{ LD_PRELOAD=$place/detach.so "$place/detaches" || caught=1; } >/dev/null 2>&1
if [ "$caught" = 0 ] || [ ! -s "$place/told" ]; then
    echo "no-detach: a program that detaches a thread was not caught" >&2
    exit 1
fi
rm "$place/told"

# Into the programs of the tests and what they start, and not into cargo and the compiler, which
# are none of ours.
target=$(rustc -vV | sed -n 's/^host: //p' | tr 'a-z-' 'A-Z_')
export "CARGO_TARGET_${target}_RUNNER=env LD_PRELOAD=$place/detach.so"
status=0
"$@" || status=$?
if [ -s "$place/told" ]; then
    echo "no-detach: a thread was detached:" >&2
    head -n 60 "$place/told" >&2
    exit 1
fi
exit "$status"
