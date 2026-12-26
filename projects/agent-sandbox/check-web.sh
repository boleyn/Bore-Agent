#!/bin/sh
# Runs the Rust listener, page renderer and SDK integrations against throwaway storage and an SSE fixture.
# No host ports or credentials from a running Bore deployment are used.
set -eu
cd "$(dirname "$0")/../.."
if [ -x .aistudio/docker/bin/docker ] && [ -d "$HOME/.colima/bore" ] && [ -z "${DOCKER_HOST:-}" ]; then
  export PATH="$PWD/.aistudio/docker/bin:$PATH"
  export DOCKER_CONFIG="$PWD/.aistudio/docker/client"
  export DOCKER_HOST="unix://$HOME/.colima/bore/docker.sock"
fi
name="bore-web-test-$(openssl rand -hex 8)"
digest=$(printf '%s' "${name}_worker-control" | openssl dgst -sha256 -r)
filter="label=bore.worker.scope=bore-$(printf '%.12s' "$digest")"
export JWT_SECRET="$(openssl rand -hex 32)" AGENT_SANDBOX_EXEC_TOKEN="$(openssl rand -hex 32)"
export CHAT_API_KEY=local-fixture OPENAI_BASE_URL=http://127.0.0.1:18754/v1
file=$(mktemp)
# Web shares storage's network namespace. The fixture listens only there.
sed '/^  mongo:$/,/^  sandbox:$/ {
  s/^    volumes:$/    tmpfs:/
  s|^      - db:/data/db$|      - /data/db:rw,size=1024m|
}
/^    ports:$/d; /127\.0\.0\.1:[0-9]*:[0-9]*/d' compose.local.yaml > "$file"
stack() { docker compose --project-directory "$PWD" -p "$name" -f "$file" "$@"; }
cleanup() {
  if [ "$?" -ne 0 ]; then stack logs --tail 15 web sandbox || :; fi
  stack down -v --timeout 5 >/dev/null || :
  for c in $(docker ps -aq --filter "$filter"); do docker rm -f "$c" >/dev/null; done
  for v in $(docker volume ls -q --filter "$filter"); do docker volume rm "$v" >/dev/null; done
  for n in $(docker network ls -q --filter "$filter"); do docker network rm "$n" >/dev/null; done
  rm -f "$file"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
stack up -d --no-build --wait
stack exec -T web node --input-type=module < projects/agent-sandbox/check-web.mjs
