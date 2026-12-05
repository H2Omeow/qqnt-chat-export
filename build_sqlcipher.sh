#!/usr/bin/env bash
# Build SQLCipher (CLI + shared library) used by qqnt-export.sh / find_key.py.
#
# Requires: git, make, gcc, libssl-dev (OpenSSL headers).
# Result: ./tools/sqlite3 (CLI) and ./tools/libsqlite3.so (ctypes).
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
TAG=${SQLCIPHER_TAG:-v4.21.0}
BUILD=${BUILD_DIR:-$SCRIPT_DIR/.build}
TOOLS="$SCRIPT_DIR/tools"
JOBS=${JOBS:-$(nproc 2>/dev/null || echo 4)}

mkdir -p "$BUILD" "$TOOLS"
cd "$BUILD"

if [ ! -d sqlcipher ]; then
  echo "==> cloning sqlcipher $TAG"
  git clone --depth 1 --branch "$TAG" https://github.com/sqlcipher/sqlcipher.git
else
  echo "==> reusing $BUILD/sqlcipher"
fi

cd sqlcipher
if [ ! -f Makefile ]; then
  ./configure --with-tempstore=yes --enable-fts5 \
    CFLAGS="-fPIC -O2 -g -DSQLITE_HAS_CODEC -DSQLCIPHER_CRYPTO_OPENSSL -DSQLITE_EXTRA_INIT=sqlcipher_extra_init -DSQLITE_EXTRA_SHUTDOWN=sqlcipher_extra_shutdown -DSQLITE_EXTRA_INIT_MUTEXED=sqlcipher_extra_init" \
    LDFLAGS="-lcrypto"
fi

echo "==> building"
make -j"$JOBS"

echo "==> installing into $TOOLS"
cp sqlite3 "$TOOLS/sqlite3"
LIB=$(find . -name 'libsqlite3.so.*' -o -name 'libsqlite3.so' | head -n1)
if [ -z "$LIB" ]; then
  echo "libsqlite3.so not found; building shared library explicitly"
  make -j"$JOBS" libsqlite3.la
  LIB=$(find . -name 'libsqlite3.so.*' | head -n1)
fi
cp -L "$LIB" "$TOOLS/libsqlite3.so"

"$TOOLS/sqlite3" --version
"$TOOLS/sqlite3" ":memory:" "PRAGMA cipher_version;"
echo "==> done: $TOOLS/sqlite3, $TOOLS/libsqlite3.so"
