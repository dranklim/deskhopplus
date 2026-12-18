# The firmware, run on a host.
#
# Every source in src/ is compiled — the real thing, not a subset — against
# sim_hw.c, which stands in for the RP2040 pieces DeskHop touches. What comes
# out is an executable that boots the firmware, saves a configuration to a
# simulated flash, reboots and reads it back, carries an older configuration
# over, and sends a mouse report out of the USB port.
#
#   cmake -S sim -B sim/build && cmake --build sim/build && ./sim/build/firmware_sim
#
# The flash symbols are the linker script's, at the addresses misc/memory_map.ld
# gives them: sim_hw.c maps the 2 MB image at the chip's XIP_BASE so the
# firmware's own `(uint32_t)ADDR_CONFIG - XIP_BASE` arithmetic is the same
# number on a host as on the board.
cmake_minimum_required(VERSION 3.20)
project(deskhopplus_sim C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# Not position independent: the flash symbols are absolute addresses from the
# linker script, and a PIE binary would add its own load address to them.
add_compile_options(-Wall -Wextra -g -fno-pie)
add_link_options(-no-pie)

set(FW ${CMAKE_CURRENT_SOURCE_DIR}/../src)
set(SIM ${CMAKE_CURRENT_SOURCE_DIR})
set(TINYUSB ${CMAKE_CURRENT_SOURCE_DIR}/../pico-sdk/lib/tinyusb/src)

file(GLOB FW_SOURCES ${FW}/*.c ${FW}/core/*.c)
set(FW_MAIN ${FW}/main.c)

set(HELPER ${CMAKE_CURRENT_SOURCE_DIR}/../helpers/windows/src)

add_executable(firmware_sim sim_main.c sim_hw.c sim_helper.c helper_config_sim.cpp
               ${HELPER}/config_service.cpp ${FW_SOURCES})
# The board answers a config frame through channel_lifecycle_emit_config, which
# seals it into the session and queues it for a USB port this harness does not
# have. Renaming the firmware's copy lets sim_helper.c take the reply there and
# forward everything else to it untouched.
set_source_files_properties(${FW}/channel_lifecycle.c PROPERTIES
  COMPILE_DEFINITIONS "channel_lifecycle_emit_config=channel_lifecycle_emit_config_fw")
# main.c keeps its `main`; the harness has the one the linker sees.
set_source_files_properties(${FW_MAIN} PROPERTIES COMPILE_DEFINITIONS "main=dh_firmware_main")
target_include_directories(firmware_sim PRIVATE ${SIM}/shims ${SIM} ${FW} ${FW}/include ${FW}/core ${HELPER})
target_include_directories(firmware_sim SYSTEM PRIVATE ${TINYUSB})
target_link_options(firmware_sim PRIVATE
  -Wl,--defsym=ADDR_FW_RUNNING=0x10000000
  -Wl,--defsym=ADDR_DISK_IMAGE=0x1002F000
  -Wl,--defsym=ADDR_IDENTITY=0x101FE000
  -Wl,--defsym=ADDR_CONFIG=0x101FF000
  -Wl,-Map=${CMAKE_CURRENT_BINARY_DIR}/firmware_sim.map)
target_link_libraries(firmware_sim PRIVATE m)

enable_testing()
add_test(NAME firmware_sim COMMAND firmware_sim)
