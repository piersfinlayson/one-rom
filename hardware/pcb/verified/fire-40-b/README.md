# Fire 40 Rev B

A variant of the 40 pin version.  Adds a neo-pixel LED.

**Has components on both sides of the board.**

There are two versions of the BOM/POS files:
- Regular (2MB): `fire-40-b-bom.csv` and `fire-40-b-all-pos.csv`
- Large (4MB): `fire-40-b-large-bom.csv` and `fire-40-b-large-all-pos.csv`.  Adds U5, a second 2MB flash chip.

Both versions have been verified.

Changes from fire-40-a:
- Adds a neo-pixel LED, GPIO 44, alongside the status LED at GPIO 45 (which changed for consistency with other RP235XB based boards).
- Address and CS pins have been laid out differently to allow more efficient use of flash for some image types.

## Large (4MB)

One ROM must be programmed to use the second flash chip.

First, test it:

```bash
onerom program --plugin usb --plugin ext-flash --slot type=27c200,standby=on
onerom console
```

Type `y` then Enter.  The test takes 20-25s and should end with `PASS`.

Then enable it (this cannot be undone):

```bash
onerom hardware set-size --board fire-40-b --size L
```

See [Second Flash Chip](/docs/SECOND-FLASH.md) for more details.
