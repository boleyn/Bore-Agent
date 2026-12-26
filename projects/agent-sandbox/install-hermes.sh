#!/bin/sh
# Run at image build time. All workers use the same root-owned Hermes source
# and dependencies. Only HERMES_HOME belongs on the account's writable volume.
set -eu
revision=f3325ca7cb4d83de562638e01afdd47b3063e464
digest=7c9d81916c8a66efa68d461544c78178e708f0d510d3bfd467a6f1ddcb941718
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work"
cd "$work"
# uv is pinned to the version selected by this Hermes release (pm/lock.json).
cat > uv.txt <<'UV'
uv==0.13.5 \
    --hash=sha256:91e58e304b63b6c91bac5561459ab0c3ea24f17bc01ea9359d69fed72142978f \
    --hash=sha256:2386c2dc9b59fc1d39b1c500e4319d71d3268232eb3b38e29cd6775d6269e8d4 \
    --hash=sha256:fa8d26e08e34c29c0c4e820cf3181757086d547240b4f4d31ff1d8bd810ca946
UV
python3 -m pip install --disable-pip-version-check --only-binary=:all: --no-deps \
    --require-hashes --target="$work/uv" -r uv.txt
python3 - "$revision" <<'PY'
from urllib.request import urlopen
from shutil import copyfileobj
import sys

url = "https://codeload.github.com/NousResearch/hermes-agent/tar.gz/" + sys.argv[1]
with urlopen(url, timeout=120) as src, open("hermes.tgz", "wb") as dst:
    copyfileobj(src, dst)
PY
printf '%s  hermes.tgz\n' "$digest" | sha256sum --check
mkdir -p /opt/hermes/src
tar -xzf hermes.tgz --strip-components=1 -C /opt/hermes/src \
    --exclude='*/apps' --exclude='*/tests' --exclude='*/contributors' --exclude='*/.github'
cd /opt/hermes/src
export UV_PROJECT_ENVIRONMENT=/opt/hermes/venv
"$work/uv/bin/uv" sync --frozen --no-dev --no-default-groups --no-install-project \
    --no-python-downloads --python /usr/local/bin/python3.14 --link-mode copy
# Upstream loads data files relative to its source tree. Expose that tree
# through a trusted site path, never the project's current working directory.
echo /opt/hermes/src > /opt/hermes/venv/lib/python3.14/site-packages/hermes.pth
printf '%s\n' "$revision" > /opt/hermes/revision
cd "$work"
HERMES_HOME="$work/.hermes" /opt/hermes/venv/bin/python -I -B -c \
    'from run_agent import AIAgent; from tools import memory_tool, skills_tool'
