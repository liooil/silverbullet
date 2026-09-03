#!/usr/bin/env bash

set -Eeuo pipefail

SOURCE_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
SERVICE_DIR="${SB_SERVICE_DIR:-/home/xiteng/services/silverbullet}"
COMPOSE_FILE="${SERVICE_DIR}/compose.yml"
SPACE_PLUG_DIR="${SERVICE_DIR}/space/spaces/wiki/Library/xiteng"
SPACE_PLUG_MANIFEST="${SPACE_PLUG_DIR}/git-blame.plug.yaml"
IMAGE="${SB_LOCAL_IMAGE:-silverbullet:local-feat}"
HEALTH_TIMEOUT="${SB_HEALTH_TIMEOUT:-90}"
DEPLOY_ID="$(date -u +%Y%m%d%H%M%S)-$$"
NEXT_IMAGE="${IMAGE}-deploy-${DEPLOY_ID}"
PREVIOUS_IMAGE="${IMAGE}-prev"

cleanup() {
  docker image rm "$NEXT_IMAGE" >/dev/null 2>&1 || true
}

trap cleanup EXIT

die() {
  echo "ERROR: $*" >&2
  exit 1
}

require_command() {
  command -v "$1" >/dev/null 2>&1 || die "missing required command: $1"
}

for command in docker make npx install date; do
  require_command "$command"
done

[[ -d "$SERVICE_DIR" ]] || die "service directory does not exist: $SERVICE_DIR"
[[ -f "$COMPOSE_FILE" ]] || die "compose file does not exist: $COMPOSE_FILE"
[[ -f "$SOURCE_DIR/Dockerfile.local" ]] || die "missing local Dockerfile: $SOURCE_DIR/Dockerfile.local"
docker compose version >/dev/null
[[ "$HEALTH_TIMEOUT" =~ ^[0-9]+$ ]] || die "SB_HEALTH_TIMEOUT must be an integer"

compile_space_plugs() (
  [[ -f "$SPACE_PLUG_MANIFEST" ]] || return 0

  local link_root="$SPACE_PLUG_DIR/node_modules"
  local link_parent="$link_root/@silverbulletmd"
  local link_path="$link_parent/silverbullet"
  local plug_build_dir
  if [[ -e "$link_path" || -L "$link_path" ]]; then
    die "refusing to overwrite existing package link: $link_path"
  fi

  mkdir -p "$link_parent"
  ln -s "$SOURCE_DIR" "$link_path"
  trap 'unlink "$link_path" >/dev/null 2>&1 || true; rmdir "$link_parent" >/dev/null 2>&1 || true; rmdir "$link_root" >/dev/null 2>&1 || true' EXIT
  plug_build_dir="$(mktemp -d /tmp/silverbullet-plug-build.XXXXXX)"
  trap 'rm -rf -- "$plug_build_dir"; unlink "$link_path" >/dev/null 2>&1 || true; rmdir "$link_parent" >/dev/null 2>&1 || true; rmdir "$link_root" >/dev/null 2>&1 || true' EXIT

  echo "Compiling space plug: $SPACE_PLUG_MANIFEST"
  npx --prefix "$SOURCE_DIR" plug-compile \
    --debug \
    --dist "$plug_build_dir" \
    "$SPACE_PLUG_MANIFEST"
  sed -i -E '/^\/\/ .*\/tmp\/plug-compile-[^/]+\/input\.js$/d' \
    "$plug_build_dir/git-blame.plug.js"
  install -m 0644 "$plug_build_dir/git-blame.plug.js" "$SPACE_PLUG_DIR/git-blame.plug.js"
)

echo "Building SilverBullet from $SOURCE_DIR"
make -C "$SOURCE_DIR" build-rs
install -m 0755 "$SOURCE_DIR/target/release/silverbullet" "$SOURCE_DIR/silverbullet-server"
compile_space_plugs

if docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "Building from the existing local runtime image"
  docker build --progress=plain -f - -t "$NEXT_IMAGE" "$SOURCE_DIR" <<EOF
FROM ${IMAGE}
COPY docker-entrypoint.local.sh /docker-entrypoint.sh
COPY silverbullet-server /silverbullet
RUN chmod +x /docker-entrypoint.sh /silverbullet
EOF
else
  echo "Building the local runtime image from Dockerfile.local"
  docker build --progress=plain -f "$SOURCE_DIR/Dockerfile.local" -t "$NEXT_IMAGE" "$SOURCE_DIR"
fi

had_previous_image=false
rollback() {
  [[ "$had_previous_image" == true ]] || return 0

  echo "Deployment failed; restoring $PREVIOUS_IMAGE" >&2
  docker tag "$PREVIOUS_IMAGE" "$IMAGE"
  docker compose -f "$COMPOSE_FILE" up -d --no-deps --force-recreate silverbullet || true
}

if docker image inspect "$IMAGE" >/dev/null 2>&1; then
  docker tag "$IMAGE" "$PREVIOUS_IMAGE"
  had_previous_image=true
fi
if ! docker tag "$NEXT_IMAGE" "$IMAGE"; then
  rollback
  exit 1
fi

container_id=""
if ! docker compose -f "$COMPOSE_FILE" up -d --no-deps --force-recreate silverbullet; then
  rollback
  exit 1
fi

container_id="$(docker compose -f "$COMPOSE_FILE" ps -q silverbullet)"
if [[ -z "$container_id" ]]; then
  echo "ERROR: could not find the SilverBullet container" >&2
  rollback
  exit 1
fi

healthy=false
for ((elapsed = 0; elapsed <= HEALTH_TIMEOUT; elapsed += 2)); do
  health="$(docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' "$container_id" 2>/dev/null || true)"
  case "$health" in
    healthy)
      healthy=true
      break
      ;;
    unhealthy|dead)
      break
      ;;
  esac
  sleep 2
done

if [[ "$healthy" != true ]]; then
  docker logs --tail 80 "$container_id" >&2 || true
  rollback
  exit 1
fi

if ! instance="$(docker exec "$container_id" curl --fail --silent --show-error http://127.0.0.1:3000/.instance)"; then
  docker logs --tail 80 "$container_id" >&2 || true
  rollback
  exit 1
fi

if ! docker exec "$container_id" curl --fail --silent --show-error -o /dev/null http://127.0.0.1:3000/.spaces/; then
  docker logs --tail 80 "$container_id" >&2 || true
  rollback
  exit 1
fi

echo "Deployment complete"
echo "Image: $IMAGE"
echo "Instance: $instance"
if [[ "$had_previous_image" == true ]]; then
  echo "Rollback image: $PREVIOUS_IMAGE"
fi
