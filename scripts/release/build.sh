#!/usr/bin/env bash
# Builds what a release has into target/dist: the static program, install.sh, and SHA256SUMS,
# which the project's owner signs. `make release` calls it with the features, and so does the
# release workflow. It signs nothing and sends nothing.
set -euo pipefail

features=${1:?the features of a released build}
target=x86_64-unknown-linux-musl
dist=target/dist

stop() {
    echo "release: $*" >&2
    exit 1
}

[ "$(uname -s) $(uname -m)" = "Linux x86_64" ] || stop "it is built on Linux on x86_64."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
libraries=$(rustc "+$channel" --print sysroot)/lib/rustlib/$target
[ -d "$libraries" ] ||
    stop "Rust's libraries for $target are missing. \`rustup target add $target --toolchain $channel\` adds them."

# Where it is built must not be in the program, so that two builds of one commit are the same.
here=$(pwd -P)
home=${CARGO_HOME:-$HOME/.cargo}
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$here=/hostmux"$'\x1f'"--remap-path-prefix=$home=/cargo"
# The C and assembly of `ring` need no C library, so the system's compiler will do. What Ubuntu's
# turns on by itself calls functions that only glibc has.
export CC_x86_64_unknown_linux_musl=${CC:-gcc}
export CFLAGS_x86_64_unknown_linux_musl="-U_FORTIFY_SOURCE -ffile-prefix-map=$here=/hostmux"
export CARGO_INCREMENTAL=0

cargo "+$channel" build --release --locked --target "$target" --target-dir target/dist-build \
    --no-default-features --features "$features"

program=hostmux-$version-$target
built=target/dist-build/$target/release/hostmux
# It must run on every Linux, so it may ask for no loader and no library.
headers=$(readelf --program-headers --dynamic --wide "$built") ||
    stop "readelf cannot read the program, so whether it is static cannot be told."
grep -q LOAD <<<"$headers" ||
    stop "readelf shows nothing of the program, so whether it is static cannot be told."
if grep -E 'INTERP|NEEDED' <<<"$headers"; then
    stop "the program is not static."
fi
[ "$("$built" --version)" = "hostmux $version" ] || stop "the program does not say that it is $version."

rm -rf "$dist"
mkdir -p "$dist"
install -m 755 "$built" "$dist/$program"
install -m 644 install.sh "$dist/install.sh"
(
    cd "$dist"
    # What it is a list of, and of which version, is signed too.
    printf '# hostmux release 1\n# version %s\n' "$version" >SHA256SUMS
    sha256sum "$program" install.sh >>SHA256SUMS
)
echo "Built with the features $features:"
cat "$dist/SHA256SUMS"
