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

    if (failures == 0)
        std::printf("fw_image_test: a whole .uf2 becomes the 256 KB image page for page, the "
                    "blocks may arrive in any order, and every way a file can be wrong is "
                    "refused with a sentence\n");
    return failures == 0 ? 0 : 1;
}
