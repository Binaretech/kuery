#!/usr/bin/env bash
# Usage: build-site.sh <output-dir> [tag]
# With an explicit tag, build a local preview without querying GitHub.
set -euo pipefail

out="${1:?Pass an output directory}"
[[ "$out" = /* ]] || out="$PWD/$out"
cd "$(dirname "$0")/../.."

tag="${2:-}"
unset KUERY_ASSETS KUERY_CONTRIBUTORS
if [[ -z "$tag" ]]; then
  release="$(gh release view --json tagName,assets)"
  tag="$(jq -er '.tagName | select(length > 0)' <<<"$release")"
  assets="$(jq -r '.assets[].name' <<<"$release")"
  export KUERY_ASSETS="$assets"

  # Keep GitHub's contribution order, excluding bots and coding agents.
  agents='claude|claude-code|copilot|copilot-swe-agent|devin-ai-integration|cursor|cursoragent'
  agents+='|codex|chatgpt-codex-connector|google-labs-jules|gemini-code-assist|openhands-agent'
  agents+='|aider|sweep-ai|codegen-sh'
  if people="$(gh api --paginate 'repos/{owner}/{repo}/contributors?per_page=100' |
    jq -cs --arg agents "$agents" '
      add // [] | map(
        select(.type == "User")
        | select(.login | test("\\[bot\\]$|^(" + $agents + ")$"; "i") | not)
        | {login, html_url, avatar_url: (.avatar_url + "&s=144")}
      )')"; then
    export KUERY_CONTRIBUTORS="$people"
  else
    echo "::warning::Could not list contributors. Omitting the section."
  fi
fi

unset GH_TOKEN
# Astro moves intermediate files with rename(), so build on the same volume
# as site/.astro even when the preview directory is on another disk.
KUERY_TAG="$tag" npm --prefix site run build
mkdir -p "$out"
if [[ ! "$out" -ef site/dist ]]; then
  cp -R site/dist/. "$out/"
fi
