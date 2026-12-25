#!/bin/sh
# .deb を組み立て、ssh で CardputerZero に入れる(パスワードなしの sudo が必要)。
# 使い方: ./deploy.sh user@host
set -eu
HOST="${1:?usage: ./deploy.sh user@host}"
cd "$(dirname "$0")"
scripts/build-deb.sh
DEB="$(ls -t build/*.deb | head -1)"
scp -q "$DEB" "$HOST:/tmp/totomania.deb"
ssh "$HOST" 'sudo dpkg -i /tmp/totomania.deb && rm -f /tmp/totomania.deb'
