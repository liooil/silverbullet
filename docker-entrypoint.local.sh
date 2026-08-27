#!/bin/bash -e
# Local fork entrypoint: matches the upstream image's effective behavior for
# this deployment (root user, CONTAINER_BOOT.md support).
if [ -f "/space/CONTAINER_BOOT.md" ]; then
    echo "Executing CONTAINER_BOOT.md script"
    bash /space/CONTAINER_BOOT.md &
fi

exec /silverbullet "$@"
