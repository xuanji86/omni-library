#!/bin/sh
set -eu
exec "$(dirname "$0")/ios-build.sh" iphonesimulator "${1:-debug}"
