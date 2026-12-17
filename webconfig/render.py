#!/usr/bin/python3
# Modified by Derek Reynolds, 2026, for deskhopplus.

# Takes a HTML file, outputs a minified and compressed version that self-decompresses when loaded.
# This way, the device config page can be fitted in a small 64 kB "flash" partition and distributed
# with the main binary.

from jinja2 import Environment, FileSystemLoader
from form import *
import base64
import zlib
import json
import re
from pathlib import Path

# Input and output
TEMPLATE_PATH = "templates/"
INPUT_FILENAME = "main.html"
PACKER_FILENAME = "packer.j2"
OUTPUT_FILENAME = "config.htm"
OUTPUT_UNPACKED = "config-unpacked.htm"
# The same page with the helper's transport in place of WebHID: served by the
# Windows helper on 127.0.0.1 and never carried on the config drive, so the
# disk's byte budget does not apply to it.
OUTPUT_HELPER = "config-helper.htm"
OUTPUT_HELPER_PACKED = "config-helper-packed.htm"

# The buffer the packer inflates into, in the browser. A page larger than it
# would be cut short in silence: writes past a typed array's end are dropped,
# and document.write would show a broken page. So the render fails instead.
#
# Raised to 256 kB for the bilingual page (the Chinese dictionary plus the
# data-i18n attributes add ~22 kB of markup). This buffer lives only in the
# browser's memory, so raising it costs the device nothing. What the device
# does constrain is the *packed* page: the config disk carries 128 sectors
# (64 kB) and disk/capacity.py fails the build past that.
INFLATE_BUFFER = 262144

def render(filename, *args, **kwargs):
    env = Environment(loader=FileSystemLoader(TEMPLATE_PATH))
    template = env.get_template(filename)
    return template.render(*args, **kwargs)


def write_file(payload, filename=OUTPUT_FILENAME):
    with open(filename, 'w', encoding='utf-8') as file:
        file.write(payload)


def encode_file(payload):
    # Compress using raw DEFLATE. The level is pinned rather than left to
    # Z_DEFAULT_COMPRESSION so the output does not move if that default ever
    # changes: CI compares the rendered page against the committed one, and a
    # shift here would read as a stale page nobody touched. 6 is the current
    # default, so pinning it changes no bytes today.
    compressed_data = zlib.compress(payload.encode('utf-8'), 6)[2:-4]

    # Encode to base64
    base64_compressed_data = base64.b64encode(compressed_data).decode('utf-8')

    return base64_compressed_data


