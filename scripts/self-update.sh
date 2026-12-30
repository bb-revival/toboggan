#!/bin/sh
# The part of `toboggan self-update` that follows the pull: build the checkout, then restart what
# still runs the old build. Kept in the checkout rather than in the installed launcher, which
# install.sh copies, so that a pull brings the current steps along.
#
# usage: self-update.sh <checkout>
cd "$1" || exit 1
# A failed build leaves the old binary and everything running on it as they are.
cargo build --release && exec ./target/release/toboggan restart
