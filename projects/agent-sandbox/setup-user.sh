#!/bin/sh
# Keep the ownership of existing home volumes and manager socket credentials.
set -eu
if getent passwd node >/dev/null; then
    usermod -l bore -d /home/user -m -s /bin/bash node
    groupmod -n bore node
else
    groupadd -g 1000 bore
    useradd -M -d /home/user -u 1000 -g bore -s /bin/bash bore
fi
test "$(id -u bore):$(id -g bore)" = 1000:1000
install -d -o bore -g bore -m 0700 /home /home/user /workspace
printf '%s\n' 'bore ALL=(root) NOPASSWD: ALL' > /etc/sudoers.d/bore
chmod 0440 /etc/sudoers.d/bore
visudo -c
