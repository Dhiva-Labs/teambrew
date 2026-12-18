#!/usr/bin/env bash
# Builds the static crewline binary (with the UI) and the Docker image.
#   ./docker/build-image.sh [tag]      default tag: crewline:local
# SKIP_UI=1 reuses an existing ui/dist; SKIP_BINARY=1 reuses docker/dist/crewline.
set -euo pipefail
cd "$(dirname "$0")/.."
tag="${1:-crewline:local}"
if [ "${SKIP_BINARY:-0}" != 1 ]; then
  ./scripts/build-static.sh
  mkdir -p docker/dist
  cp desktop/resources/crewline docker/dist/crewline
fi
docker build -f docker/Dockerfile -t "$tag" docker/dist
echo "Built $tag"
