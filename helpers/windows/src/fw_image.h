/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/*
 * The `.uf2` the user picked, as the image the board's flash holds.
 *
 * A UF2 file is a pile of 512-byte blocks, each carrying 256 bytes of payload
 * and the page of flash it belongs at — the ROM bootloader's format, which is
 * also what the board's own image is laid out in. The push writes those pages
 * one at a time over the image the board is running, so what this has to
 * produce is the same 256 KB, page for page, with nothing assumed about the
 * order the blocks appeared in.
 *
 * Refused rather than guessed at: a file that is not a whole image, a block for
 * another chip's family, or a page outside the image is not something to write
 * half of. Every refusal comes with a sentence, because the log is what the user
 * sees when a pick goes wrong.
 *
 * No Win32 in here: the file is read by the caller (file_read.cpp owns that) and
 * this works on the bytes, so tests/fw_image_test.cpp drives it on any machine.
 */

#include <cstdint>
#include <string>
#include <vector>

namespace deskhop {

/* The size of the image the board carries, in bytes: the running image and the
   staging slot are both this long (src/include/flash_layout.h). */
constexpr uint32_t kFwImageSize = 256u * 1024u;
constexpr uint32_t kFwImagePage = 256u;
constexpr uint32_t kFwImagePages = kFwImageSize / kFwImagePage;
/* Where the image is mapped: the UF2's target addresses are XIP_BASE + offset,
   and the block number is the page of it. */
constexpr uint32_t kFwImageBase = 0x10000000u;
/* The RP2040 family id a pico-sdk build stamps in. A block that names another
   family is an image for another chip. */
constexpr uint32_t kFwUf2FamilyRp2040 = 0xe48bff56u;

/*
 * True, and `image` filled with kFwImageSize bytes, when `uf2` is one whole
 * image for this board. False, and `why` a sentence, when it is not.
 */
bool fw_image_load(const std::vector<uint8_t> &uf2, std::vector<uint8_t> *image, std::string *why);

/*
 * The same image with the checksum the board will take over the range it
 * compares (everything but the last 4 KB sector): what the helper records so a
 * "the board is at 262144 and said OK" can be checked against what it sent.
 */
uint32_t fw_image_crc32(const std::vector<uint8_t> &image);

/*
 * What the image says it is.
 *
 * The post-build step stamps ten bytes into the last 4 KB sector of the image
 * (src/include/flash.h, misc/crc32.py): magic 0xf00d, the u16 version the board
 * reports on config field 78, and the checksum it takes over the rest. That is
 * the only place a version is written down, and it is *inside* the image the
 * push sends — which is what makes "did the update take" answerable: the helper
 * knows what it sent, and asks the board what it is running afterwards.
 *
 * `found` false when the last sector holds no such record: an image without one
 * is pushable but its version cannot be quoted.
 */
struct FwImageVersion {
    bool found = false;
    uint16_t version = 0;
};

constexpr uint32_t kFwImageMetadataOffset = kFwImageSize - 4096u;
constexpr uint32_t kFwImageMetadataMagic = 0xf00du;

FwImageVersion fw_image_version(const std::vector<uint8_t> &image);

}  // namespace deskhop
