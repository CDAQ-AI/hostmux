#!/usr/bin/env bash
# Checks a pull request's title, description and commits.
#
# Reads PR_TITLE, PR_BODY, BASE_SHA and HEAD_SHA from the environment and
# prints every problem it finds before it fails.

set -euo pipefail

: "${PR_TITLE:?PR_TITLE is not set}"
: "${BASE_SHA:?BASE_SHA is not set}"
: "${HEAD_SHA:?HEAD_SHA is not set}"
PR_BODY="${PR_BODY:-}"

problems=0
problem() {
  echo "pr-hygiene: $1" >&2
  problems=$((problems + 1))
}

title_pattern='^(feat|fix|docs|test|refactor|perf|build|ci|chore|revert)(\([a-z0-9-]+\))?!?: [^ ].*$'
if ! [[ "$PR_TITLE" =~ $title_pattern ]]; then
  problem "the title is not in Conventional Commits form, such as 'fix(cli): refuse a key passed as an argument'"
fi
if [ "${#PR_TITLE}" -gt 70 ]; then
  problem "the title has ${#PR_TITLE} characters; the limit is 70"
fi

body_text="$(printf '%s' "$PR_BODY" | sed -e 's/<!--.*-->//g' | tr -d '[:space:]')"
if [ -z "$body_text" ]; then
  problem "the description is empty: say what changed, why, and how you tested it"
fi
if grep -q 'REPLACE THIS LINE' <<<"$PR_BODY"; then
  problem "the description still has a line of the template in it"
fi

commits="$(git rev-list --no-merges "$BASE_SHA..$HEAD_SHA")"
if [ -z "$commits" ]; then
  problem "there are no commits between $BASE_SHA and $HEAD_SHA"
fi
for commit in $commits; do
  message="$(git show --no-patch --format=%B "$commit")"
  if ! grep -q '^Signed-off-by: .\+ <.\+>$' <<<"$message"; then
    problem "commit $(git show --no-patch --format='%h %s' "$commit") is not signed off (git commit -s)"
  fi
done

if [ "$problems" -gt 0 ]; then
  echo "pr-hygiene: $problems problem(s). See CONTRIBUTING.md." >&2
  exit 1
fi
echo "pr-hygiene: ok ($(printf '%s\n' "$commits" | wc -l | tr -d ' ') commit(s))"
