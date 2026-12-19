/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The .uf2 the user picked, read as the image the board's flash holds
 * (helpers/windows/src/fw_image.cpp).
 *
 * What matters here is that the file is either a whole image or refused with a
 * sentence. A push writes the pages it was given over the image the board is
 * running: a block for another chip, a page past the end, or an image that stops
 * halfway is not something to write any part of.
 */

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "dh_crc32.h"
#include "fw_image.h"

using deskhop::fw_image_crc32;
using deskhop::fw_image_load;
using deskhop::fw_image_version;
using deskhop::kFwImageMetadataMagic;
using deskhop::kFwImageMetadataOffset;
using deskhop::kFwImageBase;
using deskhop::kFwImagePage;
using deskhop::kFwImagePages;
using deskhop::kFwImageSize;
using deskhop::kFwUf2FamilyRp2040;

static int failures = 0;

#define CHECK(cond, what)                                               \
    do {                                                                \
        if (!(cond)) {                                                  \
            ++failures;                                                 \
            std::printf("FAIL %s:%d %s\n", __FILE__, __LINE__, (what)); \
        }                                                               \
    } while (0)

namespace {

void put_u32(std::vector<uint8_t> &out, size_t at, uint32_t value) {
    out[at] = (uint8_t)(value & 0xff);
    out[at + 1] = (uint8_t)((value >> 8) & 0xff);
    out[at + 2] = (uint8_t)((value >> 16) & 0xff);
    out[at + 3] = (uint8_t)((value >> 24) & 0xff);
}

/* A whole image, block for block: the shape a pico-sdk build produces for this
   board. `pages` is how many blocks actually get written. */
std::vector<uint8_t> make_uf2(uint32_t pages = kFwImagePages) {
    std::vector<uint8_t> file((size_t)pages * 512, 0);
    for (uint32_t block = 0; block < pages; ++block) {
        uint8_t *at = file.data() + (size_t)block * 512;
        put_u32(file, (size_t)block * 512 + 0, 0x0A324655u);
        put_u32(file, (size_t)block * 512 + 4, 0x9E5D5157u);
        put_u32(file, (size_t)block * 512 + 8, 0x00002000u); /* family id present */
        put_u32(file, (size_t)block * 512 + 12, kFwImageBase + block * kFwImagePage);
        put_u32(file, (size_t)block * 512 + 16, kFwImagePage);
        put_u32(file, (size_t)block * 512 + 20, block);
        put_u32(file, (size_t)block * 512 + 24, pages);
        put_u32(file, (size_t)block * 512 + 28, kFwUf2FamilyRp2040);
        for (uint32_t i = 0; i < kFwImagePage; ++i)
            at[32 + i] = (uint8_t)((block * 7u + i) & 0xff);
        put_u32(file, (size_t)block * 512 + 508, 0x0AB16F30u);
    }
    return file;
}

void test_a_whole_file_becomes_the_image_page_for_page() {
    const std::vector<uint8_t> file = make_uf2();
    std::vector<uint8_t> image;
    std::string why;
    CHECK(fw_image_load(file, &image, &why), "a whole .uf2 was refused");
    CHECK(image.size() == kFwImageSize, "the image is not the size the board holds");
    /* Page 300's first byte and last byte, to catch an off-by-one in the copy. */
    CHECK(image[300u * kFwImagePage] == (uint8_t)((300u * 7u) & 0xff),
          "page 300 did not land where its block number said");
    CHECK(image[300u * kFwImagePage + 255] == (uint8_t)((300u * 7u + 255) & 0xff),
          "the last byte of page 300 moved");

    /* The CRC is over everything but the last 4 KB sector, which is the range
       the board compares (src/utils.c). */
    CHECK(fw_image_crc32(image) == dh_crc32(image.data(), kFwImageSize - 4096u),
          "the image crc is not the board's own crc over its range");
}

void test_the_blocks_may_arrive_in_any_order() {
    std::vector<uint8_t> file = make_uf2();
    std::vector<uint8_t> shuffled = file;
    /* Swap block 3 and block 900's whole 512 bytes. */
    std::memcpy(shuffled.data() + 3 * 512, file.data() + 900 * 512, 512);
    std::memcpy(shuffled.data() + 900 * 512, file.data() + 3 * 512, 512);
    std::vector<uint8_t> straight, s;
    std::string why;
    CHECK(fw_image_load(file, &straight, &why), "the straight file was refused");
    CHECK(fw_image_load(shuffled, &s, &why), "the same image in another order was refused");
    CHECK(straight == s, "the order of the blocks changed the image");
}

/* The ten bytes the post-build step stamps into the last 4 KB sector: what the
   board will report on field 78 once it is running this image, and therefore
   the only thing "did the update take" can be checked against. */
void test_the_image_says_which_version_it_is() {
    std::vector<uint8_t> image(kFwImageSize, 0);
    put_u32(image, kFwImageMetadataOffset + 0, kFwImageMetadataMagic);
    image[kFwImageMetadataOffset + 4] = 0x52; /* 1106 */
    image[kFwImageMetadataOffset + 5] = 0x04;
    put_u32(image, kFwImageMetadataOffset + 6, 0x59ef6e43u);
    const deskhop::FwImageVersion stated = fw_image_version(image);
    CHECK(stated.found, "an image with a metadata page was read as carrying no version");
    CHECK(stated.version == 1106, "the version the metadata page holds was not read back");
    CHECK(stated.version / 1000u != 0, "the version is the u16 the board reports, not a dotted pair");

    {   /* An image built without the stamp: pushable, but nothing to quote. */
        const std::vector<uint8_t> bare(kFwImageSize, 0xaa);
        CHECK(!fw_image_version(bare).found, "an image with no metadata page claimed a version");
    }
    {   /* Some other sector's contents at that offset is not a metadata page. */
        std::vector<uint8_t> other(kFwImageSize, 0);
        put_u32(other, kFwImageMetadataOffset + 0, 0x12345678u);
        other[kFwImageMetadataOffset + 4] = 0x52;
        other[kFwImageMetadataOffset + 5] = 0x04;
        const deskhop::FwImageVersion wrong = fw_image_version(other);
        CHECK(!wrong.found && wrong.version == 0, "a sector with the wrong magic gave a version");
    }
    {   /* A short buffer is not an image at all. */
        const std::vector<uint8_t> short_one(kFwImageMetadataOffset, 0);
        CHECK(!fw_image_version(short_one).found, "a buffer that stops before the page gave a version");
    }
    {   /* And the whole path: a .uf2 carrying that page reads back to the same
           version, which is what the push quotes to the user. */
        std::vector<uint8_t> file = make_uf2();
        std::vector<uint8_t> loaded;
        std::string why;
        const uint32_t page = kFwImageMetadataOffset / kFwImagePage;
        uint8_t *payload = file.data() + (size_t)page * 512 + 32;
        std::memset(payload, 0, kFwImagePage);
        payload[0] = 0x0d;
        payload[1] = 0xf0; /* magic 0xf00d */
        payload[4] = 0x52;
        payload[5] = 0x04; /* version 1106 */
        CHECK(fw_image_load(file, &loaded, &why), "the .uf2 with a metadata page would not load");
        const deskhop::FwImageVersion through = fw_image_version(loaded);
        CHECK(through.found && through.version == 1106,
              "the version did not survive the trip through the .uf2");
    }
}

void test_a_refusal_names_itself() {
    std::string why;
    std::vector<uint8_t> image;

    CHECK(!fw_image_load({}, &image, &why) && !why.empty(), "an empty file was accepted");
    CHECK(!fw_image_load(std::vector<uint8_t>(600, 0), &image, &why) && !why.empty(),
          "a file that is not a whole number of blocks was accepted");

    {   /* A block with no magic is not a UF2 block. */
        std::vector<uint8_t> file = make_uf2();
        file[0] = 0;
        CHECK(!fw_image_load(file, &image, &why) && why.find("not a UF2 block") != std::string::npos,
              "a block without the magic was accepted");
    }
    {   /* An image for another chip: the family id is the format's own way of saying. */
        std::vector<uint8_t> file = make_uf2();
        put_u32(file, 28, 0xe48bff59u);
        CHECK(!fw_image_load(file, &image, &why) && why.find("family") != std::string::npos,
              "a block for another chip family was accepted");
    }
    {   /* A page outside the image is not something to write. */
        std::vector<uint8_t> file = make_uf2();
        put_u32(file, 20, kFwImagePages);
        CHECK(!fw_image_load(file, &image, &why) && why.find("past the") != std::string::npos,
              "a block past the end of the image was accepted");
    }
    {   /* The target address has to be the page the block number names, or the
           board would write it somewhere else than the file says. */
        std::vector<uint8_t> file = make_uf2();
        put_u32(file, 12, kFwImageBase + 5 * kFwImagePage);
        CHECK(!fw_image_load(file, &image, &why) && why.find("belongs at") != std::string::npos,
              "a block naming another address was accepted");
    }
    {   /* Half an image is not an image: the board's checksum would fail and it
           would have to recover through the ROM. */
        const std::vector<uint8_t> file = make_uf2(1000);
        CHECK(!fw_image_load(file, &image, &why) && why.find("stops at page") != std::string::npos,
              "a truncated image was accepted");
    }
    {   /* A page written twice: the file does not say which one is the image. */
        std::vector<uint8_t> file = make_uf2();
        std::memcpy(file.data() + 4 * 512, file.data() + 0, 512);
        put_u32(file, 4 * 512 + 12, kFwImageBase);
        put_u32(file, 4 * 512 + 20, 0);
        CHECK(!fw_image_load(file, &image, &why) && why.find("twice") != std::string::npos,
              "a page that arrived twice was accepted");
    }
    {   /* The pages are 256 bytes: a block that says otherwise is another layout. */
        std::vector<uint8_t> file = make_uf2();
        put_u32(file, 16, 128);
        CHECK(!fw_image_load(file, &image, &why) && why.find("bytes; the board's pages") != std::string::npos,
              "a block with a shorter payload was accepted");
    }
}

}  // namespace

int main() {
    test_a_whole_file_becomes_the_image_page_for_page();
    test_the_blocks_may_arrive_in_any_order();
    test_a_refusal_names_itself();
    test_the_image_says_which_version_it_is();

    if (failures == 0)
        std::printf("fw_image_test: a whole .uf2 becomes the 256 KB image page for page, the "
                    "blocks may arrive in any order, and every way a file can be wrong is "
                    "refused with a sentence\n");
    return failures == 0 ? 0 : 1;
}
