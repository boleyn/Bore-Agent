#!/bin/sh
# Sign a staging file. Do not select an arbitrary identity from the build Mac.
set -eu
binary=${1:?expected staged CLI}
previous=${2:-}
pin="$HOME/.bore/macos-signing-identity"
identity=${BORE_MACOS_SIGN_IDENTITY:-}
if [ -z "$identity" ] && [ -f "$pin" ]; then
  identity=$(cat "$pin")
fi
if [ "${#identity}" -ne 40 ] || ! printf '%s' "$identity" | LC_ALL=C grep -Eq '^[0-9A-Fa-f]{40}$'; then
  echo "Set BORE_MACOS_SIGN_IDENTITY to a code-signing certificate fingerprint. See projects/local-device/DEVELOPMENT.md." >&2
  exit 1
fi

# Keep the same identifier across CPU architectures, filenames and releases.
id=com.bore.agent.cli
/usr/bin/codesign --force --options runtime --identifier "$id" --sign "$identity" "$binary"
/usr/bin/codesign --verify --strict -R="identifier \"$id\" and certificate leaf = H\"$identity\"" "$binary"

# A legacy ad-hoc build has no certificate to preserve. For upgrades, the
# previous designated requirement must accept the new executable.
if [ -n "$previous" ] && [ -f "$previous" ]; then
  old=$(/usr/bin/codesign -d -r- "$previous" 2>&1 | sed -n 's/^designated => //p')
  if [ -n "$old" ]; then
    /usr/bin/codesign --verify --strict -R="$old" "$binary" || {
      echo "The new CLI no longer matches the previous signing identity. Keeping the existing download." >&2
      exit 1
    }
  fi
fi
