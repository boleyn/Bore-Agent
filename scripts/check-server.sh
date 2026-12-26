#!/bin/sh
# Run opt-in Rust API tests against dedicated loopback-only Mongo and S3.
set -eu
cd "$(dirname "$0")/.."
if [ -x .aistudio/docker/bin/docker ] && [ -d "$HOME/.colima/bore" ] && [ -z "${DOCKER_HOST:-}" ]; then
  export PATH="$PWD/.aistudio/docker/bin:$PATH"
  export DOCKER_CONFIG="$PWD/.aistudio/docker/client"
  export DOCKER_HOST="unix://$HOME/.colima/bore/docker.sock"
fi
mongo=
storage=
cleanup() {
  for container in "$mongo" "$storage"; do
    if [ -n "$container" ]; then docker stop -t 4 "$container" >/dev/null || :; fi
  done
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mongo=$(docker run --rm -d --tmpfs /data/db:rw,size=1024m -p 127.0.0.1::27017 mongo:8.0)
storage=$(docker run --rm -d -p 127.0.0.1::14568 bore-local:web node_modules/.bin/s3rver \
  -a 0.0.0.0 -p 14568 -d /tmp/objects --configure-bucket bore-library-fixture config/local-cors.xml)
port=$(docker port "$mongo" 27017/tcp | cut -d: -f2)
s3=$(docker port "$storage" 14568/tcp | cut -d: -f2)
test -n "$port"
test -n "$s3"
unset AISTUDIO_CUSTOMIZATION_DIR MONGODB_URI
export AGENT_SANDBOX_EXEC_TOKEN=fixture-only BORE_TEST_TEMP_STORAGE=1
export BORE_TEST_MONGODB_URI="mongodb://127.0.0.1:$port/?directConnection=true&serverSelectionTimeoutMS=15000"
export STORAGE_S3_ENDPOINT="http://127.0.0.1:$s3" STORAGE_ACCESS_KEY_ID=S3RVER STORAGE_SECRET_ACCESS_KEY=S3RVER
export STORAGE_PRIVATE_BUCKET=bore-library-fixture
cargo test --locked -p bore-server mongo_round_trip -- --ignored
