#!/bin/sh
set -eu
cd "$(dirname "$0")"
if [ -x .aistudio/docker/bin/docker ] && [ -d "$HOME/.colima/bore" ]; then
  export PATH="$PWD/.aistudio/docker/bin:$PATH"
  export DOCKER_CONFIG="$PWD/.aistudio/docker/client"
  export DOCKER_HOST="unix://$HOME/.colima/bore/docker.sock"
  if [ "${1:-}" = up ] || [ "${1:-}" = build ]; then
    docker info >/dev/null 2>&1 || colima start bore --activate=false --ssh-config=false
  fi
fi
exec docker compose --env-file .env.bore-local -f compose.local.yaml "$@"
