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
# It may be more than one word, as `ccache gcc` is.
read -ra compiler <<<"${CC:-cc}"
"${compiler[@]}" -shared -fPIC -O1 -Wall -Werror -o "$place/detach.so" "$here/detach.c" -ldl
"${compiler[@]}" -DPROGRAM -pthread -Wall -Werror -o "$place/detaches" "$here/detach.c"

export HOSTMUX_DETACHED=$place/told
# One that detaches is seen, or all that follows would show nothing.
LD_PRELOAD=$place/detach.so "$place/detaches"
if [ ! -s "$place/told" ]; then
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
    echo "no-detach: a thread was detached. src/threads.rs says why none may be:" >&2
    head -n 60 "$place/told" >&2
    if [ "$status" != 0 ]; then
        echo "no-detach: the tests failed too, which can be why: one that fails drops its handles" >&2
        exit "$status"
    fi
    exit 1
fi
exit "$status"
