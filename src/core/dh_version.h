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

   1.6 was the first image handed over by the helper: nothing else in it, so
   the version on the board visibly moved (1.5 → 1.6) and the push was proved
   rather than believed.

   1.7 was that helper's first cut. On hardware it reported a downgrade
   (1.7 → 1.6) as an update, because the version was asked before the board had
   restarted: the answer came from the image being replaced. The question is now
   only put once the board has been down and is back.

   1.8 is the same firmware again, one minor on, so the pair can tell the build
   whose helper asks at the right moment from the one that did not. The version
   encoding has no patch digit (100 + major*1000 + minor), which is why these
   test builds step the minor. */
/* Firmware and helper versions are tracked independently so a firmware-only
   fix can bump the OTA version without forcing a helper rebuild/release, and
   a helper-only fix can ship without touching the firmware. */
#define DH_FW_VERSION_MAJOR 1
#define DH_FW_VERSION_MINOR 21

#define DH_HELPER_VERSION_MAJOR 1
#define DH_HELPER_VERSION_MINOR 21
