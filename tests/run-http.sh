#!/bin/sh
# Build qt-server and run the ported server test (tests/http/server.test.mjs) against it.
# On the build box, from the project root:  tools/bl sh tests/run-http.sh
# Against the original instead:             tools/bl sh -c 'QT_TARGET=node node --test tests/http/server.test.mjs'
set -e
: "${QT_REFERENCE:=$PWD/reference}"
cargo build -p qt-engine --bin qt-server >&2
QT_BIN="${CARGO_TARGET_DIR:-target}/debug/qt-server"
export QT_REFERENCE QT_BIN
exec node --test --test-reporter=spec tests/http/server.test.mjs
