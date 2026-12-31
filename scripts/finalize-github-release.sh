#!/usr/bin/env bash
# Publish the draft GitHub Release after every Flowy platform channel has
# uploaded its updater assets. Safe to re-run after a successful publish.
set -euo pipefail

TAG="${1:?tag}"
REPO="${GITHUB_REPOSITORY:-Michael-Lfx/allo}"
VERSION="${TAG#v}"

if ! gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
  echo "GitHub Release $TAG does not exist" >&2
  exit 1
fi

assets="$(gh release view "$TAG" --repo "$REPO" --json assets --jq '.assets[].name')"
missing=0
require_asset() {
  local name="$1"
  if ! grep -qx "$name" <<<"$assets"; then
    echo "missing GitHub Release asset: $name" >&2
    missing=1
  fi
}

require_asset "latest-windows.json"
require_asset "latest-macos.json"
require_asset "latest-linux.json"
require_asset "Flowy_${VERSION}_x64-setup.exe"
require_asset "Flowy_${VERSION}_x64-setup.exe.sig"
require_asset "Flowy_${VERSION}_arm64-setup.exe"
require_asset "Flowy_${VERSION}_arm64-setup.exe.sig"
require_asset "Flowy.app.tar.gz"
require_asset "Flowy.app.tar.gz.sig"
require_asset "Flowy_${VERSION}_amd64.AppImage"
require_asset "Flowy_${VERSION}_amd64.AppImage.sig"
require_asset "Flowy_${VERSION}_aarch64.AppImage"
require_asset "Flowy_${VERSION}_aarch64.AppImage.sig"

if [[ "$missing" -ne 0 ]]; then
  echo "refusing to publish incomplete GitHub Release $TAG" >&2
  exit 1
fi

is_draft="$(gh release view "$TAG" --repo "$REPO" --json isDraft --jq .isDraft)"
if [[ "$is_draft" != "true" ]]; then
  echo "GitHub Release $TAG is already published"
  exit 0
fi

gh release edit "$TAG" --repo "$REPO" --draft=false --latest
echo "GitHub Release $TAG published"
