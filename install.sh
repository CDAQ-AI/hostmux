#!/bin/sh
# Installs hostmux from its releases page, or hands over to `hostmux upgrade` if one is there.
#
# It checks the project's signature before it runs or installs anything, and has no option that
# takes an unsigned file. It never calls sudo: run it as root. If it stops, nothing is left.
#
#   sudo sh install.sh                      installs the newest release
#   sudo sh install.sh --version 1.2.3      installs that one
#
# Everything is in a function that the last line calls, and a part of that line is no command. So
# half a download does nothing.

set -eu

hostmux_install() {
    # The public keys of the project's releases, every one of packaging/release-keys.pem. There is
    # none yet, and until there is one this script refuses. docs/releasing.md says more.
    keys=''

    site='https://github.com/CDAQ-AI/hostmux/releases'
    place='/usr/local/bin/hostmux'
    target='x86_64-unknown-linux-musl'

    say() { printf '%s\n' "$*"; }
    stop() {
        printf 'install.sh: %s\n' "$*" >&2
        exit 1
    }

    # Every letter is a byte, whatever the system's language is.
    export LC_ALL=C
    # `hostmux upgrade` reads versions and lists by the same rules. A test compares the two.
    is_version() {
        number='(0|[1-9][0-9]{0,5})'
        printf '%s\n' "$1" | grep -q -x -E "$number\.$number\.$number(-pre\.$number)?"
    }

    version=''
    case "$#:${1-}" in
        0:) ;;
        2:--version) version=$2 ;;
        *)
            say 'usage: sh install.sh [--version <version>]' >&2
            exit 2
            ;;
    esac
    base="$site/latest/download"
    if [ "$#" = 2 ]; then
        case "$version" in
            *[!0-9a-z.-]*) stop 'a version is written like 1.2.3' ;;
        esac
        is_version "$version" || stop 'a version is written like 1.2.3'
        base="$site/download/v$version"
    fi

    [ -n "$keys" ] || stop 'this copy has no key to check a release with, because the project has not made its first release yet. Nothing was fetched.'
    [ "$(uname -s) $(uname -m)" = 'Linux x86_64' ] ||
        stop "there is a release for Linux on x86_64 only, and this is $(uname -s) on $(uname -m)."
    for tool in curl openssl sha256sum install mktemp sync; do
        command -v "$tool" >/dev/null 2>&1 || stop "it needs $tool, which is not here. Nothing was changed."
    done
    [ "$(id -u)" = 0 ] ||
        stop "it writes $place, which needs root. Read this script, and run it with sudo."

    umask 077
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    trap 'exit 1' HUP INT TERM

    fetch() {
        curl --disable --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --silent --show-error \
            --location --max-redirs 4 --connect-timeout 20 --max-time "$3" --max-filesize "$4" \
            --output "$work/$2" "$1/$2" ||
            stop "$2 could not be fetched from $1. Nothing was changed."
    }

    fetch "$base" SHA256SUMS 60 65536
    fetch "$base" SHA256SUMS.sig 60 65536
    # `openssl` takes one key at a time. Any of them will do, and each has to be one: a bad paste
    # makes them all useless, as in `hostmux upgrade`. Text outside a block is a comment.
    printf '%s\n' "$keys" >"$work/keys"
    is_signed=no
    has_one=no
    begins='MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE'
    unusable='a key in this script cannot be used, so nothing can be checked. Nothing was changed.'
    while IFS= read -r line; do
        case "$line" in
            -----*) ;;
            *) continue ;;
        esac
        IFS= read -r first || stop "$unusable"
        IFS= read -r second || stop "$unusable"
        IFS= read -r end || stop "$unusable"
        [ "$line$end" = '-----BEGIN PUBLIC KEY----------END PUBLIC KEY-----' ] || stop "$unusable"
        # How each P-256 key begins, and its length.
        printf '%s\n' "$first" | grep -q -x -E "${begins}[0-9A-Za-z+/]{28}" || stop "$unusable"
        printf '%s\n' "$second" | grep -q -x -E '[0-9A-Za-z+/]{57}[AQgw]==' || stop "$unusable"
        printf '%s\n' "$line" "$first" "$second" "$end" >"$work/key.pem"
        openssl pkey -pubin -in "$work/key.pem" -noout </dev/null >/dev/null 2>&1 ||
            stop "$unusable"
        has_one=yes
        if openssl dgst -sha256 -verify "$work/key.pem" -signature "$work/SHA256SUMS.sig" \
            "$work/SHA256SUMS" </dev/null >/dev/null 2>&1; then
            is_signed=yes
        fi
    done <"$work/keys"
    [ "$has_one" = yes ] || stop "$unusable"
    [ "$is_signed" = yes ] ||
        stop "the release's list is not signed with a key of the project's, so nothing of it is used. A login page of this network or a proxy can be why. Nothing was changed."

    # The first two lines say what was signed and for which version, so nothing else that has the
    # same signature can be passed off as this release.
    sed -n 1p "$work/SHA256SUMS" | grep -q -x '# hostmux release 1' ||
        stop 'the signed list is not one that this script knows. Fetch the script of that release.'
    signed=$(sed -n '2s/^# version \([0-9][0-9a-z.-]*\)$/\1/p' "$work/SHA256SUMS")
    is_version "$signed" || stop 'the signed list names no version. Nothing was changed.'
    # Every other line is a checksum and a name.
    sum='[0-9a-f]{64}'
    if sed 1,2d "$work/SHA256SUMS" | grep -q -v -x -E "$sum  [0-9A-Za-z._-]+"; then
        stop 'a line of the signed list cannot be understood. Nothing was changed.'
    fi
    [ -z "$version" ] || [ "$version" = "$signed" ] ||
        stop "what was fetched as $version is signed as $signed. Nothing was changed."

    name="hostmux-$signed-$target"
    exact=$(printf '%s\n' "$name" | sed 's/[.]/\\./g')
    grep -x -E "$sum  $exact" "$work/SHA256SUMS" >"$work/line" || :
    [ "$(grep -c . "$work/line")" = 1 ] ||
        stop "the signed list does not name $name once. Nothing was changed."
    # By the version that was signed: another release may have become the newest meanwhile.
    fetch "$site/download/v$signed" "$name" 900 67108864
    (cd "$work" && sha256sum -c line >/dev/null 2>&1) ||
        stop "$name is not the file that was signed. Nothing was changed."

    # From here on the file is the project's.
    if [ -e "$place" ] || [ -L "$place" ]; then
        # Which file it is, before it is asked what it is: the checked one compares it again.
        over=$(sha256sum <"$place" 2>/dev/null | sed -n 's/^\([0-9a-f]\{64\}\) .*$/\1/p') || over=''
        from=$("$place" --version 2>/dev/null | sed -n 's/^hostmux \([0-9][0-9a-z.-]*\)$/\1/p') || from=''
        [ -n "$from" ] || stop "there is something at $place that does not say which hostmux it is. Nothing was changed."
        say "hostmux $from is at $place already. The checked hostmux $signed goes on from here."
        # An older version takes the place only if it was asked for by its number.
        set -- upgrade --take-over "$from"
        [ -z "$over" ] || set -- "$@" --over "$over"
        [ -z "$version" ] || set -- "$@" --exactly
        chmod 700 "$work/$name"
        "$work/$name" --version </dev/null >/dev/null 2>&1 ||
            stop "the checked hostmux cannot be run from $work, for example because /tmp is mounted with noexec. Nothing was changed. Run this again with a directory of root's: sudo env TMPDIR=/root sh install.sh${version:+ --version $version}"
        status=0
        # The script itself may come through the standard input, so the questions go to the
        # terminal.
        if (: </dev/tty) 2>/dev/null; then
            "$work/$name" "$@" </dev/tty || status=$?
        else
            "$work/$name" "$@" </dev/null || status=$?
        fi
        exit "$status"
    fi
    directory=$(dirname "$place")
    [ -d "$directory" ] || stop "there is no directory $directory. Nothing was changed."
    trap 'rm -rf "$work" "$place.new"' EXIT
    install -o root -g root -m 755 "$work/$name" "$place.new" ||
        stop "$place could not be written. Nothing was changed."
    # On the disk as a whole before it has its name, and then the name.
    sync "$place.new" || stop "$place could not be written to the disk. Nothing was changed."
    mv "$place.new" "$place" || stop "$place could not be written. Nothing was changed."
    sync "$directory" ||
        stop "hostmux $signed is at $place, and whether it is on the disk for good cannot be told. Run sync, and look at the disk."

    say "hostmux $signed is installed at $place. Nothing else was changed."
    say 'Next: sudo hostmux check, which changes nothing, and then sudo hostmux setup.'
}

{ hostmux_install "$@"; }
