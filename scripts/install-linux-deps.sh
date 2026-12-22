#!/usr/bin/env bash
# What building Traziel needs on Ubuntu and Debian. CI uses it too.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install --no-install-recommends -y \
  clang cmake ninja-build pkg-config \
  libasound2-dev libdbus-1-dev libegl1-mesa-dev libfontconfig1-dev \
  libfreetype6-dev libvulkan-dev libwayland-dev libx11-xcb-dev \
  libxcb-randr0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev
