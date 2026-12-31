#!/usr/bin/env bash
# Upload this channel's updater packages + latest-{channel}.json to a draft
# GitHub Release. Immutable releases cannot accept assets after publication, so
# this script never publishes; finalize-github-release.sh does that once.
set -euo pipefail

TAG="${1:?tag}"
CHANNEL="${2:?channel}"
DIST="${3:-dist/desktop}"
REPO="${GITHUB_REPOSITORY:-Michael-Lfx/allo}"

case "$CHANNEL" in
  windows|macos|linux) ;;
  *)
    echo "unknown OTA channel: $CHANNEL" >&2
    exit 1
    ;;
esac

test -d "$DIST" || {
  echo "dist dir not found: $DIST" >&2
  exit 1
}

release_field() {
  gh release view "$TAG" --repo "$REPO" --json "$1" --jq ".$1"
}

ensure_draft_release() {
  if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
    return 0
  fi
  if gh release create "$TAG" --repo "$REPO" --draft --title "$TAG" --notes "Flowy $TAG"; then
    return 0
  fi
  # Another platform job may have created the draft in parallel.
  gh release view "$TAG" --repo "$REPO" >/dev/null
}

channel_assets_present() {
  local assets="$1"
  local name
  case "$CHANNEL" in
    windows)
      grep -qx "latest-windows.json" <<<"$assets" || return 1
      grep -Eq 'setup\.exe$' <<<"$assets" || return 1
      ;;
    macos)
      grep -qx "latest-macos.json" <<<"$assets" || return 1
      grep -Eq '\.app\.tar\.gz$' <<<"$assets" || return 1
      ;;
    linux)
      grep -qx "latest-linux.json" <<<"$assets" || return 1
      grep -Eq '\.AppImage$' <<<"$assets" || return 1
      ;;
  esac
  return 0
}

bun run make:latest --host github --repo "$REPO" --channel "$CHANNEL" --from-dir "$DIST" --collect
cp "$DIST/latest.json" "$DIST/latest-${CHANNEL}.json"

assets=()
shopt -s nullglob
for path in "$DIST"/*; do
  name="$(basename "$path")"
  case "$name" in
    *-setup.exe|*-setup.exe.sig|*.app.tar.gz|*.app.tar.gz.sig|*.AppImage|*.AppImage.sig)
      assets+=("$path")
      ;;
  esac
done
assets+=("$DIST/latest-${CHANNEL}.json")

if [[ "${#assets[@]}" -lt 2 ]]; then
  echo "no updater artifacts to upload from $DIST" >&2
  exit 1
fi

ensure_draft_release

is_draft="$(release_field isDraft)"
if [[ "$is_draft" != "true" ]]; then
  existing="$(gh release view "$TAG" --repo "$REPO" --json assets --jq '.assets[].name')"
  if channel_assets_present "$existing"; then
    echo "GitHub Release $TAG is already published with $CHANNEL assets; skipping upload"
    exit 0
  fi
  echo "GitHub Release $TAG is already published and immutable; cannot upload $CHANNEL assets" >&2
  exit 1
fi

gh release upload "$TAG" --repo "$REPO" "${assets[@]}" --clobber
echo "GitHub draft Release $TAG updated with ${#assets[@]} asset(s) for $CHANNEL"
