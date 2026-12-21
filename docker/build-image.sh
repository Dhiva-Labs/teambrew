#!/usr/bin/env bash
# Builds the static teambrew binary (with the UI) and the Docker image.
#   ./docker/build-image.sh [tag]      default tag: teambrew:local
# SKIP_UI=1 reuses an existing ui/dist; SKIP_BINARY=1 reuses docker/dist/teambrew.
set -euo pipefail
cd "$(dirname "$0")/.."
tag="${1:-teambrew:local}"
if [ "${SKIP_BINARY:-0}" != 1 ]; then
  ./scripts/build-static.sh
  mkdir -p docker/dist
  cp desktop/resources/teambrew docker/dist/teambrew
fi
docker build -f docker/Dockerfile -t "$tag" docker/dist
echo "Built $tag"
