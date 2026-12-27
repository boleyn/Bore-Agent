#!/bin/sh
# macOS integration test. No existing Bore credentials are opened or modified.
set -eu
cd "$(dirname "$0")/.."
umask 077
dir=$(mktemp -d)
service="com.bore.agent.signing-test.$(uuidgen)"
cleanup() {
  if [ -f "$dir/created" ]; then
    cp "$dir/v1" "$dir/cleanup"
    mv "$dir/cleanup" "$dir/bore"
    "$dir/bore" delete "$service"
  fi
  rm -rf "$dir"
}
trap cleanup EXIT

# Use the same SecItem generic-password API as the CLI. Forbid interaction in
# the probe so a prompt, cancellation or missing permission always fails CI.
cat >"$dir/probe.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Security/Security.h>

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 3 || SecKeychainSetUserInteractionAllowed(false) != 0) return 1;
        NSMutableDictionary *q = [@{
            (id)kSecClass: (id)kSecClassGenericPassword,
            (id)kSecAttrService: @(argv[2]),
            (id)kSecAttrAccount: @"upgrade"
        } mutableCopy];
        NSData *expected = [@"canary" dataUsingEncoding:NSUTF8StringEncoding];
        OSStatus status;
        if (!strcmp(argv[1], "add")) {
            q[(id)kSecValueData] = expected;
            status = SecItemAdd((CFDictionaryRef)q, NULL);
        } else if (!strcmp(argv[1], "delete")) {
            status = SecItemDelete((CFDictionaryRef)q);
        } else {
            q[(id)kSecReturnData] = @YES;
            CFTypeRef data = NULL;
            status = SecItemCopyMatching((CFDictionaryRef)q, &data);
            if (!status && ![expected isEqual:(id)data]) return 2;
        }
        printf("v%d %s: %d\n", VERSION, argv[1], status);
        return status != errSecSuccess;
    }
}
OBJC
for version in 1 2; do
  /usr/bin/clang -Wno-deprecated-declarations -framework Security -framework Foundation \
    -DVERSION=$version "$dir/probe.m" -o "$dir/v$version"
  sh scripts/sign-macos-cli.sh "$dir/v$version" "$dir/bore"
  cp "$dir/v$version" "$dir/next"
  mv "$dir/next" "$dir/bore"
  if [ "$version" = 1 ]; then
    "$dir/bore" add "$service"
    touch "$dir/created"
  fi
done
if cmp -s "$dir/v1" "$dir/v2"; then exit 1; fi
"$dir/bore" read "$service"
