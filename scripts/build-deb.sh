#!/usr/bin/env bash
# CardputerZero 向けの arm64 の .deb を作る(aarch64 の Linux 上でなければ Docker で)。
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PKG_NAME="totomania"
VERSION="$(python3 -c 'import sys; import re; print(re.search(r"(?m)^version = \"(.+)\"", open(sys.argv[1]).read())[1])' "${ROOT_DIR}/Cargo.toml")"
ARCH="arm64"
DEB_NAME="${PKG_NAME}_${VERSION}_${ARCH}.deb"

mkdir -p "${ROOT_DIR}/build"

run_in_arm64() {
    if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ] && command -v cargo >/dev/null 2>&1 && command -v dpkg-deb >/dev/null 2>&1; then
        bash -c "$1"
    else
        docker run --rm --platform linux/arm64 \
            -v "${ROOT_DIR}:/work" -w /work -e CARGO_TARGET_DIR=/work/target-arm64 rust:1-bookworm \
            bash -c "$1"
    fi
}

run_in_arm64 "
set -euo pipefail
cargo test --release && cargo build --release

STAGE=/tmp/${PKG_NAME}-deb-stage
rm -rf \"\${STAGE}\"
mkdir -p \"\${STAGE}/DEBIAN\" \
         \"\${STAGE}/usr/bin\" \
         \"\${STAGE}/usr/share/APPLaunch/applications\" \
         \"\${STAGE}/usr/share/APPLaunch/share/images\" \
         \"\${STAGE}/usr/lib/systemd/user\" \
         \"\${STAGE}/usr/share/doc/${PKG_NAME}\"

install -m 0755 \"\${CARGO_TARGET_DIR:-target}/release/totomania\" \"\${STAGE}/usr/bin/totomania\"
install -m 0644 packaging/totomania.desktop \"\${STAGE}/usr/share/APPLaunch/applications/totomania.desktop\"
install -m 0644 packaging/totomania.png \"\${STAGE}/usr/share/APPLaunch/share/images/totomania.png\"
install -m 0644 packaging/totomania-check.service packaging/totomania-check.timer \"\${STAGE}/usr/lib/systemd/user/\"
install -m 0644 LICENSE \"\${STAGE}/usr/share/doc/${PKG_NAME}/copyright\"

INSTALLED_KB=\$(du -sk \"\${STAGE}/usr\" | awk '{print \$1}')

cat > \"\${STAGE}/DEBIAN/control\" <<CTRL
Package: ${PKG_NAME}
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Maintainer: lafine1211 <lafine1211@users.noreply.github.com>
Installed-Size: \${INSTALLED_KB}
Depends: libc6 (>= 2.34), curl, fonts-noto-cjk
Homepage: https://github.com/lafine1211/TotoMania
Description: Carryover and expected return of Japanese football lotteries
 Shows the carryover, sales and deadline of the lotteries on sale, and the
 expected return for each number of cancelled matches. Each device reads the
 official pages itself. No purchase function.
CTRL

cat > \"\${STAGE}/DEBIAN/postrm\" <<'POSTRM'
#!/bin/sh
# アンインストールすると、残したキャッシュと設定も消す
set -e
case \"\$1\" in
  remove|purge)
    rm -rf /dev/shm/totomania
    rm -f /run/user/*/totomania-check.json
    for d in /root /home/*; do
      rm -rf \"\$d/.local/share/totomania\" \"\$d/.config/totomania\"
      rm -f \"\$d/.config/systemd/user/timers.target.wants/totomania-check.timer\"
    done
    ;;
esac
exit 0
POSTRM
install -m 0755 packaging/postinst packaging/prerm \"\${STAGE}/DEBIAN/\"
chmod 0755 \"\${STAGE}/DEBIAN/postrm\"

dpkg-deb --build --root-owner-group \"\${STAGE}\" \"build/${DEB_NAME}\"
rm -rf \"\${STAGE}\"
dpkg-deb -I \"build/${DEB_NAME}\"
dpkg-deb -c \"build/${DEB_NAME}\"
"

echo "Built: ${ROOT_DIR}/build/${DEB_NAME}"
