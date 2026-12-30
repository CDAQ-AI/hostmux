#!/usr/bin/env bash
# Whether a tag can become a release: it is named after the version in Cargo.toml, the changelog
# has a part for that version, and its commit is on main.
# usage: scripts/release/check.sh <tag> [<ref of main>]
set -euo pipefail

tag=${1:?the tag}
main=${2:-refs/remotes/origin/main}

stop() {
    echo "release: $*" >&2
    exit 1
}

[[ $tag =~ ^v(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}(-pre\.(0|[1-9][0-9]*))?$ ]] ||
    stop "a tag is named v1.2.3, or v1.2.3-pre.4 for one that is only tried out."
version=${tag#v}
commit=$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}") || stop "there is no tag $tag."
in_commit() { git show "$commit:$1"; }

manifest=$(in_commit Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
[ "$manifest" = "$version" ] || stop "Cargo.toml has version $manifest, and the tag is $tag."
# A part of its own, with a day and with something below it.
in_commit CHANGELOG.md | awk -v wanted="## [$version] - " '
    index($0, wanted) == 1 && substr($0, length(wanted) + 1) ~ /^[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]$/ { inside = 1; next }
    /^## / { inside = 0 }
    inside && /[^[:space:]]/ { found = 1 }
    END { exit !found }
' || stop "CHANGELOG.md has no part \"## [$version] - <year-month-day>\" with something in it."
git rev-parse --verify --quiet "$main^{commit}" >/dev/null || stop "there is no $main here to compare with."
git merge-base --is-ancestor "$commit" "$main" || stop "the commit of $tag is not on main."
echo "$tag is version $version, is in the changelog, and is on main."
