/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once

/*
 * The one release version, shown wherever the user can look (#199): the
 * firmware's build readout and config page, and the greyed first row of both
 * helpers' menus, and the Windows exe's own properties (#237). The firmware
 * build parses this file (CMakeLists.txt); the helpers compile it, and the
 * Windows helper's .rc includes it.
 *
 * Move it once per release, for all three, and the four tests with it (the
 * two menu tests, helpers/windows/tests/version_info_test.cpp and
 * tools/macos-checks/app-bundle-tests.sh): they carry the literal on purpose.
 * Only ever upwards: board B pulls firmware from board A on a newer version,
 * or on an equal version carrying a different image, and never on an older
 * one (fw_upgrade.h). Started at 1.0 rather than reset to 0.1 for exactly
 * that reason (#21).
 */
/* zh-cn branch: 1.4 stores two seams an output and the crossing direction of
   each seam range (config version 18), so a 1.3 board keeps its old config
   and the pair cannot share one; the config migration carries the settings
   over on the boot after the flash.

   1.5 adds the two config-channel frames a helper pushes a firmware image
   with (0x1C / 0x1D) — a bump so the pair can tell a board that knows them
   from one that does not, since an unknown frame is dropped rather than
   answered. The stored configuration is unchanged: still version 18, no
   migration, and a 1.4 pair keeps its settings.

   1.6 is a test build with nothing else in it: the image a 1.5 pair is handed
   through the helper, so the version on the board visibly moves (1.5 → 1.6)
   and the push is proved rather than believed. The version encoding has no
   patch digit — 100 + major*1000 + minor — so 1.6 is the next thing a build can
   be called. */
#define DH_VERSION_MAJOR 1
#define DH_VERSION_MINOR 6
