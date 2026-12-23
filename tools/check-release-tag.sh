#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (c) 2026 Derek Reynolds

# Does a release tag name the version in src/core/dh_version.h? (#203)
#
#   ./tools/check-release-tag.sh v1.21-zh-cn        (full release, checks DH_FW_VERSION_*)
#   ./tools/check-release-tag.sh v1.21-fw           (firmware-only, checks DH_FW_VERSION_*)
#   ./tools/check-release-tag.sh helper-v1.21-zh-cn (helper-only, checks DH_HELPER_VERSION_*)
#
# The release job runs this before it downloads or publishes anything, so a
# tag pushed without moving the header (or the other way round) stops there
# rather than shipping files whose menus and printouts say a different number.
#
# Run by CI and by hand, so the check a developer can run is the one that
# gates the release rather than an approximation of it.

set -uo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

tag="${1:?usage: $0 <tag>}"
header=src/core/dh_version.h

case "$tag" in
    v*-fw)
        prefix="v"
        macro_prefix="DH_FW_VERSION"
        ;;
    helper-v*)
        prefix="helper-v"
        macro_prefix="DH_HELPER_VERSION"
        ;;
    v*)
        prefix="v"
        macro_prefix="DH_FW_VERSION"
        ;;
    *)
        printf 'tag %s must start with v (vX.Y or vX.Y-fw) or helper-v\n' "$tag" >&2
        exit 1
        ;;
esac

major="$(sed -n "s/^#define ${macro_prefix}_MAJOR \\([0-9][0-9]*\\).*/\\1/p" "$header")"
minor="$(sed -n "s/^#define ${macro_prefix}_MINOR \\([0-9][0-9]*\\).*/\\1/p" "$header")"
[ -n "$major" ] && [ -n "$minor" ] \
    || { echo "could not read ${macro_prefix}_MAJOR/MINOR from $header" >&2; exit 1; }

want="${prefix}${major}.${minor}"
# A suffix (e.g. -zh-cn) is allowed, and nothing else is: the version in the
# tag must match the header to the digit.
case "$tag" in
    "$want"|"$want"-?*) ;;
    *)
        printf 'tag %s does not name the release: %s says %s\n' "$tag" "$header" "$want" >&2
        exit 1
        ;;
esac
echo "tag $tag names the release in $header (${macro_prefix} ${major}.${minor})"
