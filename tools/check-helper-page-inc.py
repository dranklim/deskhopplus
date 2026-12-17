#!/usr/bin/python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (c) 2026 Derek Reynolds
#
# Is the page the Windows helper carries inside its exe the page the templates
# render? Generated, so it goes stale the way any committed artifact does: the
# page moves and the include does not. Called by
# tools/check-config-artifacts.sh.

import sys
from pathlib import Path

ROOT = Path(__file__).parent.parent
PACKED = ROOT / "webconfig/config-helper-packed.htm"
INCLUDE = ROOT / "helpers/windows/src/config_page.inc"
DELIMITER = "DHCPAGE"

page = PACKED.read_text()
include = INCLUDE.read_text()
want = f'static const char kConfigPage[] = R"{DELIMITER}({page}){DELIMITER}";'
if want not in include:
    sys.exit("stale")
