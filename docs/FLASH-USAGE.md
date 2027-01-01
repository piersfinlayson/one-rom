# Flash Usage

Prior to v0.5.0 the One ROM firmware, the ROM image metadata, and the ROM images themselves where all built into a single monolothic binary, which was flashed to the base of the flash.

As of v0.5.0 One ROM's flash usage was modified in to separate the firmware, the ROM image metadata, and the ROM images themselves, so that they could be erased and updated independently.  This change slightly reduces the available flash space for ROM images, but improved the reliability of reprogramming One ROM, allowing just ROM metadata and images to be updated in the normal case, hence reducing the changes of a bricking event, that would require tedious recovery.  This is also faster, as it requires erasing and reprogramming a smaller section of flash.

The flash layout is as follows, with all addresses relative to the flash base address, which varies between the STM32 (0x08000000) and RP2350 (0x10000000):

| Region | v0.5.0 to v0.8.x | v0.9.0 onwards |
| --- | --- | --- |
| One ROM firmware | 0-48KB | 0-96KB |
| One ROM metadata | 48-64KB | 96-120KB |
| Reserved | None | 120-128KB |
| System plugin | 64-128KB | 128-192KB |
| User plugin | 128-192KB | 192-256KB |
| ROM images | 192KB onwards | 256KB onwards |

If a plugin isn't installed its region is used for ROM images.

The firmware includes the startup code, the main byte serving algorithm and USB handling code.

The metadata includes the number of images, and the metadata associated with each image.

ROM images are varying lengths:

- Fire/RP2350 - depends on the ROM type and the board. See [Chip Compatibility](/docs/COMPATIBILITY.md).
- Ice/STM32F4 - images are either 16KB (single ROM image), or 64KB (banked switch or multi-ROM set).

ROM images are stacked next to each other, and a pointer to the image (as well as its length) is stored in the metadata for this ROM. For boards with a second flash chip see [Second Flash](/docs/SECOND-FLASH.md).

This layout is chosen to align with both STM32F4 and RP2350 flash sector sizes - that is the minimum size which can be erased at once.

The STM32F4's sector sizes are:

- 16KB for sectors 0-3 (0x00000 - 0x0FFFF)
- 64KB for sector 4 (0x10000 - 0x1FFFF)
- 128KB for sectors 5-11 (0x20000 - 0xFFFFF)

The RP2350's sector sizes are expected to be 4KB, although this does depends on the exact flash chip used.  The stock One ROM hardware uses Winbond W25Q16JV, which has 4KB sectors.

Hence, to erase and reflash the firmware:

- On the STM32F4, sectors 0-2 are erased (0x0000 - 0xBFFF)
- On the RP2350, sectors 0-11 are erased (0x0000 - 0xBFFF), or 0-23 from v0.9.0 (0x0000 - 0x17FFF)

To modify the ROM images, the metadata and all ROM images must be erased, but the firmware can be left intact.
