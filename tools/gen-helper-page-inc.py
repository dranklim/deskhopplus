#!/usr/bin/python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (c) 2026 Derek Reynolds
#
# The helper's copy of the config page, as a C++ string it carries inside the
# exe (ADR-0006: one portable exe, nothing to install or drop beside it).
#
#   python3 tools/gen-helper-page-inc.py     # after rendering webconfig/
#
# The page is the packed one — it unpacks itself in the browser the way the
# drive's copy does — so this file is 1/3 of what the unpacked page would be.
# tools/check-config-artifacts.sh fails when the include is not what the page
# renders to, the same way it fails when the drive's page is stale.

import sys
from pathlib import Path

ROOT = Path(__file__).parent.parent
SOURCE = ROOT / "webconfig/config-helper-packed.htm"
TARGET = ROOT / "helpers/windows/src/config_page.inc"
DELIMITER = "DHCPAGE"


def main():
    page = SOURCE.read_text()
    if f"){DELIMITER}\"" in page:
        sys.exit(f"the page contains the raw-string delimiter ){DELIMITER}\"")

    TARGET.write_text(
        "/* SPDX-License-Identifier: GPL-3.0-only */\n"
        "/* Copyright (c) 2026 Derek Reynolds */\n"
        "\n"
        "/* GENERATED. Do not hand-edit.\n"
        " *\n"
        " *   python3 tools/gen-helper-page-inc.py\n"
        " *\n"
        " * The config page the helper serves on 127.0.0.1, packed: the same page\n"
        " * the config drive carries, with helper_transport.js in place of WebHID.\n"
        " * Rendered by webconfig/render.py (OUTPUT_HELPER_PACKED); the guard is\n"
        " * tools/check-config-artifacts.sh. */\n"
        "\n"
        f'static const char kConfigPage[] = R"{DELIMITER}({page}){DELIMITER}";\n'
    )
    print(f"{TARGET.relative_to(ROOT)}: {len(page)} bytes")


if __name__ == "__main__":
    main()