if __name__ == "__main__":
    config_text_source = (Path(__file__).parent.parent / "src/core/dh_config_text.c").read_text()
    named_keys = {name: int(usage, 16) for name, usage in
                  re.findall(r'\{"([^"]+)",\s*(0x[0-9a-f]+)\}', config_text_source)}
    config_text_header = (Path(__file__).parent.parent / "src/core/dh_config_text.h").read_text()
    chord_capacity = int(re.search(r"DH_CONFIG_TEXT_CHORD_CAPACITY\s+(\d+)u", config_text_header).group(1))
    override_capacity = int(re.search(r"DH_CONFIG_TEXT_OVERRIDE_CAPACITY\s+(\d+)u", config_text_header).group(1))
    passthrough_capacity = int(re.search(r"DH_CONFIG_TEXT_PASSTHROUGH_CAPACITY\s+(\d+)u", config_text_header).group(1))
    keymap_header = (Path(__file__).parent.parent / "src/core/dh_keymap.h").read_text()
    keymap_value = lambda name: int(re.search(rf"{name}\s+(\d+)u", keymap_header).group(1))
    seam_header = (Path(__file__).parent.parent / "src/core/dh_seam_map.h").read_text()
    seam_value = lambda name: int(re.search(rf"{name}\s+(\d+)u", seam_header).group(1))
    # Read main template contents
    page_args = dict(
        screen_A=output_A(),
        screen_B=output_B(),
        status=output_status(),
        config=output_config(),
        hotkey_field_base=HOTKEY_FIELD_BASE,
        hotkey_count=len(HOTKEY_NAMES),
        hotkey_last_field=HOTKEY_FIELD_BASE + 2 * len(HOTKEY_NAMES),
        named_keys_json=json.dumps(named_keys, separators=(",", ":")),
        chord_capacity=chord_capacity,
        override_capacity=override_capacity,
        passthrough_capacity=passthrough_capacity,
        keymap_profile_size=keymap_value("DH_KEYMAP_PROFILE_SIZE"),
        keymap_chunk_size=keymap_value("DH_KEYMAP_CONFIG_CHUNK_SIZE"),
        keymap_chunk_count=keymap_value("DH_KEYMAP_CONFIG_CHUNK_COUNT"),
        keymap_field_bases=[keymap_value("DH_KEYMAP_CONFIG_FIELD_A_BASE"), keymap_value("DH_KEYMAP_CONFIG_FIELD_B_BASE")],
        keymap_override_count_offset=keymap_value("DH_KEYMAP_OVERRIDE_COUNT_OFFSET"),
        keymap_passthrough_offset=keymap_value("DH_KEYMAP_PASSTHROUGH_OFFSET"),
        keymap_passthrough_count_offset=keymap_value("DH_KEYMAP_PASSTHROUGH_COUNT_OFFSET"),
        speed_sizes=SPEED_SIZES,
        pointer_mult32=POINTER_MULT32,
        seam_field_bases=[seam_value("DH_SEAM_CONFIG_FIELD_A_BASE"), seam_value("DH_SEAM_CONFIG_FIELD_B_BASE")],
        seam_dir_field_bases=[seam_value("DH_SEAM_RANGE_DIR_FIELD_A_BASE"),
                              seam_value("DH_SEAM_RANGE_DIR_FIELD_B_BASE")],
        seam_edge_field_bases=[seam_value("DH_SEAM_EDGE_FIELD_A_BASE"),
                               seam_value("DH_SEAM_EDGE_FIELD_B_BASE")],
    )

    def tidy(page):
        # Jinja preserves indentation on control-only lines. Keep the generated
        # artifact compliant with the repository's no-trailing-whitespace rule.
        page = "\n".join(line.rstrip() for line in page.split("\n"))
        # Whole-line // comments are for the template's readers, not the
        # browser: dropping them keeps the packed page in its budget (#312).
        return re.sub(r"(?m)^[ \t]*//.*\n", "", page)

    webpage = tidy(render(INPUT_FILENAME, **page_args))
    # The helper's copy differs only in the script it carries: the board's
    # management reports become HTTP requests to the helper (helper_transport.js).
    # Appended rather than templated in, so the page the drive carries stays
    # byte-identical to what it was.
    helper_webpage = webpage.replace(
        "</body>", "  <script>\n" + tidy(render("helper_transport.js")) + "\n  </script>\n</body>", 1)

    unpacked_size = len(webpage.encode('utf-8'))
    if unpacked_size > INFLATE_BUFFER:
        raise SystemExit(f"unpacked page is {unpacked_size} bytes; the inflate buffer holds {INFLATE_BUFFER}")

    # Compress file and encode to base64
    encoded_data = {'payload': encode_file(webpage), 'buffer': INFLATE_BUFFER}

    # Tiny Inflate JS decoder (https://github.com/foliojs/tiny-inflate)
    # Decompress the data and replace existing HTML with the decoded version
    self_extracting_webpage = render(PACKER_FILENAME, encoded_data)

    # Write data to output filename
    write_file(self_extracting_webpage)

    # Write unpacked webpage
    write_file(webpage, OUTPUT_UNPACKED)

    # The helper's copy of the page: the same page with the helper transport,
    # served on 127.0.0.1 by the helper. Unpacked for the tests, packed for
    # what the helper embeds (helpers/windows/src/config_page.inc) — packed
    # because it is 1/3 the size in the repository, and the page unpacks itself
    # in the browser exactly as the drive's copy does.
    write_file(helper_webpage, OUTPUT_HELPER)
    write_file(render(PACKER_FILENAME,
                      {'payload': encode_file(helper_webpage), 'buffer': INFLATE_BUFFER}),
               OUTPUT_HELPER_PACKED)
