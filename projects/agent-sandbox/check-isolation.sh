#!/bin/sh
# Run after ./local-docker.sh build sandbox. Uses a new control volume, never
# the live Compose project, its API token, or any existing user accounts.
set -eu
cd "$(dirname "$0")/../.."
if [ -x .aistudio/docker/bin/docker ] && [ -d "$HOME/.colima/bore" ] && [ -z "${DOCKER_HOST:-}" ]; then
  export PATH="$PWD/.aistudio/docker/bin:$PATH"
  export DOCKER_CONFIG="$PWD/.aistudio/docker/client"
  export DOCKER_HOST="unix://$HOME/.colima/bore/docker.sock"
fi

image=${BORE_SANDBOX_TEST_IMAGE:-bore-local:sandbox}
docker image inspect "$image" >/dev/null
name="bore-hermes-check-$(openssl rand -hex 12)"
volume="$name-control"
digest=$(printf '%s' "$volume" | openssl dgst -sha256 -r)
scope="bore-$(printf '%.12s' "$digest")"
filter="label=bore.worker.scope=$scope"
cleanup() {
  if [ "$?" -ne 0 ]; then
    docker logs --tail 12 "$name" || :
    for c in $(docker ps -aq --filter "$filter"); do docker logs --tail 12 "$c" || :; done
  fi
  docker stop -t 5 "$name" >/dev/null || :
  docker rm "$name" >/dev/null || :
  for c in $(docker ps -aq --filter "$filter"); do docker rm -f "$c" >/dev/null; done
  for v in $(docker volume ls -q --filter "$filter"); do docker volume rm "$v" >/dev/null; done
  for n in $(docker network ls -q --filter "$filter"); do docker network rm "$n" >/dev/null; done
  docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
FASTGPT_EXEC_TOKEN=$(openssl rand -hex 32)
export FASTGPT_EXEC_TOKEN
# Recreate just the previous layout with fixture data. The old worker owned
# the socket directory; the new manager must preserve its existing home.
owner="user-$(openssl rand -hex 12)"
home="$scope-$owner-home"
docker volume create --label "bore.worker.scope=$scope" --label "bore.worker.owner=$owner" "$home" >/dev/null
docker run --rm --network none -v "$volume:/run/bore" -v "$home:/workspace" "$image" \
  sh -ec '
    mkdir -m 700 "/run/bore/$1" "/workspace/$1" "/workspace/$1/.hermes"
    echo preserved > "/workspace/$1/legacy"
    echo private > "/workspace/$1/.hermes/legacy"
    chmod 640 "/workspace/$1/legacy"
    chmod 600 "/workspace/$1/.hermes/legacy"
    chown -R 1000:1000 "/run/bore/$1" "/workspace/$1"
  ' \
  fixture "$owner"
# An empty destination or dangling link must not be replaced during migration.
docker run --rm --network none --user 1000:1000 --tmpfs /home:uid=1000,gid=1000,mode=0700 \
  -e "BORE_WORKSPACE_KEY=$owner" -e BORE_CLOUD_RUNTIME=hermes "$image" sh -ec '
    old="/home/$BORE_WORKSPACE_KEY"
    mkdir "$old" /home/user
    echo preserved > "$old/legacy"
    reject() {
      if timeout 5 bore-host worker >/tmp/check 2>&1; then exit 1; fi
      grep -q "$1" /tmp/check
      test "$(cat "$old/legacy")" = preserved
    }
    reject home_conflict
    rmdir /home/user
    ln -s /missing /home/user
    reject bad_home
    test -L /home/user
  '
docker run -d --init --name "$name" --network none \
  -v /var/run/docker.sock:/var/run/docker.sock -v "$volume:/run/bore" \
  -e USER_CLOUD_HOST_IDLE_MS=3000 -e BORE_MAX_WORKERS=2 -e FASTGPT_EXEC_TOKEN \
  "$image" >/dev/null
run_test() {
  docker exec -i -e "TEST_WORKSPACE=$owner" -e "TEST_RECONNECT=$1" "$name" node --input-type=module \
    < projects/agent-sandbox/check-isolation.mjs
}
run_test prepare
original=$(docker ps -q --filter "$filter" --filter "label=bore.worker.owner=$owner")
test -n "$original"
# Simulate manager loss only. No /ensure should be necessary to reconnect.
docker kill "$name" >/dev/null
docker start "$name" >/dev/null
run_test "$original"
