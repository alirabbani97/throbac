#!/usr/bin/env bash
# Puts LOCAL at PATH in the public releases repo ($GH_REPO, with $GH_TOKEN) when its text
# differs. Two workflows may publish the same file at once: a lost race whose text is already
# there counts as done.
#   publish-file.sh LOCAL PATH MESSAGE
set -euo pipefail
local_file="$1"
path="$2"
message="$3"
for attempt in 1 2 3; do
  remote=$(gh api "repos/$GH_REPO/contents/$path" --jq .sha 2>/dev/null || true)
  # The same blob id: the same text.
  if [ "$(git hash-object "$local_file")" = "$remote" ]; then
    echo "$path is current."
    exit 0
  fi
  args=(-X PUT "repos/$GH_REPO/contents/$path" -f message="$message" -f content="$(base64 -w0 "$local_file")")
  if [ -n "$remote" ]; then args+=(-f sha="$remote"); fi
  if gh api "${args[@]}" >/dev/null; then
    echo "Updated $path."
    exit 0
  fi
  sleep $((attempt * 5))
done
echo "::error::Could not update $path in $GH_REPO"
exit 1
