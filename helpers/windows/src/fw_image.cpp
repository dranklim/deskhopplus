/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "fw_image.h"

#include <cstring>

#include "dh_crc32.h"

namespace deskhop {

namespace {

/* A UF2 block, as the format lays it out: thirty-two header bytes, 476 of
   payload room, and the closing magic at the end. The board's own copy is
   src/include/flash.h's uf2_t, which reads the payload at 32 rather than 32-byte
   aligned — the fields before it are the same ones. */
constexpr uint32_t kBlockSize = 512;
constexpr uint32_t kPayloadOffset = 32;
constexpr uint32_t kPayloadSize = 256;
constexpr uint32_t kMagicStart0 = 0x0A324655u;
constexpr uint32_t kMagicStart1 = 0x9E5D5157u;
constexpr uint32_t kMagicEnd = 0x0AB16F30u;
constexpr uint32_t kFlagFamilyId = 0x00002000u;

uint32_t read_u32(const uint8_t *at) {
    return (uint32_t)at[0] | ((uint32_t)at[1] << 8) | ((uint32_t)at[2] << 16) |
           ((uint32_t)at[3] << 24);
}

bool fail(std::string *why, const std::string &sentence) {
    if (why != nullptr) *why = sentence;
    return false;
}

}  // namespace

bool fw_image_load(const std::vector<uint8_t> &uf2, std::vector<uint8_t> *image, std::string *why) {
    if (image == nullptr) return fail(why, "no image to fill");
    if (uf2.empty() || (uf2.size() % kBlockSize) != 0)
        return fail(why, "not a .uf2: the file is not a whole number of 512-byte blocks");
    const uint32_t blocks = (uint32_t)(uf2.size() / kBlockSize);
    if (blocks > kFwImagePages)
        return fail(why, "the file carries " + std::to_string(blocks) + " blocks; the board's image is " +
                             std::to_string(kFwImagePages));

    image->assign(kFwImageSize, 0);
    std::vector<bool> seen(kFwImagePages, false);
    for (uint32_t i = 0; i < blocks; ++i) {
        const uint8_t *block = uf2.data() + (size_t)i * kBlockSize;
        if (read_u32(block) != kMagicStart0 || read_u32(block + 4) != kMagicStart1 ||
            read_u32(block + kBlockSize - 4) != kMagicEnd)
            return fail(why, "block " + std::to_string(i) + " is not a UF2 block");
        const uint32_t flags = read_u32(block + 8);
        const uint32_t target = read_u32(block + 12);
        const uint32_t payload = read_u32(block + 16);
        const uint32_t block_no = read_u32(block + 20);
        if ((flags & kFlagFamilyId) != 0) {
            const uint32_t family = read_u32(block + 28);
            if (family != kFwUf2FamilyRp2040)
                return fail(why, "block " + std::to_string(i) + " names another chip family");
        }
        if (payload != kPayloadSize)
            return fail(why, "block " + std::to_string(i) + " carries " + std::to_string(payload) +
                                 " bytes; the board's pages are " + std::to_string(kPayloadSize));
        if (block_no >= kFwImagePages)
            return fail(why, "block " + std::to_string(i) + " is page " + std::to_string(block_no) +
                                 ", past the " + std::to_string(kFwImagePages) + " the image has");
        /* The board writes page `blockNo` of its running image and nothing else:
           a block that names another address is an image laid out for something
           that is not this board. */
        const uint32_t want = kFwImageBase + block_no * kFwImagePage;
        if (target != want)
            return fail(why, "block " + std::to_string(i) + " says it belongs at 0x" +
                                 std::to_string(target) + "; the board would write it at 0x" +
                                 std::to_string(want));
        if (seen[block_no])
            return fail(why, "page " + std::to_string(block_no) + " arrives twice");
        seen[block_no] = true;
        std::memcpy(image->data() + (size_t)block_no * kFwImagePage, block + kPayloadOffset,
                    kPayloadSize);
    }
    for (uint32_t page = 0; page < kFwImagePages; ++page)
        if (!seen[page])
            return fail(why, "the file stops at page " + std::to_string(page) + " of " +
                                 std::to_string(kFwImagePages) + "; an image has to be whole");
    return true;
}

FwImageVersion fw_image_version(const std::vector<uint8_t> &image) {
    FwImageVersion found;
    if (image.size() < kFwImageSize) return found;
    const uint8_t *at = image.data() + kFwImageMetadataOffset;
    if (read_u32(at) != kFwImageMetadataMagic) return found;
    found.found = true;
    found.version = (uint16_t)((uint16_t)at[4] | ((uint16_t)at[5] << 8));
    return found;
}

uint32_t fw_image_crc32(const std::vector<uint8_t> &image) {
    /* Everything but the last 4 KB sector — the range calculate_firmware_crc32
       takes on the board (src/utils.c). */
    if (image.size() < kFwImageSize) return 0;
    return dh_crc32(image.data(), kFwImageSize - 4096u);
}

}  // namespace deskhop
